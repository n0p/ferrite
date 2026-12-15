//! M17 and DMR short messages (chapter 28b, M17-1, M17-2, DMR-1; C20, C21): the eight the Radio task keeps,
//! newest first, one mode's at a time; one of them read whole, with the marks it came with (waiting to go, kept
//! cut); and writing one, a few characters a [`RadioCmd::DigiSms`] part.
//!
//! A message written here goes into the Radio task's ring as [`SmsEntry::PENDING`] parts, then as its mode's
//! settings ([`RadioCmd::DigiCfg`]), the transmit plan and [`RadioCmd::DigiSend`]: in a transmit build the Radio
//! task keys, plays the mode's burst on DAC1 and marks it sent; in a receive-only build the toast says plainly
//! that nothing will be sent. The text is the App's one text buffer (`app.text`, 16 characters), as the multi-tap
//! editor's is: writing a message costs the App no buffer of its own.
//!
//! List: ▲▼ and the knob move, OK reads, hold MENU the options, BACK back. A message: ◀▶ the newer and older one,
//! OK writes a new one, BACK the list. Writing: digits multi-tap, # case, * space, BACK deletes (and leaves when
//! empty), OK queues and sends the parts.

use super::lists::*;
use super::shared::*;
use super::{Cx, Hints, View};
use crate::chan::ChannelStore;
use crate::hints;
use crate::keys::{KeyEvent, Press};
use crate::{App, Screen};
use ferrite_core::keys::Key;
use ferrite_core::digitx::{addr_value, m17_address};
use ferrite_core::msg::{Device, DigiCfg, DigiSmsPart, LiveAll, RadioCmd, SmsEntry, SMS_TEXT};
use ferrite_ui::assets::*;
use ferrite_ui::gfx::*;
use ferrite_ui::panel::Panel;
use ferrite_ui::text::Buf;
use ferrite_ui::widgets as w;
use ufmt::uwrite;

/// The list page.
pub const LIST: u8 = 0;
/// One message, read whole.
pub const READ: u8 = 1;
/// Writing one.
pub const COMPOSE: u8 = 2;
/// The mode's value as [`Sms::mode`] holds it: M17's, as [`SmsEntry::M17`] names it.
pub const M17_MODE: u8 = SmsEntry::M17;
/// DMR's, as [`SmsEntry::DMR`] names it.
pub const DMR_MODE: u8 = SmsEntry::DMR;

/// The text a message written here may have: the App's one text buffer (the ring keeps 32 of a received one).
pub const WRITE_MAX: usize = 16;
/// Multi-tap's window, in the App's clock's units (`text::TAP_MS` / 64).
const TAP: u16 = (super::text::TAP_MS / 64) as u16;
/// The list's rows: compact two-line rows, ten to a page (the ring's eight fit whole).
const VIS: u16 = ROWS2C;

/// The SMS screens' state: one mode's messages, the page, and the multi-tap of a message being written.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Sms {
    /// [`SmsEntry::M17`] or [`SmsEntry::DMR`].
    pub mode: u8,
    /// [`LIST`], [`READ`] or [`COMPOSE`].
    pub page: u8,
    /// How many of this mode's messages the ring holds, counted each tick: the ring is the Radio task's, and a
    /// key is handled without the snapshot, so the screen keeps the count, never the messages.
    pub n: u8,
    pub cur: Cursor,
    /// Writing: 0 capitals, 1 lower case, 2 digits (# cycles).
    pub case: u8,
    /// The last multi-tap key (its digit + 1, 0 none), the place on it, and when (the App's clock / 64).
    pub key: u8,
    pub taps: u8,
    pub at: u16,
}

crate::screens::shared::mix_fields!(Sms { mode, page, n, cur, case, key, taps, at });

impl Sms {
    /// The list of `mode`'s messages, from the top.
    pub fn list(mode: u8) -> Sms {
        Sms { mode, page: LIST, n: 0, cur: Cursor::default(), case: 0, key: 0, taps: 0, at: 0 }
    }

    /// The mode's name, as the tag and the titles say it.
    pub fn mode_name(mode: u8) -> &'static str {
        if mode == SmsEntry::DMR { "DMR" } else { "M17" }
    }

    /// The destination a message written here goes to, as the settings or the active channel's table entry have
    /// it: M17's default destination (empty: none set), or DMR's chosen target or talkgroup.
    pub(crate) fn destination(self, app: &App, store: &impl ChannelStore) -> Buf<16> {
        let mut b = Buf::<16>::new();
        if self.mode == SmsEntry::DMR {
            let mut t = Buf::<24>::new();
            if super::dmr::target_write_store(app.set, store, &mut t) {
                b.set(t.as_bytes());
            } else {
                let _ = uwrite!(b, "TG {}", super::dmr::active_dmr(app, store).tg);
            }
        } else {
            b.push(app.set.m17_dst.as_bytes());
        }
        b
    }

    /// The ring's index of this mode's `k`th message, newest first.
    fn at(live: &LiveAll, mode: u8, k: u16) -> Option<usize> {
        (0..live.digi.sms.len()).filter(|&i| live.digi.sms.get(i).is_some_and(|e| e.mode == mode)).nth(k as usize)
    }

    /// How many of the ring's messages are this mode's.
    fn count(live: &LiveAll, mode: u8) -> u8 {
        (0..live.digi.sms.len()).filter(|&i| live.digi.sms.get(i).is_some_and(|e| e.mode == mode)).count() as u8
    }

    /// The message read, or the one just written.
    fn here(self, live: &LiveAll) -> Option<&SmsEntry> {
        live.digi.sms.get(Self::at(live, self.mode, self.cur.sel)?)
    }

    /// Its text, made safe to draw (a damaged frame's bytes read as spaces).
    pub(crate) fn text(e: &SmsEntry, b: &mut Buf<SMS_TEXT>) {
        b.clear();
        for &c in e.text() {
            b.push(&[if (0x20..0x7F).contains(&c) { c } else { b' ' }]);
        }
    }

    /// Where a message came from: M17's callsign, or DMR's subscriber ID.
    pub(crate) fn from_text(e: &SmsEntry, b: &mut Buf<16>) {
        b.clear();
        if e.mode == SmsEntry::DMR {
            if e.id != 0 {
                let _ = uwrite!(b, "ID {}", e.id);
            }
        } else {
            b.push(e.from.as_str().as_bytes());
        }
    }

    /// When it came: the clock's time, or how long ago (the lists' rule).
    fn when(e: &SmsEntry, app: &App, dev: &Device, b: &mut Buf<12>) {
        if e.at == 0 {
            b.set(b"--:--");
            return;
        }
        let age = (app.now / 1000).wrapping_sub(e.at as u32);
        if dev.clock_min.is_some() {
            clock_text(dev.clock_min, age, b);
        } else {
            age_text(age, b);
        }
    }

    /// Writing one, from an empty text.
    fn composing(self, app: &mut App) -> Screen {
        app.text.clear();
        Screen::Sms(Sms { page: COMPOSE, case: 0, key: 0, taps: 0, at: 0, ..self })
    }

    /// OK while writing: the text goes to the Radio task's ring as [`RadioCmd::DigiSms`] parts (a message that is
    /// **pending** until it goes out), then its mode's settings ([`RadioCmd::DigiCfg`]), the transmit plan and
    /// [`RadioCmd::DigiSend`]. A receive-only build says so plainly and sends nothing; nothing written or no
    /// destination is refused and said so.
    fn send(self, app: &mut App, store: &impl ChannelStore) -> Screen {
        let mode = self.mode;
        let t = app.text.as_bytes();
        if t.is_empty() {
            app.show_toast(b"Nothing written", b"type the message", false);
            return Screen::Sms(self);
        }
        if mode != SmsEntry::DMR && app.set.m17_dst.is_empty() {
            app.show_toast(b"No destination", b"M17 options", false);
            return Screen::Sms(self);
        }
        if mode != SmsEntry::DMR && core::str::from_utf8(app.set.m17_dst.as_bytes()).ok().and_then(m17_address).is_none() {
            app.show_toast(b"Bad destination", b"M17 options", false);
            return Screen::Sms(self);
        }
        // Part 0: the length and the first four characters; each part after it five more (M17-1).
        let (mut part, mut i) = (0u8, 0usize);
        loop {
            let mut b = [0u8; 5];
            if part == 0 {
                b[0] = t.len().min(WRITE_MAX) as u8;
                let k = t.len().min(DigiSmsPart::FIRST);
                b[1..1 + k].copy_from_slice(&t[..k]);
                i = k;
            } else {
                let k = (t.len() - i).min(DigiSmsPart::REST);
                b[..k].copy_from_slice(&t[i..i + k]);
                i += k;
            }
            app.out.push(RadioCmd::DigiSms(DigiSmsPart { part, mode, b }));
            if i >= t.len() {
                break;
            }
            part = part.saturating_add(1);
        }
        app.text.clear();
        if !app.radio.tx_built {
            app.toast_t(b"No TX", txt!("no TX in this build"));
            return Screen::Sms(Sms { page: LIST, n: 0, cur: Cursor::default(), case: 0, key: 0, taps: 0, at: 0, ..self });
        }
        // The mode's settings, just before the send: DMR ID, talkgroup and colour code/timeslot (the active
        // channel's table entry when it has one, else the radio's defaults); M17 source and destination. The source
        // callsign falls back to N0CALL when none is set or it isn't an M17 address.
        if mode == SmsEntry::DMR {
            let d = super::dmr::active_dmr(app, store);
            app.out.push(RadioCmd::DigiCfg(DigiCfg::pack(DigiCfg::DMR_ID, app.set.dmr_id as u64)));
            app.out.push(RadioCmd::DigiCfg(DigiCfg::pack(DigiCfg::DMR_TG, d.tg as u64)));
            let cc_ts = (d.cc.min(15) as u64) | ((d.ts.clamp(1, 2) as u64) << 4);
            app.out.push(RadioCmd::DigiCfg(DigiCfg::pack(DigiCfg::DMR_CC_TS, cc_ts)));
        } else {
            let src = core::str::from_utf8(app.set.callsign.as_bytes()).ok().and_then(m17_address);
            let src = src.or_else(|| m17_address("N0CALL")).expect("N0CALL is an M17 address");
            let dst = core::str::from_utf8(app.set.m17_dst.as_bytes()).ok().and_then(m17_address).expect("checked above");
            app.out.push(RadioCmd::DigiCfg(DigiCfg::pack(DigiCfg::M17_SRC, addr_value(&src))));
            app.out.push(RadioCmd::DigiCfg(DigiCfg::pack(DigiCfg::M17_DST, addr_value(&dst))));
        }
        // The transmit plan (the UI's checks: frequency, region, Extend TX), then the send itself.
        let slot = app.active;
        let region = ferrite_core::txplan::Region::ALL.iter().position(|&r| r == app.set.tx_region()).unwrap_or(0) as u8;
        app.out.push(RadioCmd::TxPlan { tx: super::transmit::tx_freq(app, slot), region, extend: app.set.extend_tx, confirmed: false });
        app.out.push(RadioCmd::DigiSend(mode));
        app.toast_t(b"Sending", txt!("over the air"));
        Screen::Sms(Sms { page: LIST, n: 0, cur: Cursor::default(), case: 0, key: 0, taps: 0, at: 0, ..self })
    }

    /// A digit while writing: the next letter of its key, or the next one on it within [`TAP`] (KEY-12).
    fn tap(self, app: &mut App, k: u8) -> Sms {
        let mut s = self;
        let set = super::text::legend(s.case.min(2), k);
        let now = (app.now / 64) as u16;
        let again = s.key == k + 1 && now.wrapping_sub(s.at) < TAP && !app.text.is_empty();
        let (i, c) = super::text::letter(set, if again { s.taps as usize + 1 } else { 0 }, &Some);
        s.taps = i;
        if again {
            super::text::delete(&mut app.text);
            app.text.push(&[c]);
        } else if app.text.len() < WRITE_MAX {
            app.text.push(&[c]);
        } else {
            app.toast_t(b"Message full", txt!("16 characters at most"));
        }
        s.key = k + 1;
        s.at = now;
        s
    }

    /// The list (C20, C21): this mode's messages, newest first.
    fn render_list(self, app: &mut App, lcd: &mut impl Panel, cx: &Cx<impl ChannelStore>) {
        app.page(lcd, (self.mode, LIST));
        let n = self.n as u16;
        let all = |_: u16| true;
        let top = LIST_Y;
        let mut l = Buf::<32>::new();
        let _ = uwrite!(l, "{} message{}", n, if n == 1 { "" } else { "s" });
        app.list_head(lcd, l.as_bytes(), Self::mode_name(self.mode).as_bytes());
        let rows = self.cur.rows(n, VIS, &all, |row, i| {
            let Some(e) = self.here_at(cx.live, i) else { return };
            let mut tag = Buf::<8>::new();
            tag.set(Self::mode_name(e.mode).as_bytes());
            let (mut from, mut when, mut text, mut mark) = (Buf::<16>::new(), Buf::<12>::new(), Buf::<SMS_TEXT>::new(), Buf::<8>::new());
            Self::from_text(e, &mut from);
            Self::when(e, app, cx.dev, &mut when);
            Self::text(e, &mut text);
            // The mark a written message carries (M17-1): it waits, nothing keyed up. A long one kept cut says so.
            if e.pending() {
                mark.set(b"TX");
            } else if e.sent() {
                mark.set(b"sent");
            } else if e.cut() {
                mark.set(b"cut");
            }
            let r = Row2 {
                tag: tag.as_bytes(),
                title: from.as_bytes(),
                right: when.as_bytes(),
                sub: text.as_bytes(),
                sub_right: mark.as_bytes(),
                sub_c: if e.pending() || e.cut() { AMBER } else if e.sent() { GREEN } else { 0 },
                tag_w: 26,
                selected: i == self.cur.sel,
                compact: true,
                ..Row2::default()
            };
            if app.dirty(R_ROW + row, Mix::new().h(&r).get() ^ top as u32) {
                row2(lcd, top + row as i32 * ROW2C_H, &r, app.cue());
            }
        });
        app.rows_end_at(lcd, rows, VIS, top, ROW2C_H);
        let more = self.cur.more(n, VIS, rows, &all);
        app.scroll_cue(lcd, (0, VIS as usize), top, VIS as i32 * ROW2C_H, more, self.cur.top as u32, VIS as u32, n as u32);
        if n == 0 {
            app.empty(lcd, b"No messages yet", b"They keep here as they're heard");
        }
    }

    /// [`Sms::here`] at list position `i`.
    fn here_at(self, live: &LiveAll, i: u16) -> Option<&SmsEntry> {
        live.digi.sms.get(Self::at(live, self.mode, i)?)
    }

    /// One message read whole (C6's shape for the two digital modes): where from, when, the marks it came with,
    /// and its text.
    fn render_read(self, app: &mut App, lcd: &mut impl Panel, cx: &Cx<impl ChannelStore>) {
        app.page(lcd, (self.mode, READ, self.cur.sel));
        let Some(e) = self.here(cx.live) else {
            return app.empty(lcd, b"No such message", b"The list changed");
        };
        let (mut from, mut when, mut text) = (Buf::<16>::new(), Buf::<12>::new(), Buf::<SMS_TEXT>::new());
        Self::from_text(e, &mut from);
        Self::when(e, app, cx.dev, &mut when);
        Self::text(e, &mut text);
        let who: &[u8] = if from.is_empty() { b"Unknown" } else { from.as_bytes() };
        if app.dirty(R_TOP, Mix::new().h(&who).h(&when).h(&self.mode).get()) {
            ferrite_ui::canvas::banded(lcd, 0, 20, 240, 44, BG, |lcd| {
                lcd.text4(8, 42, w::fit(who, &UI_15B, 170), &UI_15B, TEXT, BG);
                let ww = text4_width(when.as_bytes(), &UI_12);
                lcd.text4(232 - ww, 40, when.as_bytes(), &UI_12, SUB, BG);
                lcd.fill(0, 63, 240, 1, LINE);
            });
            super::parts::path_chip(lcd, 8, 66, Self::mode_name(self.mode).as_bytes(), BG);
        }
        // The text, wrapped; then its state, never "sent": a written one has no transmission (M17-1).
        let mut state = Buf::<40>::new();
        let col = if e.pending() {
            state.set(b"TX pending: no transmission yet");
            AMBER
        } else if e.sent() {
            state.set(b"Sent");
            GREEN
        } else if e.cut() {
            state.set(b"Kept cut: longer than 32");
            AMBER
        } else {
            state.set(b"Received");
            SUB
        };
        app.kv(lcd, 0, 92, 22, &w::KV_STATUS, b"State", state.as_bytes(), col, false);
        if app.dirty(R_NOTE, Mix::new().h(&text).get()) {
            ferrite_ui::canvas::banded(lcd, 0, 118, 240, 170, BG, |lcd| {
                if text.is_empty() {
                    lcd.text4(8, 140, b"No text", &UI_12, DIM, BG);
                }
                super::parts::wrap(lcd, 8, 224, 140, 20, 8, text.as_bytes(), &UI_12, TEXT, BG);
            });
        }
    }

    /// Writing one: the destination (the settings' or the active channel's), the text, its count, and the keypad's
    /// rules.
    fn render_compose(self, app: &mut App, lcd: &mut impl Panel, cx: &Cx<impl ChannelStore>) {
        app.page(lcd, (self.mode, COMPOSE));
        let dest = self.destination(app, cx.store);
        let (dtext, dcol): (&[u8], u16) = if dest.is_empty() {
            (b"None: set it in the options", AMBER)
        } else {
            (dest.as_bytes(), TEXT)
        };
        if app.dirty(R_TOP, Mix::new().h(&dtext).h(&self.mode).get()) {
            ferrite_ui::canvas::banded(lcd, 0, 20, 240, 28, BG, |lcd| {
                let mut h = Buf::<24>::new();
                h.push(b"Write ");
                h.push(Self::mode_name(self.mode).as_bytes());
                lcd.text4(8, 41, h.as_bytes(), &UI_15B, TEXT, BG);
                lcd.fill(0, 47, 240, 1, LINE);
            });
            w::field(lcd, 8, 224, 52, 70, 66, b"To", const { &w::st(&UI_12, SUB, BG, Align::Left) });
            w::field(lcd, 40, 192, 52, 70, 66, w::fit(dtext, &UI_12B, 190), &w::st(&UI_12B, dcol, BG, Align::Left));
        }
        let t = app.text;
        if app.dirty(R_SUB, Mix::new().h(&t).h(&self.case).get()) {
            super::forms::field_box(lcd, 8, 78, 224, 44, b"", t.as_bytes(), true, true);
            let mut c = Buf::<12>::new();
            let _ = uwrite!(c, "{}/{}", t.len(), WRITE_MAX);
            w::field(lcd, 8, 100, 126, 142, 138, c.as_bytes(), const { &w::st(&UI_12, SUB, BG, Align::Left) });
            w::tag(lcd, 232, 126, super::text::MODES[self.case.min(2) as usize].as_bytes(), BLUE, BG);
        }
        let tip = if self.mode == SmsEntry::DMR {
            txt!("Tap a key again for its next letter; # case, * space. OK queues it and sends it as DMR short data.")
        } else {
            txt!("Tap a key again for its next letter; # case, * space. OK queues it and sends the M17 message.")
        };
        if app.dirty(R_HELP, Mix::new().h(&tip.0).h(&self.mode).get()) {
            super::forms::para(lcd, 8, 150, 224, 4, 17, crate::text::load(tip).as_bytes(), &UI_12, SUB, BG);
        }
    }
}

impl View for Sms {
    fn name(self) -> &'static str {
        match self.page {
            READ if self.mode == SmsEntry::DMR => "DMR message",
            READ => "M17 message",
            COMPOSE => "Write message",
            _ if self.mode == SmsEntry::DMR => "DMR messages",
            _ => "M17 messages",
        }
    }

    fn title(self, _: &App, b: &mut Buf<10>) {
        b.set(match self.page {
            COMPOSE => b"Write".as_slice(),
            _ if self.mode == SmsEntry::DMR => b"DMR SMS",
            _ => b"M17 SMS",
        });
    }

    fn mockup(self) -> Option<&'static str> {
        None
    }

    fn options(self, app: &mut App) -> bool {
        if self.page != LIST {
            return false;
        }
        app.open_screen(if self.mode == SmsEntry::DMR { super::opts::Of::Dmr } else { super::opts::Of::M17 }.screen());
        true
    }

    fn own_arrows(self) -> bool {
        self.page != COMPOSE
    }

    fn key(self, app: &mut App, e: KeyEvent, store: &impl ChannelStore) {
        use Press::*;
        let mut s = self;
        match (self.page, e.key, e.press) {
            // The list: ▲▼ and the knob move, OK reads (C20, C21).
            (LIST, Key::Up | Key::Down, Short | Repeat) => {
                self.knob(app, if e.key == Key::Up { -1 } else { 1 }, store);
                return;
            }
            (LIST, Key::Menu, Short) if self.n > 0 => {
                app.text.clear();
                app.screen = Screen::Sms(Sms { page: READ, key: 0, ..self });
                return;
            }
            // One message: ◀▶ the newer and the older; OK writes a new one.
            (READ, Key::Left | Key::Right, Short | Repeat) if self.n > 0 => {
                let n = self.n as i32;
                let sel = (self.cur.sel as i32 + if e.key == Key::Left { -1 } else { 1 }).rem_euclid(n) as u16;
                app.screen = Screen::Sms(Sms { cur: Cursor { sel, top: self.cur.top }, ..self });
                return;
            }
            (READ, Key::Menu, Short) => {
                app.screen = self.composing(app);
                return;
            }
            (COMPOSE, Key::Digit(k), Short) => s = self.tap(app, k),
            (COMPOSE, Key::Hash, Short) => {
                s.case = (s.case + 1) % 3;
                s.key = 0;
            }
            (COMPOSE, Key::Star, Short) if app.text.len() < WRITE_MAX => {
                app.text.push(b" ");
                s.key = 0;
            }
            // BACK deletes a character, and with nothing before it goes back to the list (never home: the page is
            // the same screen's)
            (COMPOSE, Key::Exit, Short) if app.text.is_empty() => {
                app.screen = Screen::Sms(Sms { page: LIST, key: 0, ..s });
                return;
            }
            (COMPOSE, Key::Exit, Short) => {
                super::text::delete(&mut app.text);
                s.key = 0;
            }
            // BACK on a message is the list it came from (the same screen's page, so not `App::back`)
            (READ, Key::Exit, Short) => {
                app.screen = Screen::Sms(Sms { page: LIST, key: 0, ..s });
                return;
            }
            (COMPOSE, Key::Menu, Short) => {
                app.screen = self.send(app, store);
                return;
            }
            (_, Key::Exit, Short) => return app.back(),
            _ => {}
        }
        app.screen = Screen::Sms(s);
    }

    fn knob(self, app: &mut App, d: i32, _: &impl ChannelStore) {
        if self.page == LIST {
            let n = self.n as u16;
            let cur = self.cur.step(d, n, VIS, &|_| true);
            app.screen = Screen::Sms(Sms { cur, ..self });
        }
    }

    fn tick(self, app: &mut App, live: &LiveAll) {
        // The ring is the Radio task's: the count and the selection's clamp come from it here, so a key (which
        // has no snapshot) walks the list it was drawn with.
        let n = Self::count(live, self.mode);
        let n16 = n as u16;
        let mut cur = self.cur;
        if cur.sel >= n16 {
            cur.sel = n16.saturating_sub(1);
        }
        let cur = cur.shown(n16, VIS, &|_| true);
        if n != self.n || cur != self.cur {
            app.screen = Screen::Sms(Sms { n, cur, ..self });
        }
    }

    fn render(self, app: &mut App, lcd: &mut impl Panel, cx: &Cx<impl ChannelStore>) {
        match self.page {
            READ => self.render_read(app, lcd, cx),
            COMPOSE => self.render_compose(app, lcd, cx),
            _ => self.render_list(app, lcd, cx),
        }
    }

    fn hints(self, _: &App) -> Hints {
        match self.page {
            READ => hints!(LR "Newer/older", "OK" "Write", "BACK" "List"),
            COMPOSE => hints!("#" "Case", "OK" "Queue", "BACK" "Delete"),
            _ => hints!("OK" "Read", "Hold MENU" "More", "BACK" "Back"),
        }
    }
}
