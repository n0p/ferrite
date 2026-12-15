//! TONE-21: the talk permit. MENU 0 7 5 7 opens its editor; the knob sets each step's pitch and length within
//! the voice band and the 500 ms cap; # turns it on or off; OK previews it (TONE-21.4); the Radio task gets
//! every change, and the settings keep it across a power cycle.

use super::*;
use crate::persist::{Persist, SliceSource, Sink};
use crate::screens::nav::{Dest, MENU0};
use crate::screens::permit::{step_hz, step_ms};
use ferrite_core::permit::{HZ_MAX, HZ_MIN, MAX_MS};

struct V(Vec<u8>);
impl Sink for V {
    fn put(&mut self, b: &[u8]) {
        self.0.extend_from_slice(b);
    }
}

fn steps(v: &[RadioCmd]) -> Vec<(u8, u16, u16)> {
    v.iter().filter_map(|c| if let RadioCmd::PermitStep { i, hz, ms } = *c { Some((i, hz, ms)) } else { None }).collect()
}

fn editor() -> T {
    let mut t = T::new();
    t.open(Dest::Permit);
    assert!(matches!(t.app.screen(), Screen::Permit(_)), "TONE-21: 0 7 5 7 opens the editor");
    t.cmds();
    t
}

/// TONE-21: the editor is MENU 0 7 5 7, the last row of Sounds; it starts off.
#[test]
fn tone_21_at_0_7_5_7_and_off_at_first() {
    assert!(MENU0.iter().any(|&(p, d)| p == [7, 5, 7] && d == Dest::Permit));
    const { assert!(!crate::settings::Settings::DEFAULT.permit_on) };
    assert_eq!(crate::settings::Settings::DEFAULT.permit(), [(0, 0); 6], "off: nothing to play");
}

/// TONE-21: pitch is Silence or 300-3000 Hz in 10 Hz steps; turning down from 300 gives Silence.
#[test]
fn tone_21_pitch_steps() {
    assert_eq!(step_hz(0, 1), HZ_MIN);
    assert_eq!(step_hz(HZ_MIN, -1), 0);
    assert_eq!(step_hz(0, -1), 0);
    assert_eq!(step_hz(1200, 3), 1230);
    assert_eq!(step_hz(HZ_MAX, 5), HZ_MAX);
}

/// TONE-21: a length never takes the sequence past 500 ms; past the end (0 ms) a step is free to change.
#[test]
fn tone_21_lengths_stay_within_500_ms() {
    let ms = [200, 200, 50, 0, 0, 0];
    assert_eq!(step_ms(&ms, 2, 20), 100, "stops at what is left");
    assert_eq!(step_ms(&ms, 0, -1), 190);
    assert_eq!(step_ms(&[MAX_MS, 0, 0, 0, 0, 0], 0, 1), MAX_MS);
}

/// TONE-21, TONE-21.4: the knob edits the picked step and sends the sequence; # turns it on; OK previews the
/// edited steps even while off, then puts the Radio task's copy back.
#[test]
fn tone_21_edit_toggle_and_preview() {
    let mut t = editor();
    t.knob(2); // step 1's pitch: 1200 -> 1220
    assert_eq!(t.app.set.permit_hz[0], 1220);
    assert_eq!(steps(&t.cmds()), (0..6).map(|i| (i, 0, 0)).collect::<Vec<_>>(), "off: all 0 ms to the radio");
    t.tap(Key::Menu);
    let v = t.cmds();
    let at = v.iter().position(|c| *c == RadioCmd::PermitPreview).expect("TONE-21.4: a preview");
    assert_eq!(steps(&v[..at])[0], (0, 1220, 60), "the preview plays the steps as edited");
    assert!(steps(&v[at..]).iter().all(|s| s.2 == 0), "then the off copy back");
    t.tap(Key::Hash);
    assert!(t.app.set.permit_on);
    assert_eq!(steps(&t.cmds())[0], (0, 1220, 60), "on: the radio has the sequence");
    t.tap(Key::Right);
    t.knob(-6); // step 1's length: 60 -> 0, the end
    assert_eq!(t.app.set.permit_ms[0], 0);
    t.tap(Key::Exit);
    assert!(!matches!(t.app.screen(), Screen::Permit(_)), "BACK leaves");
}

/// TONE-21: the settings keep the sequence and its switch across a save and load; an older record (0.9.9's, ending
/// at the e-mail's rest) keeps the defaults and loads its own fields unchanged.
#[test]
fn tone_21_round_trips() {
    let mut a = crate::settings::Settings::DEFAULT;
    a.air_freq = true;
    a.set_owner_line(2, b"firstname.lastname@mail.example-club.org");
    a.permit_on = true;
    a.permit_hz = [900, 0, 2400, 300, 0, 0];
    a.permit_ms = [40, 10, 90, 30, 0, 0];
    let mut v = V(Vec::new());
    a.save(&mut v);
    let mut b = crate::settings::Settings::DEFAULT;
    b.load(&mut SliceSource(&v.0));
    assert_eq!((b.permit_on, b.permit_hz, b.permit_ms), (a.permit_on, a.permit_hz, a.permit_ms));
    let mut old = crate::settings::Settings::DEFAULT;
    old.load(&mut SliceSource(&v.0[..v.0.len() - crate::persist::DIGI_TAIL_BYTES - crate::persist::PERMIT_BYTES - crate::persist::KEYS_DIM_AF_BYTES]));
    assert_eq!((old.permit_on, old.permit_hz), (false, crate::settings::Settings::DEFAULT.permit_hz));
    assert_eq!((old.air_freq, old.email_more, old.owner_line(2)), (true, a.email_more, a.owner_line(2)), "the older record's own end in place");
}

/// TONE-21: the editor draws, with a status bar name.
#[test]
fn tone_21_editor_draws() {
    let mut t = editor();
    let mut fb = FrameBuffer::new();
    t.render(&mut fb);
    assert!(count_px(&fb, 20, 300, |c| c != BG) > 100);
}

/// KEY-7.7, DISP-15.8, DISP-15.9, SND-15: PTT B, Dim, Dark after and the four filters keep their values across a save
/// and load, at the record's end; a record from before them (ending at the talk permit) reads the defaults (Slot B,
/// Dim off, Never, every filter on) and loads its own fields unchanged.
#[test]
fn keys_dim_filters_round_trip() {
    let mut a = crate::settings::Settings::DEFAULT;
    a.permit_on = true;
    (a.ptt_b, a.dim, a.dim_off) = (1, true, 3);
    (a.tx_hpf, a.preemph, a.rx_hpf, a.deemph) = (false, true, false, false);
    let mut v = V(Vec::new());
    a.save(&mut v);
    let mut b = crate::settings::Settings::DEFAULT;
    b.load(&mut SliceSource(&v.0));
    assert_eq!(b, a);
    let mut old = crate::settings::Settings::DEFAULT;
    old.load(&mut SliceSource(&v.0[..v.0.len() - crate::persist::DIGI_TAIL_BYTES - crate::persist::KEYS_DIM_AF_BYTES]));
    let d = crate::settings::Settings::DEFAULT;
    assert_eq!((old.ptt_b, old.dim, old.dim_off), (d.ptt_b, d.dim, d.dim_off));
    assert_eq!(old.audio_filters(), ferrite_core::msg::AudioFilters::STOCK);
    assert!(old.permit_on, "the older record's own end in place");
    let mut bad = crate::settings::Settings { ptt_b: 9, dim_off: 40, ..d };
    bad.sanitize();
    assert_eq!((bad.ptt_b, bad.dim_off), (0, 0), "a damaged record: Slot B, Never");
}
