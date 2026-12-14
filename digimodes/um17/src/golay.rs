//! Golay(24,12): twelve data bits to twenty-four, three bit errors corrected per codeword (M17 spec, Golay Encoder).
//!
//! The generator polynomial is `x^11 + x^10 + x^6 + x^5 + x^4 + x^2 + 1` (0xC75): eleven check bits are the
//! remainder of the data shifted eleven places, divided by it, and a twelfth bit makes the parity of the whole
//! word even. A codeword is systematic: the twelve data bits are its twelve most significant bits, the eleven check
//! bits follow, and the parity bit is last. Every stream frame carries four codewords: its LICH.
//!
//! The code corrects three errors and detects four. At distance four from a codeword the decoder says so instead of
//! returning a guess, which is what the specification asks for: the extended code has minimum distance eight, so a
//! word four bits away cannot be nearer to another codeword than to the one it came from, but it is no longer
//! correctable.
//!
//! The decoder works on the 23-bit cyclic code: it is perfect, so every syndrome belongs to exactly one error
//! pattern of up to three bits, and looking that pattern up is a handful of table searches (see `SYN1` and
//! `SYN2`). The parity bit then says whether the twelfth bit is wrong too, and a fourth error shows up as a
//! mismatch there, which is rejected.

/// Data bits in a codeword.
pub const DATA_BITS: usize = 12;
/// Bits in a codeword.
pub const BITS: usize = 24;
/// Bits in the cyclic part of a codeword: data and check bits, without the parity bit.
const CYCLIC: usize = 23;
/// Bits of check.
const CHECK: usize = 11;
/// The generator polynomial, x^11 + x^10 + x^6 + x^5 + x^4 + x^2 + 1 (M17 spec, Golay Encoder).
const GEN: u32 = 0xC75;

/// The remainder of a 23-bit word divided by [`GEN`]: the eleven check bits for the data in it.
const fn rem(mut w: u32) -> u32 {
    let mut i = CYCLIC - 1;
    while i >= CHECK {
        if (w >> i) & 1 != 0 {
            w ^= GEN << (i - CHECK);
        }
        i -= 1;
    }
    w & ((1 << CHECK) - 1)
}

/// Syndrome of a single error at each of the 23 cyclic bits, in bit order. A `static`, not a `const`: a named table
/// stays with the hot code on firmware that places unnamed constants in slower flash (read for every codeword).
static SYN1: [u16; CYCLIC] = {
    let mut t = [0u16; CYCLIC];
    let mut i = 0;
    while i < CYCLIC {
        t[i] = rem(1 << i) as u16;
        i += 1;
    }
    t
};

/// Syndrome of every two-bit error, sorted by syndrome, the two bit positions in the low half.
///
/// 253 entries of four bytes. It makes the two- and three-error searches cheap: a syndrome that is not a single
/// error is looked up here, and a three-bit error is found by removing one bit from the syndrome and looking up what
/// is left.
static SYN2: [u32; 253] = {
    let mut t = [0u32; 253];
    let mut n = 0;
    let mut i = 0;
    while i < CYCLIC {
        let mut j = i + 1;
        while j < CYCLIC {
            t[n] = (rem((1 << i) | (1 << j)) << 16) | ((i as u32) << 8) | j as u32;
            n += 1;
            j += 1;
        }
        i += 1;
    }
    // Insertion sort by syndrome (the positions are in the low half, so ties cannot happen): the table is small and
    // built once, at compile time.
    let mut a = 1;
    while a < 253 {
        let e = t[a];
        let mut b = a;
        while b > 0 && t[b - 1] > e {
            t[b] = t[b - 1];
            b -= 1;
        }
        t[b] = e;
        a += 1;
    }
    t
};

/// The codeword for twelve data bits: the data, the check bits, the parity bit.
pub const fn encode(data: u16) -> u32 {
    let d = (data & 0xFFF) as u32;
    let w = (d << CHECK) | rem(d << CHECK);
    (w << 1) | (w.count_ones() & 1)
}

/// The twelve data bits of a codeword.
#[inline]
pub const fn data(cw: u32) -> u16 {
    (cw >> DATA_BITS) as u16
}

/// The two bit positions of the two-bit error with syndrome `s`.
fn pair(s: u16) -> Option<(u32, u32)> {
    let key = s as u32;
    SYN2.binary_search_by(|e| (e >> 16).cmp(&key))
        .ok()
        .map(|i| ((SYN2[i] >> 8) & 0xFF, SYN2[i] & 0xFF))
}

/// The cyclic error pattern for a nonzero syndrome: one, two or three bits. `None` never happens, the 23-bit code
/// being perfect, but a decoder that says so is better than one that trusts a table.
fn pattern(s: u16) -> Option<(u32, u8)> {
    if let Some(i) = SYN1.iter().position(|&e| e == s) {
        return Some((1 << i, 1));
    }
    if let Some((i, j)) = pair(s) {
        return Some(((1 << i) | (1 << j), 2));
    }
    // Three bits: take one out and what is left must be a two-bit error.
    for i in 0..CYCLIC {
        if let Some((j, k)) = pair(s ^ SYN1[i]) {
            return Some(((1 << i) | (1 << j) | (1 << k), 3));
        }
    }
    None
}

/// The codeword with up to three bit errors corrected, and how many were: `None` if four are detected, which is
/// also the answer when the word sits exactly between two codewords.
pub fn decode(cw: u32) -> Option<(u32, u8)> {
    let cyclic = cw >> 1;
    let (cyclic_err, mut n) = match rem(cyclic) {
        0 => (0u32, 0),
        s => pattern(s as u16)?,
    };
    // The parity bit of an error pattern is the parity of its cyclic part, so a mismatch means the parity bit is
    // wrong as well (or that there are four errors).
    let wrong = ((cw & 1) ^ (cyclic.count_ones() & 1)) as u8;
    let mut par = 0;
    if wrong != (cyclic_err.count_ones() & 1) as u8 {
        if n == 3 {
            return None;
        }
        par = 1;
        n += 1;
    }
    // Codeword bit positions: the cyclic part sits one place up, the parity bit is bit zero.
    Some((cw ^ (cyclic_err << 1) ^ par, n))
}

/// Four codewords (96 bits) for the 48 bits of a LICH, most significant 12 bits first (M17 spec, Stream Mode >
/// LICH Contents ECC/FEC). The output is twelve bytes, the first codeword first, each most significant bit first.
pub fn encode_block(input: &[u8; 6], out: &mut [u8; 12]) {
    for i in 0..4 {
        let d = crate::bits::get_u32(input, i * 12, 12) as u16;
        crate::bits::set_u32(out, i * 24, 24, encode(d));
    }
}

/// The 48 bits of a LICH from its four codewords, and the number of bits corrected in all: `None` if one codeword
/// cannot be corrected.
pub fn decode_block(input: &[u8; 12]) -> Option<([u8; 6], u8)> {
    let mut out = [0u8; 6];
    let mut fixed = 0u8;
    for i in 0..4 {
        let (cw, n) = decode(crate::bits::get_u32(input, i * 24, 24))?;
        crate::bits::set_u32(&mut out, i * 12, 12, data(cw) as u32);
        fixed = fixed.saturating_add(n);
    }
    Some((out, fixed))
}
