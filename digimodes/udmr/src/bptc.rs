//! BPTC(196,96): the block product turbo code every data and control payload carries.
//!
//! The 96 information bits are laid in a 9 × 11 matrix (three reserved zero bits complete the first row), each row
//! gets Hamming (15,11) parity and each of the fifteen columns Hamming (13,9) parity: 135 + 60 = 195 bits, and one
//! more reserved zero bit makes 196. The bits are then interleaved for transmission: the bit at matrix index `i`
//! goes to transmit position `181·i mod 196`, and the transmit array is numbered down from 195, the first bit sent.
//!
//! Decoding runs the two Hamming codes alternately over rows and columns, each correcting one bit, and that is what
//! gives the product code its reach: errors along a row land in different columns. Three rounds are enough for the
//! bursts this crate sees; whatever the codes still disagree on afterwards is reported as [`Error::Fec`].
//!
//! Layout, matrices and interleaver: ETSI TS 102 361-1 §B.1.1 (figure B.1, tables B.2 and B.3),
//! `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.
//! The bit order in a burst is annex E, table E.1; §D.2 works a full idle message through it, and is a test here.

use crate::bits::{BitBuf, Bits};
use crate::hamming::{H139, H1511};
use crate::Error;

/// Information bits in one code word: 12 octets, the payload of a data burst before protection.
pub const INFO_BITS: usize = 96;

/// Bits of a code word on the air.
pub const CODE_BITS: usize = 196;

/// Bytes an information block fills.
pub const INFO_BYTES: usize = INFO_BITS / 8;

/// Bytes a code word needs: 196 bits, the last four unused.
pub const CODE_BYTES: usize = CODE_BITS / 8 + 1;

/// Rows of the information matrix.
const ROWS: usize = 9;

/// Columns of the information matrix.
const COLS: usize = 11;

/// Columns of the encoded matrix: eleven information bits and four row-parity bits.
const WIDTH: usize = 15;

/// Rows of the encoded matrix: nine information rows and four column-parity rows.
const HEIGHT: usize = 13;

/// The interleaver's multiplier: transmit position = `181 · index mod 196`; its inverse is 13, as `13 · 181 = 2353
/// ≡ 1 (mod 196)`.
/// ETSI TS 102 361-1 §B.1.1, `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.
const INTERLEAVE: usize = 181;

/// Inverse of [`INTERLEAVE`] modulo 196.
const DEINTERLEAVE: usize = 13;

/// The two multipliers really are inverses, which is what makes the interleaver a permutation.
const _: () = assert!((INTERLEAVE * DEINTERLEAVE) % CODE_BITS == 1);

/// How many times the decoder runs its rows and columns over the matrix.
const ROUNDS: usize = 3;

/// Encode an information block (12 octets, most significant bit first) into the 196 bits a data burst carries, in
/// transmit order.
pub fn encode(info: &[u8; INFO_BYTES]) -> BitBuf<CODE_BYTES> {
    let m = matrix(info);
    let mut out = BitBuf::new();
    for p in 0..CODE_BITS {
        let i = (DEINTERLEAVE * p) % CODE_BITS;
        out.push(if i == 0 {
            false
        } else {
            bit_at(&m, (i - 1) / WIDTH, (i - 1) % WIDTH)
        });
    }
    out
}

/// The protected matrix for an information block: the 96 bits placed, then row and column parity added.
fn matrix(info: &[u8; INFO_BYTES]) -> [u16; HEIGHT] {
    let mut m = [0u16; HEIGHT];
    for k in 0..INFO_BITS {
        let (r, c) = position(k);
        if (info[k >> 3] >> (7 - (k & 7))) & 1 != 0 {
            m[r] |= 1 << (WIDTH - 1 - c);
        }
    }
    for row in m.iter_mut().take(ROWS) {
        *row = H1511.encode(((*row >> 4) & 0x7FF) as u32) as u16;
    }
    for c in 0..WIDTH {
        let w = H139.encode(data_column(&m, c) as u32);
        put_column(&mut m, c, w as u16);
    }
    m
}

/// Decode a code word read from a burst: correct it, then hand back the 96 information bits and how many bits were
/// flipped. [`Error::Length`] if it is not 196 bits, [`Error::Fec`] if errors remain.
pub fn decode(code: Bits<'_>) -> Result<([u8; INFO_BYTES], u8), Error> {
    if code.len() != CODE_BITS {
        return Err(Error::Length);
    }
    let mut m = [0u16; HEIGHT];
    for p in 0..CODE_BITS {
        let i = (DEINTERLEAVE * p) % CODE_BITS;
        if i != 0 && code.get(p) {
            let (r, c) = ((i - 1) / WIDTH, (i - 1) % WIDTH);
            m[r] |= 1 << (WIDTH - 1 - c);
        }
    }
    let mut fixed = 0u8;
    for _ in 0..ROUNDS {
        let before = fixed;
        for word in m.iter_mut().take(ROWS) {
            let mut row = *word as u32;
            if H1511.fix(&mut row) {
                *word = row as u16;
                fixed = fixed.saturating_add(1);
            }
        }
        for c in 0..WIDTH {
            let mut col = column(&m, c) as u32;
            if H139.fix(&mut col) {
                put_column(&mut m, c, col as u16);
                fixed = fixed.saturating_add(1);
            }
        }
        if fixed == before {
            break;
        }
    }
    if !clean(&m) {
        return Err(Error::Fec);
    }
    let mut info = [0u8; INFO_BYTES];
    for k in 0..INFO_BITS {
        let (r, c) = position(k);
        if bit_at(&m, r, c) {
            info[k >> 3] |= 0x80 >> (k & 7);
        }
    }
    Ok((info, fixed))
}

/// Where information bit `k` sits: I(95) is the fourth bit of the first row (three reserved bits precede it), and
/// I(0) is the last bit of the last information row.
const fn position(k: usize) -> (usize, usize) {
    if k < 8 {
        (0, 3 + k)
    } else {
        let j = k - 8;
        (1 + j / COLS, j % COLS)
    }
}

/// Bit of the matrix at row `r`, column `c`, column 0 the most significant.
#[inline]
fn bit_at(m: &[u16; HEIGHT], r: usize, c: usize) -> bool {
    (m[r] >> (WIDTH - 1 - c)) & 1 != 0
}

/// A column of the nine information rows as a 9-bit word, top row most significant.
fn data_column(m: &[u16; HEIGHT], c: usize) -> u16 {
    let mut w = 0;
    for row in &m[..ROWS] {
        w = (w << 1) | ((row >> (WIDTH - 1 - c)) & 1);
    }
    w
}

/// A whole column as a 13-bit word, parity rows included.
fn column(m: &[u16; HEIGHT], c: usize) -> u16 {
    let mut w = 0;
    for row in m.iter() {
        w = (w << 1) | ((row >> (WIDTH - 1 - c)) & 1);
    }
    w
}

/// Write a column back, top row first.
fn put_column(m: &mut [u16; HEIGHT], c: usize, col: u16) {
    let mask = 1 << (WIDTH - 1 - c);
    for (r, row) in m.iter_mut().enumerate() {
        if (col >> (HEIGHT - 1 - r)) & 1 != 0 {
            *row |= mask;
        } else {
            *row &= !mask;
        }
    }
}

/// Every row and column check agrees.
fn clean(m: &[u16; HEIGHT]) -> bool {
    (0..ROWS).all(|r| H1511.syndrome(m[r] as u32) == 0)
        && (0..WIDTH).all(|c| H139.syndrome(column(m, c) as u32) == 0)
}
