#![allow(clippy::needless_range_loop)] // bit positions are indexes, not elements
//! The M17 CRC: the test vectors of the specification, and what it catches.

use um17::crc;

#[test]
fn spec_vectors() {
    // M17 spec, CRC: the vectors of its table.
    assert_eq!(crc::crc(b""), 0xFFFF);
    assert_eq!(crc::crc(b"A"), 0x206E);
    assert_eq!(crc::crc(b"123456789"), 0x772B);
    let all: Vec<u8> = (0..=255).collect();
    assert_eq!(crc::crc(&all), 0x1C31);
}

#[test]
fn data_with_its_crc_is_zero() {
    // A receiver checks a frame by feeding it whole: data and the CRC as it arrived, big endian.
    let data = b"the quick brown fox jumps over the lazy dog";
    let c = crc::crc(data);
    let mut frame = data.to_vec();
    frame.extend_from_slice(&c.to_be_bytes());
    assert_eq!(crc::update(crc::INIT, &frame), crc::GOOD);
    // The running form gives the same answer as the one-shot one.
    assert_eq!(crc::update(crc::INIT, data), c);
    assert_eq!(crc::update(c, b""), c);
}

#[test]
fn every_single_bit_flip_is_caught() {
    let data = b"M17 LSF, 28 bytes of link set-up data";
    let c = crc::crc(data);
    for i in 0..data.len() * 8 {
        let mut d = data.to_vec();
        d[i / 8] ^= 1 << (7 - i % 8);
        assert_ne!(crc::crc(&d), c, "bit {i}");
    }
}

#[test]
fn burst_errors_are_caught() {
    // Errors in two bytes, which is what a frame's data can suffer without the CRC noticing only in rare cases.
    let mut rng = common::Rng::new(7);
    let data = b"packet payload, type specifier and all";
    let c = crc::crc(data);
    let mut caught = 0;
    for _ in 0..1000 {
        let mut d = data.to_vec();
        let a = rng.below(d.len());
        let b = rng.below(d.len());
        d[a] ^= 1 << rng.below(8);
        d[b] ^= 1 << rng.below(8);
        if crc::crc(&d) != c {
            caught += 1;
        }
    }
    // A CRC-16 misses about one in 65536 of these, so of a thousand, essentially all.
    assert!(caught >= 995, "{caught} of 1000 caught");
}

mod common;
