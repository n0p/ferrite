//! M17 (MENU 0 3 9 1; chapter 28b, M17-1, M17-2; B27): the last frame the M17 decoder heard — its source and
//! destination, what kind it was, how sure the demodulator's bits were, how many frames since power on and how
//! long ago the last — and the way into the short messages kept for it (C20). The card reads the Radio task's
//! snapshot ([`ferrite_core::msg::LiveAll::digi`]), never the Console link's `Device`, so nothing here grows the
//! App; the decoder itself is the Radio task's, as ACARS's is.
//!
//! OK: the messages. Hold MENU: this page's options (the messages, writing one, the default destination). PTT
//! transmits, as on every screen (KEY-7), and BACK goes back.

use super::shared::*;
use super::table::{Ctx, Table, Val};
use super::{Cx, Hints, View};
use crate::chan::ChannelStore;
use crate::hints;
use crate::keys::{KeyEvent, Press};
use crate::App;
use ferrite_core::keys::Key;
use ferrite_core::msg::{M17Live, SmsEntry};
use ferrite_ui::assets::*;
use ferrite_ui::gfx::*;
use ferrite_ui::panel::Panel;
use ferrite_ui::text::Buf;
use ferrite_ui::widgets as w;
use ufmt::uwrite;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct M17;

/// M17-2: whether `s` is an address the M17 encoder takes (`um17::address::encode`): `@ALL`, a hash address's
/// `#` and up to eight characters, or one to nine of the alphabet — space, `A`-`Z` in either case, `0`-`9`, `-`,
/// `/` and `.`. Only spaces is the reserved zero address, so it isn't one.
pub(crate) fn addr_ok(s: &[u8]) -> bool {
    let ch = |c: &u8| *c == b' ' || *c == b'-' || *c == b'/' || *c == b'.' || c.is_ascii_alphanumeric();
    if s.eq_ignore_ascii_case(b"@ALL") {
        return true;
    }
    // a trailing space adds nothing to an address (`ABC` and `ABC ` are the same address)
    let t = s.trim_ascii_end();
    match t.first() {
        None => false,
        Some(b'#') => (2..=9).contains(&t.len()) && t[1..].iter().all(ch),
        _ => t.len() <= 9 && t.iter().all(ch),
    }
}

/// The card's rows, in the manual's order (chapter 28b): source, destination, kind, confidence, frames, last.
const ROWS: [(&str, Val<()>); 6] = [
    ("From", from),
    ("To", to),
    ("Type", kind),
    ("Confidence", confidence),
    ("Frames", frames),
    ("Last", last),
];

/// Nothing heard yet: a dash, dimmed.
fn dash(b: &mut Buf<40>) -> u16 {
    b.set(b"-");
    DIM
}

fn from(c: &Ctx<'_, ()>, b: &mut Buf<40>) -> u16 {
    let m = &c.live.digi.m17;
    if m.at == 0 || m.src.is_empty() {
        return dash(b);
    }
    b.set(m.src.as_str().as_bytes());
    TEXT
}

fn to(c: &Ctx<'_, ()>, b: &mut Buf<40>) -> u16 {
    let m = &c.live.digi.m17;
    if m.at == 0 || m.dst.is_empty() {
        return dash(b);
    }
    b.set(m.dst.as_str().as_bytes());
    TEXT
}

/// The frame's kind, and the flags that matter beside it: a text message, and encryption (M17's TYPE field).
fn kind(c: &Ctx<'_, ()>, b: &mut Buf<40>) -> u16 {
    let m = &c.live.digi.m17;
    if m.at == 0 {
        return dash(b);
    }
    b.set(m.kind_name().as_bytes());
    if m.flags & M17Live::SMS != 0 {
        b.push(" \u{b7} SMS".as_bytes());
    }
    if m.flags & M17Live::ENCRYPTED != 0 {
        b.push(" \u{b7} encrypted".as_bytes());
    }
    TEXT
}

/// The mean confidence of its soft bits (0 a coin toss each, 255 certain), as a percentage: green when the
/// demodulator was sure, amber when it wasn't, red when the frame barely came through.
fn confidence(c: &Ctx<'_, ()>, b: &mut Buf<40>) -> u16 {
    let m = &c.live.digi.m17;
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

fn frames(c: &Ctx<'_, ()>, b: &mut Buf<40>) -> u16 {
    let m = &c.live.digi.m17;
    let _ = uwrite!(b, "{}", m.frames);
    if m.frames == 0 { DIM } else { TEXT }
}

/// How long ago the last frame was heard: a relative time, as the card has no clock of its own.
fn last(c: &Ctx<'_, ()>, b: &mut Buf<40>) -> u16 {
    let m = &c.live.digi.m17;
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

impl M17 {
    /// The messages written here still waiting in the ring (M17-1: no transmission exists yet), for the foot.
    fn pending(cx: &Cx<impl ChannelStore>) -> u8 {
        let r = &cx.live.digi.sms;
        (0..r.len()).filter(|&i| r.get(i).is_some_and(|e| e.mode == SmsEntry::M17 && e.pending())).count() as u8
    }
}

impl View for M17 {
    fn name(self) -> &'static str {
        "M17"
    }

    fn title(self, _: &App, b: &mut Buf<10>) {
        b.set(b"M17");
    }

    fn options(self, app: &mut App) -> bool {
        app.open_screen(super::opts::Of::M17.screen());
        true
    }

    fn key(self, app: &mut App, e: KeyEvent, _: &impl ChannelStore) {
        use Press::*;
        match (e.key, e.press) {
            (Key::Menu, Short) => app.open(super::nav::Dest::M17Sms),
            (Key::Star, Long) => super::opts::open_quick(app, super::sms::M17_MODE),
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
        let m = &cx.live.digi.m17;
        // The heading: the mode, and what it is doing now (idle before the first frame, else the last kind).
        let (state, c) = if m.at == 0 { (&b"idle"[..], DIM) } else { (m.kind_name().as_bytes(), BLUE) };
        if app.dirty(R_TOP, Mix::new().h(&state).get()) {
            ferrite_ui::canvas::banded(lcd, 0, 20, 240, 28, BG, |lcd| {
                w::field(lcd, 8, 120, 21, 47, 41, b"M17", const { &w::st(&UI_15B, TEXT, BG, Align::Left) });
                w::tag(lcd, 232, 25, state, c, BG);
                lcd.fill(0, 47, 240, 1, LINE);
            });
        }
        app.table(lcd, &Table { rows: &ROWS, go: &[], y: 52, h: 22, style: w::KV_STATUS }, cx.live, cx.dev, &(), None);
        // The foot: what waits to go. Never "sent": a message written here has no transmission (M17-1).
        let n = Self::pending(cx);
        let mut note = Buf::<40>::new();
        match n {
            0 => note.set(b"OK: the messages"),
            1 => note.set(b"1 message waits to go"),
            _ => {
                let _ = uwrite!(note, "{} messages wait to go", n);
            }
        }
        let col = if n > 0 { AMBER } else { SUB };
        if app.dirty(R_HELP, Mix::new().h(&note).h(&col).get()) {
            w::field(lcd, 8, 224, 268, 288, 284, note.as_bytes(), &w::st(&UI_12, col, BG, Align::Left));
        }
    }

    fn hints(self, _: &App) -> Hints {
        hints!("OK" "Messages", "*" "Quick", "BACK" "Back")
    }
}
