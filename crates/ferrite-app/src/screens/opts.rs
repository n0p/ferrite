//! A screen's own options (MENU-25; D4): hold MENU on the event log, APRS heard, the station, messages, the GPS
//! screens or the band scope. Each list of options is a table of rows: a label and what OK does (a request to
//! the record's owner, the same after a confirm (MENU-23), or a screen). One style for every options page (FM
//! broadcast and HF mode draw theirs the same way): numbered rows, digits jump, "0 Full menu" opens advanced
//! settings, the help box names the page. BACK returns. Screens without options answer hold MENU with a toast
//! ([`crate::screens::View::options`]).

use super::nav::Dest;
use super::{Cx, Hints, View};
use crate::chan::ChannelStore;
use super::contacts::Sel;
use crate::data::Op;
use crate::hints;
use crate::keys::{KeyEvent, Press};
use crate::{App, Screen, MENU_TIMEOUT_MS};
use ferrite_core::keys::Key;
use ferrite_ui::panel::Panel;
use ferrite_ui::text::Buf;
use ferrite_ui::widgets::Row;

/// Whose options.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Of {
    Log,
    Heard,
    Messages,
    Gps,
    Waypoints,
    /// The band scope (SCOPE): its settings list.
    Scope,
    /// The channel browser: show hidden channels (decision 63).
    Channels,
    /// Home's APRS card (APRS-17).
    AprsCard,
    /// Home's pager card (DEC-21).
    PagerCard,
    /// A station's page (APRS-41) and the Contacts screen (APRS-40).
    Station,
    Contacts,
    /// One of our messages selected (APRS-13.1, APRS-13.2): being tried, or ended without an ack.
    MsgSending,
    MsgEnded,
    /// Any other message selected (one to us, or ours acked or rejected): Delete first (APRS-46.1).
    Msg,
    /// M17's card and messages (chapter 28b, M17-1).
    M17,
    /// DMR's card and messages (chapter 28b, DMR-1).
    Dmr,
    /// The quick menu on a digital VFO or channel and on the M17/DMR cards (chapter 28b): destination or DMR target,
    /// messages, writing one.
    M17Quick,
    DmrQuick,
}

crate::screens::shared::mix_enum!(Of);

impl Of {
    pub fn screen(self) -> Screen {
        Screen::Options(Options { of: self, row: 0, confirm: false })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Simple {
    ReadAll,
    ClearLog,
    MessagesReadAll,
    ClearMessages,
    MarkHere,
    BeaconNow,
    ClearHeard,
}

impl Simple {
    fn op(self) -> Op {
        match self {
            Simple::ReadAll => Op::ReadAll,
            Simple::ClearLog => Op::ClearLog,
            Simple::MessagesReadAll => Op::MessagesReadAll,
            Simple::ClearMessages => Op::ClearMessages,
            Simple::MarkHere => Op::MarkHere,
            Simple::BeaconNow => Op::BeaconNow,
            Simple::ClearHeard => Op::ClearHeard,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Act {
    /// A small kind, not the `Op` itself: `Op` is about 96 bytes (it carries drafts and buffers), and each one
    /// in a table was that size in flash (the flash audit's #10, Nov 1).
    Do(Simple),
    /// Asks first (MENU-23).
    Confirm(Simple),
    Open(Dest),
    /// Show hidden channels in the lists, or not (a setting, kept).
    ShowHidden,
    /// A waypoint typed as a grid square (GPS-21): text entry.
    Grid,
    /// The arrival alarm's next radius (GPS-12, 0 6 7): off, 50 m ... 1 km.
    Arrival,
    /// APRS-13.6: message retries, the next of 0 (off) to 4.
    Retries,
    /// On the station, contact or waypoint under the page; true asks first (MENU-23).
    Sel(super::contacts::Sel, bool),
    /// On the message selected under the page: stop sending it (APRS-13.1), or send it again (APRS-13.2).
    MsgStop,
    MsgResend,
    /// On the message selected under the page: delete it, after a confirm (APRS-46.1, MENU-23).
    MsgDelete,
    /// Write a short message in mode `0` (M17) or `1` (DMR): the SMS screen's writing page, from the card or the
    /// list (chapter 28b).
    WriteSms(u8),
    /// Pick DMR's talkgroup or contact from the store's DMR_CONTACT table (chapter 28b): the contact picker.
    PickDmrTarget,
}

pub(crate) type Opt = (&'static str, Act, crate::text::Txt);

/// The rows: label, action, help line.
const LOG: [Opt; 3] = [
    ("Mark all read", Act::Do(Simple::ReadAll), txt!("Clears the log's new count")),
    ("Clear the log", Act::Confirm(Simple::ClearLog), txt!("All events, unread ones too")),
    ("Decoder settings", Act::Open(Dest::Group(4)), txt!("Pagers, DTMF, popups, weather")),
];
const MESSAGES: [Opt; 7] = [
    ("Write a message", Act::Open(Dest::Compose), txt!("Recipient, then the text")),
    ("Quick messages", Act::Open(Dest::QuickMessages), txt!("The nine shown on an empty message")),
    ("Contacts", Act::Open(Dest::Contacts), txt!("Saved stations and their names")),
    ("Mark all read", Act::Do(Simple::MessagesReadAll), txt!("Clears the unread count")), // APRS-46
    ("Delete all messages", Act::Confirm(Simple::ClearMessages), txt!("Inbox and sent, unread too")), // APRS-46
    ("APRS settings", Act::Open(Dest::Group(5)), txt!("Ringer, path, beacons")),
    // APRS-13.6: last, so the message pages' rows (MESSAGES[0..=5]) keep their digits
    ("Message retries", Act::Retries, txt!("Tries after the first, until an ack")),
];
/// APRS-46.1: deletes the message under the page.
const MSG_DELETE: Opt = ("Delete message", Act::MsgDelete, txt!("This one only, either way"));
/// APRS-13.1, APRS-13.2, APRS-46.1: the messages' rows under one of ours that is being tried, or ended without an
/// ack, or under any other message.
const MSG_SENDING: [Opt; 8] = [
    ("Stop sending", Act::MsgStop, txt!("No more tries; it stays, cancelled")),
    MSG_DELETE,
    MESSAGES[0],
    MESSAGES[1],
    MESSAGES[2],
    MESSAGES[3],
    MESSAGES[4],
    MESSAGES[5],
];
const MSG_ENDED: [Opt; 8] = [
    ("Send again", Act::MsgResend, txt!("As a new message, tried afresh")),
    MSG_DELETE,
    MESSAGES[0],
    MESSAGES[1],
    MESSAGES[2],
    MESSAGES[3],
    MESSAGES[4],
    MESSAGES[5],
];
const MSG: [Opt; 7] = [MSG_DELETE, MESSAGES[0], MESSAGES[1], MESSAGES[2], MESSAGES[3], MESSAGES[4], MESSAGES[5]];
const GPS: [Opt; 3] = [
    ("Mark here", Act::Do(Simple::MarkHere), txt!("A waypoint at this fix")),
    ("Waypoints", Act::Open(Dest::Waypoints), txt!("Distance and bearing to each")),
    ("GPS settings", Act::Open(Dest::Group(6)), txt!("On or off, format, units, time zone")),
];
const SCOPE: [Opt; 1] = [("Scope settings", Act::Open(Dest::Sub(3, 1)), txt!("Bars, step, speed, trigger, waterfall"))];
/// APRS-17.7 (decision 257): the one APRS list, the same from the APRS slot (OK or hold MENU on home) and from the
/// heard list (hold MENU). OK on the APRS slot opens it on its "Heard" row (APRS mode, KISS) or its "Beacon now"
/// row (beacons alone hold C); a digit opens a row that opens a screen (MENU-25), so OK 1 reads the messages.
pub(crate) const APRS_ROW_HEARD: u8 = 1;
pub(crate) const APRS_ROW_BEACON_NOW: u8 = 3;
const APRS: [Opt; 8] = [
    ("Messages", Act::Open(Dest::AprsMessages), txt!("Inbox, sent and compose")),
    ("Heard", Act::Open(Dest::AprsHeard), txt!("Stations heard, newest first")),
    ("Sent", Act::Open(Dest::AprsSent), txt!("Your beacons and who repeated them")),
    ("Beacon now", Act::Do(Simple::BeaconNow), txt!("Sends your position once (needs a callsign)")),
    ("Event log", Act::Open(Dest::EventLog), txt!("Everything decoded and logged")),
    ("Clear the heard list", Act::Confirm(Simple::ClearHeard), txt!("Stations return when heard")),
    ("APRS settings", Act::Open(Dest::Group(5)), txt!("Beacon, path, symbol, frequency")),
    // APRS-59: at the end, so the rows before keep their numbers (MENU-6.1)
    ("Traffic", Act::Open(Dest::AprsTraffic), txt!("Every packet heard lately, newest first")),
];
/// DEC-21: the pager list, from C's pager card (OK or hold MENU), opened on Pages.
const PAGER: [Opt; 4] = [
    ("Pages", Act::Open(Dest::Pages), txt!("Pages heard, newest first")),
    ("Event log", Act::Open(Dest::EventLog), txt!("Everything decoded and logged")),
    ("Capcode filter", Act::Open(Dest::Text(super::text::TextFor::Capcode)), txt!("Only this capcode; # in it clears")),
    ("Pager settings", Act::Open(Dest::Sub(4, 2)), txt!("Decode, frequency, capcode")),
];
const CHANNELS: [Opt; 1] = [("Show hidden channels", Act::ShowHidden, txt!("Hidden channels stay reachable by number"))];
const WAYPOINTS: [Opt; 6] = [
    ("Mark here", Act::Do(Simple::MarkHere), txt!("A waypoint at this fix")),
    ("Add a grid square", Act::Grid, txt!("A waypoint at a square's centre: FN31pr")),
    ("Arrival alarm", Act::Arrival, txt!("Off, 50 m to 1 km from the one you go to")),
    ("Use as fixed position", Act::Sel(Sel::Fixed, false), txt!("This waypoint, used when there's no fix")),
    ("GPS position", Act::Open(Dest::GpsPosition), txt!("Fix, satellites, grid square")),
    ("Delete", Act::Sel(Sel::Delete, true), txt!("This waypoint only; the rest move up")), // GPS-10.2
];
const STATION: [Opt; 3] = [
    ("Message", Act::Sel(Sel::Message, false), txt!("Write this station a message")),
    ("Save contact", Act::Sel(Sel::Name, false), txt!("Its callsign and a name; renames a saved one")),
    ("Save waypoint", Act::Sel(Sel::Waypoint, false), txt!("Its last position, named with its callsign")),
];
const CONTACTS: [Opt; 3] = [
    ("Edit name", Act::Sel(Sel::Name, false), txt!("Up to 12 characters")),
    ("Delete", Act::Sel(Sel::Delete, true), txt!("Contact goes; messages stay")),
    ("Station", Act::Sel(Sel::Station, false), txt!("Its page, when it is in the heard list")),
];
/// Chapter 28b: the two digital modes, one page each, from their card and from their messages' list. The
/// destination is M17's; DMR's is the talkgroup on its own settings page.
const M17_OPTS: [Opt; 3] = [
    ("Messages", Act::Open(Dest::M17Sms), txt!("Kept newest first; OK reads one, hold MENU writes one")),
    ("Write a message", Act::WriteSms(super::sms::M17_MODE), txt!("Queued as pending: nothing keys up")),
    ("Destination", Act::Open(Dest::Text(super::text::TextFor::M17Dst)), txt!("Who it goes to: a callsign, or @ALL")),
];
const DMR_OPTS: [Opt; 4] = [
    ("Messages", Act::Open(Dest::DmrSms), txt!("Kept newest first; OK reads one, hold MENU writes one")),
    ("Write a message", Act::WriteSms(super::sms::DMR_MODE), txt!("Short data; nothing keys up yet")),
    ("DMR settings", Act::Open(Dest::DmrSetup), txt!("ID, colour code, timeslot, talkgroup")),
    ("Channels", Act::Open(Dest::DmrChannels), txt!("Per-channel colour code, timeslot and talkgroup")),
];
/// Chapter 28b: the quick menu on a digital M17 slot or the M17 card (hold \*): the destination, its messages and
/// writing one.
const M17_QUICK: [Opt; 3] = [
    ("Destination", Act::Open(Dest::Text(super::text::TextFor::M17Dst)), txt!("Who it goes to: a callsign, or @ALL")),
    ("Messages", Act::Open(Dest::M17Sms), txt!("Kept newest first; OK reads one, hold MENU writes one")),
    ("Write a message", Act::WriteSms(super::sms::M17_MODE), txt!("Queued as pending: nothing keys up")),
];
/// Chapter 28b: the quick menu on a digital DMR slot or the DMR card (hold \*): pick a talkgroup or contact from
/// the DMR_CONTACT table or type its ID, read the messages and write one.
const DMR_QUICK: [Opt; 4] = [
    ("Target", Act::PickDmrTarget, txt!("Saved talkgroup or contact; OK picks")),
    ("Type ID", Act::Open(Dest::Text(super::text::TextFor::DmrTarget)), txt!("A talkgroup or contact ID")),
    ("Messages", Act::Open(Dest::DmrSms), txt!("Kept newest first; OK reads one, hold MENU writes one")),
    ("Write a message", Act::WriteSms(super::sms::DMR_MODE), txt!("Short data to the chosen target")),
];

/// Open a digital mode's quick menu over the current screen (chapter 28b): `mode` is [`super::sms::M17_MODE`] or
/// [`super::sms::DMR_MODE`].
pub(crate) fn open_quick(app: &mut App, mode: u8) {
    let of = if mode == super::sms::DMR_MODE { Of::DmrQuick } else { Of::M17Quick };
    app.open_screen(of.screen());
}

pub(crate) fn rows(of: Of) -> &'static [Opt] {
    match of {
        Of::Log => &LOG,
        Of::Heard | Of::AprsCard => &APRS,
        Of::PagerCard => &PAGER,
        Of::Messages => &MESSAGES,
        Of::MsgSending => &MSG_SENDING,
        Of::MsgEnded => &MSG_ENDED,
        Of::Msg => &MSG,
        Of::Gps => &GPS,
        Of::Waypoints => &WAYPOINTS,
        Of::Scope => &SCOPE,
        Of::Channels => &CHANNELS,
        Of::Station => &STATION,
        Of::Contacts => &CONTACTS,
        Of::M17 => &M17_OPTS,
        Of::Dmr => &DMR_OPTS,
        Of::M17Quick => &M17_QUICK,
        Of::DmrQuick => &DMR_QUICK,
    }
}

/// The page's name, for the help box ("Event log MENU").
pub(crate) fn title(of: Of) -> &'static [u8] {
    match of {
        Of::Log => b"Event log",
        Of::Heard => b"APRS heard",
        Of::Messages => b"APRS messages",
        Of::MsgSending | Of::MsgEnded | Of::Msg => b"APRS message",
        Of::Gps => b"GPS position",
        Of::Waypoints => b"Waypoints",
        Of::Scope => b"Scope",
        Of::Channels => b"Channels",
        Of::AprsCard => b"APRS slot",
        Of::PagerCard => b"Pager slot",
        Of::Station => b"APRS station",
        Of::Contacts => b"Contacts",
        Of::M17 => b"M17",
        Of::Dmr => b"DMR",
        Of::M17Quick => b"M17 quick",
        Of::DmrQuick => b"DMR quick",
    }
}

/// A row's value at the right when it shows a setting's state rather than just `>` (chapter 28b): the M17
/// destination and the DMR quick target. False when the row has no such value.
pub(crate) fn right_text(app: &App, store: &impl ChannelStore, act: &Act, b: &mut Buf<24>) -> bool {
    match act {
        Act::Open(Dest::Text(super::text::TextFor::M17Dst)) => {
            let d = &app.set.m17_dst;
            b.set(if d.is_empty() { b"None".as_slice() } else { d.as_bytes() });
            true
        }
        Act::PickDmrTarget => {
            if !super::dmr::target_write_store(app.set, store, b) {
                b.set(b"Defaults");
            }
            true
        }
        _ => false,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Options {
    pub of: Of,
    pub row: u8,
    pub confirm: bool,
}

impl View for Options {
    fn name(self) -> &'static str {
        "Options"
    }

    fn timeout(self) -> Option<u32> {
        Some(MENU_TIMEOUT_MS)
    }

    fn key(self, app: &mut App, e: KeyEvent, store: &impl ChannelStore) {
        use Press::*;
        let all = rows(self.of);
        let (label, act, _) = all[self.row as usize % all.len()];
        match (e.key, e.press) {
            (Key::Up | Key::Down, Short | Repeat) if !self.confirm => self.knob(app, if e.key == Key::Up { -1 } else { 1 }, store),
            // MENU-25: 0 the full menu; as in the menus (MENU-5) a digit picks its row and opens a row that opens a
            // screen; a row that does something waits for OK.
            (Key::Digit(0), Short) if !self.confirm => app.open(Dest::Advanced),
            (Key::Digit(d), Short) if !self.confirm && (d as usize) <= all.len() => {
                let o = Options { row: d - 1, ..self };
                app.screen = Screen::Options(o);
                if matches!(all[d as usize - 1].1, Act::Open(_) | Act::PickDmrTarget) {
                    o.key(app, KeyEvent { key: Key::Menu, press: Short }, store);
                }
            }
            (Key::Menu, Short) => match act {
                Act::Confirm(_) | Act::Sel(_, true) | Act::MsgDelete if !self.confirm => app.screen = Screen::Options(Options { confirm: true, ..self }),
                Act::Sel(s, _) => {
                    app.back();
                    super::contacts::sel(app, s, store);
                }
                Act::Do(Simple::BeaconNow) => {
                    app.back();
                    beacon_now(app, store);
                }
                Act::MsgStop | Act::MsgResend => {
                    app.back();
                    super::msgs::stop_or_resend(app, store, act == Act::MsgStop);
                }
                Act::MsgDelete => {
                    app.back();
                    super::msgs::delete(app, store);
                }
                Act::Do(k) | Act::Confirm(k) => {
                    let op = k.op();
                    if matches!(op, Op::BeaconNow | Op::Send) && app.remote_tx_refused() {
                        return; // LINK-19: a beacon or message now is a transmission
                    }
                    if let Some(why) = app.kiss_holds_aprs().filter(|_| matches!(op, Op::BeaconNow | Op::Send)) {
                        app.back();
                        return app.show_toast(b"Not sent", why.as_bytes(), false); // KISS-10
                    }
                    app.back();
                    if store.data().request(op) {
                        match op {
                            // the log's: the mail badge counts messages (INBOX-3.1); an emptied log has none new (INBOX-3.2)
                            Op::ReadAll | Op::ClearLog => (app.log_unread, app.pages_unread) = (0, 0), // DEC-22: pages are log entries
                            // INBOX-3.2: each message read takes its log entry with it (INBOX-7.1), as one read does
                            // DEC-22: and the pages among them
                            Op::MessagesReadAll => (app.log_unread, app.inbox, app.pages_unread) = (app.log_unread.saturating_sub(app.badge()), 0, 0),
                            Op::ClearMessages => app.inbox = 0, // APRS-46
                            _ => {}
                        }
                        app.show_toast(label.as_bytes(), b"done", false);
                    } else {
                        let why: &[u8] = match op {
                            Op::BeaconNow if !app.set.callsign.as_bytes().is_empty() => b"callsign over 6", // SETUP-13.1
                            Op::BeaconNow => b"set a callsign first", // APRS-8
                            Op::MarkHere => b"needs a GPS fix",
                            _ => b"not possible now",
                        };
                        app.show_toast(label.as_bytes(), why, false);
                    }
                }
                Act::Open(d) => {
                    app.back();
                    // the heard list's own row from the heard list: back to it, not a second one over it (and the
                    // same for a digital mode's messages, chapter 28b)
                    let same = match (d, app.screen) {
                        (Dest::AprsHeard, Screen::Aprs(a)) => !a.station,
                        (Dest::M17Sms, Screen::Sms(s)) => s.mode == super::sms::M17_MODE && s.page == super::sms::LIST,
                        (Dest::DmrSms, Screen::Sms(s)) => s.mode == super::sms::DMR_MODE && s.page == super::sms::LIST,
                        _ => false,
                    };
                    if !same {
                        // a text entry starts from its current value, never from the last screen's buffer
                        if let Dest::Text(to) = d {
                            super::text::open(app, to, store);
                        } else {
                            app.open(d);
                        }
                    }
                }
                Act::PickDmrTarget => {
                    // the picker opens over this page, so picking a contact comes back here with its value shown
                    app.open_screen(Screen::DmrContacts(super::dmr::DmrContacts::new(store)));
                }
                // Chapter 28b: writing a short message, from its card or its list: the SMS screen's writing page,
                // with the App's text buffer empty and ready.
                Act::WriteSms(mode) => {
                    app.back();
                    app.text.clear();
                    app.open_screen(Screen::Sms(super::sms::Sms { page: super::sms::COMPOSE, ..super::sms::Sms::list(mode) }));
                }
                Act::Grid => {
                    app.back();
                    super::text::open(app, super::text::TextFor::GridWaypoint, store);
                }
                Act::Arrival => {
                    let n = crate::settings::ARRIVAL_M.len() as u8;
                    app.set.arrival = (app.set.arrival + 1) % n;
                    app.back();
                    let m = crate::settings::ARRIVAL_M[app.set.arrival as usize];
                    let mut v = Buf::<12>::new();
                    match m {
                        0 => v.set(b"off"),
                        1000 => v.set(b"1 km"),
                        _ => {
                            let _ = ufmt::uwrite!(v, "{} m", m);
                        }
                    }
                    app.show_toast(b"Arrival alarm", v.as_bytes(), false);
                }
                Act::Retries => {
                    let c = app.aprs_cfg();
                    let n = (c.retries.min(crate::aprs::RETRIES_DEFAULT) + 1) % (crate::aprs::RETRIES_DEFAULT + 1);
                    app.edit_aprs(n as i32, |c, v| c.retries = v as u8);
                    app.back();
                    app.show_toast(b"Message retries", retries_text(n).as_bytes(), false);
                }
                Act::ShowHidden => {
                    app.set.show_hidden = !app.set.show_hidden;
                    app.back();
                    let on: &[u8] = if app.set.show_hidden { b"shown" } else { b"left out" };
                    app.show_toast(b"Hidden channels", on, false);
                }
            },
            (Key::Exit, Short) if self.confirm => app.screen = Screen::Options(Options { confirm: false, ..self }),
            (Key::Exit, Short) => app.back(),
            _ => {}
        }
    }

    fn knob(self, app: &mut App, d: i32, _: &impl ChannelStore) {
        if !self.confirm {
            let n = rows(self.of).len() as i32;
            app.screen = Screen::Options(Options { row: (self.row as i32 + d).rem_euclid(n) as u8, ..self });
        }
    }

    fn render(self, app: &mut App, lcd: &mut impl Panel, cx: &Cx<impl ChannelStore>) {
        let all = rows(self.of);
        app.page(lcd, (self.of, self.confirm));
        let retries = retries_text(app.aprs_cfg().retries); // APRS-13.6: the row shows its value
        // APRS-59.10: the APRS list's Traffic row counts the packets dropped as malformed, its help says the last
        // one's reason
        let bad = malformed(self.of, cx.store.data());
        let mut vals: [Buf<24>; 8] = core::array::from_fn(|_| Buf::new());
        for (i, (_, a, _)) in all.iter().enumerate().take(vals.len()) {
            if right_text(app, cx.store, a, &mut vals[i]) {
                continue;
            }
            match a {
                Act::Open(Dest::AprsTraffic) if bad.0 > 0 => vals[i].set(bad.1.as_bytes()),
                Act::Open(_) => vals[i].set(b">"),
                Act::Retries => vals[i].set(retries.as_bytes()),
                _ => {}
            }
        }
        options_page(app, lcd, all.iter().enumerate().map(|(i, (l, _, _))| (l.as_bytes(), vals[i].as_bytes())), self.row);
        let (label, _, help) = all[self.row as usize % all.len()];
        if self.confirm {
            let mut q = Buf::<32>::new();
            q.push(label.as_bytes());
            q.push(b"?");
            app.confirm_box_t(lcd, q.as_bytes(), help);
        } else {
            let mut p = Buf::<24>::new();
            p.set(title(self.of));
            p.push(b" MENU");
            // under the rows and "0 Full menu": six or seven rows push it down
            let y = opts_help_y(all.len());
            match all[self.row as usize % all.len()].1 {
                Act::Open(Dest::AprsTraffic) if bad.0 > 0 => {
                    if app.dirty(crate::screens::shared::R_HELP, crate::screens::shared::Mix::new().h(&3u8).h(&bad.2).h(&p).get()) {
                        ferrite_ui::widgets::help_box(lcd, y, 46, bad.2.as_bytes(), p.as_bytes());
                    }
                }
                _ => app.help_txt(lcd, y, 46, help, p.as_bytes()),
            }
        }
    }

    fn hints(self, _: &App) -> Hints {
        if self.confirm {
            hints!("OK" "Confirm", "BACK" "Keep")
        } else {
            hints!("OK" "Do it", "0" "Full menu", "BACK" "Back")
        }
    }

    /// The quick menu is a menu, not home: PTT on it never keys (the qmenu rule, chapter 28b).
    fn ptt(self, app: &mut App, down: bool, store: &impl ChannelStore) {
        if !matches!(self.of, Of::M17Quick | Of::DmrQuick) && down {
            if super::hf::in_hf(app) {
                return super::hf::transmit(app, store);
            }
            super::nav::transmit(app, store);
        }
    }
}

/// APRS-59.10: on the APRS list, the packets dropped as malformed since power-on: the count, the Traffic row's
/// value ("3 malformed") and its help ("3 malformed since power-on, the last: bad Mic-E"); a count of 0 elsewhere.
pub(crate) fn malformed(of: Of, d: &dyn crate::data::Data) -> (u16, Buf<16>, Buf<64>) {
    let (n, why) = if matches!(of, Of::Heard | Of::AprsCard) { d.aprs_malformed() } else { (0, "") };
    let (mut row, mut help) = (Buf::<16>::new(), Buf::<64>::new());
    if n > 0 {
        let _ = ufmt::uwrite!(row, "{} malformed", n);
        let _ = ufmt::uwrite!(help, "{} malformed since power-on, the last: {}", n, why);
    }
    (n, row, help)
}

/// APRS-13.6: message retries as shown: "off", or the count.
fn retries_text(n: u8) -> Buf<4> {
    let mut b = Buf::<4>::new();
    if n == 0 {
        b.set(b"off");
    } else {
        let _ = ufmt::uwrite!(b, "{}", n.min(crate::aprs::RETRIES_DEFAULT));
    }
    b
}

/// Where an options page's help box goes (under five rows and "0 Full menu"; lower under more).
pub(crate) const OPTS_HELP_Y: i32 = 140;
/// An options page's rows (decision 372: the menus' 14 px text in 25 px rows).
pub(crate) const OPTS_ROW_H: i32 = 25;

/// The help box's place under `rows` rows and "0 Full menu".
pub(crate) fn opts_help_y(rows: usize) -> i32 {
    OPTS_HELP_Y.max(23 + OPTS_ROW_H * (rows as i32 + 1) + 6)
}

/// An options page's rows, the one style (MENU-25): numbered 1-n with their values, the selected one
/// highlighted, then "0 Full menu".
pub(crate) fn options_page<'a>(app: &mut App, lcd: &mut impl Panel, rows: impl Iterator<Item = (&'a [u8], &'a [u8])>, sel: u8) {
    let mut n = 0;
    for (i, (name, value)) in rows.enumerate() {
        let r = Row { num: Some(i as u8 + 1), name, value, dot: false, selected: i as u8 == sel, grey: false };
        app.menu_row(lcd, i, 23 + OPTS_ROW_H * i as i32, OPTS_ROW_H, &r);
        n = i + 1;
    }
    let r = Row { num: Some(0), name: b"Full menu", value: b">", dot: false, selected: false, grey: false };
    app.menu_row(lcd, n, 23 + OPTS_ROW_H * n as i32, OPTS_ROW_H, &r);
}

/// Beacon now (APRS-17.7, APRS-17.8): from the APRS list, hold V/M on the APRS card and V/M in compose. Refused while the link
/// may not transmit (LINK-19) or KISS holds C (KISS-10); a refusal says why.
pub(crate) fn beacon_now(app: &mut App, store: &impl ChannelStore) {
    if app.remote_tx_refused() {
        return;
    }
    if let Err((head, why)) = send_beacon(app, store) {
        app.show_toast(head.as_bytes(), why.as_bytes(), false);
    }
}

/// A beacon now (APRS-17.8), from the radio's keys or the link's `BEACON` (LINK-69): asked of the APRS task and
/// "Beacon now / done" shown, or refused with the toast's two lines and nothing asked.
pub(crate) fn send_beacon(app: &mut App, store: &impl ChannelStore) -> Result<(), (&'static str, &'static str)> {
    if let Some(why) = app.kiss_holds_aprs() {
        return Err(("Not sent", why));
    }
    // APRS-17.9: with neither APRS mode nor beacons holding C nothing may send, so the beacon isn't asked for
    // (asked for, it would wait and go the moment either came on).
    if app.aprs_holder().is_none() {
        return Err(("Not sent", "APRS and beacons off"));
    }
    if !store.data().request(Op::BeaconNow) {
        return Err(("Beacon now", if app.set.callsign.as_bytes().is_empty() { "set a callsign first" } else { "callsign over 6" }));
    }
    app.toast_t(b"Beacon now", txt!("done"));
    Ok(())
}
