//! DMR and M17 channel records: the 64-byte channel record keeps their mode byte through save and reload, and a
//! DMR channel recalled in the simulator is decoded by its mode, refuses voice PTT with a toast and survives a
//! power cycle.

mod common;

use common::Radio;
use ferrite_app::chan::{channel, ChanWrite, ChannelStore, NO_ZONE};
use ferrite_app::data::NoData;
use ferrite_app::slot::{mode_narrow, SlotCfg, DEFAULT_CFG, DMR, M17};
use ferrite_core::freq::mhz;
use ferrite_core::keys::Key;
use ferrite_core::msg::{DecoderKind, RadioCmd};
use ferrite_store::records::{ch_decode, ch_encode, CH_LEN};
use ferrite_store::sim::SimFlash;
use ferrite_store::FlashStore;

fn digi_channel(num: u16, rx: u32, mode: u8) -> ferrite_app::chan::Channel {
    let cfg = SlotCfg { mode, narrow: mode_narrow(mode), ..DEFAULT_CFG };
    channel(num, NO_ZONE, rx, if mode == DMR { "DMR chan" } else { "M17 chan" }, cfg)
}

/// The channel record's mode byte (offset 8), and a full flash-store round trip through the real records.
#[test]
fn digital_channel_mode_survives_store_round_trip() {
    for (mode, rx) in [(DMR, mhz(445)), (M17, mhz(446) + 500_000)] {
        let c = digi_channel(7, rx, mode);
        let rec = ch_encode(&c, &[0xFF; CH_LEN]);
        assert_eq!(rec[8], mode, "the record's mode byte");
        let back = ch_decode(7, &rec).expect("a valid channel record");
        assert_eq!((back.cfg.mode, back.cfg.narrow), (mode, false));

        let s = FlashStore::mount(SimFlash::new(), NoData);
        assert!(s.apply(ChanWrite::Put { ch: c, from: None }));
        let f = s.into_parts().0;
        let s = FlashStore::mount(f, NoData);
        let back = ChannelStore::get(&s, 7).expect("saved channel");
        assert_eq!((back.cfg.mode, back.cfg.narrow), (mode, false), "reloaded from flash");
        assert_eq!(back, c);
    }
}

/// A DMR channel made with the terminal, recalled on home: the slot asks for the DMR decoder (and not the FM
/// voice path), PTT gives the clear toast and keys nothing, and a power cycle keeps the channel's mode.
#[test]
fn dmr_channel_journey() {
    let mut r = Radio::new();
    r.sim.term_feed(b"\r:ch 5 \"DMR call\" 445.00000 mode=DMR\r");
    r.wait(400);
    let _ = r.sim.term_take();
    let c = ChannelStore::get(r.sim.store(), 4).expect("the channel was saved");
    assert_eq!((c.cfg.mode, c.cfg.narrow), (DMR, false));

    // Recall CH 005 on home: V/M to channel mode, type 5, OK.
    r.run("home; press VM; wait 300ms; type 5; press OK; wait 400ms");
    assert_eq!(r.sim.app().slot(0).ch.map(|c| c.num), Some(4), "the channel recalled");
    assert_eq!(r.sim.app().digi_decoder(), Some(DecoderKind::Dmr), "the active DMR channel asks for its decoder");
    r.expect_text("DMR");
    r.take_cmds();
    r.down(Key::Ptt(ferrite_core::keys::PTT_A)).wait(200);
    r.expect_text("No digital voice");
    r.up(Key::Ptt(ferrite_core::keys::PTT_A)).wait(200);
    assert!(!r.sim.radio().live.tx.keyed, "no voice key-up on a digital channel");
    assert!(!r.take_cmds().iter().any(|c| matches!(c, RadioCmd::Transmit { on: true, .. })));

    // Power cycle: the slot's channel comes back with DMR, and so does the decoder request.
    r.wait(2500);
    r.event(ferrite_sim::simcore::Event::PowerSwitch);
    r.wait(3000);
    r.event(ferrite_sim::simcore::Event::PowerSwitch);
    r.wait(4000);
    r.expect_screen("Home");
    let mode = |r: &Radio| r.sim.app().slot(0).ch.map(|c| c.cfg.mode);
    assert_eq!(mode(&r), Some(DMR), "a power cycle keeps the channel's mode");
    assert_eq!(r.sim.app().digi_decoder(), Some(DecoderKind::Dmr));
}
