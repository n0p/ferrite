#![allow(clippy::needless_range_loop)] // bit positions are indexes, not elements
//! Golay(24,12): the generating matrix of the specification, all 4096 codewords, and every error of one, two and
//! three bits in every codeword. Four errors must be reported, not guessed at.

mod common;

use um17::golay::{self, BITS, DATA_BITS};

/// The parity half of the generating matrix `G = [I | P]`, one row per unit data vector, most significant data bit
/// first: eleven check bits and the parity bit (M17 spec, Golay Encoder).
const P: [u16; 12] = [
    0b1100_0111_0101,
    0b0110_0011_1011,
    0b1111_0110_1000,
    0b0111_1011_0100,
    0b0011_1101_1010,
    0b1101_1001_1001,
    0b0110_1100_1101,
    0b0011_0110_0111,
    0b1101_1100_0110,
    0b1010_1001_0111,
    0b1001_0011_1110,
    0b1000_1110_1011,
];

#[test]
fn matches_the_generating_matrix() {
    // Data value 1 << (11 - j) is the unit vector of row j of the identity half.
    for (j, &row) in P.iter().enumerate() {
        let cw = golay::encode(1 << (11 - j));
        assert_eq!(cw & 0xFFF, row as u32, "row {j}");
        assert_eq!(golay::data(cw), 1 << (11 - j));
        // Every codeword has even parity.
        assert_eq!(cw.count_ones() % 2, 0);
    }
}

#[test]
fn all_codewords_decode_clean() {
    for d in 0..=0xFFF {
        let cw = golay::encode(d);
        assert_eq!(golay::data(cw), d);
        assert_eq!(cw.count_ones() % 2, 0);
        assert_eq!(golay::decode(cw), Some((cw, 0)), "data {d:#05x}");
    }
}

#[test]
fn every_one_and_two_bit_error_is_corrected() {
    for d in 0..=0xFFF {
        let cw = golay::encode(d);
        for i in 0..BITS {
            assert_eq!(golay::decode(cw ^ (1 << i)), Some((cw, 1)), "data {d:#05x} bit {i}");
            for j in i + 1..BITS {
                assert_eq!(golay::decode(cw ^ (1 << i) ^ (1 << j)), Some((cw, 2)), "data {d:#05x} bits {i},{j}");
            }
        }
    }
}

#[test]
fn every_three_bit_error_is_corrected() {
    for d in 0..=0xFFF {
        let cw = golay::encode(d);
        for i in 0..BITS {
            for j in i + 1..BITS {
                for k in j + 1..BITS {
                    let rx = cw ^ (1 << i) ^ (1 << j) ^ (1 << k);
                    assert_eq!(golay::decode(rx), Some((cw, 3)), "data {d:#05x} bits {i},{j},{k}");
                }
            }
        }
    }
}

#[test]
fn four_errors_are_reported() {
    // A word four bits from a codeword is four bits from every other one (minimum distance eight), so the decoder
    // must say it cannot tell rather than return a neighbour (M17 spec, Golay Encoder).
    let cw = golay::encode(0x123);
    let mut checked = 0;
    for i in 0..BITS {
        for j in i + 1..BITS {
            for k in j + 1..BITS {
                for l in k + 1..BITS {
                    if (i + j + k + l) % 7 != 0 {
                        continue; // a sample: all C(24,4) would be 10626 decodes per codeword
                    }
                    checked += 1;
                    let rx = cw ^ (1 << i) ^ (1 << j) ^ (1 << k) ^ (1 << l);
                    let got = golay::decode(rx);
                    assert!(got.is_none(), "bits {i},{j},{k},{l} gave {got:?}");
                }
            }
        }
    }
    assert!(checked > 100, "{checked} patterns checked");
}

#[test]
fn a_word_between_two_codewords_is_reported() {
    // Two codewords eight apart: a word four bits from each is equally close to both, and the decoder must not pick.
    let a = golay::encode(0x000);
    for d in 1..=0xFFF {
        let b = golay::encode(d);
        if (a ^ b).count_ones() == 8 {
            // Take half of the difference: four bits of a's complement in b.
            let diff = a ^ b;
            let mut x = a;
            let mut taken = 0;
            for i in 0..BITS {
                if diff & (1 << i) != 0 && taken < 4 {
                    x ^= 1 << i;
                    taken += 1;
                }
            }
            assert!(golay::decode(x).is_none(), "halfway to {d:#05x}");
            break;
        }
    }
}

#[test]
fn blocks_of_four_codewords() {
    // The LICH: 48 bits as four codewords, most significant twelve bits first.
    let mut rng = common::Rng::new(3);
    for _ in 0..1000 {
        let mut data = [0u8; 6];
        rng.bytes(&mut data);
        let mut coded = [0u8; 12];
        golay::encode_block(&data, &mut coded);
        assert_eq!(golay::decode_block(&coded), Some((data, 0)));
        // One bit wrong in each codeword: still read, and counted.
        let mut hurt = coded;
        for w in 0..4 {
            hurt[w * 3] ^= 0x80;
        }
        assert_eq!(golay::decode_block(&hurt), Some((data, 4)));
    }
}

#[test]
fn the_code_word_is_twelve_data_bits_and_twelve_others() {
    assert_eq!(DATA_BITS, 12);
    assert_eq!(BITS, 24);
    let cw = golay::encode(0xABC);
    assert_eq!(cw >> 12, 0xABC);
}
