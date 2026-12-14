//! The DMR per-channel table in FREE: round trips across the sector boundaries, persistence across a remount,
//! missing channels, torn entries and headers, CRCs, and the wear of a change (an erased slot programs in place;
//! a change rewrites its own sector once).

use ferrite_app::data::{Data, NoData, Op};
use ferrite_app::dmr::{DmrChannel, DmrContact};
use ferrite_core::layout::FREE;
use ferrite_store::dmr::{dmr_contact_entry_addr, dmr_contact_header_addr, dmr_entry_addr, dmr_header_addr, DMR_CONTACT_ENTRY_LEN, DMR_CONTACT_PER_SECTOR, DMR_CONTACT_SECTORS, DMR_ENTRY_LEN, DMR_PER_SECTOR, DMR_SECTORS};
use ferrite_store::sim::SimFlash;
use ferrite_store::FlashStore;
use ferrite_ui::text::Buf;

type Store = FlashStore<SimFlash, NoData>;

fn mount(f: SimFlash) -> Store {
    FlashStore::mount(f, NoData)
}

fn ch(num: u16, cc: u8, ts: u8, tg: u32) -> DmrChannel {
    DmrChannel { num, cc, ts, tg }
}

/// DMR-1: get/set by channel number 0-4031 through the table's own header and entry codec; entries in different
/// sectors (0, 253/254 across a sector boundary, 4031 the last place) and their updates survive a remount.
#[test]
fn dmr_table_round_trips_and_persists() {
    let s = mount(SimFlash::new());
    assert_eq!(s.dmr_get(0), None, "an empty table has no entry");
    for c in [ch(0, 0, 1, 1), ch(253, 15, 2, 0x00FF_FFFF), ch(254, 7, 2, 42), ch(4031, 5, 1, 123_456)] {
        assert!(s.dmr_set(&c), "{c:?}");
        assert_eq!(s.dmr_get(c.num), Some(c), "{c:?}");
        assert_eq!(Data::dmr_channel(&s, c.num), Some(c), "the Data trait reads the same table");
    }
    // The unused places in between stay empty.
    assert_eq!(s.dmr_get(1), None);
    assert_eq!(s.dmr_get(255), None);
    assert_eq!(s.dmr_get(4030), None);
    // A change at one place leaves the others as they were.
    let c = ch(254, 9, 1, 777);
    assert!(s.dmr_set(&c));
    assert_eq!(s.dmr_get(254), Some(c));
    assert_eq!(s.dmr_get(253), Some(ch(253, 15, 2, 0x00FF_FFFF)));
    // Clear puts a channel back to defaults and leaves its neighbours.
    assert!(s.dmr_clear(254));
    assert_eq!(s.dmr_get(254), None);
    assert_eq!(s.dmr_get(253), Some(ch(253, 15, 2, 0x00FF_FFFF)));
    // Remount (power cycle): the table persists and its header stays in FREE.
    let f = s.into_parts().0;
    let mut h = [0u8; 16];
    assert!(SimFlash::place(dmr_header_addr()).is_some(), "FREE is held by the simulator");
    let s = mount(f);
    assert_eq!(s.dmr_get(0), Some(ch(0, 0, 1, 1)));
    assert_eq!(s.dmr_get(4031), Some(ch(4031, 5, 1, 123_456)));
    assert_eq!(s.dmr_get(254), None);
    let nor = s.nor();
    let at = SimFlash::at(dmr_header_addr());
    h.copy_from_slice(&nor.mem[at..at + 16]);
    assert_eq!(&h[..4], b"FDMR");
    assert_eq!((h[4], h[5]), (1, 0));
    assert_eq!(u16::from_le_bytes([h[6], h[7]]), 4032);
    assert!(ferrite_store::dmr::dmr_header_ok(&h));
}

/// DMR-1: channel indexes past 4,031 don't exist for get, set or clear; a valid place without an entry is None.
#[test]
fn dmr_missing_and_out_of_range_channels() {
    let s = mount(SimFlash::new());
    for n in [4032u16, 4033, 5000, 60_000, u16::MAX] {
        assert_eq!(s.dmr_get(n), None, "{n}");
        assert!(!s.dmr_set(&ch(n, 1, 1, 1)), "{n}");
        assert!(!s.dmr_clear(n), "{n}");
    }
    assert_eq!(s.dmr_get(0), None);
    assert_eq!(s.dmr_get(4031), None);
    assert!(s.dmr_clear(4031), "clearing an absent entry is fine");
    // The request path refuses out of range places too.
    assert!(!Data::request(&s, Op::DmrChannel(ch(4032, 1, 1, 1))));
    assert!(!Data::request(&s, Op::ClearDmrChannel(4032)));
    assert!(Data::request(&s, Op::DmrChannel(ch(10, 4, 2, 99))));
    assert_eq!(s.dmr_get(10), Some(ch(10, 4, 2, 99)));
    assert!(Data::request(&s, Op::ClearDmrChannel(10)));
    assert_eq!(s.dmr_get(10), None);
}

/// DMR-1: a torn entry (record or CRC) reads as none without disturbing its neighbours; a damaged header (magic,
/// version, counts or CRC) hides the whole table; writing again recreates the header.
#[test]
fn dmr_corruption_and_crcs() {
    let s = mount(SimFlash::new());
    assert!(s.dmr_set(&ch(5, 3, 2, 55)));
    assert!(s.dmr_set(&ch(6, 4, 1, 66)));

    // Corrupt one byte of channel 5's record: its CRC no longer holds, channel 6 is untouched.
    {
        let mut nor = s.nor();
        let at = SimFlash::at(dmr_entry_addr(5));
        nor.mem[at] ^= 1;
    }
    assert_eq!(s.dmr_get(5), None, "torn record: CRC refuses it");
    assert_eq!(s.dmr_get(6), Some(ch(6, 4, 1, 66)), "neighbour intact");

    // Corrupt the entry's CRC byte: also refused.
    {
        let mut nor = s.nor();
        let at = SimFlash::at(dmr_entry_addr(6));
        nor.mem[at + 10] ^= 1;
    }
    assert_eq!(s.dmr_get(6), None, "torn entry CRC");

    // Rewrite channel 6 cleanly, then damage the header's CRC: every read is None.
    assert!(s.dmr_set(&ch(6, 4, 1, 66)));
    {
        let mut nor = s.nor();
        let at = SimFlash::at(dmr_header_addr());
        nor.mem[at + 13] ^= 1;
    }
    assert_eq!(s.dmr_get(6), None, "header CRC");
    assert_eq!(s.dmr_get(5), None);

    // A write creates a fresh header again (erasing the damaged header sector) and stores its entry.
    assert!(s.dmr_set(&ch(7, 8, 1, 77)));
    assert_eq!(s.dmr_get(7), Some(ch(7, 8, 1, 77)));
    assert_eq!(s.dmr_get(6), Some(ch(6, 4, 1, 66)), "clean entries remain readable");
    assert_eq!(s.dmr_get(5), None, "the torn entry stays rejected");

    // Header magic, version and counts are checked as well as its CRC.
    let good = ferrite_store::dmr::dmr_header_bytes();
    for pos in [0usize, 4, 6, 8, 10, 12] {
        let mut h = good;
        h[pos] ^= 1;
        assert!(!ferrite_store::dmr::dmr_header_ok(&h), "header byte {pos}");
    }
}

/// DMR-1: writing to erased entries programs in place (no erase); changing an entry rewrites only its own sector,
/// once per change; writing the same entry again does nothing.
#[test]
fn dmr_writes_use_one_sector() {
    let s = mount(SimFlash::new());
    let sector = (dmr_entry_addr(70) / 4096) as usize;
    let free_sectors = (FREE.start..FREE.end).step_by(4096).map(|a| (a / 4096) as usize).collect::<Vec<_>>();
    // First writes: the table header and entry bytes were erased, so only programs run.
    for n in 60..64u16 {
        assert!(s.dmr_set(&ch(n, 1, 1, n as u32)));
    }
    assert_eq!(s.nor().erases[sector], 0, "first writes into erased bytes erase nothing");
    assert!(free_sectors.iter().all(|&i| s.nor().erases[i] == 0), "no FREE sector erased yet");

    // Changing the same place rewrites its sector through the scratch ring, once per change.
    assert!(s.dmr_set(&ch(70, 7, 2, 99)));
    for tg in [100u32, 101, 102] {
        assert!(s.dmr_set(&ch(70, 7, 2, tg)));
        assert_eq!(s.dmr_get(70), Some(ch(70, 7, 2, tg)));
    }
    assert_eq!(s.nor().erases[sector], 3, "one erase of its own sector per change");
    for &i in &free_sectors {
        if i != sector {
            assert_eq!(s.nor().erases[i], 0, "other FREE sectors untouched");
        }
    }
    // Same entry again: no write, no erase.
    let before = s.nor().erases.clone();
    assert!(s.dmr_set(&ch(70, 7, 2, 102)));
    assert_eq!(s.nor().erases, before);
    // The sector holds its 254 entries and the next one starts in the following sector.
    assert_eq!(DMR_PER_SECTOR, 254);
    assert_eq!(DMR_SECTORS, 16);
    assert!(dmr_entry_addr(DMR_PER_SECTOR) == dmr_entry_addr(0) + 4096);
    assert_eq!(DMR_ENTRY_LEN, 16);
}

fn contact(kind: u8, id: u32, name: &[u8]) -> DmrContact {
    DmrContact { kind, id, name: Buf::from(name) }
}

/// DMR-1: contacts and talkgroups get/set by index 0-255 through their own table in FREE, behind the channel
/// table; entries across the sector boundary (168/169) and the last place survive a remount, and the Data trait
/// and Op path read and write the same table.
#[test]
fn dmr_contact_table_round_trips_and_persists() {
    let s = mount(SimFlash::new());
    assert_eq!(s.dmr_contact_get(0), None, "an empty table has no entry");
    for (i, c) in [
        (0u8, contact(0, 1, b"A")),
        (168, contact(1, 0x00FF_FFFF, b"ABCDEFGHIJKLMNOP")),
        (169, contact(0, 123_456, b"Alice")),
        (255, contact(1, 42, b"TG 42")),
    ] {
        assert!(s.dmr_contact_set(i, &c), "{i}");
        assert_eq!(s.dmr_contact_get(i), Some(c), "{i}");
        assert_eq!(Data::dmr_contact(&s, i), Some(c), "the Data trait reads the same table, {i}");
    }
    assert_eq!(s.dmr_contact_get(1), None);
    assert_eq!(s.dmr_contact_get(170), None);
    assert_eq!(s.dmr_contact_get(254), None);
    // Setting again the same contacts leaves the rest and changes one place only.
    let c = contact(0, 999, b"Bob");
    assert!(s.dmr_contact_set(169, &c));
    assert_eq!(s.dmr_contact_get(169), Some(c));
    assert_eq!(s.dmr_contact_get(168), Some(contact(1, 0x00FF_FFFF, b"ABCDEFGHIJKLMNOP")));
    // The channel table in the same region is untouched by the contacts.
    assert!(s.dmr_set(&ch(5, 3, 2, 55)));
    assert_eq!(s.dmr_get(5), Some(ch(5, 3, 2, 55)));
    assert!(s.dmr_contact_set(255, &contact(0, 7, b"Carol")));
    assert_eq!(s.dmr_get(5), Some(ch(5, 3, 2, 55)), "channel entry intact");
    // Clear one, then remount: both tables persist and their headers are in FREE.
    assert!(s.dmr_contact_clear(169));
    assert_eq!(s.dmr_contact_get(169), None);
    assert_eq!(s.dmr_contact_get(168), Some(contact(1, 0x00FF_FFFF, b"ABCDEFGHIJKLMNOP")));
    let f = s.into_parts().0;
    assert!(SimFlash::place(dmr_contact_header_addr()).is_some(), "FREE is held by the simulator");
    let s = mount(f);
    assert_eq!(s.dmr_contact_get(0), Some(contact(0, 1, b"A")));
    assert_eq!(s.dmr_contact_get(255), Some(contact(0, 7, b"Carol")));
    assert_eq!(s.dmr_contact_get(169), None);
    assert_eq!(s.dmr_get(5), Some(ch(5, 3, 2, 55)));
    let nor = s.nor();
    let at = SimFlash::at(dmr_contact_header_addr());
    let mut h = [0u8; 16];
    h.copy_from_slice(&nor.mem[at..at + 16]);
    assert_eq!(&h[..4], b"FDMC");
    assert_eq!((h[4], h[5]), (1, 0));
    assert_eq!(u16::from_le_bytes([h[6], h[7]]), 256);
    assert!(ferrite_store::dmr::dmr_contact_header_ok(&h));
}

/// DMR-1: the Op path sets and clears contacts, and the contact table lives behind the channel table in FREE,
/// clear of every sector's scratch footer.
#[test]
fn dmr_contact_ops_and_geometry() {
    let s = mount(SimFlash::new());
    let c = contact(1, 0x0012_3456, b"Repeater 2");
    assert!(Data::request(&s, Op::DmrContact(3, c)));
    assert_eq!(s.dmr_contact_get(3), Some(c));
    assert_eq!(dmr_contact_entry_addr(0), dmr_contact_header_addr() + 4096);
    assert_eq!(dmr_contact_header_addr(), dmr_header_addr() + (1 + DMR_SECTORS) * 4096);
    assert_eq!(dmr_contact_entry_addr(DMR_CONTACT_PER_SECTOR as u8), dmr_contact_entry_addr(0) + 4096);
    assert_eq!(DMR_CONTACT_PER_SECTOR, 169);
    assert_eq!(DMR_CONTACT_SECTORS, 2);
    assert_eq!(DMR_CONTACT_ENTRY_LEN, 24);
    for i in [0u8, 168, 169, 255] {
        let a = dmr_contact_entry_addr(i);
        assert!(FREE.contains(&a), "{i}");
        assert!(a % 4096 + DMR_CONTACT_ENTRY_LEN as u32 <= 4096 - 32, "{i}: clear of the scratch footer");
    }
    assert!(Data::request(&s, Op::ClearDmrContact(3)));
    assert_eq!(s.dmr_contact_get(3), None);
    assert!(s.dmr_contact_clear(255), "clearing an absent entry is fine");
}

/// DMR-1: a torn contact entry (record or CRC) reads as none without disturbing its neighbours; a damaged
/// header (magic, version, counts, lengths or CRC) hides the whole contact table; writing again recreates it.
#[test]
fn dmr_contact_corruption_and_crcs() {
    let s = mount(SimFlash::new());
    assert!(s.dmr_contact_set(5, &contact(0, 55, b"Five")));
    assert!(s.dmr_contact_set(6, &contact(1, 66, b"Six")));

    {
        let mut nor = s.nor();
        let at = SimFlash::at(dmr_contact_entry_addr(5));
        nor.mem[at] ^= 1;
    }
    assert_eq!(s.dmr_contact_get(5), None, "torn record: CRC refuses it");
    assert_eq!(s.dmr_contact_get(6), Some(contact(1, 66, b"Six")), "neighbour intact");

    {
        let mut nor = s.nor();
        let at = SimFlash::at(dmr_contact_entry_addr(6));
        nor.mem[at + 20] ^= 1;
    }
    assert_eq!(s.dmr_contact_get(6), None, "torn entry CRC");

    assert!(s.dmr_contact_set(6, &contact(1, 66, b"Six")));
    {
        let mut nor = s.nor();
        let at = SimFlash::at(dmr_contact_header_addr());
        nor.mem[at + 13] ^= 1;
    }
    assert_eq!(s.dmr_contact_get(6), None, "header CRC");
    assert_eq!(s.dmr_contact_get(5), None);

    assert!(s.dmr_contact_set(7, &contact(0, 77, b"Seven")));
    assert_eq!(s.dmr_contact_get(7), Some(contact(0, 77, b"Seven")));
    assert_eq!(s.dmr_contact_get(6), Some(contact(1, 66, b"Six")), "clean entries remain readable");
    assert_eq!(s.dmr_contact_get(5), None, "the torn entry stays rejected");

    let good = ferrite_store::dmr::dmr_contact_header_bytes();
    for pos in [0usize, 4, 6, 8, 10, 12] {
        let mut h = good;
        h[pos] ^= 1;
        assert!(!ferrite_store::dmr::dmr_contact_header_ok(&h), "header byte {pos}");
    }
}

/// DMR-1: contact writes to erased entries program in place (the header and entry bytes were erased, so only
/// programs run); changing a contact rewrites its own sector once per change; the same entry writes nothing.
#[test]
fn dmr_contact_writes_use_one_sector() {
    let s = mount(SimFlash::new());
    let sector = (dmr_contact_entry_addr(70) / 4096) as usize;
    let free_sectors = (FREE.start..FREE.end).step_by(4096).map(|a| (a / 4096) as usize).collect::<Vec<_>>();
    for i in 60..64u8 {
        assert!(s.dmr_contact_set(i, &contact(0, i as u32, b"Early")));
    }
    assert_eq!(s.nor().erases[sector], 0, "first writes into erased bytes erase nothing");
    assert!(free_sectors.iter().all(|&i| s.nor().erases[i] == 0), "no FREE sector erased yet");

    assert!(s.dmr_contact_set(70, &contact(1, 99, b"Seventy")));
    for id in [100u32, 101, 102] {
        assert!(s.dmr_contact_set(70, &contact(1, id, b"Seventy")));
        assert_eq!(s.dmr_contact_get(70), Some(contact(1, id, b"Seventy")));
    }
    assert_eq!(s.nor().erases[sector], 3, "one erase of its own sector per change");
    for &i in &free_sectors {
        if i != sector {
            assert_eq!(s.nor().erases[i], 0, "other FREE sectors untouched");
        }
    }
    let before = s.nor().erases.clone();
    assert!(s.dmr_contact_set(70, &contact(1, 102, b"Seventy")));
    assert_eq!(s.nor().erases, before, "same entry again: no write, no erase");
}
