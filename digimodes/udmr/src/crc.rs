//! The two checksums layer 2 uses: CRC-CCITT over the data and control PDUs, CRC-8 over the Short LC.
//!
//! Both are plain polynomial remainders over GF(2), most significant bit first, as ETSI TS 102 361-1 annex B.3
//! defines them — not the reflected forms a serial line would use, so [`udsp::crc`](../../udsp/crc/index.html)'s
//! CRC-16/X.25 does not apply here.
//!
//! `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`

use crate::bits::Bits;

/// CRC-CCITT's generator, x^16 + x^12 + x^5 + 1, without its top bit.
/// ETSI TS 102 361-1 §B.3.8 (B.15), `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.
pub const CRC16_POLY: u16 = 0x1021;

/// The inversion polynomial of the CRC-CCITT field, x^15 + … + x + 1: the calculated CRC is complemented.
/// ETSI TS 102 361-1 §B.3.8 (B.16, B.17), `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.
pub const CRC16_XOROUT: u16 = 0xFFFF;

/// The 8-bit CRC's generator, x^8 + x^2 + x + 1, without its top bit (the Short LC and the Hash ID).
/// ETSI TS 102 361-1 §B.3.7 (B.13), `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.
pub const CRC8_POLY: u8 = 0x07;

/// The remainder only: x^16·M(x) mod G(x), initial remainder 0, no inversion.
/// ETSI TS 102 361-1 §B.3.8, `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.
pub fn crc16_raw(bits: Bits<'_>) -> u16 {
    let mut crc = 0u16;
    for i in 0..bits.len() {
        let top = crc & 0x8000 != 0;
        crc <<= 1;
        if bits.get(i) ^ top {
            crc ^= CRC16_POLY;
        }
    }
    crc
}

/// CRC-CCITT as a DMR PDU carries it: the remainder complemented, MSB first in the 16-bit CRC field.
/// ETSI TS 102 361-1 §B.3.8, `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.
pub fn crc16_ccitt(bits: Bits<'_>) -> u16 {
    crc16_raw(bits) ^ CRC16_XOROUT
}

/// Whether `bits` ends with the CRC-CCITT of everything before it (the CRC field read as it arrives, MSB first).
pub fn crc16_ccitt_ok(bits: Bits<'_>) -> bool {
    bits.len() >= 16
        && crc16_ccitt(bits.slice(0, bits.len() - 16).unwrap_or(Bits::empty())) == last16(bits)
}

/// The 8-bit CRC of the Short LC: x^8·M(x) mod G8(x), initial remainder 0, no inversion.
/// ETSI TS 102 361-1 §B.3.7, `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.
pub fn crc8(bits: Bits<'_>) -> u8 {
    let mut crc = 0u8;
    for i in 0..bits.len() {
        let top = crc & 0x80 != 0;
        crc <<= 1;
        if bits.get(i) ^ top {
            crc ^= CRC8_POLY;
        }
    }
    crc
}

/// Whether `bits` ends with the CRC-8 of everything before it.
pub fn crc8_ok(bits: Bits<'_>) -> bool {
    bits.len() >= 8 && crc8(bits.slice(0, bits.len() - 8).unwrap_or(Bits::empty())) == last8(bits)
}

fn last16(bits: Bits<'_>) -> u16 {
    bits.get_bits(bits.len() - 16, 16).unwrap_or(0) as u16
}

fn last8(bits: Bits<'_>) -> u8 {
    bits.get_bits(bits.len() - 8, 8).unwrap_or(0) as u8
}

/// The CRC masks of table B.21: a data type's mask is exclusive-ored with the calculated CRC before transmission
/// and with the received CRC before the check, so a PDU read with the wrong data type fails its CRC.
/// ETSI TS 102 361-1 §B.3.12 (table B.21), `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.
pub mod mask {
    /// PI header.
    pub const PI_HEADER: u16 = 0x6969;
    /// Voice LC header.
    pub const VOICE_LC_HEADER: u16 = 0x9696;
    /// Terminator with LC.
    pub const TERMINATOR: u16 = 0x9999;
    /// CSBK.
    pub const CSBK: u16 = 0xA5A5;
    /// MBC header.
    pub const MBC_HEADER: u16 = 0xAAAA;
    /// Data header.
    pub const DATA_HEADER: u16 = 0xCCCC;
    /// UDT header (the data header's mask; the UDT header is a data header with its own format field).
    pub const UDT_HEADER: u16 = 0xCCCC;
}
