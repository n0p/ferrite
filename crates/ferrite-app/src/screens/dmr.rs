//! DMR (MENU 0 3 10; chapter 28b, DMR-1, DMR-2; B28): the last burst the Tier II decoder heard — its colour
//! code, timeslot, talkgroup or contact, the source subscriber ID, what kind it was, how sure the bits were, how
//! many were put right and how long ago — and the settings page behind it (D26: the ID, colour code, timeslot and
//! talkgroup a channel works with).
//!
//! The per-channel table is not built yet (the store's region is a later wave), so a channel's CC, TS and TG are
//! the settings' defaults, and the card says so at its foot. The card reads the Radio task's snapshot
//! ([`ferrite_core::msg::LiveAll::digi`]): nothing here grows the App.
//!
//! Card: OK the messages (C21), hold MENU the options. Settings: ▲▼◀▶ pick a cell, the knob changes it, OK types
//! the ID or the talkgroup, # puts a cell back to its default, BACK is done.

use super::shared::*;
use super::table::{Ctx, Table, Val};
use super::{Cx, Hints, View};
use crate::chan::ChannelStore;
use crate::hints;
use crate::keys::{KeyEvent, Press};
use crate::settings::Settings;
use crate::{App, Screen};
use ferrite_core::keys::Key;
use ferrite_core::msg::{SmsEntry, DMR_KINDS};
use ferrite_ui::assets::*;
use ferrite_ui::gfx::*;
use ferrite_ui::panel::Panel;
use ferrite_ui::text::Buf;
use ferrite_ui::widgets as w;
use ufmt::uwrite;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Dmr;

/// The card's rows, in the manual's order (chapter 28b).
const ROWS: [(&str, Val<()>); 9] = [
    ("Colour code", cc),
    ("Timeslot", slot),
    ("Talkgroup", tg),
    ("From", from),
    ("Type", kind),
    ("Confidence", confidence),
    ("Fixed", fixed),
    ("Bursts", bursts),
    ("Last", last),
];

/// Nothing heard yet: a dash, dimmed.
fn dash(b: &mut Buf<40>) -> u16 {
    b.set(b"-");
    DIM
}

/// A 24-bit subscriber ID or talkgroup, as sent.
fn id_text(v: u32, b: &mut Buf<40>) -> u16 {
    if v == 0 {
        return dash(b);
    }
    let _ = uwrite!(b, "{}", v);
    TEXT
}

/// The colour code the last burst carried; before one is heard, the one the settings work with (DMR-1: the
/// per-channel table comes later, so the channel's CC is the default).
fn cc(c: &Ctx<'_, ()>, b: &mut Buf<40>) -> u16 {
    let m = &c.live.digi.dmr;
    let (v, heard) = if m.at == 0 { (c.app.set.dmr_cc, false) } else { (m.cc, true) };
    let _ = uwrite!(b, "{}", v.min(15));
    if heard { TEXT } else { SUB }
}

/// The TDMA channel its CACH named: 1 or 2, and "?" for a mobile station's burst, which has no CACH.
fn slot(c: &Ctx<'_, ()>, b: &mut Buf<40>) -> u16 {
    let m = &c.live.digi.dmr;
    if m.at == 0 {
        let _ = uwrite!(b, "{}", c.app.set.dmr_ts.clamp(1, 2));
        return SUB;
    }
    if m.slot == 0 {
        b.set(b"?");
        return DIM;
    }
    let _ = uwrite!(b, "{}", m.slot);
    TEXT
}

/// The talkgroup of a group call, or the contact called; the setting's before any burst.
fn tg(c: &Ctx<'_, ()>, b: &mut Buf<40>) -> u16 {
    let m = &c.live.digi.dmr;
    if m.at == 0 {
        return id_text(c.app.set.dmr_tg, b);
    }
    id_text(m.tg, b)
}

fn from(c: &Ctx<'_, ()>, b: &mut Buf<40>) -> u16 {
    let m = &c.live.digi.dmr;
    if m.at == 0 {
        return dash(b);
    }
    id_text(m.src, b)
}

/// The burst's kind ([`DMR_KINDS`]: a control block, a short message, voice, other data).
fn kind(c: &Ctx<'_, ()>, b: &mut Buf<40>) -> u16 {
    let m = &c.live.digi.dmr;
    if m.at == 0 {
        return dash(b);
    }
    b.set(DMR_KINDS[(m.kind as usize) % DMR_KINDS.len()].as_bytes());
    TEXT
}

fn confidence(c: &Ctx<'_, ()>, b: &mut Buf<40>) -> u16 {
    let m = &c.live.digi.dmr;
    if m.at == 0 {
        return dash(b);
    }
    let pct = m.confidence as u32 * 100 / 255;
    let _ = uwrite!(b, "{}%", pct);
    match pct {
        70.. => GREEN,
        40..=69 => AMBER,
        _ => RED,
    }
}

/// The bits the codes put right: none on a clean burst is the good news.
fn fixed(c: &Ctx<'_, ()>, b: &mut Buf<40>) -> u16 {
    let m = &c.live.digi.dmr;
    if m.at == 0 {
        return dash(b);
    }
    if m.fixed == 0 {
        b.set(b"none");
        return GREEN;
    }
    let _ = uwrite!(b, "{} bits", m.fixed);
    AMBER
}

fn bursts(c: &Ctx<'_, ()>, b: &mut Buf<40>) -> u16 {
    let m = &c.live.digi.dmr;
    let _ = uwrite!(b, "{}", m.bursts);
    if m.bursts == 0 { DIM } else { TEXT }
}

fn last(c: &Ctx<'_, ()>, b: &mut Buf<40>) -> u16 {
    let m = &c.live.digi.dmr;
    if m.at == 0 {
        b.set(b"none yet");
        return DIM;
    }
    let age = (c.app.now / 1000).wrapping_sub(m.at as u32);
    let mut t = Buf::<12>::new();
    super::lists::age_text(age, &mut t);
    b.push(t.as_bytes());
    b.push(b" ago");
    SUB
}

impl Dmr {
    /// The messages written here still waiting in the ring (DMR-1: no transmission exists yet), for the foot.
    fn pending(cx: &Cx<impl ChannelStore>) -> u8 {
        let r = &cx.live.digi.sms;
        (0..r.len()).filter(|&i| r.get(i).is_some_and(|e| e.mode == SmsEntry::DMR && e.pending())).count() as u8
    }
}

impl View for Dmr {
    fn name(self) -> &'static str {
        "DMR"
    }

    fn title(self, _: &App, b: &mut Buf<10>) {
        b.set(b"DMR");
    }

    fn options(self, app: &mut App) -> bool {
        app.open_screen(super::opts::Of::Dmr.screen());
        true
    }

    fn key(self, app: &mut App, e: KeyEvent, _: &impl ChannelStore) {
        use Press::*;
        match (e.key, e.press) {
            (Key::Menu, Short) => app.open(super::nav::Dest::DmrSms),
            (Key::Exit, Short) => app.back(),
            _ => {}
        }
    }

    /// No transmission yet (M17-1): PTT here must not key the slot's voice path.
    fn ptt(self, app: &mut App, down: bool) {
        if down {
            app.show_toast(b"No TX yet", b"", false);
        }
    }

    fn render(self, app: &mut App, lcd: &mut impl Panel, cx: &Cx<impl ChannelStore>) {
        let m = &cx.live.digi.dmr;
        let (state, c) = if m.at == 0 { (&b"idle"[..], DIM) } else { (DMR_KINDS[(m.kind as usize) % DMR_KINDS.len()].as_bytes(), BLUE) };
        if app.dirty(R_TOP, Mix::new().h(&state).get()) {
            ferrite_ui::canvas::banded(lcd, 0, 20, 240, 28, BG, |lcd| {
                w::field(lcd, 8, 120, 21, 47, 41, b"DMR", const { &w::st(&UI_15B, TEXT, BG, Align::Left) });
                w::tag(lcd, 232, 25, state, c, BG);
                lcd.fill(0, 47, 240, 1, LINE);
            });
        }
        app.table(lcd, &Table { rows: &ROWS, go: &[], y: 50, h: 21, style: w::KV_STATUS }, cx.live, cx.dev, &(), None);
        // The foot: where the CC, TS and TG come from (the per-channel table isn't built yet) and what waits to go.
        let n = Self::pending(cx);
        let mut note = Buf::<48>::new();
        if n > 0 {
            let _ = uwrite!(note, "{} waits to go", n);
        } else {
            note.set(b"CC, TS, TG: the defaults");
        }
        let col = if n > 0 { AMBER } else { SUB };
        if app.dirty(R_HELP, Mix::new().h(&note).h(&col).get()) {
            w::field(lcd, 8, 224, 268, 288, 284, note.as_bytes(), &w::st(&UI_12, col, BG, Align::Left));
        }
    }

    fn hints(self, _: &App) -> Hints {
        hints!("OK" "Messages", "BACK" "Back")
    }
}

/// The settings page's cells (D26): the DMR ID, the colour code, the timeslot and the talkgroup.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DmrSetup {
    /// 0 ID, 1 colour code, 2 timeslot, 3 talkgroup.
    pub row: u8,
}

const CELLS: [&str; 4] = ["DMR ID", "Colour code", "Timeslot", "Talkgroup"];
/// The grid: two columns of 108 at 8 and 124, two rows of 40 at 64 and 112.
const GX: [i32; 2] = [8, 124];
const GY: [i32; 2] = [64, 112];

impl DmrSetup {
    /// Cell `row`'s value as drawn, and its colour (dim: not set, or the default).
    fn value(s: &Settings, row: u8, b: &mut Buf<16>) -> u16 {
        b.clear();
        match row {
            0 if s.dmr_id == 0 => {
                b.set(b"None");
                DIM
            }
            0 => {
                let _ = uwrite!(b, "{}", s.dmr_id);
                TEXT
            }
            1 => {
                let _ = uwrite!(b, "{}", s.dmr_cc.min(15));
                TEXT
            }
            2 => {
                let _ = uwrite!(b, "{}", s.dmr_ts.clamp(1, 2));
                TEXT
            }
            _ => {
                let _ = uwrite!(b, "{}", s.dmr_tg);
                TEXT
            }
        }
    }

    /// The knob (or ◀▶ at a row's ends): the cell's value, in its own range.
    fn step(s: &mut Settings, row: u8, d: i32) {
        match row {
            // a 24-bit number, wrapping round its 16,777,216 values
            0 => s.dmr_id = (s.dmr_id as i64 + d as i64).rem_euclid(0x0100_0000) as u32,
            1 => s.dmr_cc = (s.dmr_cc as i32 + d).rem_euclid(16) as u8,
            2 => s.dmr_ts = 1 + (s.dmr_ts.clamp(1, 2) as i32 - 1 + d).rem_euclid(2) as u8,
            _ => s.dmr_tg = (s.dmr_tg as i64 + d as i64).rem_euclid(0x0100_0000) as u32,
        }
    }

    /// # puts the cell back to the radio's default (MENU-18).
    fn reset(s: &mut Settings, row: u8) {
        let d = Settings::DEFAULT;
        match row {
            0 => s.dmr_id = d.dmr_id,
            1 => s.dmr_cc = d.dmr_cc,
            2 => s.dmr_ts = d.dmr_ts,
            _ => s.dmr_tg = d.dmr_tg,
        }
    }
}

impl View for DmrSetup {
    fn name(self) -> &'static str {
        "DMR settings"
    }

    fn title(self, _: &App, b: &mut Buf<10>) {
        b.set(b"DMR opts");
    }

    fn timeout(self) -> Option<u32> {
        Some(crate::EDIT_IDLE_MS)
    }

    fn own_arrows(self) -> bool {
        true
    }

    fn key(self, app: &mut App, e: KeyEvent, store: &impl ChannelStore) {
        use Press::*;
        let row = self.row.min(3);
        let (r, col) = (row / 2, row % 2);
        match (e.key, e.press) {
            (Key::Up, Short | Repeat) => app.screen = Screen::DmrSetup(DmrSetup { row: if r == 0 { row } else { row - 2 } }),
            (Key::Down, Short | Repeat) => app.screen = Screen::DmrSetup(DmrSetup { row: if r == 1 { row } else { row + 2 } }),
            (Key::Left, Short | Repeat) if col == 1 => app.screen = Screen::DmrSetup(DmrSetup { row: row - 1 }),
            (Key::Right, Short | Repeat) if col == 0 => app.screen = Screen::DmrSetup(DmrSetup { row: row + 1 }),
            (Key::Left | Key::Right, Short | Repeat) => self.knob(app, if e.key == Key::Right { 1 } else { -1 }, store),
            (Key::Hash, Short) => Self::reset(app.set, row),
            // OK types the two 24-bit numbers; the colour code and the timeslot are the knob's (their ranges are
            // a click or two apart).
            (Key::Menu, Short) if row == 0 => {
                app.text.clear();
                if app.set.dmr_id != 0 {
                    let _ = uwrite!(app.text, "{}", app.set.dmr_id);
                }
                app.open(super::nav::Dest::Text(super::text::TextFor::DmrId));
            }
            (Key::Menu, Short) if row == 3 => {
                app.text.clear();
                let _ = uwrite!(app.text, "{}", app.set.dmr_tg);
                app.open(super::nav::Dest::Text(super::text::TextFor::DmrTg));
            }
            (Key::Exit, Short) => app.back(),
            _ => {}
        }
    }

    fn knob(self, app: &mut App, d: i32, _: &impl ChannelStore) {
        Self::step(app.set, self.row.min(3), d);
    }

    fn render(self, app: &mut App, lcd: &mut impl Panel, _: &Cx<impl ChannelStore>) {
        let row = self.row.min(3);
        if app.dirty(R_TOP, Mix::new().n(row as u32).get()) {
            ferrite_ui::canvas::banded(lcd, 0, 20, 240, 28, BG, |lcd| {
                w::field(lcd, 8, 120, 21, 47, 41, b"DMR", const { &w::st(&UI_15B, TEXT, BG, Align::Left) });
                w::tag(lcd, 232, 25, b"SETUP", BLUE, BG);
                lcd.fill(0, 47, 240, 1, LINE);
            });
        }
        for (i, label) in CELLS.iter().enumerate() {
            let mut v = Buf::<16>::new();
            let c = Self::value(app.set, i as u8, &mut v);
            let (x, y) = (GX[i % 2], GY[i / 2]);
            app.grid_cell(lcd, i, x, y, 108, 40, label.as_bytes(), v.as_bytes(), i as u8 == row, c == DIM);
        }
        // The foot: what the page is for, and why a channel works with these values (the per-channel table comes
        // with the store's next region).
        let note: &[u8] = match row {
            0 => b"These apply with no entry",
            1 => b"0-15: the colour code",
            2 => b"1 or 2: the TDMA slot",
            _ => b"1-16777215: talkgroup",
        };
        if app.dirty(R_HELP, Mix::new().h(&note).h(&row).get()) {
            w::field(lcd, 8, 224, 268, 288, 284, note, const { &w::st(&UI_12, SUB, BG, Align::Left) });
        }
    }

    fn hints(self, _: &App) -> Hints {
        hints!(ARROWS "Pick", "Knob" "Change", "BACK" "Done")
    }
}
