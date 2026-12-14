//! Hamming codes: the 7-bit TACT field of the CACH, and the two codes BPTC(196,96) is built from.
//!
//! All of them are systematic and are written here the way the standard's generator matrices read: `k` data bits
//! with the first transmitted bit most significant, then `p` parity bits, the first of those also most significant.
//! A code is described by one table: for each data bit, the pattern of parity bits it contributes. That same number
//! is the bit's column in the parity-check matrix, so the table also turns a syndrome into an error position.
//!
//! Matrices: ETSI TS 102 361-1 §B.3.4 (tables B.14 and B.15) and §B.3.5 (table B.17),
//! `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.

/// A systematic Hamming code.
#[derive(Clone, Copy)]
pub struct Hamming {
    /// `rows[i]` is the parity pattern of data bit `i`, counted from the first transmitted bit.
    rows: &'static [u8],
    p: usize,
}

impl Hamming {
    /// A code from its table of parity patterns and its number of parity bits.
    pub const fn new(rows: &'static [u8], p: usize) -> Self {
        Hamming { rows, p }
    }

    /// Data bits.
    pub const fn k(&self) -> usize {
        self.rows.len()
    }

    /// Parity bits.
    pub const fn p(&self) -> usize {
        self.p
    }

    /// Bits in a code word.
    pub const fn n(&self) -> usize {
        self.rows.len() + self.p
    }

    /// The code word for `data`: data bits, then parity bits.
    pub fn encode(&self, data: u32) -> u32 {
        let k = self.k();
        let mut w = (data & ((1 << k) - 1)) << self.p;
        for (i, &row) in self.rows.iter().enumerate() {
            if (data >> (k - 1 - i)) & 1 != 0 {
                w ^= row as u32;
            }
        }
        w
    }

    /// The column of the parity-check matrix belonging to bit `bit` (counted from the first transmitted bit).
    fn column(&self, bit: usize) -> u32 {
        if bit < self.k() {
            self.rows[bit] as u32
        } else {
            1 << (self.p - 1 - (bit - self.k()))
        }
    }

    /// The syndrome of a code word: zero when every check agrees.
    pub fn syndrome(&self, w: u32) -> u32 {
        let n = self.n();
        let mut s = 0;
        for bit in 0..n {
            if (w >> (n - 1 - bit)) & 1 != 0 {
                s ^= self.column(bit);
            }
        }
        s
    }

    /// Correct one bit error in place; `false` when the checks already agree or the syndrome fits no single bit
    /// (two or more errors).
    pub fn fix(&self, w: &mut u32) -> bool {
        let s = self.syndrome(*w);
        if s == 0 {
            return false;
        }
        let n = self.n();
        for bit in 0..n {
            if self.column(bit) == s {
                *w ^= 1 << (n - 1 - bit);
                return true;
            }
        }
        false
    }

    /// The data bits of a code word.
    pub fn data(&self, w: u32) -> u32 {
        (w >> self.p) & ((1 << self.k()) - 1)
    }

    /// Smallest number of differing bits between any two code words: 3 for a code that corrects one bit, and the
    /// check a test makes that a table was copied right.
    pub fn min_distance(&self) -> u32 {
        let mut best = self.n() as u32;
        for data in 1..(1u32 << self.k()) {
            let w = self.encode(data);
            best = best.min(w.count_ones());
        }
        best
    }
}

/// Hamming (7,4,3): the TACT field of the CACH — access type, TDMA channel and LC start/stop, with 3 parity bits.
/// ETSI TS 102 361-1 §B.3.5 (table B.17), `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.
#[used]
static H74_ROWS: [u8; 4] = [0b101, 0b111, 0b110, 0b011];
pub static H74: Hamming = Hamming::new(&H74_ROWS, 3);

/// Hamming (15,11,3): the row code of BPTC(196,96).
/// ETSI TS 102 361-1 §B.3.4 (table B.15), `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.
#[used]
static H1511_ROWS: [u8; 11] = [
    0b1001, 0b1101, 0b1111, 0b1110, 0b0111, 0b1010, 0b0101, 0b1011, 0b1100, 0b0110, 0b0011,
];
pub static H1511: Hamming = Hamming::new(&H1511_ROWS, 4);

/// Hamming (13,9,3): the column code of BPTC(196,96).
/// ETSI TS 102 361-1 §B.3.4 (table B.14), `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.
#[used]
static H139_ROWS: [u8; 9] = [0b1111, 0b1110, 0b0111, 0b1010, 0b0101, 0b1011, 0b1100, 0b0110, 0b0011];
pub static H139: Hamming = Hamming::new(&H139_ROWS, 4);

/// Hamming (16,11,4): the row code of the variable-length BPTC used by embedded signalling and Reverse Channel.
/// Kept here with the others because it is the same construction; this crate does not use it yet.
/// ETSI TS 102 361-1 §B.3.4 (table B.16), `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.
#[used]
static H1611_ROWS: [u8; 11] = [
    0b10011, 0b11010, 0b11111, 0b11100, 0b01110, 0b10101, 0b01011, 0b10110, 0b11001, 0b01101, 0b00111,
];
pub static H1611: Hamming = Hamming::new(&H1611_ROWS, 5);
