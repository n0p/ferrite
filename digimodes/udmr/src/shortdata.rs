//! Short data: the UDT (Unified Data Transport) packet a text message travels in, and a small text codec.
//!
//! A UDT message is a header PDU and up to three data blocks, each a 96-bit PDU that a data burst carries through
//! BPTC(196,96):
//!
//! ```text
//! header   G/I A 00 format SAP udt-format  dest LLID  source LLID  pad-nibbles 0 UAB SF PF UDTO  CRC-CCITT
//! block n  user data (96 bits)                                  (a block that is not the last)
//! block N  user data (80 bits) …                                              CRC-CCITT (the last block)
//! ```
//!
//! Twelve octets of user data per block, and the last block spends two of its twelve on the message CRC, so a message
//! carries at most 34 octets. The header's format field says "UDT" (0) and its SAP says what should process the data
//! (0 is UDT itself, 0xA is short data); `UDT Format` says how the octets are coded — ISO 7-bit characters (0b0011)
//! or ISO 8859-1 (0b0100) for text.
//!
//! Header and block layouts: ETSI TS 102 361-1 §9.2.13 (table 9.17D) and §9.2.14 (table 9.17E),
//! `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`;
//! UDT formats: §9.3.39 (table 9.51); SAPs: §9.3.18 (table 9.31).

use crate::bits::{BitBuf, BitReader, Bits};
use crate::crc::{self, mask};
use crate::Error;

/// Bits in a header or data PDU.
pub const PDU_BITS: usize = 96;

/// Bytes a PDU fills.
pub const PDU_BYTES: usize = PDU_BITS / 8;

/// The most appended data blocks: the header's UAB field is two bits.
/// ETSI TS 102 361-1 §9.3.40 (table 9.52), `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.
pub const MAX_BLOCKS: usize = 3;

/// User data octets in a block that is not the last: a whole 96-bit PDU, no CRC of its own.
/// ETSI TS 102 361-1 §B.0 (table B.1: "UDT continuation: none"), `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.
pub const BLOCK_OCTETS: usize = PDU_BITS / 8;

/// User data octets in the last block, which spends its other two on the message CRC.
/// ETSI TS 102 361-1 §9.2.14 (table 9.17E), `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.
pub const LAST_OCTETS: usize = PDU_BITS / 8 - 2;

/// The most user data a message can carry: one block's last field and whole blocks before it.
pub const MAX_DATA: usize = LAST_OCTETS + (MAX_BLOCKS - 1) * BLOCK_OCTETS;

/// The header's format field for UDT.
/// ETSI TS 102 361-1 §9.3.17 (table 9.30), `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.
pub const FORMAT_UDT: u8 = 0b0000;

/// SAP "Unified Data Transport".
/// ETSI TS 102 361-1 §9.3.18 (table 9.31), `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.
pub const SAP_UDT: u8 = 0b0000;

/// SAP "Short Data".
/// ETSI TS 102 361-1 §9.3.18 (table 9.31), `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.
pub const SAP_SHORT_DATA: u8 = 0b1010;

/// How the octets of a UDT payload are coded.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum UdtFormat {
    /// Binary.
    Binary,
    /// An MS address.
    MsAddress,
    /// Four-bit BCD digits.
    Bcd4,
    /// ISO 7-bit coded characters: one ASCII octet per character.
    Iso7,
    /// ISO 8-bit coded characters: one ISO 8859-1 octet per character.
    Iso8,
    /// An NMEA location.
    Nmea,
    /// An IP address.
    IpAddress,
    /// 16-bit Unicode characters.
    Utf16,
    /// A manufacturer-specific coding.
    Custom(u8),
}

impl UdtFormat {
    /// The four bits.
    /// ETSI TS 102 361-1 §9.3.39 (table 9.51), `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.
    pub const fn bits(self) -> u8 {
        match self {
            UdtFormat::Binary => 0b0000,
            UdtFormat::MsAddress => 0b0001,
            UdtFormat::Bcd4 => 0b0010,
            UdtFormat::Iso7 => 0b0011,
            UdtFormat::Iso8 => 0b0100,
            UdtFormat::Nmea => 0b0101,
            UdtFormat::IpAddress => 0b0110,
            UdtFormat::Utf16 => 0b0111,
            UdtFormat::Custom(v) => 0b1000 | (v & 0b0111),
        }
    }

    /// From the four bits.
    pub const fn from_bits(b: u8) -> UdtFormat {
        match b & 0b1111 {
            0b0000 => UdtFormat::Binary,
            0b0001 => UdtFormat::MsAddress,
            0b0010 => UdtFormat::Bcd4,
            0b0011 => UdtFormat::Iso7,
            0b0100 => UdtFormat::Iso8,
            0b0101 => UdtFormat::Nmea,
            0b0110 => UdtFormat::IpAddress,
            0b0111 => UdtFormat::Utf16,
            v => UdtFormat::Custom(v & 0b0111),
        }
    }
}

/// The UDT header of a short data message.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct UdtHeader {
    /// The destination is a group (true) or an individual (false).
    pub group: bool,
    /// A response is requested.
    pub response: bool,
    /// The format field: [`FORMAT_UDT`] for short data.
    pub format: u8,
    /// The service access point: what should process the payload.
    pub sap: u8,
    /// How the payload octets are coded.
    pub udt_format: UdtFormat,
    /// Destination address.
    pub dest: u32,
    /// Source address.
    pub source: u32,
    /// Pad nibbles appended to the user data.
    ///
    /// TODO(source): TS 102 361-3 fixes the padding rules and was not reachable from here; this crate writes whole
    /// pad octets counted as two nibbles each, and a reader takes `pad_nibbles / 2` octets off when that is even.
    pub pad_nibbles: u8,
    /// Appended blocks, header block excluded (0 to 3).
    pub appended: u8,
    /// The appended blocks carry supplementary data rather than short data.
    pub supplementary: bool,
    /// The UDT opcode (defined by TS 102 361-4 for trunking; 0 here).
    pub opcode: u8,
}

impl UdtHeader {
    /// A header for a short data message from `source` to `dest`, ISO 7-bit text.
    pub const fn text(dest: u32, source: u32) -> Self {
        UdtHeader {
            group: false,
            response: false,
            format: FORMAT_UDT,
            sap: SAP_UDT,
            udt_format: UdtFormat::Iso7,
            dest,
            source,
            pad_nibbles: 0,
            appended: 0,
            supplementary: false,
            opcode: 0,
        }
    }

    /// The 80 bits before the CRC, then the CRC-CCITT with the data header's mask: the 96-bit header PDU.
    pub fn to_bits(&self) -> BitBuf<PDU_BYTES> {
        let mut b = BitBuf::new();
        b.push(self.group);
        b.push(self.response);
        b.push_bits(0, 2); // reserved
        b.push_bits(self.format as u64, 4);
        b.push_bits(self.sap as u64, 4);
        b.push_bits(self.udt_format.bits() as u64, 4);
        b.push_bits(self.dest as u64, 24);
        b.push_bits(self.source as u64, 24);
        b.push_bits(self.pad_nibbles as u64, 5);
        b.push(false); // reserved
        b.push_bits(self.appended as u64, 2);
        b.push(self.supplementary);
        b.push(false); // protect flag, reserved
        b.push_bits(self.opcode as u64, 6);
        let crc = crc::crc16_ccitt(b.bits()) ^ mask::DATA_HEADER;
        b.push_bits(crc as u64, 16);
        b
    }

    /// Read a UDT header, checking its CRC. Anything that is not a UDT header PDU is [`Error::Mismatch`].
    pub fn parse(bits: Bits<'_>) -> Result<Self, Error> {
        if bits.len() != PDU_BITS {
            return Err(Error::Length);
        }
        let want = crc::crc16_ccitt(bits.slice(0, PDU_BITS - 16).ok_or(Error::Length)?)
            ^ mask::DATA_HEADER;
        if want != bits.get_bits(PDU_BITS - 16, 16).ok_or(Error::Length)? as u16 {
            return Err(Error::Crc);
        }
        let mut r = BitReader::new(bits);
        let group = r.read_bool().ok_or(Error::Length)?;
        let response = r.read_bool().ok_or(Error::Length)?;
        r.skip(2);
        let format = r.read(4).ok_or(Error::Length)? as u8;
        let sap = r.read(4).ok_or(Error::Length)? as u8;
        let udt_format = UdtFormat::from_bits(r.read(4).ok_or(Error::Length)? as u8);
        let dest = r.read(24).ok_or(Error::Length)? as u32;
        let source = r.read(24).ok_or(Error::Length)? as u32;
        let pad_nibbles = r.read(5).ok_or(Error::Length)? as u8;
        r.skip(1);
        let appended = r.read(2).ok_or(Error::Length)? as u8;
        let supplementary = r.read_bool().ok_or(Error::Length)?;
        r.skip(1);
        let opcode = r.read(6).ok_or(Error::Length)? as u8;
        if format != FORMAT_UDT {
            return Err(Error::Mismatch);
        }
        Ok(UdtHeader {
            group,
            response,
            format,
            sap,
            udt_format,
            dest,
            source,
            pad_nibbles,
            appended,
            supplementary,
            opcode,
        })
    }
}

/// A short data message: its header and its user data.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ShortData {
    /// The UDT header.
    pub header: UdtHeader,
    /// The user data, `len` octets of it.
    pub data: [u8; MAX_DATA],
    /// How many octets of [`ShortData::data`] are used.
    pub len: usize,
}

impl ShortData {
    /// An empty message from `source` to `dest`.
    pub const fn new(dest: u32, source: u32) -> Self {
        ShortData {
            header: UdtHeader::text(dest, source),
            data: [0; MAX_DATA],
            len: 0,
        }
    }

    /// A message carrying `text` as ISO 7-bit characters.
    pub fn with_text(dest: u32, source: u32, text: &str) -> Result<Self, Error> {
        let mut m = ShortData::new(dest, source);
        m.set_text(text)?;
        Ok(m)
    }

    /// Replace the user data with `text`, coded as the header's UDT format says.
    pub fn set_text(&mut self, text: &str) -> Result<(), Error> {
        let n = match self.header.udt_format {
            UdtFormat::Iso7 => text_encode_iso7(text, &mut self.data)?,
            UdtFormat::Iso8 => text_encode_iso8(text, &mut self.data)?,
            // TODO(source): the 16-bit Unicode format's octet order is not printed in part 1 (§9.3.39 only names it);
            // TS 102 361-3 would settle it and was not reachable. Refuse rather than guess.
            _ => return Err(Error::Reserved),
        };
        self.len = n;
        self.settle()?;
        Ok(())
    }

    /// The user data as UTF-8 in `out`; returns the octets written.
    pub fn text(&self, out: &mut [u8]) -> Result<usize, Error> {
        let data = self.user_data()?;
        match self.header.udt_format {
            UdtFormat::Iso7 => text_decode_iso7(data, out),
            UdtFormat::Iso8 => text_decode_iso8(data, out),
            _ => Err(Error::Reserved),
        }
    }

    /// The user data, pads off: `len` octets.
    pub fn user_data(&self) -> Result<&[u8], Error> {
        if self.len > MAX_DATA {
            return Err(Error::Length);
        }
        Ok(&self.data[..self.len])
    }

    /// The pad octets the header announces.
    ///
    /// TODO(source): the pad nibble's exact meaning (see [`UdtHeader::pad_nibbles`]); a whole number of pad octets is
    /// taken as two nibbles each, and an odd count is treated as none.
    pub fn pad_octets(&self) -> usize {
        if self.header.pad_nibbles % 2 == 0 {
            (self.header.pad_nibbles / 2) as usize
        } else {
            0
        }
    }

    /// The user data a message of `blocks` blocks holds.
    fn capacity(blocks: usize) -> usize {
        LAST_OCTETS + blocks.saturating_sub(1) * BLOCK_OCTETS
    }

    /// Set the block count and pad nibbles from the data length.
    fn settle(&mut self) -> Result<(), Error> {
        let mut blocks = 1;
        while blocks <= MAX_BLOCKS && Self::capacity(blocks) < self.len {
            blocks += 1;
        }
        if blocks > MAX_BLOCKS {
            return Err(Error::Length);
        }
        self.header.appended = blocks as u8;
        self.header.pad_nibbles = ((Self::capacity(blocks) - self.len) * 2) as u8;
        Ok(())
    }

    /// The PDUs of the message: the header first, then the data blocks, the last of them carrying the CRC.
    pub fn blocks(&self) -> Result<[BitBuf<PDU_BYTES>; MAX_BLOCKS + 1], Error> {
        let mut out: [BitBuf<PDU_BYTES>; MAX_BLOCKS + 1] = core::array::from_fn(|_| BitBuf::new());
        out[0] = self.header.to_bits();
        if self.header.appended == 0 {
            return Ok(out);
        }
        let blocks = self.header.appended as usize;
        let capacity = Self::capacity(blocks);
        let mut padded = [0u8; MAX_DATA];
        padded[..self.len].copy_from_slice(&self.data[..self.len]);
        let crc = crc::crc16_ccitt(Bits::new(&padded[..capacity], capacity * 8));
        for (n, slot) in out.iter_mut().take(blocks + 1).skip(1).enumerate() {
            let last = n + 1 == blocks;
            let octets = if last { LAST_OCTETS } else { BLOCK_OCTETS };
            let at = n * BLOCK_OCTETS;
            let mut b = BitBuf::new();
            for &byte in &padded[at..at + octets] {
                b.push_bits(byte as u64, 8);
            }
            if last {
                b.push_bits(crc as u64, 16);
            }
            *slot = b;
        }
        Ok(out)
    }

    /// Read a message from its PDUs (header first, then the data blocks).
    pub fn parse(pdus: &[Bits<'_>]) -> Result<Self, Error> {
        let header = UdtHeader::parse(*pdus.first().ok_or(Error::Length)?)?;
        let blocks = header.appended as usize;
        if blocks != pdus.len().saturating_sub(1) || blocks > MAX_BLOCKS {
            return Err(Error::Length);
        }
        if blocks == 0 {
            return Ok(ShortData {
                header,
                data: [0; MAX_DATA],
                len: 0,
            });
        }
        let capacity = ShortData::capacity(blocks);
        let mut data = [0u8; MAX_DATA];
        let mut crc = 0u16;
        for (i, &pdu) in pdus[1..].iter().enumerate() {
            if pdu.len() != PDU_BITS {
                return Err(Error::Length);
            }
            let octets = if i + 1 == blocks {
                LAST_OCTETS
            } else {
                BLOCK_OCTETS
            };
            let at = i * BLOCK_OCTETS;
            for k in 0..octets {
                data[at + k] = pdu.get_bits(k * 8, 8).ok_or(Error::Length)? as u8;
            }
            if i + 1 == blocks {
                crc = pdu.get_bits(octets * 8, 16).ok_or(Error::Length)? as u16;
            }
        }
        if crc::crc16_ccitt(Bits::new(&data[..capacity], capacity * 8)) != crc {
            return Err(Error::Crc);
        }
        let mut m = ShortData {
            header,
            data,
            len: capacity,
        };
        m.len = m.len.checked_sub(m.pad_octets()).ok_or(Error::Length)?;
        Ok(m)
    }
}

/// Encode ASCII text as ISO 7-bit characters: one octet per character, 0x00 to 0x7F.
pub fn text_encode_iso7(text: &str, out: &mut [u8]) -> Result<usize, Error> {
    let mut n = 0;
    for c in text.chars() {
        let v = c as u32;
        if v > 0x7F {
            return Err(Error::Reserved);
        }
        *out.get_mut(n).ok_or(Error::Length)? = v as u8;
        n += 1;
    }
    Ok(n)
}

/// Decode ISO 7-bit characters into UTF-8 in `out`; returns the octets written.
pub fn text_decode_iso7(data: &[u8], out: &mut [u8]) -> Result<usize, Error> {
    let mut n = 0;
    for &b in data {
        if b > 0x7F {
            return Err(Error::Reserved);
        }
        *out.get_mut(n).ok_or(Error::Length)? = b;
        n += 1;
    }
    Ok(n)
}

/// Encode text as ISO 8859-1: one octet per character, 0x00 to 0xFF.
pub fn text_encode_iso8(text: &str, out: &mut [u8]) -> Result<usize, Error> {
    let mut n = 0;
    for c in text.chars() {
        let v = c as u32;
        if v > 0xFF {
            return Err(Error::Reserved);
        }
        *out.get_mut(n).ok_or(Error::Length)? = v as u8;
        n += 1;
    }
    Ok(n)
}

/// Decode ISO 8859-1 into UTF-8 in `out`; returns the octets written.
pub fn text_decode_iso8(data: &[u8], out: &mut [u8]) -> Result<usize, Error> {
    let mut n = 0;
    for &b in data {
        let c = b as char;
        let mut buf = [0u8; 4];
        let s = c.encode_utf8(&mut buf).as_bytes();
        for &byte in s {
            *out.get_mut(n).ok_or(Error::Length)? = byte;
            n += 1;
        }
    }
    Ok(n)
}
