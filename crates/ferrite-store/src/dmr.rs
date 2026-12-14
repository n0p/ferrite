//! The DMR per-channel table in [`FREE`] (layout 3 keeps FREE: no `REGIONS` change, no migration): its own
//! self-contained header and one 16-byte record per channel number (0-4031).
//!
//! `FREE` starts at 0x0C8000 and is 96 KB. Its first 4 KB sector holds the header: magic "FDMR", version 1, the
//! number of channel places (4,032), the entry and record lengths, and a CRC-32 of the 12 bytes before. The entries
//! follow from the next sector: 16 bytes each (the 10-byte [`DmrChannel`] record, a CRC-16 over it, and four
//! reserved bytes), 254 to a sector so none crosses a sector boundary and every sector keeps its last 32 bytes
//! free for the scratch ring's footer. A sector is only rewritten (through the scratch ring) when one of its
//! entries changes; a first write programs the erased bytes in place.

use crate::io::Flash;
use crate::{crc16, u16_at, u32_at, Crc32, Nor, Result, SECTOR};
use ferrite_app::dmr::{dmr_ch_decode, dmr_ch_encode, dmr_contact_decode, dmr_contact_encode, DmrChannel, DmrContact, DMR_CHANNELS, DMR_CH_LEN, DMR_CONTACTS, DMR_CONTACT_LEN};
use ferrite_core::layout::FREE;

/// The table header's magic: "FDMR".
pub const DMR_MAGIC: u32 = 0x524D_4446;
/// The table format's version.
pub const DMR_VERSION: u16 = 1;
/// The header's length, at the start of FREE's first sector.
pub const DMR_HEADER_LEN: usize = 16;
/// One table entry: the DMR channel record (10), its CRC-16 (2), four reserved bytes.
pub const DMR_ENTRY_LEN: usize = 16;
/// The bytes of an entry that carry the record and its CRC.
pub const DMR_ENTRY_USED: usize = DMR_CH_LEN + 2;
/// Entries in one 4 KB sector, leaving its last 32 bytes for the scratch footer.
pub const DMR_PER_SECTOR: u16 = 254;
/// Sectors the 4,032 entries take (16: 4,064 places).
pub const DMR_SECTORS: u32 = 16;

/// The contact table's header magic: "FDMC".
pub const DMR_CONTACT_MAGIC: u32 = 0x434D_4446;
/// The contact table format's version.
pub const DMR_CONTACT_VERSION: u16 = 1;
/// The contact table header's length, at the start of its sector.
pub const DMR_CONTACT_HEADER_LEN: usize = 16;
/// One contact table entry: the DMR contact record (20), its CRC-16 (2), two reserved bytes.
pub const DMR_CONTACT_ENTRY_LEN: usize = 24;
/// The bytes of a contact entry that carry the record and its CRC.
pub const DMR_CONTACT_ENTRY_USED: usize = DMR_CONTACT_LEN + 2;
/// Contact entries in one 4 KB sector, leaving its last 32 bytes for the scratch footer.
pub const DMR_CONTACT_PER_SECTOR: u16 = 169;
/// Sectors the 256 contact entries take (2: 338 places).
pub const DMR_CONTACT_SECTORS: u32 = 2;
/// Where the contact table starts, right after the channel table's header and entry sectors.
const DMR_CONTACT_BASE: u32 = FREE.start + SECTOR + DMR_SECTORS * SECTOR;

const _: () = assert!(DMR_ENTRY_USED < DMR_ENTRY_LEN);
const _: () = assert!((DMR_PER_SECTOR as usize + 1) * DMR_ENTRY_LEN > SECTOR as usize - 32);
const _: () = assert!(DMR_PER_SECTOR as usize * DMR_ENTRY_LEN <= SECTOR as usize - 32);
const _: () = assert!(DMR_CHANNELS as u32 <= DMR_PER_SECTOR as u32 * DMR_SECTORS);
const _: () = assert!(FREE.start + SECTOR + DMR_SECTORS * SECTOR <= FREE.end);
const _: () = assert!(DMR_CONTACT_ENTRY_USED < DMR_CONTACT_ENTRY_LEN);
const _: () = assert!((DMR_CONTACT_PER_SECTOR as usize + 1) * DMR_CONTACT_ENTRY_LEN > SECTOR as usize - 32);
const _: () = assert!(DMR_CONTACT_PER_SECTOR as usize * DMR_CONTACT_ENTRY_LEN <= SECTOR as usize - 32);
const _: () = assert!(DMR_CONTACTS as u32 <= DMR_CONTACT_PER_SECTOR as u32 * DMR_CONTACT_SECTORS);
const _: () = assert!(DMR_CONTACT_BASE + SECTOR + DMR_CONTACT_SECTORS * SECTOR <= FREE.end);

/// Where the header lives.
pub fn dmr_header_addr() -> u32 {
    FREE.start
}

/// Where channel `num`'s entry lives (its sector and slot).
pub fn dmr_entry_addr(num: u16) -> u32 {
    let n = num as u32;
    FREE.start + SECTOR + n / DMR_PER_SECTOR as u32 * SECTOR + n % DMR_PER_SECTOR as u32 * DMR_ENTRY_LEN as u32
}

fn crc32(data: &[u8]) -> u32 {
    let mut c = Crc32::new();
    c.update(data);
    c.get()
}

/// The header as written: magic, version, the channel places, the entry and record lengths, CRC-32.
pub fn dmr_header_bytes() -> [u8; DMR_HEADER_LEN] {
    let mut h = [0xFFu8; DMR_HEADER_LEN];
    h[0..4].copy_from_slice(&DMR_MAGIC.to_le_bytes());
    h[4..6].copy_from_slice(&DMR_VERSION.to_le_bytes());
    h[6..8].copy_from_slice(&DMR_CHANNELS.to_le_bytes());
    h[8..10].copy_from_slice(&(DMR_ENTRY_LEN as u16).to_le_bytes());
    h[10..12].copy_from_slice(&(DMR_ENTRY_USED as u16).to_le_bytes());
    let c = crc32(&h[..12]);
    h[12..16].copy_from_slice(&c.to_le_bytes());
    h
}

/// Whether `h` is a valid header: the magic, this format's version, the expected counts and lengths, and its CRC.
pub fn dmr_header_ok(h: &[u8; DMR_HEADER_LEN]) -> bool {
    u32_at(h, 0) == DMR_MAGIC
        && u16_at(h, 4) == DMR_VERSION
        && u16_at(h, 6) == DMR_CHANNELS
        && u16_at(h, 8) == DMR_ENTRY_LEN as u16
        && u16_at(h, 10) == DMR_ENTRY_USED as u16
        && u32_at(h, 12) == crc32(&h[..12])
}

/// The entry for `c`: the ten-byte record, its CRC-16, four reserved bytes (0xFF).
pub fn dmr_entry_encode(c: &DmrChannel) -> [u8; DMR_ENTRY_LEN] {
    let mut e = [0xFFu8; DMR_ENTRY_LEN];
    let rec = dmr_ch_encode(c);
    e[..DMR_CH_LEN].copy_from_slice(&rec);
    let c = crc16(&rec);
    e[DMR_CH_LEN..DMR_CH_LEN + 2].copy_from_slice(&c.to_le_bytes());
    e
}

/// The channel an entry holds, or None when it is erased or its CRC doesn't hold.
pub fn dmr_entry_decode(e: &[u8; DMR_ENTRY_LEN]) -> Option<DmrChannel> {
    if e[..DMR_CH_LEN] == [0xFFu8; DMR_CH_LEN] || crc16(&e[..DMR_CH_LEN]) != u16_at(e, DMR_CH_LEN) {
        return None;
    }
    let mut rec = [0u8; DMR_CH_LEN];
    rec.copy_from_slice(&e[..DMR_CH_LEN]);
    Some(dmr_ch_decode(&rec))
}

/// The header in the flash is valid.
pub fn header_valid<N: Nor>(f: &Flash<N>) -> Result<bool> {
    let mut h = [0xFFu8; DMR_HEADER_LEN];
    f.read(dmr_header_addr(), &mut h)?;
    Ok(dmr_header_ok(&h))
}

/// Writes the header when it isn't valid (a blank table's first write, or a damaged header): the header sector is
/// erased first if it holds anything.
pub fn ensure_header<N: Nor>(f: &Flash<N>) -> Result<()> {
    if header_valid(f)? {
        return Ok(());
    }
    if !f.blank(dmr_header_addr(), SECTOR)? {
        f.erase(dmr_header_addr())?;
    }
    f.program(dmr_header_addr(), &dmr_header_bytes())
}

/// Where the contacts' header lives, after the channel table's header and entries.
pub fn dmr_contact_header_addr() -> u32 {
    DMR_CONTACT_BASE
}

/// Where contact `num`'s entry lives (its sector and slot).
pub fn dmr_contact_entry_addr(num: u8) -> u32 {
    let n = num as u32;
    DMR_CONTACT_BASE + SECTOR + n / DMR_CONTACT_PER_SECTOR as u32 * SECTOR + n % DMR_CONTACT_PER_SECTOR as u32 * DMR_CONTACT_ENTRY_LEN as u32
}

/// The contact table's header as written: magic, version, the 256 places, the entry and record lengths, CRC-32.
pub fn dmr_contact_header_bytes() -> [u8; DMR_CONTACT_HEADER_LEN] {
    let mut h = [0xFFu8; DMR_CONTACT_HEADER_LEN];
    h[0..4].copy_from_slice(&DMR_CONTACT_MAGIC.to_le_bytes());
    h[4..6].copy_from_slice(&DMR_CONTACT_VERSION.to_le_bytes());
    h[6..8].copy_from_slice(&DMR_CONTACTS.to_le_bytes());
    h[8..10].copy_from_slice(&(DMR_CONTACT_ENTRY_LEN as u16).to_le_bytes());
    h[10..12].copy_from_slice(&(DMR_CONTACT_LEN as u16).to_le_bytes());
    let c = crc32(&h[..12]);
    h[12..16].copy_from_slice(&c.to_le_bytes());
    h
}

/// Whether `h` is a valid contact table header: magic, version, counts, lengths and the CRC.
pub fn dmr_contact_header_ok(h: &[u8; DMR_CONTACT_HEADER_LEN]) -> bool {
    u32_at(h, 0) == DMR_CONTACT_MAGIC
        && u16_at(h, 4) == DMR_CONTACT_VERSION
        && u16_at(h, 6) == DMR_CONTACTS
        && u16_at(h, 8) == DMR_CONTACT_ENTRY_LEN as u16
        && u16_at(h, 10) == DMR_CONTACT_LEN as u16
        && u32_at(h, 12) == crc32(&h[..12])
}

/// The entry for `c`: the twenty-byte record, its CRC-16, two reserved bytes (0xFF).
pub fn dmr_contact_entry_encode(c: &DmrContact) -> [u8; DMR_CONTACT_ENTRY_LEN] {
    let mut e = [0xFFu8; DMR_CONTACT_ENTRY_LEN];
    let rec = dmr_contact_encode(c);
    e[..DMR_CONTACT_LEN].copy_from_slice(&rec);
    let k = crc16(&rec);
    e[DMR_CONTACT_LEN..DMR_CONTACT_LEN + 2].copy_from_slice(&k.to_le_bytes());
    e
}

/// The contact an entry holds, or None when it is erased or its CRC doesn't hold.
pub fn dmr_contact_entry_decode(e: &[u8; DMR_CONTACT_ENTRY_LEN]) -> Option<DmrContact> {
    if e[..DMR_CONTACT_LEN] == [0xFFu8; DMR_CONTACT_LEN] || crc16(&e[..DMR_CONTACT_LEN]) != u16_at(e, DMR_CONTACT_LEN) {
        return None;
    }
    let mut rec = [0u8; DMR_CONTACT_LEN];
    rec.copy_from_slice(&e[..DMR_CONTACT_LEN]);
    Some(dmr_contact_decode(&rec))
}

/// The contact table's header in the flash is valid.
pub fn dmr_contact_header_valid<N: Nor>(f: &Flash<N>) -> Result<bool> {
    let mut h = [0xFFu8; DMR_CONTACT_HEADER_LEN];
    f.read(dmr_contact_header_addr(), &mut h)?;
    Ok(dmr_contact_header_ok(&h))
}

/// Writes the contact table's header when it isn't valid; the header sector is erased first if it holds anything.
pub fn dmr_contact_ensure_header<N: Nor>(f: &Flash<N>) -> Result<()> {
    if dmr_contact_header_valid(f)? {
        return Ok(());
    }
    if !f.blank(dmr_contact_header_addr(), SECTOR)? {
        f.erase(dmr_contact_header_addr())?;
    }
    f.program(dmr_contact_header_addr(), &dmr_contact_header_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The table sits inside FREE, every entry inside its sector's free content area (the scratch footer's last
    /// 32 bytes left clear), the last place inside FREE.
    #[test]
    fn the_table_fits_free() {
        assert_eq!(dmr_header_addr(), FREE.start);
        assert_eq!(dmr_entry_addr(0), FREE.start + SECTOR);
        assert_eq!(dmr_entry_addr(253), FREE.start + SECTOR + 253 * DMR_ENTRY_LEN as u32);
        assert_eq!(dmr_entry_addr(254), FREE.start + 2 * SECTOR);
        assert!(dmr_entry_addr(4031) + DMR_ENTRY_LEN as u32 <= FREE.end);
        assert!(dmr_entry_addr(4031) + DMR_ENTRY_LEN as u32 <= FREE.start + SECTOR + DMR_SECTORS * SECTOR);
        for n in [0u16, 1, 253, 254, 3999, 4031] {
            let a = dmr_entry_addr(n);
            assert!(FREE.contains(&a));
            assert!(a % SECTOR + DMR_ENTRY_LEN as u32 <= SECTOR - 32, "{n}: clear of the scratch footer");
        }
    }

    /// The header's CRC and fields: a changed byte or field is refused; the entry's CRC likewise.
    #[test]
    fn header_and_entry_crcs() {
        let h = dmr_header_bytes();
        assert!(dmr_header_ok(&h));
        let mut bad = h;
        bad[13] ^= 1;
        assert!(!dmr_header_ok(&bad), "header CRC");
        let mut v = h;
        v[4] = 2;
        assert!(!dmr_header_ok(&v), "version");
        assert!(!dmr_header_ok(&[0xFF; DMR_HEADER_LEN]));
        let c = DmrChannel { num: 12, cc: 7, ts: 2, tg: 0x00AB_CDEF };
        let e = dmr_entry_encode(&c);
        assert_eq!(dmr_entry_decode(&e), Some(c));
        assert_eq!(dmr_entry_decode(&[0xFF; DMR_ENTRY_LEN]), None, "erased");
        let mut torn = e;
        torn[0] ^= 1;
        assert_eq!(dmr_entry_decode(&torn), None, "record CRC");
        let mut rcrc = e;
        rcrc[DMR_CH_LEN] ^= 1;
        assert_eq!(dmr_entry_decode(&rcrc), None, "CRC byte");
        let mut rsv = e;
        rsv[DMR_ENTRY_LEN - 1] = 0;
        assert_eq!(dmr_entry_decode(&rsv), Some(c), "reserved byte not read");
    }

    /// The contact table sits after the channel table inside FREE; every entry stays clear of its sector's
    /// scratch footer and the last place inside FREE.
    #[test]
    fn the_contact_table_fits_free_after_channels() {
        assert_eq!(dmr_contact_header_addr(), FREE.start + SECTOR + DMR_SECTORS * SECTOR);
        assert!(dmr_contact_header_addr() >= dmr_entry_addr(4031) + DMR_ENTRY_LEN as u32);
        assert_eq!(dmr_contact_entry_addr(0), dmr_contact_header_addr() + SECTOR);
        assert_eq!(dmr_contact_entry_addr(DMR_CONTACT_PER_SECTOR as u8 - 1), dmr_contact_entry_addr(0) + (DMR_CONTACT_PER_SECTOR as u32 - 1) * DMR_CONTACT_ENTRY_LEN as u32);
        assert_eq!(dmr_contact_entry_addr(DMR_CONTACT_PER_SECTOR as u8), dmr_contact_entry_addr(0) + SECTOR);
        for n in [0u8, 1, 168, 169, 254, 255] {
            let a = dmr_contact_entry_addr(n);
            assert!(FREE.contains(&a), "{n}");
            assert!(a % SECTOR + DMR_CONTACT_ENTRY_LEN as u32 <= SECTOR - 32, "{n}: clear of the scratch footer");
        }
        assert!(dmr_contact_entry_addr(255) + DMR_CONTACT_ENTRY_LEN as u32 <= FREE.end);
        assert!(dmr_contact_header_addr() + SECTOR + DMR_CONTACT_SECTORS * SECTOR <= FREE.end);
    }

    /// The contact table's header and entry CRCs: a changed byte, field or version is refused; an erased entry is
    /// none; reserved bytes aren't read.
    #[test]
    fn contact_header_and_entry_crcs() {
        let h = dmr_contact_header_bytes();
        assert!(dmr_contact_header_ok(&h));
        assert_eq!(&h[..4], b"FDMC");
        let mut bad = h;
        bad[13] ^= 1;
        assert!(!dmr_contact_header_ok(&bad), "header CRC");
        let mut v = h;
        v[4] = 2;
        assert!(!dmr_contact_header_ok(&v), "version");
        assert!(!dmr_contact_header_ok(&[0xFF; DMR_CONTACT_HEADER_LEN]));
        let c = DmrContact { kind: 1, id: 0x00AB_CDEF, name: ferrite_ui::text::Buf::from(b"TG 9") };
        let e = dmr_contact_entry_encode(&c);
        assert_eq!(dmr_contact_entry_decode(&e), Some(c));
        assert_eq!(dmr_contact_entry_decode(&[0xFF; DMR_CONTACT_ENTRY_LEN]), None, "erased");
        let mut torn = e;
        torn[0] ^= 1;
        assert_eq!(dmr_contact_entry_decode(&torn), None, "record CRC");
        let mut rcrc = e;
        rcrc[DMR_CONTACT_LEN] ^= 1;
        assert_eq!(dmr_contact_entry_decode(&rcrc), None, "CRC byte");
        let mut rsv = e;
        rsv[DMR_CONTACT_ENTRY_LEN - 1] = 0;
        assert_eq!(dmr_contact_entry_decode(&rsv), Some(c), "reserved byte not read");
    }
}
