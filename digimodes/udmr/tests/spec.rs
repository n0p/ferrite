//! The standard's own numbers: constants, generator matrices and a worked example, so a transcription slip shows up.
//!
//! Every expectation here comes from ETSI TS 102 361-1 (tables 9.2, B.3, B.11 to B.18 and D.2/D.3) or TS 102 361-2
//! (table B.2); no other implementation was consulted.

use udmr::blocks::{GOLAY_20_8, QR_16_7};
use udmr::cach::{AccessType, Cach, Lcss, TdmaChannel};
use udmr::hamming::{H139, H1511, H1611, H74};
use udmr::{bptc, rs, sync};

/// Bits from a string of '0' and '1', the first character the first bit sent.
fn bits(s: &str) -> Vec<u8> {
    let mut out = vec![0u8; s.len().div_ceil(8)];
    for (i, c) in s.chars().enumerate() {
        assert!(c == '0' || c == '1', "bad bit string");
        if c == '1' {
            out[i / 8] |= 0x80 >> (i % 8);
        }
    }
    out
}

#[test]
fn sync_patterns_are_the_standards() {
    // Table 9.2, hex as printed, most significant bit sent first.
    let table = [
        (sync::Kind::BsVoice, 0x755F_D7DF_75F7),
        (sync::Kind::BsData, 0xDFF5_7D75_DF5D),
        (sync::Kind::MsVoice, 0x7F7D_5DD5_7DFD),
        (sync::Kind::MsData, 0xD5D7_F77F_D757),
        (sync::Kind::MsReverseChannel, 0x77D5_5F7D_FD77),
        (sync::Kind::Reserved, 0xDD7F_F5D7_57DD),
    ];
    for (kind, value) in table {
        assert_eq!(kind.pattern(), value, "{}", kind.name());
    }
    // The note under the table: voice and data are symbol-wise complements of each other, which is every dibit
    // plus 2 — a whole-word exclusive-or with 0xAAAA_AAAA_AAAA.
    for (voice, data) in [
        (sync::Kind::BsVoice, sync::Kind::BsData),
        (sync::Kind::MsVoice, sync::Kind::MsData),
        (sync::Kind::MsReverseChannel, sync::Kind::Reserved),
    ] {
        assert_eq!(
            voice.pattern() ^ sync::DIBIT_COMPLEMENT,
            data.pattern(),
            "{}",
            voice.name()
        );
        assert_eq!(data.pattern() ^ sync::DIBIT_COMPLEMENT, voice.pattern());
    }
    // "the symbol-wise complement of each other … the correlator will find a positive result for voice mode and an
    // equal but negative result for data": any two patterns are far apart, so a sync cannot be mistaken.
    for (i, a) in sync::Kind::ALL.iter().enumerate() {
        for b in &sync::Kind::ALL[i + 1..] {
            assert!(
                (a.pattern() ^ b.pattern()).count_ones() >= 12,
                "{} and {}",
                a.name(),
                b.name()
            );
        }
    }
}

#[test]
fn hamming_matrices_are_the_standards() {
    // Tables B.14 to B.17: codes that correct one bit have minimum distance 3, the (16,11,4) has 4.
    assert_eq!(H74.min_distance(), 3);
    assert_eq!(H1511.min_distance(), 3);
    assert_eq!(H139.min_distance(), 3);
    assert_eq!(H1611.min_distance(), 4);
    // The TACT code word, worked by hand from table B.17 (data bits then parity, first bit most significant):
    // 0000 → 0000000, 1000 → 1000101, 1111 → 1111111.
    for (data, code) in [
        (0b0000, 0b000_0000),
        (0b1000, 0b100_0101),
        (0b1111, 0b111_1111),
        (0b0100, 0b010_0111),
    ] {
        assert_eq!(H74.encode(data), code, "{data:04b}");
        assert_eq!(H74.data(code), data);
    }
}

#[test]
fn block_codes_are_the_standards() {
    // Table B.11: the eight rows are the parity of a single data bit, so the first and last row are the sharpest
    // check of the transcription.
    assert_eq!(GOLAY_20_8.encode(0x80), 0x80 << 12 | 0x3DA);
    assert_eq!(GOLAY_20_8.encode(0x01), 0x01 << 12 | 0x8EB);
    // The standard labels the code (20,8,7); the matrix it prints is the shortened extended Golay code, at 8.
    assert_eq!(GOLAY_20_8.min_distance(), 8);
    // Table B.12, same check; (16,7,6) as named.
    assert_eq!(QR_16_7.encode(0x40), 0x40 << 9 | 0x04F);
    assert_eq!(QR_16_7.encode(0x01), 0x01 << 9 | 0x073);
    assert_eq!(QR_16_7.min_distance(), 6);
}

#[test]
fn rs_generator_is_the_standards() {
    // §B.3.6 (B.7): g(x) = x^3 + 0x0E·x^2 + 0x38·x + 0x40 is (x + α)(x + α^2)(x + α^3) in GF(2^8) with 0x11D.
    // Multiplying the three binomials by hand over that field gives exactly these coefficients.
    let mut g: Vec<u8> = vec![1]; // polynomial coefficients, highest power first
    for power in 1..=3 {
        let root = rs::alpha(power);
        let mut next = vec![0u8; g.len() + 1];
        for (i, &c) in g.iter().enumerate() {
            next[i] ^= c;
            next[i + 1] ^= rs::mul(c, root);
        }
        g = next;
    }
    assert_eq!(&g[1..], &rs::GENERATOR, "g(x) = {g:02X?}");
    // Table B.18: the parity of each single-symbol message, which is the generator matrix row by row.
    let rows: [[u8; 3]; 9] = [
        [0x1C, 0xBC, 0xFD],
        [0x89, 0x31, 0x08],
        [0xAD, 0x41, 0x36],
        [0x7D, 0x71, 0x16],
        [0xF3, 0xA6, 0x3A],
        [0x08, 0x83, 0x7B],
        [0x3F, 0x6F, 0x02],
        [0x6C, 0x0D, 0xA7],
        [0x0E, 0x38, 0x40],
    ];
    for (i, row) in rows.iter().enumerate() {
        let mut m = [0u8; 9];
        m[i] = 1;
        assert_eq!(&rs::encode(&m), row, "row {}", i + 1);
    }
}

#[test]
fn bptc_idle_message_matches_the_worked_example() {
    // §D.2 table D.2: the pseudo-random information bits of an idle message, I(95) first.
    let info: [u8; 12] = bits("111111111000001111011111000101110011001000001001010011101101000111100111110011011000101010010001")
        .try_into()
        .unwrap();
    // §D.2 table D.3: every information and parity bit after BPTC(196,96), in transmit order TX(195) down to TX(0).
    // Figure D.1 is the same matrix.
    let expect = "\
        01010011110000100101111010101011101010000110011100011101110001110011100000111011110110010011011000111111\
        01101110010001100101000101110001101101001000110010100110110101001111110001100001000010110100";
    let code = bptc::encode(&info);
    assert_eq!(code.len(), 196);
    for (i, want) in expect.chars().enumerate() {
        assert_eq!(code.get(i), want == '1', "TX({})", 195 - i);
    }
    // And back: the decode returns the information bits untouched.
    let (back, fixed) = bptc::decode(code.bits()).unwrap();
    assert_eq!(&back[..], &info[..], "decoded information");
    assert_eq!(fixed, 0);
}

#[test]
fn cach_bit_order_is_the_standard() {
    // Figure B.9: AT P16 P15 P14 TC P13 P12 P11 LS1 P10 P9 P8 LS0 P7 H2 P6 P5 P4 H1 P3 P2 P1 H0 P0.
    // Busy, channel 1, single LCSS (TACT data 1000 → parity 101), payload = 1 (only P0 set).
    let c = Cach {
        access: AccessType::Busy,
        channel: TdmaChannel::One,
        lcss: Lcss::Single,
        payload: 1,
    };
    assert_eq!(c.to_bytes(), [0x80, 0x02, 0x03]);
    // The same CACH read back.
    let (back, fixed) = Cach::parse(udmr::Bits::full(&[0x80, 0x02, 0x03])).unwrap();
    assert_eq!(back, c);
    assert_eq!(fixed, 0);
}

#[test]
fn csbk_opcodes_are_the_standards() {
    // TS 102 361-2 annex B.2 table B.2.
    for (op, value) in [
        (udmr::Opcode::UuVoiceRequest, 0b000100),
        (udmr::Opcode::UuVoiceAnswer, 0b000101),
        (udmr::Opcode::ChannelTiming, 0b000111),
        (udmr::Opcode::Nack, 0b100110),
        (udmr::Opcode::BsOutboundActivation, 0b111000),
        (udmr::Opcode::Preamble, 0b111101),
    ] {
        assert_eq!(op.bits(), value);
        assert_eq!(udmr::Opcode::from_bits(value), op);
    }
}
