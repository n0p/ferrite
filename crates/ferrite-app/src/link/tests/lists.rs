//! LINK-54 – LINK-56 (decision 327): the quick messages, waypoints and DTMF memories by `READ_MANY` and `WRITE_MANY`.

use super::*;
use crate::data::{Data, Dtmf, Pos, RangePreset, Waypoint, WpSrc};
use crate::dmr::{DmrChannel, DmrContact};
use ferrite_core::link::{ADD, DMR_CHANNELS_MAX, DMR_CHAN_LEN, DMR_CONTACTS_MAX, DMR_CONTACT_LEN, QUICK_OWN};

/// Every record of `w` by `READ_MANY` from 0: (index, record).
fn all(pc: &mut Pc, w: u8) -> Vec<(u16, Vec<u8>)> {
    let mut got = Vec::new();
    let mut first = 0u16;
    loop {
        let mut p = std::vec![w];
        p.extend_from_slice(&first.to_le_bytes());
        p.extend_from_slice(&1000u16.to_le_bytes());
        let (s, a) = pc.ask(msg::READ_MANY, &p);
        assert_eq!(s, 0);
        let next = u16::from_le_bytes([a[0], a[1]]);
        let mut r = &a[2..];
        if r.is_empty() {
            return got; // the range is done
        }
        while r.len() >= 3 {
            let (i, l) = (u16::from_le_bytes([r[0], r[1]]), r[2] as usize);
            got.push((i, r[3..3 + l].to_vec()));
            r = &r[3 + l..];
        }
        first = next;
    }
}

fn quick_rec(own: bool, t: &[u8]) -> Vec<u8> {
    let mut r = std::vec![if own { QUICK_OWN } else { 0 }];
    r.extend_from_slice(t);
    r
}

/// LINK-54, TEXT-7: all nine quick messages, the factory text flagged as such; one set (empty stays empty), one put
/// back to the factory text; a text APRS can't carry is refused with the reason, as is one over 67; an unchanged
/// one writes nothing; `USED` of them is refused.
#[test]
fn quick_messages_over_the_link() {
    let mut pc = Pc::new(true);
    let q = all(&mut pc, what::QUICK);
    assert_eq!(q.len(), crate::words::QUICK);
    for (i, r) in &q {
        assert_eq!(r, &quick_rec(false, crate::words::quick(*i as usize)), "quick {i}: the factory text");
    }
    assert_eq!(pc.write_many(what::QUICK, &[(2, quick_rec(true, b"At the club")), (4, quick_rec(true, b""))]), (0, std::vec![2]));
    assert_eq!(pc.st.quick(2), Some(Buf::from(b"At the club")));
    assert_eq!(pc.st.quick(4), Some(Buf::new()), "left empty, it stays empty");
    let q = all(&mut pc, what::QUICK);
    assert_eq!((&q[2].1, &q[4].1), (&quick_rec(true, b"At the club"), &quick_rec(true, b"")));
    // the factory text back (the text sent with it is ignored)
    assert_eq!(pc.write_many(what::QUICK, &[(2, quick_rec(false, b"whatever"))]).0, 0);
    assert_eq!(pc.st.quick(2), None);
    // refused: | ~ {, 68 characters, a tenth one; nothing changed
    let ver = pc.st.version();
    for t in [&b"a|b"[..], b"a~b", b"a{b", &[b'x'; 68]] {
        let (s, a) = pc.write_many(what::QUICK, &[(0, quick_rec(true, t))]);
        assert_eq!(s, Status::Invalid as u8, "{t:?}");
        assert!(std::str::from_utf8(&a[1..]).unwrap().contains("67 printable"));
    }
    assert_eq!(pc.write_many(what::QUICK, &[(9, quick_rec(true, b"x"))]).0, Status::NotFound as u8);
    assert_eq!(pc.write_many(what::QUICK, &[(0, Vec::new())]).0, Status::BadArg as u8);
    // unchanged: nothing written
    assert_eq!(pc.write_many(what::QUICK, &[(4, quick_rec(true, b""))]).0, 0);
    assert_eq!(pc.st.version(), ver, "nothing written");
    assert_eq!(pc.ask(msg::USED, &[what::QUICK]).0, Status::BadArg as u8);
}

fn wp_rec(name: &[u8], lat: i32, lon: i32, src: u8) -> Vec<u8> {
    let mut r = std::vec![0u8; 16];
    r[..name.len()].copy_from_slice(name);
    r.extend_from_slice(&lat.to_le_bytes());
    r.extend_from_slice(&lon.to_le_bytes());
    r.push(src);
    r
}

/// LINK-55, GPS-10, GPS-13: the waypoints newest first as the list shows them; one replaced in its place, one added as the
/// newest (index 0xFFFF), one deleted by its index; names, positions and sources checked with the reasons; a
/// record of another length malformed; an index past the list `not found`.
#[test]
fn waypoints_over_the_link() {
    let mut pc = Pc::new(true);
    let w = all(&mut pc, what::WAYPOINT);
    let n = pc.st.waypoints();
    assert!(n > 1);
    assert_eq!(w.len(), n as usize);
    for (i, r) in &w {
        let p = pc.st.waypoint(*i).unwrap();
        assert_eq!(r, &wp_rec(p.name.as_bytes(), p.pos.lat, p.pos.lon, p.src as u8), "waypoint {i}");
    }
    // replaced in its place
    assert_eq!(pc.write_many(what::WAYPOINT, &[(1, wp_rec(b"Summit", 455_000_000, -760_000_000, 2))]), (0, std::vec![1]));
    assert_eq!(pc.st.waypoint(1), Some(Waypoint { name: Buf::from(b"Summit"), pos: Pos { lat: 455_000_000, lon: -760_000_000 }, src: WpSrc::Link }));
    assert_eq!(pc.st.waypoints(), n);
    // added as the newest
    assert_eq!(pc.write_many(what::WAYPOINT, &[(ADD, wp_rec(b"Camp 2", 456_000_000, -761_000_000, 2))]).0, 0);
    assert_eq!((pc.st.waypoints(), pc.st.waypoint(0).map(|w| w.name)), (n + 1, Some(Buf::from(b"Camp 2"))));
    assert_eq!(pc.st.waypoint(2).map(|w| w.name), Some(Buf::from(b"Summit")), "the others one further on");
    // deleted
    let gone = pc.st.waypoint(3).unwrap();
    assert_eq!(pc.write_many(what::WAYPOINT, &[(3, Vec::new())]).0, 0);
    assert_eq!(pc.st.waypoints(), n);
    assert!((0..n).all(|i| pc.st.waypoint(i) != Some(gone)));
    // refused, with the reasons
    let bad = [
        (wp_rec(b"", 0, 0, 2), "name"),
        (wp_rec(b"Caf\xe9", 0, 0, 2), "name"),
        (wp_rec(b"North", 900_000_001, 0, 2), "latitude"),
        (wp_rec(b"East", 0, 1_800_000_001, 2), "latitude"),
        (wp_rec(b"Odd", 0, 0, 4), "source"),
    ];
    for (r, why) in bad {
        let (s, a) = pc.write_many(what::WAYPOINT, &[(0, r)]);
        assert_eq!(s, Status::Invalid as u8, "{why}");
        assert!(std::str::from_utf8(&a[1..]).unwrap().contains(why), "{a:?}");
    }
    assert_eq!(pc.write_many(what::WAYPOINT, &[(0, std::vec![1; 24])]).0, Status::BadArg as u8);
    assert_eq!(pc.write_many(what::WAYPOINT, &[(ADD, Vec::new())]).0, Status::BadArg as u8, "nothing to delete at ADD");
    assert_eq!(pc.write_many(what::WAYPOINT, &[(n, wp_rec(b"Far", 0, 0, 2))]).0, Status::NotFound as u8);
    assert_eq!(pc.st.waypoints(), n, "nothing changed");
}

fn dtmf_rec(sym: &[u8], name: &[u8]) -> Vec<u8> {
    let mut r = std::vec![sym.len() as u8];
    r.extend_from_slice(sym);
    r.extend_from_slice(name);
    r
}

/// LINK-56, DTMF-12: only the memories set are listed (symbols as text, then the name); one set with its name,
/// one renamed, one cleared with its name; bad symbols and names refused with the reasons; index 16 `not found`.
#[test]
fn dtmf_memories_over_the_link() {
    let mut pc = Pc::new(true);
    let before: Vec<u16> = (0..16).filter(|&i| pc.st.dtmf(i as u8).is_some()).collect();
    let d = all(&mut pc, what::DTMF);
    assert_eq!(d.iter().map(|x| x.0).collect::<Vec<_>>(), before);
    for (i, r) in &d {
        let mut t = Buf::<16>::new();
        pc.st.dtmf(*i as u8).unwrap().text(&mut t);
        assert_eq!(r, &dtmf_rec(t.as_bytes(), pc.st.dtmf_name(*i as u8).as_bytes()));
    }
    let free = (0..16u8).find(|&i| pc.st.dtmf(i).is_none()).unwrap();
    assert_eq!(pc.write_many(what::DTMF, &[(free as u16, dtmf_rec(b"*79#a", b"Link on"))]), (0, std::vec![1]));
    assert_eq!((pc.st.dtmf(free), pc.st.dtmf_name(free)), (Dtmf::parse(b"*79#A"), Buf::from(b"Link on")));
    // renamed only
    assert_eq!(pc.write_many(what::DTMF, &[(free as u16, dtmf_rec(b"*79#A", b"IRLP 3500"))]).0, 0);
    assert_eq!((pc.st.dtmf(free), pc.st.dtmf_name(free)), (Dtmf::parse(b"*79#A"), Buf::from(b"IRLP 3500")));
    let rec = all(&mut pc, what::DTMF).into_iter().find(|x| x.0 == free as u16).unwrap().1;
    assert_eq!(rec, dtmf_rec(b"*79#A", b"IRLP 3500"), "read back, the symbols in capitals");
    // refused
    for (r, why) in [
        (dtmf_rec(b"", b"x"), "symbols"),
        (dtmf_rec(b"12E", b""), "symbols"),
        (dtmf_rec(&[b'1'; 17], b""), "symbols"),
        (dtmf_rec(b"1", b"Eleven char"), "name"),
    ] {
        let (s, a) = pc.write_many(what::DTMF, &[(free as u16, r)]);
        assert_eq!(s, Status::Invalid as u8, "{why}");
        assert!(std::str::from_utf8(&a[1..]).unwrap().contains(why));
    }
    assert_eq!(pc.write_many(what::DTMF, &[(free as u16, std::vec![5, b'1'])]).0, Status::BadArg as u8);
    assert_eq!(pc.write_many(what::DTMF, &[(16, dtmf_rec(b"1", b""))]).0, Status::NotFound as u8);
    // cleared, its name with it
    assert_eq!(pc.write_many(what::DTMF, &[(free as u16, Vec::new())]).0, 0);
    assert_eq!((pc.st.dtmf(free), pc.st.dtmf_name(free)), (None, Buf::new()));
}

fn pager_rec(cap: u32, name: &[u8]) -> Vec<u8> {
    let mut r = cap.to_le_bytes().to_vec();
    let mut n = [0u8; 12];
    n[..name.len()].copy_from_slice(name);
    r.extend_from_slice(&n);
    r
}

/// LINK-75, DEC-24 (decision 514): the pager names by `READ_MANY` (only those set) and `WRITE_MANY` (set, renamed,
/// cleared with an empty record), checked as the radio keeps them: a capcode 1 to 2,097,151, a name of 1 to 12
/// printable characters, a capcode named at another index refused.
#[test]
fn link_75_pager_names_over_the_link() {
    use crate::pager::NAMES;
    let mut pc = Pc::new(true);
    assert!(all(&mut pc, what::PAGER_NAME).is_empty(), "none at first");
    assert_eq!(pc.write_many(what::PAGER_NAME, &[(0, pager_rec(1_234_567, b"Fire hall 3")), (5, pager_rec(2_097_151, b"ABCDEFGHIJKL"))]), (0, std::vec![2]));
    assert_eq!(all(&mut pc, what::PAGER_NAME), std::vec![(0, pager_rec(1_234_567, b"Fire hall 3")), (5, pager_rec(2_097_151, b"ABCDEFGHIJKL"))]);
    assert_eq!(pc.st.pager_name_of(1_234_567).unwrap().as_bytes(), b"Fire hall 3");
    assert_eq!(pc.write_many(what::PAGER_NAME, &[(0, pager_rec(1_234_567, b"Fire hall 3"))]).0, 0, "the same again");
    assert_eq!(pc.write_many(what::PAGER_NAME, &[(0, pager_rec(1_234_567, b"Station 3"))]).0, 0, "renamed");
    assert_eq!(pc.st.pager_name(0).unwrap().name.as_bytes(), b"Station 3");
    for (r, why) in [
        (pager_rec(0, b"x"), "capcode: 1 to 2097151"),
        (pager_rec(2_097_152, b"x"), "capcode: 1 to 2097151"),
        (pager_rec(42, b""), "name: 1 to 12"),
        (pager_rec(42, &[b'a', 0x7F]), "name: 1 to 12"),
        (pager_rec(2_097_151, b"Again"), "capcode: named already"),
    ] {
        let (s, a) = pc.write_many(what::PAGER_NAME, &[(1, r)]);
        assert_eq!(s, Status::Invalid as u8, "{why}");
        assert!(std::str::from_utf8(&a[1..]).unwrap().contains(why), "{why}: {a:?}");
    }
    assert!(pc.st.pager_name(1).is_none(), "nothing written by a refusal");
    assert_eq!(pc.write_many(what::PAGER_NAME, &[(1, std::vec![1, 2, 3])]).0, Status::BadArg as u8);
    assert_eq!(pc.write_many(what::PAGER_NAME, &[(NAMES as u16, pager_rec(9, b"x"))]).0, Status::NotFound as u8);
    // cleared; the capcode can then go to another index
    assert_eq!(pc.write_many(what::PAGER_NAME, &[(5, Vec::new()), (1, pager_rec(2_097_151, b"Moved"))]), (0, std::vec![2]));
    assert_eq!(all(&mut pc, what::PAGER_NAME).iter().map(|x| x.0).collect::<Vec<_>>(), [0, 1]);
}

/// LINK-35.2: a radio says `LISTS` (128); `WRITE_MANY` and `READ_MANY` of quick messages, waypoints and DTMF memories
/// answer, `READ` and `WRITE` of them don't (they go whole, several to a frame).
#[test]
fn lists_go_by_many_only() {
    let mut pc = Pc::new(true);
    for w in [what::QUICK, what::WAYPOINT, what::DTMF] {
        assert_eq!(pc.ask(msg::READ, &[w, 0, 0, 0, 0, 100]).0, Status::BadArg as u8);
        assert_eq!(pc.write_parts(w, 0, &[1, 2], 200).0, Status::Refused as u8);
    }
}

fn dmr_chan_rec(num: u16, cc: u8, ts: u8, tg: u32) -> Vec<u8> {
    crate::dmr::dmr_ch_encode(&DmrChannel { num, cc, ts, tg }).to_vec()
}

fn dmr_contact_rec(kind: u8, id: u32, name: &[u8]) -> Vec<u8> {
    let mut r = std::vec![0u8; DMR_CONTACT_LEN];
    r[0] = kind;
    r[1..4].copy_from_slice(&id.to_le_bytes()[..3]);
    r[4..4 + name.len()].copy_from_slice(name);
    r
}

/// DMR-1: the per-channel DMR table over the link: `READ_MANY` lists only the channels with an entry, `WRITE_MANY`
/// saves one by channel number (its record carries that number), the same record again writes nothing, `USED` is a
/// bitmap of 4,032 bits, bad numbers, reserved values and lengths are refused, length 0 and `DELETE` clear it.
#[test]
fn dmr_channel_entries_over_the_link() {
    let mut pc = Pc::new(true);
    assert!(pc.read_all(what::DMR_CHANNEL, DMR_CHANNELS_MAX).0.is_empty());
    let (s, a) = pc.ask(msg::USED, &[what::DMR_CHANNEL]);
    assert_eq!(s, 0);
    assert_eq!((u16::from_le_bytes([a[0], a[1]]), u16::from_le_bytes([a[2], a[3]])), (DMR_CHANNELS_MAX, 0));
    assert_eq!(a.len(), 4 + crate::link::USED_MAX.div_ceil(8) as usize);
    assert!(a[4..].iter().all(|&b| b == 0));

    let r11 = dmr_chan_rec(11, 7, 2, 91);
    let r3999 = dmr_chan_rec(3999, 15, 1, 0x00AB_CDEF);
    assert_eq!(pc.write_many(what::DMR_CHANNEL, &[(11, r11.clone()), (3999, r3999.clone())]), (0, std::vec![2]));
    assert_eq!(pc.st.data().dmr_channel(11), Some(DmrChannel { num: 11, cc: 7, ts: 2, tg: 91 }));
    assert_eq!(pc.st.data().dmr_channel(3999), Some(DmrChannel { num: 3999, cc: 15, ts: 1, tg: 0x00AB_CDEF }));
    assert_eq!(pc.read_all(what::DMR_CHANNEL, DMR_CHANNELS_MAX).0, std::vec![(11, r11.clone()), (3999, r3999.clone())]);

    // USED maps the two held channels, in parts of USED_MAX from a first index.
    let (mut bits, mut first) = (Vec::new(), 0u16);
    while first < DMR_CHANNELS_MAX {
        let mut p = std::vec![what::DMR_CHANNEL];
        p.extend_from_slice(&first.to_le_bytes());
        let (s, a) = pc.ask(msg::USED, &p);
        assert_eq!(s, 0);
        assert_eq!((u16::from_le_bytes([a[0], a[1]]), u16::from_le_bytes([a[2], a[3]])), (DMR_CHANNELS_MAX, first));
        let k = (DMR_CHANNELS_MAX - first).min(crate::link::USED_MAX);
        assert_eq!(a.len(), 4 + k.div_ceil(8) as usize);
        bits.extend((0..k).map(|i| a[4 + i as usize / 8] >> (i % 8) & 1 != 0));
        first += k;
    }
    assert_eq!(bits.iter().filter(|&&b| b).count(), 2);
    assert!(bits[11] && bits[3999]);

    // The same entry again writes nothing.
    let v = pc.st.data().version();
    assert_eq!(pc.write_many(what::DMR_CHANNEL, &[(11, r11.clone())]).0, 0);
    assert_eq!(pc.st.data().version(), v);

    // The record's number must be the index; the reserved bits and bytes must be zero.
    let mut bad = r11.clone();
    bad[..2].copy_from_slice(&12u16.to_le_bytes());
    let (s, a) = pc.write_many(what::DMR_CHANNEL, &[(11, bad)]);
    assert_eq!(s, Status::Invalid as u8);
    assert!(std::str::from_utf8(&a[1..]).unwrap().contains("index"), "{a:?}");
    for bad in [{
        let mut r = r11.clone();
        r[2] |= 0x20;
        r
    }, {
        let mut r = r11.clone();
        r[9] = 1;
        r
    }] {
        let (s, a) = pc.write_many(what::DMR_CHANNEL, &[(11, bad)]);
        assert_eq!(s, Status::Invalid as u8);
        assert!(std::str::from_utf8(&a[1..]).unwrap().contains("colour code"), "{a:?}");
    }
    assert_eq!(pc.write_many(what::DMR_CHANNEL, &[(11, std::vec![0; DMR_CHAN_LEN - 1])]).0, Status::BadArg as u8);
    assert_eq!(pc.write_many(what::DMR_CHANNEL, &[(DMR_CHANNELS_MAX, dmr_chan_rec(DMR_CHANNELS_MAX, 1, 1, 1))]).0, Status::NotFound as u8);
    assert_eq!(pc.ask(msg::READ, &[what::DMR_CHANNEL, 0, 0, 0, 0, 100]).0, Status::BadArg as u8);
    assert_eq!(pc.write_parts(what::DMR_CHANNEL, 11, &r11, 200).0, Status::Refused as u8);

    // Length 0 clears, and DELETE clears too.
    assert_eq!(pc.write_many(what::DMR_CHANNEL, &[(11, Vec::new())]).0, 0);
    assert_eq!(pc.st.data().dmr_channel(11), None);
    let del = std::vec![what::DMR_CHANNEL, (3999 & 255) as u8, (3999 >> 8) as u8];
    assert_eq!(pc.ask(msg::DELETE, &del).0, 0);
    assert_eq!(pc.st.data().dmr_channel(3999), None);
    assert_eq!(pc.ask(msg::DELETE, &del).0, Status::NotFound as u8);
    assert_eq!(pc.st.data().dmr_channel(3999), None);
}

/// DMR-1: the contacts and talkgroups over the link: `READ_MANY` lists those held as kind, 24-bit ID and a
/// 16-byte zero-padded name; `WRITE_MANY` saves, renames and clears with an empty record; `USED` maps the 256
/// places; bad kinds, names and lengths are refused with the reason; `DELETE` clears too.
#[test]
fn dmr_contacts_over_the_link() {
    let mut pc = Pc::new(true);
    assert!(pc.read_all(what::DMR_CONTACT, DMR_CONTACTS_MAX).0.is_empty());
    let (s, a) = pc.ask(msg::USED, &[what::DMR_CONTACT]);
    assert_eq!(s, 0);
    assert_eq!((u16::from_le_bytes([a[0], a[1]]), u16::from_le_bytes([a[2], a[3]])), (DMR_CONTACTS_MAX, 0));
    assert_eq!(a.len(), 4 + (DMR_CONTACTS_MAX as usize).div_ceil(8));
    assert!(a[4..].iter().all(|&b| b == 0));

    let c0 = dmr_contact_rec(0, 123_456, b"Alice");
    let c5 = dmr_contact_rec(1, 0x00AB_CDEF, b"ABCDEFGHIJKLMNOP");
    let c255 = dmr_contact_rec(1, 9, b"TG 9");
    assert_eq!(pc.write_many(what::DMR_CONTACT, &[(0, c0.clone()), (5, c5.clone()), (255, c255.clone())]), (0, std::vec![3]));
    assert_eq!(pc.st.data().dmr_contact(0), Some(DmrContact { kind: 0, id: 123_456, name: Buf::from(b"Alice") }));
    assert_eq!(pc.st.data().dmr_contact(5), Some(DmrContact { kind: 1, id: 0x00AB_CDEF, name: Buf::from(b"ABCDEFGHIJKLMNOP") }));
    assert_eq!(pc.st.data().dmr_contact(255), Some(DmrContact { kind: 1, id: 9, name: Buf::from(b"TG 9") }));
    assert_eq!(pc.read_all(what::DMR_CONTACT, DMR_CONTACTS_MAX).0, std::vec![(0, c0.clone()), (5, c5.clone()), (255, c255.clone())]);

    let (s, a) = pc.ask(msg::USED, &[what::DMR_CONTACT]);
    assert_eq!(s, 0);
    assert_eq!((u16::from_le_bytes([a[0], a[1]]), u16::from_le_bytes([a[2], a[3]])), (DMR_CONTACTS_MAX, 0));
    assert_eq!(a.len(), 4 + 32);
    let held = |i: usize| a[4 + i / 8] >> (i % 8) & 1 != 0;
    assert!(held(0) && held(5) && held(255));
    assert_eq!((0..DMR_CONTACTS_MAX as usize).filter(|&i| held(i)).count(), 3);

    // The same contact again writes nothing; renamed.
    let v = pc.st.data().version();
    assert_eq!(pc.write_many(what::DMR_CONTACT, &[(0, c0.clone())]).0, 0);
    assert_eq!(pc.st.data().version(), v);
    let c0b = dmr_contact_rec(0, 123_456, b"Alicia");
    assert_eq!(pc.write_many(what::DMR_CONTACT, &[(0, c0b.clone())]).0, 0);
    assert_eq!(pc.st.data().dmr_contact(0).unwrap().name.as_bytes(), b"Alicia");
    assert_eq!(pc.read_all(what::DMR_CONTACT, DMR_CONTACTS_MAX).0[0], (0, c0b));

    // Refused, with the reasons; nothing changed.
    for (r, why) in [
        (dmr_contact_rec(2, 1, b"Bad kind"), "kind"),
        (dmr_contact_rec(0, 1, b""), "name"),
        (dmr_contact_rec(0, 1, &[b'a', 0x7F]), "name"),
    ] {
        let (s, a) = pc.write_many(what::DMR_CONTACT, &[(1, r)]);
        assert_eq!((s, a[0]), (Status::Invalid as u8, 0), "{why}");
        assert!(std::str::from_utf8(&a[1..]).unwrap().contains(why), "{why}: {a:?}");
    }
    assert_eq!(pc.write_many(what::DMR_CONTACT, &[(1, std::vec![0; DMR_CONTACT_LEN - 1])]).0, Status::BadArg as u8);
    assert_eq!(pc.write_many(what::DMR_CONTACT, &[(DMR_CONTACTS_MAX, c0.clone())]).0, Status::NotFound as u8);
    assert_eq!(pc.st.data().dmr_contact(1), None, "refusals wrote nothing");
    assert_eq!(pc.ask(msg::READ, &[what::DMR_CONTACT, 0, 0, 0, 0, 100]).0, Status::BadArg as u8);
    assert_eq!(pc.write_parts(what::DMR_CONTACT, 0, &c0, 200).0, Status::Refused as u8);

    // Length 0 clears one; DELETE clears another with its index.
    assert_eq!(pc.write_many(what::DMR_CONTACT, &[(5, Vec::new())]).0, 0);
    assert_eq!(pc.st.data().dmr_contact(5), None);
    assert_eq!(pc.ask(msg::DELETE, &[what::DMR_CONTACT, 255, 0]).0, 0);
    assert_eq!(pc.st.data().dmr_contact(255), None);
    assert_eq!(pc.ask(msg::DELETE, &[what::DMR_CONTACT, 255, 0]).0, Status::NotFound as u8);
    assert_eq!(pc.ask(msg::DELETE, &[what::DMR_CONTACT, (DMR_CONTACTS_MAX & 255) as u8, (DMR_CONTACTS_MAX >> 8) as u8]).0, Status::NotFound as u8);
    assert_eq!(pc.read_all(what::DMR_CONTACT, DMR_CONTACTS_MAX).0.len(), 1, "only the first contact left");
}

fn skips_rec(f: &[u32]) -> Vec<u8> {
    f.iter().flat_map(|v| v.to_le_bytes()).collect()
}

/// LINK-58, SCAN-10 (decision 329): a range preset's skipped frequencies, listed for the presets that have any; a
/// list replaced whole (more than one store write's worth), read back, cleared; out of range, twice or 49 refused
/// with the reasons; the list stays with its preset when a preset before it is deleted (its index moves, its place
/// doesn't); `USED` of them refused.
#[test]
fn preset_skips_over_the_link() {
    let mut pc = Pc::new(true);
    let have: Vec<u16> = (0..pc.st.presets() as u16).filter(|&i| pc.st.preset(i as u8).unwrap().skips > 0).collect();
    let got = all(&mut pc, what::PRESET_SKIPS);
    assert_eq!(got.iter().map(|g| g.0).collect::<Vec<_>>(), have);
    for (i, r) in &got {
        let n = pc.st.preset(*i as u8).unwrap().skips;
        assert_eq!(r, &skips_rec(&(0..n).map(|j| pc.st.preset_skip(*i as u8, j).unwrap()).collect::<Vec<_>>()));
    }
    let p = pc.st.preset(1).unwrap(); // 70 cm
    let list: Vec<u32> = (0..20).map(|j| p.start + 2_500 * (j + 1)).collect();
    assert_eq!(pc.write_many(what::PRESET_SKIPS, &[(1, skips_rec(&list))]), (0, std::vec![1]));
    assert_eq!(pc.st.preset(1).unwrap().skips, 20);
    assert_eq!((0..20).map(|j| pc.st.preset_skip(1, j).unwrap()).collect::<Vec<_>>(), list);
    assert_eq!(all(&mut pc, what::PRESET_SKIPS).into_iter().find(|g| g.0 == 1).unwrap().1, skips_rec(&list), "read back");
    assert!(pc.st.preset(1).map(|q| RangePreset { skips: p.skips, ..q }) == Some(p), "the preset itself as it was");
    // refused, with the reasons
    let ver = pc.st.version();
    for (r, why) in [
        (skips_rec(&[p.end + 1]), "within the range"),
        (skips_rec(&[p.start, p.start]), "once"),
        (skips_rec(&(0..49).map(|j| p.start + j).collect::<Vec<_>>()), "48"),
    ] {
        let (s, a) = pc.write_many(what::PRESET_SKIPS, &[(1, r)]);
        assert_eq!(s, Status::Invalid as u8, "{why}");
        assert!(std::str::from_utf8(&a[1..]).unwrap().contains(why), "{a:?}");
    }
    assert_eq!(pc.write_many(what::PRESET_SKIPS, &[(1, std::vec![1, 2, 3])]).0, Status::BadArg as u8);
    assert_eq!(pc.write_many(what::PRESET_SKIPS, &[(pc.st.presets() as u16, Vec::new())]).0, Status::NotFound as u8);
    assert_eq!(pc.write_many(what::PRESET_SKIPS, &[(1, skips_rec(&list))]).0, 0);
    assert_eq!(pc.st.version(), ver, "as stored: nothing written");
    // the preset before it deleted: the list goes with its preset, now index 0
    assert_eq!(pc.ask(msg::DELETE, &[what::PRESET, 0, 0]).0, 0);
    assert_eq!(pc.st.preset(0).map(|q| q.name), Some(p.name));
    assert_eq!((0..20).map(|j| pc.st.preset_skip(0, j).unwrap()).collect::<Vec<_>>(), list, "with its preset");
    // cleared
    assert_eq!(pc.write_many(what::PRESET_SKIPS, &[(0, Vec::new())]).0, 0);
    assert_eq!((pc.st.preset(0).unwrap().skips, pc.st.preset_skip(0, 0)), (0, None));
    assert_eq!(pc.ask(msg::USED, &[what::PRESET_SKIPS]).0, Status::BadArg as u8);
}

/// LINK-58.1: blank skip entries (erased flash's 0xFFFFFFFF, or 0) are left out of a `what` 11 record; a preset whose
/// entries are all blank isn't listed.
#[test]
fn preset_skips_leave_blank_entries_out() {
    use crate::data::{Op, SKIP_CHUNK};
    let mut pc = Pc::new(true);
    let p = pc.st.preset(0).unwrap();
    let (a, b) = (p.start + 2_500, p.start + 5_000);
    let mut f = [0u32; SKIP_CHUNK];
    f[..4].copy_from_slice(&[a, u32::MAX, 0, b]);
    assert!(pc.st.request(Op::PresetSkips { preset: 0, at: 0, count: 4, f }));
    assert_eq!(pc.st.preset(0).unwrap().skips, 4, "four slots in use, two blank");
    let got = all(&mut pc, what::PRESET_SKIPS);
    assert_eq!(got.iter().find(|g| g.0 == 0).unwrap().1, skips_rec(&[a, b]), "the blanks left out");
    assert!(got.iter().flat_map(|g| g.1.chunks(4)).all(|c| c != [0xFF; 4] && c != [0; 4]), "no blank anywhere");
    // all blank: not listed
    let f = [u32::MAX; SKIP_CHUNK];
    assert!(pc.st.request(Op::PresetSkips { preset: 0, at: 0, count: 3, f }));
    assert!(all(&mut pc, what::PRESET_SKIPS).iter().all(|g| g.0 != 0), "nothing to send for it");
}

/// LINK-63, LINK-64: satellite records over `WRITE_MANY`, checked before the store: all deleted with an empty record
/// at ADD (nothing stored: done at once), one deleted with an empty record (likewise), the wrong length, a record
/// that doesn't decode (its reason), past the last place; a good record goes to the store (the RAM sample has no
/// satellite store: busy). The declination record: cleared when empty, its length and its range checked.
#[test]
fn satellite_records_checked() {
    use ferrite_core::link::{SATS_MAX, SAT_INFO_LEN, SAT_LEN};
    use ferrite_core::sat::wire;
    let mut pc = Pc::new(true);
    assert_eq!(pc.write_many(what::SAT, &[(ADD, Vec::new())]).0, 0, "all deleted: none there");
    assert_eq!(pc.write_many(what::SAT, &[(0, Vec::new())]).0, 0, "one deleted: none there");
    assert_eq!(pc.write_many(what::SAT, &[(0, std::vec![0; 7])]).0, Status::BadArg as u8, "the wrong length");
    let (s, why) = pc.write_many(what::SAT, &[(0, std::vec![0xFF; SAT_LEN])]);
    assert_eq!(s, Status::Invalid as u8, "doesn't decode");
    assert!(!why.is_empty(), "says why");
    let good = wire::encode(&crate::sat::sample().into_iter().next().unwrap());
    assert_eq!(pc.write_many(what::SAT, &[(SATS_MAX, good.to_vec())]).0, Status::NotFound as u8, "past the last place");
    assert_eq!(pc.write_many(what::SAT, &[(0, good.to_vec())]).0, Status::Busy as u8, "to the store (none here)");
    assert_eq!(pc.write_many(what::SAT_INFO, &[(0, Vec::new())]).0, 0, "cleared: nothing there");
    assert_eq!(pc.write_many(what::SAT_INFO, &[(0, std::vec![0; 3])]).0, Status::BadArg as u8);
    let mut bad = wire::Info { decl: Some(0), stamp: 1, written: 2 }.encode();
    bad[..2].copy_from_slice(&5_000i16.to_le_bytes());
    assert_eq!(pc.write_many(what::SAT_INFO, &[(0, bad.to_vec())]).0, Status::Invalid as u8, "declination past 180°");
    assert_eq!(bad.len(), SAT_INFO_LEN);
}
