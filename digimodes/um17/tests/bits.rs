#![allow(clippy::needless_range_loop)] // bit positions are indexes, not elements
//! Bits in a buffer: most significant first, eight to a byte, and the reader and writer the frames are built with.

use um17::bits;

#[test]
fn single_bits() {
    let mut b = [0u8; 2];
    bits::set(&mut b, 0, 1);
    assert_eq!(b, [0x80, 0]);
    bits::set(&mut b, 7, 1);
    assert_eq!(b, [0x81, 0]);
    bits::set(&mut b, 8, 1);
    assert_eq!(b, [0x81, 0x80]);
    assert_eq!(bits::get(&b, 0), 1);
    assert_eq!(bits::get(&b, 1), 0);
    assert_eq!(bits::get(&b, 15), 0);
    // Setting a bit to what it already is changes nothing.
    bits::set(&mut b, 0, 1);
    assert_eq!(b, [0x81, 0x80]);
    bits::set(&mut b, 0, 0);
    assert_eq!(b, [0x01, 0x80]);
}

#[test]
fn fields() {
    let mut b = [0u8; 4];
    bits::set_u32(&mut b, 0, 16, 0xABCD);
    assert_eq!(b, [0xAB, 0xCD, 0, 0]);
    assert_eq!(bits::get_u32(&b, 0, 16), 0xABCD);
    // Unaligned fields keep their order.
    bits::set_u32(&mut b, 3, 10, 0b11_0101_0011);
    assert_eq!(bits::get_u32(&b, 3, 10), 0b11_0101_0011);
    assert_eq!(bits::get_u32(&b, 0, 3), 0b101, "the top three bits of 0xAB");
    // A whole byte at a time.
    bits::set_u32(&mut b, 8, 8, 0x5A);
    assert_eq!(b[1], 0x5A);
}

#[test]
fn copying() {
    let mut src = [0u8; 2];
    bits::set_u32(&mut src, 4, 8, 0xA5);
    let mut dst = [0u8; 4];
    bits::copy(&mut dst, 12, &src, 4, 8);
    assert_eq!(dst, [0, 0x0A, 0x50, 0]);
    // A field narrower than a byte moves the same way.
    let mut narrow = [0u8; 1];
    bits::copy(&mut narrow, 5, &src, 4, 3);
    assert_eq!(narrow, [0b0000_0101]);
}

#[test]
fn writer_and_reader_walk_together() {
    let mut b = [0u8; 16];
    let d = um17::address::encode("AB1CD").unwrap();
    {
        let mut w = bits::Writer::new(&mut b, 2);
        w.put(0b101, 3);
        w.put_bytes(&d);
        w.put(0x1234, 16);
        assert_eq!(w.at(), 2 + 3 + 48 + 16);
    }
    let mut r = bits::Reader::new(&b, 2);
    assert_eq!(r.get(3), 0b101);
    let mut got = [0u8; 6];
    r.get_bytes(&mut got);
    assert_eq!(got, d);
    assert_eq!(r.get(16), 0x1234);
    assert_eq!(r.at(), 69);
}
