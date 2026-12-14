//! The two short block codes that ride in every burst besides the payload codes: Golay (20,8) protecting a data
//! burst's Slot Type, and the quadratic residue (16,7,6) code protecting a voice burst's EMB field.
//!
//! Both are systematic with the data bits first, so a code word is `data << parity`; decoding searches the 2^k code
//! words for the nearest one. That is affordable because both codes are tiny (256 and 128 words, encoded on the fly
//! rather than stored) and because these fields are read twice per burst at most — no flash spent on tables.
//!
//! Matrices: ETSI TS 102 361-1 §B.3.1 (table B.11) and §B.3.2 (table B.12),
//! `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.

/// A systematic block code given by its generator matrix: for each data bit, the parity bits it contributes.
#[derive(Clone, Copy)]
pub struct BlockCode {
    /// `rows[i]` is the parity pattern of data bit `i`, counted from the first transmitted bit.
    rows: &'static [u32],
    n: usize,
}

impl BlockCode {
    /// A code from its table of parity patterns and its total length.
    pub const fn new(rows: &'static [u32], n: usize) -> Self {
        BlockCode { rows, n }
    }

    /// Data bits.
    pub const fn k(&self) -> usize {
        self.rows.len()
    }

    /// Bits in a code word.
    pub const fn n(&self) -> usize {
        self.n
    }

    /// Parity bits.
    pub const fn p(&self) -> usize {
        self.n - self.rows.len()
    }

    /// The code word for `data`.
    pub fn encode(&self, data: u32) -> u32 {
        let k = self.k();
        let mut w = (data & ((1 << k) - 1)) << self.p();
        for (i, &row) in self.rows.iter().enumerate() {
            if (data >> (k - 1 - i)) & 1 != 0 {
                w ^= row;
            }
        }
        w
    }

    /// The nearest code word to `w`, with how many bits were flipped, as long as that is at most `max` bits.
    pub fn decode(&self, w: u32, max: u32) -> Option<(u32, u8)> {
        let mut best: Option<(u32, u32)> = None;
        for data in 0..(1u32 << self.k()) {
            let c = self.encode(data);
            let d = (c ^ w).count_ones();
            if best.is_none_or(|(_, bd)| d < bd) {
                best = Some((c, d));
                if d == 0 {
                    break;
                }
            }
        }
        let (c, d) = best?;
        (d <= max).then_some((c, d as u8))
    }

    /// The data bits of a code word.
    pub fn data_of(&self, w: u32) -> u32 {
        (w >> self.p()) & ((1 << self.k()) - 1)
    }

    /// Smallest number of differing bits between any two code words of the unlimited-length code, which is what the
    /// code's name quotes: 7 for Golay (20,8,7) as the standard labels it, 6 for the quadratic residue code.
    pub fn min_distance(&self) -> u32 {
        let mut best = self.n() as u32;
        for data in 1..(1u32 << self.k()) {
            best = best.min(self.encode(data).count_ones());
        }
        best
    }
}

/// Golay (20,8): eight data bits and twelve parity bits, the Slot Type field (colour code and data type).
/// The standard heads the table "(20,8,7)"; the matrix it prints is the shortened extended Golay code, whose minimum
/// distance is 8 (a test here measures it), so three bit errors are always corrected.
/// ETSI TS 102 361-1 §B.3.1 (table B.11), `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.
#[used]
static GOLAY_20_8_ROWS: [u32; 8] = [
    0b0011_1101_1010,
    0b1101_1001_1001,
    0b0110_1100_1101,
    0b0011_0110_0111,
    0b1101_1100_0110,
    0b1010_1001_0111,
    0b1001_0011_1110,
    0b1000_1110_1011,
];
pub static GOLAY_20_8: BlockCode = BlockCode::new(&GOLAY_20_8_ROWS, 20);

/// Quadratic residue (16,7,6): seven data bits and nine parity bits, the EMB field (colour code, privacy, LCSS).
/// Minimum distance 6, so two bit errors are corrected and three detected.
/// ETSI TS 102 361-1 §B.3.2 (table B.12), `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.
#[used]
static QR_16_7_ROWS: [u32; 7] = [0x04F, 0x11E, 0x1B7, 0x1E2, 0x1C9, 0x0E5, 0x073];
pub static QR_16_7: BlockCode = BlockCode::new(&QR_16_7_ROWS, 16);
