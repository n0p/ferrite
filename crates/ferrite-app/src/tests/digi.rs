//! Chapter 28b's digital modes (M17-1, M17-2, DMR-1, DMR-2): the two cards read the Radio task's snapshot, the
//! messages are the mode's own and newest first, a message read shows its marks, writing one queues its parts as
//! pending (nothing keys up), and DMR's settings page edits the four values a channel works with.

use super::*;
use crate::screens::dmr::DmrSetup;
use crate::screens::nav::Dest;
use crate::screens::sms::{Sms, COMPOSE, LIST, READ};
use crate::screens::View;
use crate::term::cmd::Line;
use crate::uistate;
use ferrite_core::decoders::Callsign;
use ferrite_core::msg::{DigiSmsPart, M17Live, RadioCmd, SmsEntry};
use crate::data::{Data, Op};
use crate::dmr::{DmrChannel, DmrContact};
use crate::sample::Sample;

/// The readback's lines (LINK-19), as `ui` sends them.
fn ui(t: &T) -> Vec<std::string::String> {
    let s = store();
    let mut l = Line::new();
    let mut v = Vec::new();
    let mut i = 0;
    while uistate::line(&t.app, &s, &Device::default(), &t.live, i, &mut l) {
        v.push(std::string::String::from_utf8_lossy(l.as_bytes()).into_owned());
        i += 1;
    }
    v
}

fn line_starting(v: &[std::string::String], start: &str) -> std::string::String {
    v.iter().find(|l| l.starts_with(start)).unwrap_or_else(|| panic!("no {start:?} in {v:#?}")).clone()
}

/// An M17 address as the decoder gives it: `@ALL` for the broadcast, else the 40-symbol alphabet's base-40 value
/// (last character first), big endian.
fn call(s: &str) -> Callsign {
    if s == "@ALL" {
        return Callsign::of(&[0xFF; 6]);
    }
    let digit = |c: char| -> u64 {
        match c {
            ' ' => 0,
            'A'..='Z' => c as u64 - 64,
            '0'..='9' => c as u64 - 48 + 27,
            '-' => 37,
            '/' => 38,
            _ => 39,
        }
    };
    let mut v = 0u64;
    for c in s.chars().rev() {
        v = v * 40 + digit(c);
    }
    let b = v.to_be_bytes();
    Callsign::of(&[b[2], b[3], b[4], b[5], b[6], b[7]])
}

/// A message in the ring, from `from` (an M17 address; DMR's ID is `id`).
fn sms(t: &mut T, mode: u8, text: &[u8], flags: u8, at: u16, from: &str, id: u32) -> SmsEntry {
    let mut e = SmsEntry::new(mode, flags, at, text);
    e.from = call(from);
    e.id = id;
    t.live.digi.sms.push(e);
    e
}

fn settings_text(s: &str) -> crate::settings::Text<10> {
    let mut t = crate::settings::Text::EMPTY;
    for &c in s.as_bytes() {
        t.push(c);
    }
    t
}

/// BACK until the text entry's text is empty (BACK deletes; the press with nothing left would leave it).
fn clear_entry(t: &mut T) {
    for _ in 0..24 {
        if t.app.text.is_empty() || t.app.screen().name() != "Text entry" {
            return;
        }
        t.tap(Key::Exit);
    }
}

/// BACK until the text entry up has gone: each press deletes a character, and the one with nothing left leaves.
fn leave_text_entry(t: &mut T) {
    for _ in 0..24 {
        if t.app.screen().name() != "Text entry" {
            return;
        }
        t.tap(Key::Exit);
    }
    panic!("still on the text entry");
}

/// M17-1, DMR-1: the cards read the last finding of the Radio task's snapshot — source, destination, kind,
/// confidence, count and age — and say how many of the ring's messages wait to go. Nothing heard: dashes.
#[test]
fn the_cards_read_the_snapshot() {
    let mut t = T::new();
    t.open(Dest::M17);
    t.wait(200);
    let v = ui(&t);
    let card = line_starting(&v, "m17 ");
    assert!(card.contains("frames=0") && card.contains("conf=0") && card.contains("sms=0"), "{card}");

    t.live.digi.m17 = M17Live {
        frames: 12,
        kind: 2,
        flags: M17Live::SMS,
        src: call("VE7XYZ"),
        dst: call("@ALL"),
        confidence: 255,
        number: 0,
        at: (t.app.now / 1000) as u16,
    };
    sms(&mut t, SmsEntry::M17, b"QSL", SmsEntry::PENDING, 1, "VE7XYZ", 0);
    t.wait(200);
    let v = ui(&t);
    let card = line_starting(&v, "m17 ");
    for want in ["src=\"VE7XYZ\"", "dst=\"@ALL\"", "kind=\"packet\"", "conf=100", "frames=12", "sms=1", "pending=1"] {
        assert!(card.contains(want), "{want} in {card}");
    }

    // DMR: the colour code, timeslot, talkgroup and source of the last burst, its kind and the bits put right.
    t.open(Dest::Dmr);
    t.live.digi.dmr = ferrite_core::msg::DmrLive {
        bursts: 7,
        cc: 3,
        slot: 2,
        kind: 1,
        confidence: 128,
        fixed: 3,
        tg: 9,
        src: 1_234_567,
        at: (t.app.now / 1000) as u16,
    };
    sms(&mut t, SmsEntry::DMR, b"hi", 0, 2, "", 1_234_567);
    t.wait(200);
    let v = ui(&t);
    let card = line_starting(&v, "dmr ");
    for want in ["cc=3", "ts=2", "tg=9", "src=1234567", "kind=\"SMS\"", "conf=50", "fixed=3", "bursts=7", "sms=1"] {
        assert!(card.contains(want), "{want} in {card}");
    }
}

/// M17-1, DMR-1: a mode's messages are its own, newest first; the knob and ▲▼ walk them and wrap; a message
/// written here carries its mark. The other mode's messages are not in the list.
#[test]
fn the_list_is_the_modes_own_newest_first() {
    let mut t = T::new();
    sms(&mut t, SmsEntry::M17, b"first", 0, 10, "VE7AAA", 0);
    sms(&mut t, SmsEntry::DMR, b"dmr one", 0, 20, "", 42);
    sms(&mut t, SmsEntry::M17, b"second", SmsEntry::PENDING, 30, "VE7BBB", 0);
    t.open(Dest::M17Sms);
    t.wait(200);
    let v = ui(&t);
    let s = line_starting(&v, "sms ");
    assert!(s.contains("mode=\"M17\"") && s.contains("page=\"list\"") && s.contains("n=2"), "{s}");
    let rows: Vec<_> = v.iter().filter(|l| l.starts_with("row ")).cloned().collect();
    assert_eq!(rows.len(), 2, "{rows:#?}");
    assert!(rows[0].contains("\"VE7BBB\"") && rows[0].contains("\"second\"") && rows[0].contains(" sel") && rows[0].contains(" dot"), "{:?}", rows[0]);
    assert!(rows[1].contains("\"VE7AAA\"") && !rows[1].contains(" dot"), "{:?}", rows[1]);
    // ▼ one row, then round to the top again
    t.tap(Key::Down);
    t.wait(100);
    let v = ui(&t);
    let rows: Vec<_> = v.iter().filter(|l| l.starts_with("row ")).cloned().collect();
    assert!(rows[1].contains(" sel"), "{:?}", rows[1]);
    t.tap(Key::Down);
    let v = ui(&t);
    let rows: Vec<_> = v.iter().filter(|l| l.starts_with("row ")).cloned().collect();
    assert!(rows[0].contains(" sel"), "wraps: {:?}", rows[0]);

    // DMR's list holds only its own
    t.open(Dest::DmrSms);
    t.wait(200);
    let v = ui(&t);
    let s = line_starting(&v, "sms ");
    assert!(s.contains("mode=\"DMR\"") && s.contains("n=1"), "{s}");
    let rows: Vec<_> = v.iter().filter(|l| l.starts_with("row ")).cloned().collect();
    assert_eq!(rows.len(), 1);
    assert!(rows[0].contains("\"ID 42\""), "{:?}", rows[0]);
}

/// M17-1: a message read shows where it came from, when, and the marks it has — waiting to go, kept cut — and
/// ◀▶ move to the newer and older one. A written message never reads as sent.
#[test]
fn a_message_reads_with_its_marks() {
    let mut t = T::new();
    sms(&mut t, SmsEntry::M17, b"hello there", 0, 30, "VE7XYZ", 0);
    let long = [b'x'; 40];
    sms(&mut t, SmsEntry::M17, &long, 0, 20, "VE7ABC", 0);
    sms(&mut t, SmsEntry::M17, b"waiting", SmsEntry::PENDING, 10, "VE7DEF", 0);
    t.open(Dest::M17Sms);
    t.wait(200);
    t.tap(Key::Menu); // the newest, read whole
    t.wait(100);
    let v = ui(&t);
    let s = line_starting(&v, "sms ");
    assert!(s.contains("page=\"read\"") && s.contains("from=\"VE7DEF\"") && s.contains("pending=1") && s.contains("cut=0"), "{s}");
    assert!(s.contains("text=\"waiting\""), "{s}");
    // ▶ the older one: kept cut at 32 characters
    t.tap(Key::Right);
    t.wait(100);
    let v = ui(&t);
    let s = line_starting(&v, "sms ");
    assert!(s.contains("from=\"VE7ABC\"") && s.contains("pending=0") && s.contains("cut=1"), "{s}");
    assert!(s.contains("len=32"), "kept cut at 32: {s}");
    // ▶ again, ▶ again: round to the newest
    t.tap(Key::Right);
    t.tap(Key::Right);
    t.wait(100);
    let v = ui(&t);
    assert!(line_starting(&v, "sms ").contains("from=\"VE7DEF\""), "wraps round");
    t.tap(Key::Exit);
    t.wait(100);
    assert!(line_starting(&ui(&t), "sms ").contains("page=\"list\""));
}

/// M17-1: writing one on a receive-only build queues its parts for the Radio task's ring and says plainly that
/// nothing will be sent (no DigiSend, no fake). Part 0 is the length and four characters; each part after it five.
#[test]
fn writing_queues_the_parts_as_pending() {
    let mut t = T::new();
    t.app.set.m17_dst = settings_text("VE7ABC");
    t.open(Dest::M17Sms);
    t.wait(100);
    // The list's options (hold MENU), then its second row: write a message
    t.hold(Key::Menu);
    t.tap(Key::Digit(2));
    t.tap(Key::Menu);
    t.wait(100);
    let v = ui(&t);
    let s = line_starting(&v, "sms ");
    assert!(s.contains("page=\"compose\"") && s.contains("to=\"VE7ABC\""), "{s}");
    // # twice is the digits, then six of them
    t.tap(Key::Hash);
    t.tap(Key::Hash);
    for d in b"123456" {
        t.tap(Key::Digit(d - b'0'));
    }
    t.wait(100);
    assert!(line_starting(&ui(&t), "sms ").contains("text=\"123456\""));
    t.cmds();
    t.tap(Key::Menu); // OK: queue it
    t.wait(100);
    let cmds = t.cmds();
    let parts: Vec<_> = cmds.iter().filter(|c| matches!(c, RadioCmd::DigiSms(_))).copied().collect();
    assert_eq!(
        parts,
        [
            RadioCmd::DigiSms(DigiSmsPart { part: 0, mode: SmsEntry::M17, b: [6, b'1', b'2', b'3', b'4'] }),
            RadioCmd::DigiSms(DigiSmsPart { part: 1, mode: SmsEntry::M17, b: [b'5', b'6', 0, 0, 0] }),
        ]
    );
    let toast = t.app.toast.expect("a toast");
    assert_eq!((toast.head.as_bytes(), toast.body.as_bytes()), (&b"No TX"[..], &b"no TX in this build"[..]));
    assert!(!cmds.iter().any(|c| matches!(c, RadioCmd::Transmit { .. } | RadioCmd::TransmitData { .. } | RadioCmd::DigiSend(_))), "nothing keys up");
    assert!(line_starting(&ui(&t), "sms ").contains("page=\"list\""), "back on the list");
    assert!(t.app.text.is_empty(), "the text buffer is ready for the next one");

    // With no destination nothing is queued and the screen says why
    t.app.set.m17_dst = crate::settings::Text::EMPTY;
    t.hold(Key::Menu);
    t.tap(Key::Digit(2));
    t.tap(Key::Menu);
    t.wait(100);
    t.tap(Key::Hash);
    t.tap(Key::Hash);
    t.tap(Key::Digit(1));
    t.cmds();
    t.tap(Key::Menu);
    t.wait(100);
    assert!(!t.cmds().iter().any(|c| matches!(c, RadioCmd::DigiSms(_))), "no parts");
    let toast = t.app.toast.expect("a toast");
    assert_eq!(toast.head.as_bytes(), b"No destination");
    assert!(matches!(t.app.screen(), Screen::Sms(s) if s.page == COMPOSE), "still writing");
}

/// M17-1: on a transmit build writing one queues its parts, then the mode's settings (source and destination
/// addresses), the transmit plan and `DigiSend`; the Radio task keys, plays and unkeys. The toast says it sends.
#[test]
fn writing_sends_the_m17_message_in_a_tx_build() {
    let mut t = T::new();
    t.app.radio.tx_built = true;
    t.app.set.set_callsign(b"AB1CD");
    t.app.set.m17_dst = settings_text("VE7ABC");
    t.app.screen = Screen::Sms(Sms { page: COMPOSE, ..Sms::list(SmsEntry::M17) });
    t.app.text.clear();
    t.wait(100);
    t.tap(Key::Hash);
    t.tap(Key::Hash);
    for d in b"123456" {
        t.tap(Key::Digit(d - b'0'));
    }
    t.cmds();
    t.tap(Key::Menu);
    t.wait(100);
    let cmds = t.cmds();
    let parts: Vec<_> = cmds.iter().filter(|c| matches!(c, RadioCmd::DigiSms(_))).copied().collect();
    assert_eq!(parts.len(), 2, "123456 split as 4 + 2: {parts:?}");
    let cfgs: Vec<_> = cmds
        .iter()
        .filter_map(|c| match c {
            RadioCmd::DigiCfg(c) => Some(*c),
            _ => None,
        })
        .collect();
    assert_eq!(cfgs.len(), 2, "M17 source and destination: {cfgs:?}");
    let src = ferrite_core::digitx::m17_address("AB1CD").unwrap();
    let dst = ferrite_core::digitx::m17_address("VE7ABC").unwrap();
    assert_eq!(cfgs[0], ferrite_core::msg::DigiCfg::pack(ferrite_core::msg::DigiCfg::M17_SRC, ferrite_core::digitx::addr_value(&src)));
    assert_eq!(cfgs[1], ferrite_core::msg::DigiCfg::pack(ferrite_core::msg::DigiCfg::M17_DST, ferrite_core::digitx::addr_value(&dst)));
    assert!(cmds.iter().any(|c| matches!(c, RadioCmd::TxPlan { .. })), "the transmit plan goes before the send");
    assert!(cmds.iter().any(|c| matches!(c, RadioCmd::DigiSend(m) if *m == SmsEntry::M17)), "the send command");
    let toast = t.app.toast.expect("a toast");
    assert_eq!(toast.head.as_bytes(), b"Sending");
}

/// M17-1: nothing written is nothing queued (OK on an empty text says so and stays).
#[test]
fn an_empty_message_is_not_queued() {
    let mut t = T::new();
    t.app.set.m17_dst = settings_text("@ALL");
    t.app.screen = Screen::Sms(Sms { page: COMPOSE, ..Sms::list(SmsEntry::M17) });
    t.app.text.clear();
    t.cmds();
    t.tap(Key::Menu);
    t.wait(100);
    assert!(!t.cmds().iter().any(|c| matches!(c, RadioCmd::DigiSms(_))));
    assert_eq!(t.app.toast.expect("a toast").head.as_bytes(), b"Nothing written");
    // BACK with nothing typed leaves the page (the text entry rule)
    t.tap(Key::Exit);
    t.wait(100);
    assert!(!matches!(t.app.screen(), Screen::Sms(s) if s.page == COMPOSE));
}

/// D26 (chapter 28b): the four values a channel works with, edited in place — the knob in each one's range, OK
/// typing the two 24-bit numbers, # the radio's default.
#[test]
fn dmr_settings_edit_in_place() {
    let mut t = T::new();
    t.open(Dest::DmrSetup);
    t.wait(100);
    assert!(line_starting(&ui(&t), "dmrsetup ").contains("row=0"));
    // ID: the knob steps it, and wraps round its 24 bits
    t.knob(1);
    assert_eq!(t.app.set.dmr_id, 1);
    t.app.set.dmr_id = 0x00FF_FFFF;
    t.knob(1);
    assert_eq!(t.app.set.dmr_id, 0, "24 bits, round");
    // OK types it
    t.tap(Key::Menu);
    t.wait(100);
    assert_eq!(t.app.screen().name(), "Text entry");
    for d in b"7654321" {
        t.tap(Key::Digit(d - b'0'));
    }
    t.tap(Key::Menu);
    t.wait(100);
    assert_eq!(t.app.set.dmr_id, 7_654_321);
    assert_eq!(t.app.screen().name(), "DMR settings", "back on the page");
    // Over 24 bits is refused, the value stays, and the entry stays to be fixed
    t.tap(Key::Menu);
    t.wait(100);
    clear_entry(&mut t);
    for d in b"99999999" {
        t.tap(Key::Digit(d - b'0'));
    }
    t.tap(Key::Menu);
    t.wait(100);
    assert_eq!(t.app.set.dmr_id, 7_654_321, "not kept");
    assert_eq!(t.app.toast.expect("a toast").head.as_bytes(), b"DMR ID");
    leave_text_entry(&mut t);
    t.wait(100);
    assert_eq!(t.app.screen().name(), "DMR settings");
    // ▶ the colour code: 0-15, round; # its default
    t.tap(Key::Right);
    t.wait(50);
    t.app.set.dmr_cc = 15;
    t.knob(1);
    assert_eq!(t.app.set.dmr_cc, 0, "0-15, round");
    t.tap(Key::Hash);
    assert_eq!(t.app.set.dmr_cc, 1, "# the default");
    // ▼ the talkgroup (row 3), ◀ the timeslot (row 2): 1 and 2
    t.tap(Key::Down);
    t.wait(50);
    assert!(line_starting(&ui(&t), "dmrsetup ").contains("row=3"));
    t.tap(Key::Left);
    t.wait(50);
    assert!(line_starting(&ui(&t), "dmrsetup ").contains("row=2"));
    t.knob(1);
    assert_eq!(t.app.set.dmr_ts, 2);
    t.knob(1);
    assert_eq!(t.app.set.dmr_ts, 1, "1-2, round");
    // ▶ the talkgroup: 1 to 16,777,215, typed
    t.tap(Key::Right);
    t.wait(50);
    t.tap(Key::Menu);
    t.wait(100);
    clear_entry(&mut t);
    for d in b"16777216" {
        t.tap(Key::Digit(d - b'0'));
    }
    t.tap(Key::Menu);
    t.wait(100);
    assert_eq!(t.app.set.dmr_tg, 1, "0 is no talkgroup, and 24 bits at most");
    assert_eq!(t.app.toast.expect("a toast").head.as_bytes(), b"DMR talkgroup");
}

/// M17-2: the destination the SMS screen sends to is the settings' one, typed as the M17 encoder takes it — an
/// address word or `@ALL` — and stored in capitals; empty is none.
#[test]
fn m17_destination_is_typed_and_checked() {
    use crate::screens::m17::addr_ok;
    assert!(addr_ok(b"@ALL") && addr_ok(b"@all"));
    assert!(addr_ok(b"VE7XYZ") && addr_ok(b"#ABC123") && addr_ok(b"VE7XYZ-9"));
    assert!(addr_ok(b"ABC DEF"));
    assert!(!addr_ok(b"") && !addr_ok(b"   ") && !addr_ok(b"VE7XYZ0ABC"));
    assert!(!addr_ok(b"VE7@X") && !addr_ok(b"#") && !addr_ok(b"VE7 XYZ!"));

    let mut t = T::new();
    t.app.set.m17_dst = crate::settings::Text::EMPTY;
    t.app.open(Dest::Text(crate::screens::text::TextFor::M17Dst));
    t.wait(100);
    t.tap(Key::Hash); // any text: # twice is the digits
    t.tap(Key::Hash);
    for d in b"1234567" {
        t.tap(Key::Digit(d - b'0'));
    }
    t.tap(Key::Menu);
    t.wait(100);
    assert_eq!(t.app.set.m17_dst.as_bytes(), b"1234567", "digits are an address too");
    // and the row in MENU 0 3 shows it
    t.app.go_home();
    t.app.open(Dest::Group(3));
    t.wait(100);
    let v = ui(&t);
    let menu = line_starting(&v, "screen Group");
    assert!(menu.contains("Settings group"), "{menu}");
    t.hold(Key::Menu); // its options, not needed: the list itself is read back by rows
    t.tap(Key::Exit);
}

/// DMR-1: the messages screen's writing page sends to the settings' talkgroup, and BACK there deletes as the text
/// editor's does.
#[test]
fn dmr_compose_sends_to_the_talkgroup() {
    let mut t = T::new();
    t.app.set.dmr_tg = 99;
    t.app.screen = Screen::Sms(Sms { mode: SmsEntry::DMR, page: COMPOSE, ..Sms::list(SmsEntry::DMR) });
    t.app.text.clear();
    t.wait(100);
    assert!(line_starting(&ui(&t), "sms ").contains("to=\"TG 99\""));
    t.tap(Key::Hash);
    t.tap(Key::Hash);
    t.tap(Key::Digit(1));
    t.tap(Key::Digit(2));
    assert_eq!(t.app.text.as_bytes(), b"12");
    t.tap(Key::Exit); // BACK deletes a character
    assert_eq!(t.app.text.as_bytes(), b"1");
    t.cmds();
    t.tap(Key::Menu);
    t.wait(100);
    let parts: Vec<_> = t.cmds().into_iter().filter(|c| matches!(c, RadioCmd::DigiSms(_))).collect();
    assert_eq!(parts, [RadioCmd::DigiSms(DigiSmsPart { part: 0, mode: SmsEntry::DMR, b: [1, b'1', 0, 0, 0] })]);
}

/// The list's page keys: a message over none, and the pages a screen returns to (LIST, READ, COMPOSE) — the state
/// names them for the readback and the simulators.
#[test]
fn the_pages_are_named() {
    let list = Sms::list(SmsEntry::M17);
    assert_eq!((list.page, list.mode, Sms::mode_name(list.mode)), (LIST, SmsEntry::M17, "M17"));
    assert_eq!(Sms::mode_name(SmsEntry::DMR), "DMR");
    assert_eq!(Sms { page: READ, ..list }.name(), "M17 message");
    assert_eq!(Sms { page: COMPOSE, ..list }.name(), "Write message");
    // The DMR settings page's state is its cell, and a cell past the four is the last (a damaged back stack)
    let s = DmrSetup { row: 200 };
    assert_eq!(s.name(), "DMR settings");
    assert_eq!(core::mem::size_of::<Sms>(), 12, "the SMS screen's state stays inside a Screen's 16 bytes");
}

/// The app on the sample store: real channels with defaults, and an in-RAM DMR table to edit and read back.
struct D {
    app: App,
    s: Sample,
    t: u32,
    live: LiveAll,
}

impl D {
    fn new() -> Self {
        let mut app = App::new(crate::tests::set(), crate::tests::alert());
        while app.pop_cmd().is_some() {}
        D { app, s: Sample::new(), t: 1000, live: LiveAll::default() }
    }

    fn press(&mut self, k: Key, hold: u32) {
        self.app.key_down(k, self.t, &self.s);
        let end = self.t + hold;
        while self.t < end {
            self.t += 10;
            self.app.tick(self.t, &self.live, &self.s);
        }
        self.app.key_up(k, self.t, &self.s);
        self.t += 50;
        self.app.tick(self.t, &self.live, &self.s);
    }

    fn tap(&mut self, k: Key) {
        self.press(k, 100);
    }

    fn hold(&mut self, k: Key) {
        self.press(k, 800);
    }

    fn wait(&mut self, ms: u32) {
        let end = self.t + ms;
        while self.t < end {
            self.t += 100;
            self.app.tick(self.t, &self.live, &self.s);
        }
    }

    fn open(&mut self, d: Dest) {
        self.app.open(d);
        self.t += 50;
        self.app.tick(self.t, &self.live, &self.s);
    }

    fn knob(&mut self, d: i8) {
        self.app.knob(d, self.t, &self.s);
    }

    fn cmds(&mut self) -> Vec<RadioCmd> {
        let mut v = Vec::new();
        while let Some(c) = self.app.pop_cmd() {
            v.push(c);
        }
        v
    }

    fn lines(&self) -> Vec<std::string::String> {
        let mut l = Line::new();
        let mut v = Vec::new();
        let mut i = 0;
        while uistate::line(&self.app, &self.s, &Device::default(), &self.live, i, &mut l) {
            v.push(std::string::String::from_utf8_lossy(l.as_bytes()).into_owned());
            i += 1;
        }
        v
    }

    fn texts(&mut self) -> Vec<std::string::String> {
        let mut l = Line::new();
        let mut v = Vec::new();
        let mut i = 0;
        while uistate::line_all(&mut self.app, &self.s, &Device::default(), &self.live, true, i, &mut l) {
            v.push(std::string::String::from_utf8_lossy(l.as_bytes()).into_owned());
            i += 1;
        }
        v
    }
}

fn dch(num: u16, cc: u8, ts: u8, tg: u32) -> DmrChannel {
    DmrChannel { num, cc, ts, tg }
}

/// DMR-1 (D27, chapter 28b): hold MENU on the DMR card, its Channels row opens the per-channel table: the list
/// shows the stored channels with their entry or "defaults"; OK edits CC, TS and TG in the DmrSetup pattern —
/// knob changes saved at once, OK types the talkgroup, # resets a cell — and BACK returns to the list.
#[test]
fn dmr_channels_journey() {
    // An entry on sample channel 11 (the sixth channel by number: 0,1,2,3,9,11,...): the rest have defaults.
    let mut h = D::new();
    assert!(h.s.request(Op::DmrChannel(dch(11, 7, 2, 91))));
    h.open(Dest::Dmr);
    h.hold(Key::Menu);
    assert_eq!(h.app.screen().name(), "Options");
    h.tap(Key::Digit(4)); // Channels
    h.wait(100);
    assert_eq!(h.app.screen().name(), "DMR channels");
    let v = h.lines();
    let l = line_starting(&v, "dmrch ");
    assert!(l.contains("page=\"list\"") && l.contains("n=21") && l.contains("num=0") && l.contains("entry=0"), "{l}");
    // The row for channel 0 says defaults (checked through the screen's drawn text below); move to channel 11.
    for _ in 0..5 {
        h.tap(Key::Down);
    }
    let v = h.lines();
    let l = line_starting(&v, "dmrch ");
    assert!(l.contains("sel=5") && l.contains("num=11") && l.contains("entry=1") && l.contains("cc=7") && l.contains("ts=2") && l.contains("tg=91"), "{l}");
    // OK opens the channel's editor on the colour code cell.
    h.tap(Key::Menu);
    h.wait(100);
    let v = h.lines();
    let l = line_starting(&v, "dmrch ");
    assert!(l.contains("page=\"edit\"") && l.contains("num=11") && l.contains("row=0") && l.contains("cc=7"), "{l}");
    // Knob: CC 7 -> 8, saved at once.
    h.knob(1);
    assert_eq!(h.s.dmr_channel(11), Some(dch(11, 8, 2, 91)));
    // ▶ Timeslot, knob round: TS 2 -> 1, saved.
    h.tap(Key::Right);
    let v = h.lines();
    assert!(line_starting(&v, "dmrch ").contains("row=1"), "{v:#?}");
    h.knob(1);
    assert_eq!(h.s.dmr_channel(11), Some(dch(11, 8, 1, 91)));
    // ▼ Talkgroup; OK types it (digits only).
    h.tap(Key::Down);
    assert!(line_starting(&h.lines(), "dmrch ").contains("row=2"));
    h.tap(Key::Menu);
    h.wait(100);
    assert_eq!(h.app.screen().name(), "Text entry");
    while !h.app.text.is_empty() {
        h.tap(Key::Exit);
    }
    for d in b"4242" {
        h.tap(Key::Digit(d - b'0'));
    }
    h.tap(Key::Menu);
    h.wait(100);
    assert_eq!(h.app.screen().name(), "DMR channels");
    assert_eq!(h.s.dmr_channel(11), Some(dch(11, 8, 1, 4242)));
    let v = h.lines();
    assert!(line_starting(&v, "dmrch ").contains("tg=4242"), "{v:#?}");
    // # puts the talkgroup back to the radio's default (1), saved; BACK returns to the list.
    h.tap(Key::Hash);
    assert_eq!(h.s.dmr_channel(11), Some(dch(11, 8, 1, 1)));
    h.tap(Key::Exit);
    h.wait(50);
    assert!(line_starting(&h.lines(), "dmrch ").contains("page=\"list\""));
    // The drawn list says defaults for a channel without an entry.
    h.open(Dest::DmrChannels);
    h.wait(100);
    let t = h.texts();
    assert!(t.iter().any(|l| l.starts_with("t ") && l.contains("defaults")), "{t:#?}");
}

/// DMR-1: a DMR short message sends the active channel's table entry (CC, TS, TG) in `DigiCfg`; a channel without
/// an entry (or a VFO) sends the radio's defaults. The compose destination and the card's defaults show the same
/// channel values.
#[test]
fn dmr_send_uses_the_channels_table_entry() {
    let mut h = D::new();
    h.app.radio.tx_built = true;
    h.app.set.dmr_id = 1_234_567;
    h.app.set.dmr_cc = 3;
    h.app.set.dmr_ts = 1;
    h.app.set.dmr_tg = 999;
    // Active slot A on sample channel 0, with a table entry.
    h.app.set_channel(0, 0, 0, &h.s);
    assert_eq!(h.app.slot(0).ch.map(|c| c.num), Some(0));
    assert!(h.s.request(Op::DmrChannel(dch(0, 7, 2, 4242))));

    // The card's before-a-burst values and foot come from the channel's entry.
    h.open(Dest::Dmr);
    h.wait(100);
    let t = h.texts();
    assert!(t.iter().any(|l| l.starts_with("t ") && l.contains("this channel")), "card foot: {t:#?}");
    let _ = h.cmds();

    // Compose: the destination is the channel's talkgroup.
    h.app.screen = Screen::Sms(Sms { mode: SmsEntry::DMR, page: COMPOSE, ..Sms::list(SmsEntry::DMR) });
    h.app.text.clear();
    h.wait(100);
    assert!(line_starting(&h.lines(), "sms ").contains("to=\"TG 4242\""));
    h.tap(Key::Hash);
    h.tap(Key::Hash);
    h.tap(Key::Digit(1));
    h.cmds();
    h.tap(Key::Menu);
    h.wait(100);
    let cmds = h.cmds();
    let cfg = |what: u8| -> u64 {
        cmds.iter()
            .find_map(|c| match c {
                RadioCmd::DigiCfg(x) if x.what == what => Some(x.value()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no DigiCfg {what} in {cmds:?}"))
    };
    assert_eq!(cfg(ferrite_core::msg::DigiCfg::DMR_TG), 4242, "the channel's TG");
    assert_eq!(cfg(ferrite_core::msg::DigiCfg::DMR_CC_TS), 7 | (2 << 4), "the channel's CC and TS");
    assert_eq!(cfg(ferrite_core::msg::DigiCfg::DMR_ID), 1_234_567, "the radio's ID");
    assert!(cmds.iter().any(|c| matches!(c, RadioCmd::DigiSend(m) if *m == SmsEntry::DMR)));

    // Active slot on sample channel 1, which has no entry: the radio's defaults go out.
    h.app.set_channel(0, 0, 1, &h.s);
    assert_eq!(h.app.slot(0).ch.map(|c| c.num), Some(1));
    h.app.screen = Screen::Sms(Sms { mode: SmsEntry::DMR, page: COMPOSE, ..Sms::list(SmsEntry::DMR) });
    h.app.text.clear();
    h.wait(100);
    assert!(line_starting(&h.lines(), "sms ").contains("to=\"TG 999\""));
    h.tap(Key::Hash);
    h.tap(Key::Hash);
    h.tap(Key::Digit(1));
    h.cmds();
    h.tap(Key::Menu);
    h.wait(100);
    let cmds = h.cmds();
    let cfg = |what: u8| -> u64 {
        cmds.iter()
            .find_map(|c| match c {
                RadioCmd::DigiCfg(x) if x.what == what => Some(x.value()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no DigiCfg {what} in {cmds:?}"))
    };
    assert_eq!(cfg(ferrite_core::msg::DigiCfg::DMR_TG), 999, "the default TG");
    assert_eq!(cfg(ferrite_core::msg::DigiCfg::DMR_CC_TS), 3 | (1 << 4), "the default CC and TS");
}

/// Chapter 28b: Tools keeps nine rows; row 9 is Digital voice, whose third-level list holds M17 (0 3 9 1) and
/// DMR (0 3 9 2). No item 10 remains.
#[test]
fn digital_voice_submenu_paths_and_keys() {
    use crate::screens::groups::{items, GROUP_ITEMS, SUBS};
    assert_eq!(GROUP_ITEMS[2].len(), 9, "Tools has nine rows");
    assert_eq!(items(3, 0).at(8).name(), "Digital voice");
    assert_eq!(items(3, 9).len(), 2);
    assert_eq!((items(3, 9).at(0).name(), items(3, 9).at(1).name()), ("M17", "DMR"));
    assert!(SUBS.iter().any(|((g, s), _)| (*g, *s) == (3, 9)));
    assert_eq!(crate::screens::nav::menu0(&[3, 9]), Some(Dest::Sub(3, 9)));
    assert_eq!(crate::screens::nav::menu0(&[3, 9, 1]), Some(Dest::M17));
    assert_eq!(crate::screens::nav::menu0(&[3, 9, 2]), Some(Dest::Dmr));
    assert_eq!(crate::screens::nav::menu0(&[3, 10]), None, "no invisible tenth item");

    let mut t = T::new();
    t.app.open(Dest::Group(3));
    t.wait(50);
    t.tap(Key::Digit(9));
    assert!(matches!(t.app.screen(), Screen::Group(g) if (g.g, g.sub, g.row) == (3, 9, 0)), "{:?}", t.app.screen());
    t.tap(Key::Digit(1));
    assert_eq!(t.app.screen().name(), "M17");
    t.tap(Key::Exit);
    assert!(matches!(t.app.screen(), Screen::Group(g) if (g.g, g.sub) == (3, 9)), "{:?}", t.app.screen());
    t.tap(Key::Digit(2));
    assert_eq!(t.app.screen().name(), "DMR");

    // The submenu rows show M17's destination and DMR's colour code/timeslot; a chosen target shows its label.
    t.app.go_home();
    t.app.open(Dest::Sub(3, 9));
    t.wait(50);
    let v = ui(&t);
    assert!(line_starting(&v, "row 1 ").contains("No destination"), "{v:#?}");
    assert!(line_starting(&v, "row 2 ").contains("CC 1, TS 1"), "{v:#?}");
    t.app.set.dmr_to_kind = crate::screens::dmr::TO_TG;
    t.app.set.dmr_tg = 4242;
    t.app.set.dmr_to_idx = 0xFF;
    let v = ui(&t);
    assert!(line_starting(&v, "row 2 ").contains("TG 4242"), "{v:#?}");
}

/// M17-2: the options page's Destination row shows the current destination and opens text entry from that value,
/// never from an earlier screen's text buffer (the DMR ID typed before, say).
#[test]
fn m17_destination_options_show_and_load_its_value() {
    let mut t = T::new();
    t.app.set.m17_dst = settings_text("VE7ABC");
    t.app.text.clear();
    for &c in b"1234567" {
        t.app.text.push(&[c]);
    }
    t.open(Dest::M17);
    t.hold(Key::Menu);
    assert_eq!(t.app.screen().name(), "Options");
    let v = ui(&t);
    assert!(line_starting(&v, "row 3 ").contains("\"VE7ABC\""), "{v:#?}");
    t.tap(Key::Digit(3));
    t.wait(50);
    assert_eq!(t.app.screen().name(), "Text entry");
    assert_eq!(t.app.text.as_bytes(), b"VE7ABC", "the settings' value, not the stale buffer");
    // Clearing and keeping stores the new destination.
    clear_entry(&mut t);
    assert_eq!(t.app.screen().name(), "Text entry");
    t.tap(Key::Hash);
    t.tap(Key::Hash); // digits
    for d in b"7654321" {
        t.tap(Key::Digit(d - b'0'));
    }
    t.tap(Key::Menu);
    t.wait(50);
    assert_eq!(t.app.set.m17_dst.as_bytes(), b"7654321");
    assert_eq!(t.app.screen().name(), "M17");
}

/// D26: the DMR settings grid's hints name OK Type on the two typed cells (DMR ID and talkgroup) and the knob on
/// colour code and timeslot; the foot says what OK types there.
#[test]
fn dmr_setup_hints_follow_the_cell() {
    let mut t = T::new();
    t.open(Dest::DmrSetup);
    let hints = |t: &T| t.app.screen().hints(&t.app).as_slice().to_vec();
    assert!(hints(&t).contains(&("OK", "Type")), "{:?}", hints(&t));
    t.tap(Key::Right); // row 1: colour code
    assert!(hints(&t).contains(&("Knob", "Change")), "{:?}", hints(&t));
    assert!(!hints(&t).contains(&("OK", "Type")), "{:?}", hints(&t));
    t.tap(Key::Down); // row 3: talkgroup
    assert!(hints(&t).contains(&("OK", "Type")), "{:?}", hints(&t));
    // OK on the talkgroup types it from the current value.
    t.tap(Key::Menu);
    t.wait(50);
    assert_eq!(t.app.screen().name(), "Text entry");
    assert_eq!(t.app.text.as_bytes(), b"1");
}

/// Chapter 28b: the DMR quick menu (hold * on a digital VFO/channel or the DMR card) picks a talkgroup/contact
/// from DMR_CONTACT or types an ID; the chosen target is used in DMR sends even over the channel's entry, and the
/// DMR card shows it.
#[test]
fn dmr_quick_target_picker_and_send() {
    let mut h = D::new();
    h.app.radio.tx_built = true;
    let mut name = ferrite_ui::text::Buf::<16>::new();
    name.set(b"Local");
    assert!(h.s.request(Op::DmrContact(3, DmrContact { kind: 1, id: 9, name })));
    let mut name = ferrite_ui::text::Buf::<16>::new();
    name.set(b"Alice");
    assert!(h.s.request(Op::DmrContact(5, DmrContact { kind: 0, id: 1_234_567, name })));

    // The DMR card's quick menu: Target -> picker -> Local.
    h.open(Dest::Dmr);
    h.hold(Key::Star);
    assert_eq!(h.app.screen().name(), "Options");
    let v = h.lines();
    assert!(line_starting(&v, "row 1 ").contains("\"Defaults\""), "{v:#?}");
    h.tap(Key::Digit(1)); // opens the picker
    h.wait(50);
    assert_eq!(h.app.screen().name(), "DMR contacts");
    let v = h.lines();
    assert!(line_starting(&v, "dmrcontacts ").contains("sel=3"), "{v:#?}");
    h.tap(Key::Menu); // picks Local, back to the quick menu
    h.wait(50);
    assert_eq!(h.app.screen().name(), "Options");
    assert_eq!((h.app.set.dmr_to_kind, h.app.set.dmr_tg, h.app.set.dmr_to_idx), (crate::screens::dmr::TO_TG, 9, 3));
    let v = h.lines();
    assert!(line_starting(&v, "row 1 ").contains("\"Local\""), "{v:#?}");
    h.tap(Key::Exit); // back to the DMR card
    let t = h.texts();
    assert!(t.iter().any(|l| l.starts_with("t ") && l.contains("Local")), "the card shows the target: {t:#?}");
    assert!(t.iter().any(|l| l.starts_with("t ") && l.contains("Target: Local")), "the card's foot: {t:#?}");

    // A channel's DMR entry gives CC and TS; the selected target overrides its talkgroup, in the card and the send.
    h.app.set.dmr_id = 1_234_567;
    h.app.set_channel(0, 0, 0, &h.s);
    assert!(h.s.request(Op::DmrChannel(dch(0, 7, 2, 4242))));
    h.open(Dest::Dmr);
    h.wait(50);
    let t = h.texts();
    assert!(t.iter().any(|l| l.starts_with("t ") && l.contains("Local")), "{t:#?}");
    h.app.screen = Screen::Sms(Sms { mode: SmsEntry::DMR, page: COMPOSE, ..Sms::list(SmsEntry::DMR) });
    h.app.text.clear();
    h.wait(50);
    assert!(line_starting(&h.lines(), "sms ").contains("to=\"Local\""), "{:?}", h.lines());
    h.tap(Key::Digit(1));
    h.cmds();
    h.tap(Key::Menu);
    h.wait(50);
    let cmds = h.cmds();
    let cfg = |what: u8| -> u64 {
        cmds.iter()
            .find_map(|c| match c {
                RadioCmd::DigiCfg(x) if x.what == what => Some(x.value()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no DigiCfg {what} in {cmds:?}"))
    };
    assert_eq!(cfg(ferrite_core::msg::DigiCfg::DMR_TG), 9, "the chosen target, not the channel's TG");
    assert_eq!(cfg(ferrite_core::msg::DigiCfg::DMR_CC_TS), 7 | (2 << 4), "the channel's CC and TS stay");
    assert_eq!(cfg(ferrite_core::msg::DigiCfg::DMR_ID), 1_234_567);

    // Choosing the private contact by its row: ID and name follow it.
    h.open(Dest::Dmr);
    h.hold(Key::Star);
    h.tap(Key::Digit(1));
    h.wait(50);
    h.knob(1); // next shown contact: Alice at index 5
    h.tap(Key::Menu);
    h.wait(50);
    assert_eq!((h.app.set.dmr_to_kind, h.app.set.dmr_tg, h.app.set.dmr_to_idx), (crate::screens::dmr::TO_CONTACT, 1_234_567, 5));
    h.tap(Key::Exit);

    // Type ID from the quick menu: a typed 4242 is the target, with no contact name.
    h.hold(Key::Star);
    h.tap(Key::Digit(2));
    h.wait(50);
    assert_eq!(h.app.screen().name(), "Text entry");
    for d in b"4242" {
        h.tap(Key::Digit(d - b'0'));
    }
    h.tap(Key::Menu);
    h.wait(50);
    assert_eq!((h.app.set.dmr_to_kind, h.app.set.dmr_tg, h.app.set.dmr_to_idx), (crate::screens::dmr::TO_ID, 4242, 0xFF));
    assert_eq!(h.app.screen().name(), "DMR");
    let t = h.texts();
    assert!(t.iter().any(|l| l.starts_with("t ") && l.contains("ID 4242")), "{t:#?}");
    assert!(t.iter().any(|l| l.starts_with("t ") && l.contains("Target: ID 4242")), "{t:#?}");
}

/// Chapter 28b: the M17 quick menu (hold * on an M17 VFO/channel or the M17 card) offers Destination, Messages
/// and Write a message; the card hints offer * Quick; PTT on the quick menu does not key.
#[test]
fn m17_quick_menu_rows_and_destination() {
    let mut t = T::new();
    t.app.set.m17_dst = settings_text("VE7ABC");
    t.open(Dest::M17);
    t.hold(Key::Star);
    assert_eq!(t.app.screen().name(), "Options");
    let v = ui(&t);
    assert!(line_starting(&v, "row 1 ").contains("\"Destination\"") && line_starting(&v, "row 1 ").contains("\"VE7ABC\""), "{v:#?}");
    assert!(v.iter().any(|l| l.starts_with("row 2 ") && l.contains("\"Messages\"")), "{v:#?}");
    assert!(v.iter().any(|l| l.starts_with("row 3 ") && l.contains("\"Write a message\"")), "{v:#?}");
    // PTT is refused quietly on the quick menu.
    let s = store();
    let now = t.t;
    t.app.key_down(Key::PTT, now, &s);
    t.app.tick(now + 20, &t.live, &s);
    assert_eq!(t.app.screen().name(), "Options");
    t.app.key_up(Key::PTT, now + 100, &s);
    // Destination opens text entry with the current destination.
    t.tap(Key::Digit(1));
    t.wait(50);
    assert_eq!(t.app.screen().name(), "Text entry");
    assert_eq!(t.app.text.as_bytes(), b"VE7ABC");
    t.tap(Key::Exit); // deletes
    t.tap(Key::Menu); // keep
    assert_eq!(t.app.set.m17_dst.as_bytes(), b"VE7AB");
}

/// The contacts picker always has the Type ID row, so an empty DMR_CONTACT table can still be typed into.
#[test]
fn dmr_contacts_picker_has_type_id_without_contacts() {
    let mut h = D::new();
    h.open(Dest::Dmr);
    h.hold(Key::Star);
    h.tap(Key::Digit(1));
    h.wait(50);
    assert_eq!(h.app.screen().name(), "DMR contacts");
    let t = h.texts();
    assert!(t.iter().any(|l| l.starts_with("t ") && l.contains("Type ID...")), "{t:#?}");
    h.tap(Key::Hash);
    assert_eq!(h.app.screen().name(), "Text entry");
}
