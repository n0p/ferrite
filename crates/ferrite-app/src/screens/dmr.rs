//! DMR (MENU 0 3 9 2; chapter 28b, DMR-1, DMR-2; B28): the last burst the Tier II decoder heard — its colour
//! code, timeslot, talkgroup or contact, the source subscriber ID, what kind it was, how sure the bits were, how
//! many were put right and how long ago — and the settings page behind it (D26: the ID, colour code, timeslot and
//! talkgroup a channel works with).
//!
//! The per-channel table lives in the store (DMR-1): before any burst the card shows the active channel's entry
//! (its CC, TS and TG) or the settings' defaults, and says which at its foot. The card reads the Radio task's
//! snapshot ([`ferrite_core::msg::LiveAll::digi`]): nothing here grows the App.
//!
//! Card: OK the messages (C21), hold MENU the options (including the per-channel table, D27). Settings: ▲▼◀▶
//! pick a cell, the knob changes it, OK types the ID or the talkgroup, # puts a cell back to its default, BACK is
//! done.

use super::lists::*;
use super::shared::*;
use super::table::{Ctx, Table, Val};
use super::{Cx, Hints, View};
use crate::chan::ChannelStore;
use crate::data::Op;
use crate::dmr::{DmrChannel, DmrContact, DMR_CONTACTS};
use crate::hints;
use crate::keys::{KeyEvent, Press};
use crate::settings::Settings;
use crate::slot::chan_label;
use crate::{App, Screen, EDIT_IDLE_MS, MENU_TIMEOUT_MS};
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

/// The channel's or the radio's DMR values the card shows before a burst is heard: the active slot's channel
/// entry when it has one, else the radio's defaults; a quick-menu target overrides the talkgroup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DmrDef {
    cc: u8,
    ts: u8,
    tg: u32,
    channel: bool,
    selected: bool,
    kind: u8,
    name: Buf<16>,
}

/// DMR quick-menu target kinds (chapter 28b): none, talkgroup, contact, typed ID.
pub(crate) const TO_NONE: u8 = 0;
pub(crate) const TO_TG: u8 = 1;
pub(crate) const TO_CONTACT: u8 = 2;
pub(crate) const TO_ID: u8 = 3;

/// The quick target's label without a store to look its name up: `TG <id>` or `ID <id>`.
pub(crate) fn target_write(s: &Settings, b: &mut Buf<24>) -> bool {
    target_for(s, None, b)
}

/// The quick target's label, with a store to read the chosen DMR_CONTACT's name: the name when it has one,
/// else `TG <id>` or `ID <id>`. False when none is chosen.
pub(crate) fn target_write_store(s: &Settings, store: &impl ChannelStore, b: &mut Buf<24>) -> bool {
    target_for(s, Some(store.data()), b)
}

fn target_for(s: &Settings, data: Option<&dyn crate::data::Data>, b: &mut Buf<24>) -> bool {
    b.clear();
    if s.dmr_to_kind == TO_NONE {
        return false;
    }
    if let Some(data) = data.filter(|_| s.dmr_to_idx < 0xFF && (s.dmr_to_idx as u16) < crate::dmr::DMR_CONTACTS) {
        if let Some(c) = data.dmr_contact(s.dmr_to_idx) {
            if c.id == s.dmr_tg && !c.name.is_empty() {
                b.set(c.name.as_bytes());
                return true;
            }
        }
    }
    b.push(if s.dmr_to_kind == TO_TG { b"TG ".as_slice() } else { b"ID " });
    let _ = uwrite!(b, "{}", s.dmr_tg);
    true
}

/// A DMR_CONTACT as the quick target: its kind, index and ID (in `dmr_tg`).
pub(crate) fn set_target_contact(s: &mut Settings, c: &DmrContact, idx: u16) {
    s.dmr_to_kind = if c.kind == 1 { TO_TG } else { TO_CONTACT };
    s.dmr_tg = c.id & crate::dmr::DMR_TG_MAX;
    s.dmr_to_idx = if idx < 0xFF { idx as u8 } else { 0xFF };
}

/// A typed ID as the quick target: a matching DMR_CONTACT's kind, name and index when the table holds it, else a
/// generic ID.
pub(crate) fn set_target_id(s: &mut Settings, id: u32, store: &impl ChannelStore) {
    s.dmr_tg = id & crate::dmr::DMR_TG_MAX;
    s.dmr_to_kind = TO_ID;
    s.dmr_to_idx = 0xFF;
    for i in 0..crate::dmr::DMR_CONTACTS {
        if i > 254 {
            break;
        }
        if let Some(c) = store.data().dmr_contact(i as u8).filter(|c| c.id == s.dmr_tg) {
            set_target_contact(s, &c, i);
            return;
        }
    }
}

/// The active slot's channel number, when it is on a channel.
pub(crate) fn active_channel(app: &App) -> Option<u16> {
    let s = &app.slots[app.active as usize];
    s.on_channel().then_some(s.ch.map(|c| c.num)).flatten()
}

/// The DMR settings a channel works with: its table entry, else the radio's defaults.
pub(crate) fn channel_dmr(app: &App, store: &impl ChannelStore, num: u16) -> DmrChannel {
    match store.data().dmr_channel(num) {
        Some(c) => DmrChannel { num, ..c.clamped() },
        None => DmrChannel { num, cc: app.set.dmr_cc.min(15), ts: app.set.dmr_ts.clamp(1, 2), tg: app.set.dmr_tg },
    }
}

/// The DMR settings a slot works with: its channel's table entry when it has one, else the radio's defaults;
/// the quick-menu target overrides the talkgroup.  `slot` is the active slot for [`active_dmr`].
pub(crate) fn slot_dmr(app: &App, store: &impl ChannelStore, slot: u8) -> DmrChannel {
    let sl = &app.slots[(slot as usize).min(ferrite_core::msg::SLOTS - 1)];
    let num = sl.on_channel().then_some(sl.ch.map(|c| c.num)).flatten();
    let mut d = match num.and_then(|n| store.data().dmr_channel(n)) {
        Some(c) => DmrChannel { num: num.unwrap_or(c.num), ..c.clamped() },
        None => DmrChannel {
            num: num.unwrap_or(0),
            cc: app.set.dmr_cc.min(15),
            ts: app.set.dmr_ts.clamp(1, 2),
            tg: app.set.dmr_tg,
        },
    };
    if app.set.dmr_to_kind != TO_NONE {
        d.tg = app.set.dmr_tg & crate::dmr::DMR_TG_MAX;
    }
    d
}

/// The DMR settings the active slot uses: its channel's table entry when it has one, else the radio's defaults;
/// the quick-menu target overrides the talkgroup.
pub(crate) fn active_dmr(app: &App, store: &impl ChannelStore) -> DmrChannel {
    slot_dmr(app, store, app.active)
}

fn active_def(app: &App, store: &impl ChannelStore) -> DmrDef {
    let d = active_dmr(app, store);
    let channel = active_channel(app).is_some_and(|n| store.data().dmr_channel(n).is_some());
    let selected = app.set.dmr_to_kind != TO_NONE;
    let mut name = Buf::<16>::new();
    if selected && app.set.dmr_to_idx < 0xFF {
        if let Some(c) = store.data().dmr_contact(app.set.dmr_to_idx) {
            if c.id == app.set.dmr_tg {
                name.set(c.name.as_bytes());
            }
        }
    }
    DmrDef { cc: d.cc, ts: d.ts, tg: d.tg, channel, selected, kind: app.set.dmr_to_kind, name }
}

/// The card's rows, in the manual's order (chapter 28b).
const ROWS: [(&str, Val<DmrDef>); 9] = [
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

/// The colour code the last burst carried; before one is heard, the channel's entry or the radio's default.
fn cc(c: &Ctx<'_, DmrDef>, b: &mut Buf<40>) -> u16 {
    let m = &c.live.digi.dmr;
    let (v, heard) = if m.at == 0 { (c.x.cc, false) } else { (m.cc, true) };
    let _ = uwrite!(b, "{}", v.min(15));
    if heard { TEXT } else { SUB }
}

/// The TDMA channel its CACH named: 1 or 2, and "?" for a mobile station's burst, which has no CACH.
fn slot(c: &Ctx<'_, DmrDef>, b: &mut Buf<40>) -> u16 {
    let m = &c.live.digi.dmr;
    if m.at == 0 {
        let _ = uwrite!(b, "{}", c.x.ts.clamp(1, 2));
        return SUB;
    }
    if m.slot == 0 {
        b.set(b"?");
        return DIM;
    }
    let _ = uwrite!(b, "{}", m.slot);
    TEXT
}

/// The talkgroup of a group call, or the contact called; the channel's entry or the settings' before any burst.
/// A quick-menu target shows its own name or `TG`/`ID` label.
fn tg(c: &Ctx<'_, DmrDef>, b: &mut Buf<40>) -> u16 {
    let m = &c.live.digi.dmr;
    if m.at == 0 {
        if c.x.selected {
            if !c.x.name.is_empty() {
                b.set(c.x.name.as_bytes());
            } else {
                b.push(if c.x.kind == TO_TG { b"TG ".as_slice() } else { b"ID " });
                let _ = uwrite!(b, "{}", c.x.tg);
            }
            return TEXT;
        }
        return id_text(c.x.tg, b);
    }
    id_text(m.tg, b)
}

fn from(c: &Ctx<'_, DmrDef>, b: &mut Buf<40>) -> u16 {
    let m = &c.live.digi.dmr;
    if m.at == 0 {
        return dash(b);
    }
    id_text(m.src, b)
}

/// The burst's kind ([`DMR_KINDS`]: a control block, a short message, voice, other data).
fn kind(c: &Ctx<'_, DmrDef>, b: &mut Buf<40>) -> u16 {
    let m = &c.live.digi.dmr;
    if m.at == 0 {
        return dash(b);
    }
    b.set(DMR_KINDS[(m.kind as usize) % DMR_KINDS.len()].as_bytes());
    TEXT
}

fn confidence(c: &Ctx<'_, DmrDef>, b: &mut Buf<40>) -> u16 {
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
fn fixed(c: &Ctx<'_, DmrDef>, b: &mut Buf<40>) -> u16 {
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

fn bursts(c: &Ctx<'_, DmrDef>, b: &mut Buf<40>) -> u16 {
    let m = &c.live.digi.dmr;
    let _ = uwrite!(b, "{}", m.bursts);
    if m.bursts == 0 { DIM } else { TEXT }
}

fn last(c: &Ctx<'_, DmrDef>, b: &mut Buf<40>) -> u16 {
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
            (Key::Star, Long) => super::opts::open_quick(app, super::sms::DMR_MODE),
            (Key::Exit, Short) => app.back(),
            _ => {}
        }
    }

    /// No transmission yet (M17-1): PTT here must not key the slot's voice path.
    fn ptt(self, app: &mut App, down: bool, _store: &impl ChannelStore) {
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
        let def = active_def(app, cx.store);
        app.table(lcd, &Table { rows: &ROWS, go: &[], y: 50, h: 21, style: w::KV_STATUS }, cx.live, cx.dev, &def, None);
        // The foot: a chosen quick target, where the CC, TS and TG come from (this channel's entry or the defaults)
        // and what waits to go.
        let n = Self::pending(cx);
        let mut note = Buf::<48>::new();
        if n > 0 {
            let _ = uwrite!(note, "{} waits to go", n);
        } else if def.selected {
            note.set(b"Target: ");
            if !def.name.is_empty() {
                note.push(def.name.as_bytes());
            } else {
                note.push(if def.kind == TO_TG { b"TG ".as_slice() } else { b"ID " });
                let _ = uwrite!(note, "{}", def.tg);
            }
        } else if def.channel {
            note.set(b"CC, TS, TG: this channel");
        } else {
            note.set(b"CC, TS, TG: the defaults");
        }
        let col = if n > 0 { AMBER } else { SUB };
        if app.dirty(R_HELP, Mix::new().h(&note).h(&col).get()) {
            w::field(lcd, 8, 224, 268, 288, 284, w::fit(note.as_bytes(), &UI_12, 224), &w::st(&UI_12, col, BG, Align::Left));
        }
    }

    fn hints(self, _: &App) -> Hints {
        hints!("OK" "Messages", "*" "Quick", "BACK" "Back")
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
            _ => {
                s.dmr_tg = (s.dmr_tg as i64 + d as i64).rem_euclid(0x0100_0000) as u32;
                s.dmr_to_kind = TO_NONE;
                s.dmr_to_idx = 0xFF;
            }
        }
    }

    /// # puts the cell back to the radio's default (MENU-18).
    fn reset(s: &mut Settings, row: u8) {
        let d = Settings::DEFAULT;
        match row {
            0 => s.dmr_id = d.dmr_id,
            1 => s.dmr_cc = d.dmr_cc,
            2 => s.dmr_ts = d.dmr_ts,
            _ => {
                s.dmr_tg = d.dmr_tg;
                s.dmr_to_kind = TO_NONE;
                s.dmr_to_idx = 0xFF;
            }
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
                super::text::open(app, super::text::TextFor::DmrId, store);
            }
            (Key::Menu, Short) if row == 3 => {
                super::text::open(app, super::text::TextFor::DmrTg, store);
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
        // The foot: what the page is for, and why a channel works with these values (the per-channel table's
        // entries override them; D27).
        let note: &[u8] = match row {
            0 => b"OK types the DMR ID",
            1 => b"0-15: the colour code",
            2 => b"1 or 2: the TDMA slot",
            _ => b"OK types the talkgroup",
        };
        if app.dirty(R_HELP, Mix::new().h(&note).h(&row).get()) {
            w::field(lcd, 8, 224, 268, 288, 284, note, const { &w::st(&UI_12, SUB, BG, Align::Left) });
        }
    }

    fn hints(self, _: &App) -> Hints {
        if matches!(self.row.min(3), 0 | 3) {
            hints!(ARROWS "Pick", "OK" "Type", "BACK" "Done")
        } else {
            hints!(ARROWS "Pick", "Knob" "Change", "BACK" "Done")
        }
    }
}

/// DMR's per-channel table (D27, chapter 28b, DMR-1): the stored channels, each with its entry's colour code,
/// timeslot and talkgroup or "defaults" when it has none. OK edits the selected channel's CC, TS and TG in a grid
/// like [`DmrSetup`]'s: arrows pick a cell, the knob changes it (saved in the table at once), OK types the
/// talkgroup, # puts a cell back to its default, BACK returns to the list. Hold MENU on the DMR card opens the
/// options page whose Channels row leads here.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DmrChannels {
    /// The list's selection and page top.
    pub cur: Cursor,
    /// 0 the list, 1 the channel's editor.
    pub page: u8,
    /// The channel being edited (page 1).
    pub num: u16,
    /// The editor's cell: 0 colour code, 1 timeslot, 2 talkgroup.
    pub row: u8,
}

impl DmrChannels {
    pub const LIST: u8 = 0;
    pub const EDIT: u8 = 1;

    pub fn new() -> Self {
        DmrChannels { cur: Cursor::default(), page: Self::LIST, num: 0, row: 0 }
    }

    /// The channel's settings as the editor changes them: its table entry, or the radio's defaults when it has
    /// none yet.
    fn edit_value(self, app: &App, store: &impl ChannelStore) -> DmrChannel {
        channel_dmr(app, store, self.num)
    }

    /// Saves `c` in the table (the UI's request to the store).
    fn save(app: &mut App, store: &impl ChannelStore, c: DmrChannel) -> bool {
        let ok = store.data().request(Op::DmrChannel(c.clamped()));
        if !ok {
            app.show_toast(b"DMR channels", b"not saved", false);
        }
        ok
    }

    /// Knob (or ◀▶ at a row's edge): the focused cell's value, in its own range, saved at once.
    fn change(self, app: &mut App, store: &impl ChannelStore, d: i32) {
        let mut c = self.edit_value(app, store);
        match self.row.min(2) {
            0 => c.cc = (c.cc as i32 + d).rem_euclid(16) as u8,
            1 => c.ts = 1 + (c.ts.clamp(1, 2) as i32 - 1 + d).rem_euclid(2) as u8,
            _ => c.tg = (c.tg as i64 + d as i64).rem_euclid(0x0100_0000) as u32,
        }
        Self::save(app, store, c);
    }

    /// #: the focused cell back to the radio's default (MENU-18), saved.
    fn reset(self, app: &mut App, store: &impl ChannelStore) {
        let d = Settings::DEFAULT;
        let mut c = self.edit_value(app, store);
        match self.row.min(2) {
            0 => c.cc = d.dmr_cc,
            1 => c.ts = d.dmr_ts,
            _ => c.tg = d.dmr_tg,
        }
        Self::save(app, store, c);
    }

    fn render_list(self, app: &mut App, lcd: &mut impl Panel, cx: &Cx<impl ChannelStore>) {
        let n = cx.store.count();
        let cur = self.cur.shown(n, ROWS2C, &|_| true);
        app.page(lcd, (self.page, n));
        let mut l = Buf::<32>::new();
        let _ = uwrite!(l, "{} channel{}", n, if n == 1 { "" } else { "s" });
        app.list_head(lcd, l.as_bytes(), b"DMR");
        let rows = cur.rows(n, ROWS2C, &|_| true, |row, i| {
            let Some(c) = cx.store.by_number(i) else { return };
            let mut tag = Buf::<32>::new();
            chan_label(c.num, &mut tag);
            let mut sub = Buf::<32>::new();
            let col = match cx.store.data().dmr_channel(c.num) {
                Some(e) => {
                    let _ = uwrite!(sub, "CC {} \u{b7} TS {} \u{b7} TG {}", e.cc, e.ts.clamp(1, 2), e.tg);
                    TEXT
                }
                None => {
                    sub.set(b"defaults");
                    DIM
                }
            };
            let name: &[u8] = if c.name().is_empty() { b"No name" } else { c.name() };
            let r = Row2 {
                tag: tag.as_bytes(),
                title: name,
                sub: sub.as_bytes(),
                sub_c: col,
                selected: i == cur.sel,
                compact: true,
                ..Row2::default()
            };
            if app.dirty(R_ROW + row, Mix::new().h(&r).get() ^ cur.top as u32) {
                row2(lcd, LIST_Y + row as i32 * ROW2C_H, &r, app.cue());
            }
        });
        app.rows_end_at(lcd, rows, ROWS2C, LIST_Y, ROW2C_H);
        let more = cur.more(n, ROWS2C, rows, &|_| true);
        app.scroll_cue(lcd, (0, ROWS2C as usize), LIST_Y, ROWS2C as i32 * ROW2C_H, more, cur.top as u32, ROWS2C as u32, n as u32);
        if n == 0 {
            app.empty(lcd, b"No channels", b"Channels come from the browser");
        }
    }

    fn render_edit(self, app: &mut App, lcd: &mut impl Panel, cx: &Cx<impl ChannelStore>) {
        let row = self.row.min(2);
        let c = self.edit_value(app, cx.store);
        let mut tag = Buf::<32>::new();
        chan_label(self.num, &mut tag);
        app.page(lcd, (self.page, self.num));
        if app.dirty(R_TOP, Mix::new().n(row as u32).h(&tag).get()) {
            ferrite_ui::canvas::banded(lcd, 0, 20, 240, 28, BG, |lcd| {
                w::field(lcd, 8, 120, 21, 47, 41, b"DMR", const { &w::st(&UI_15B, TEXT, BG, Align::Left) });
                w::tag(lcd, 232, 25, tag.as_bytes(), BLUE, BG);
                lcd.fill(0, 47, 240, 1, LINE);
            });
        }
        for (i, label) in CH_CELLS.iter().enumerate() {
            let mut v = Buf::<16>::new();
            match i {
                0 => {
                    let _ = uwrite!(v, "{}", c.cc.min(15));
                }
                1 => {
                    let _ = uwrite!(v, "{}", c.ts.clamp(1, 2));
                }
                _ => {
                    let _ = uwrite!(v, "{}", c.tg);
                }
            }
            let (x, y) = (GX[i % 2], GY[i / 2]);
            app.grid_cell(lcd, i, x, y, 108, 40, label.as_bytes(), v.as_bytes(), i as u8 == row, false);
        }
        let note: &[u8] = match row {
            0 => b"0-15: the colour code",
            1 => b"1 or 2: the TDMA slot",
            _ => b"OK types the talkgroup",
        };
        if app.dirty(R_HELP, Mix::new().h(&note).h(&row).get()) {
            w::field(lcd, 8, 224, 268, 288, 284, note, const { &w::st(&UI_12, SUB, BG, Align::Left) });
        }
    }
}

/// The channel editor's three cells (the DmrSetup grid's positions, without its ID cell).
const CH_CELLS: [&str; 3] = ["Colour code", "Timeslot", "Talkgroup"];

impl View for DmrChannels {
    /// KEY-19: ◀▶ pick cells in the editor; in the list they are the knob.
    fn own_arrows(self) -> bool {
        self.page == Self::EDIT
    }

    fn name(self) -> &'static str {
        "DMR channels"
    }

    fn title(self, _: &App, b: &mut Buf<10>) {
        b.set(b"DMR ch");
    }

    fn timeout(self) -> Option<u32> {
        Some(if self.page == Self::EDIT { EDIT_IDLE_MS } else { MENU_TIMEOUT_MS })
    }

    fn key(self, app: &mut App, e: KeyEvent, store: &impl ChannelStore) {
        use Press::*;
        if self.page == Self::LIST {
            let n = store.count();
            let cur = self.cur.shown(n, ROWS2C, &|_| true);
            let s = DmrChannels { cur, ..self };
            match (e.key, e.press) {
                (Key::Up | Key::Down, Short | Repeat) => return s.knob(app, if e.key == Key::Up { -1 } else { 1 }, store),
                (Key::Menu, Short) => {
                    if let Some(c) = store.by_number(cur.sel) {
                        app.screen = Screen::DmrChannels(DmrChannels { page: Self::EDIT, num: c.num, row: 0, ..s });
                    }
                    return;
                }
                (Key::Exit, Short) => return app.back(),
                _ => {}
            }
            app.screen = Screen::DmrChannels(s);
            return;
        }
        let row = self.row.min(2);
        let s = DmrChannels { row, ..self };
        match (e.key, e.press) {
            (Key::Up, Short | Repeat) if row == 2 => app.screen = Screen::DmrChannels(DmrChannels { row: 0, ..s }),
            (Key::Down, Short | Repeat) if row < 2 => app.screen = Screen::DmrChannels(DmrChannels { row: 2, ..s }),
            (Key::Left, Short | Repeat) if row == 1 => app.screen = Screen::DmrChannels(DmrChannels { row: 0, ..s }),
            (Key::Right, Short | Repeat) if row == 0 => app.screen = Screen::DmrChannels(DmrChannels { row: 1, ..s }),
            (Key::Left, Short | Repeat) => s.change(app, store, -1),
            (Key::Right, Short | Repeat) => s.change(app, store, 1),
            (Key::Hash, Short) => s.reset(app, store),
            (Key::Menu, Short) if row == 2 => {
                super::text::open(app, super::text::TextFor::DmrChanTg(self.num), store);
            }
            (Key::Exit, Short) => app.screen = Screen::DmrChannels(DmrChannels { page: Self::LIST, row: 0, ..s }),
            _ => {}
        }
    }

    fn knob(self, app: &mut App, d: i32, store: &impl ChannelStore) {
        if self.page == Self::EDIT {
            self.change(app, store, d);
            return;
        }
        let n = store.count();
        let cur = self.cur.step(d, n, ROWS2C, &|_| true);
        app.screen = Screen::DmrChannels(DmrChannels { cur, ..self });
    }

    fn render(self, app: &mut App, lcd: &mut impl Panel, cx: &Cx<impl ChannelStore>) {
        if self.page == Self::EDIT {
            self.render_edit(app, lcd, cx);
        } else {
            self.render_list(app, lcd, cx);
        }
    }

    fn hints(self, _: &App) -> Hints {
        if self.page == Self::EDIT {
            hints!(ARROWS "Pick", "Knob" "Change", "BACK" "Done")
        } else {
            hints!("OK" "Edit", "BACK" "Back")
        }
    }
}

/// DMR's contact and talkgroup picker (chapter 28b, DMR-1): the quick menu's target list, read from the store's
/// [`crate::dmr::DmrContact`] table, with a last row to type an ID instead. OK picks the contact; # types an ID
/// from anywhere; BACK returns.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DmrContacts {
    pub cur: Cursor,
}

impl DmrContacts {
    pub fn new(store: &impl ChannelStore) -> Self {
        let n = DMR_CONTACTS + 1;
        let data = store.data();
        let keep = |i: u16| i == DMR_CONTACTS || data.dmr_contact(i as u8).is_some();
        DmrContacts { cur: Cursor::first(n, &keep) }
    }
}

/// The picker's list: every stored contact or talkgroup in table order, then "Type ID...".
impl View for DmrContacts {
    fn name(self) -> &'static str {
        "DMR contacts"
    }

    fn title(self, _: &App, b: &mut Buf<10>) {
        b.set(b"Contacts");
    }

    fn timeout(self) -> Option<u32> {
        Some(MENU_TIMEOUT_MS)
    }

    fn key(self, app: &mut App, e: KeyEvent, store: &impl ChannelStore) {
        use Press::*;
        let n = DMR_CONTACTS + 1;
        let data = store.data();
        let keep = |i: u16| i == DMR_CONTACTS || data.dmr_contact(i as u8).is_some();
        let cur = self.cur.shown(n, ROWS2C, &keep);
        match (e.key, e.press) {
            (Key::Up | Key::Down, Short | Repeat) => self.knob(app, if e.key == Key::Up { -1 } else { 1 }, store),
            (Key::Menu, Short) if cur.sel == DMR_CONTACTS => {
                super::text::open(app, super::text::TextFor::DmrTarget, store);
            }
            (Key::Menu, Short) => {
                if let Some(c) = data.dmr_contact(cur.sel as u8) {
                    set_target_contact(app.set, &c, cur.sel);
                    app.back();
                }
            }
            (Key::Hash, Short) => super::text::open(app, super::text::TextFor::DmrTarget, store),
            (Key::Exit, Short) => app.back(),
            _ => {}
        }
    }

    fn knob(self, app: &mut App, d: i32, store: &impl ChannelStore) {
        let n = DMR_CONTACTS + 1;
        let data = store.data();
        let keep = |i: u16| i == DMR_CONTACTS || data.dmr_contact(i as u8).is_some();
        let cur = self.cur.step(d, n, ROWS2C, &keep);
        app.screen = Screen::DmrContacts(DmrContacts { cur });
    }

    fn render(self, app: &mut App, lcd: &mut impl Panel, cx: &Cx<impl ChannelStore>) {
        let n = DMR_CONTACTS + 1;
        let data = cx.store.data();
        let keep = |i: u16| i == DMR_CONTACTS || data.dmr_contact(i as u8).is_some();
        let cur = self.cur.shown(n, ROWS2C, &keep);
        app.page(lcd, 0u8);
        app.list_head(lcd, b"Pick target", b"");
        let rows = cur.rows(n, ROWS2C, &keep, |row, i| {
            let mut tag = Buf::<8>::new();
            let mut title = Buf::<20>::new();
            let mut sub = Buf::<24>::new();
            let mut dot = false;
            if i == DMR_CONTACTS {
                tag.set(b"New");
                title.set(b"Type ID...");
                sub.set(b"Talkgroup or contact");
            } else if let Some(c) = data.dmr_contact(i as u8) {
                tag.set(if c.kind == 1 { b"TG" } else { b"ID" });
                if c.name.is_empty() {
                    title.set(b"No name");
                } else {
                    title.set(c.name.as_bytes());
                }
                let _ = uwrite!(sub, "{}", c.id);
                dot = app.set.dmr_to_kind != TO_NONE && app.set.dmr_to_idx == i as u8;
            }
            let r = Row2 {
                tag: tag.as_bytes(),
                title: title.as_bytes(),
                sub: sub.as_bytes(),
                sub_c: SUB,
                dot,
                selected: i == cur.sel,
                compact: true,
                ..Row2::default()
            };
            if app.dirty(R_ROW + row, Mix::new().h(&r).get() ^ cur.top as u32) {
                row2(lcd, LIST_Y + row as i32 * ROW2C_H, &r, app.cue());
            }
        });
        app.rows_end_at(lcd, rows, ROWS2C, LIST_Y, ROW2C_H);
        let more = cur.more(n, ROWS2C, rows, &keep);
        app.scroll_cue(lcd, (0, ROWS2C as usize), LIST_Y, ROWS2C as i32 * ROW2C_H, more, cur.top as u32, ROWS2C as u32, n as u32);
    }

    fn hints(self, _: &App) -> Hints {
        hints!("OK" "Pick", "#" "Type ID", "BACK" "Back")
    }
}
