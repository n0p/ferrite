//! M17's CRC: 16 bits, polynomial `x^16 + x^14 + x^12 + x^11 + x^8 + x^5 + x^4 + x^2 + 1` (0x5935), initial value
//! 0xFFFF, no reflection in or out, most significant bit first (M17 spec, Data Link Layer > CRC).
//!
//! It checks the 28 bytes of an LSF's link set-up data, and the packet data of a packet transmission (type
//! specifier and payload together, CRC big endian after them). A CRC computed over data *and its own CRC* comes out
//! as zero, which is the cheapest way for a receiver to check a frame.

/// The value a CRC starts from.
pub const INIT: u16 = 0xFFFF;

/// What [`update`] leaves after data followed by its own correct CRC.
pub const GOOD: u16 = 0;

/// The CRC of `data`.
pub fn crc(data: &[u8]) -> u16 {
    update(INIT, data)
}

/// The running form: start from [`INIT`], feed the bytes, compare the result to the CRC in the frame.
pub fn update(mut crc: u16, data: &[u8]) -> u16 {
    for &b in data {
        crc ^= (b as u16) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x5935
            } else {
                crc << 1
            };
        }
    }
    crc
}
