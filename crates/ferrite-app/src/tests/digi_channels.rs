//! DMR and M17 as channel/slot modes: the indices and names, editing a channel to them, the automatic digital
//! decoder request, and voice PTT refused with a toast (no digital voice).

use super::*;
use crate::chan::{channel, Channel};
use crate::screens::chedit::ChEdit;
#[cfg(feature = "voice")]
use crate::data::Data;
use crate::screens::transmit::{power_name, short, tx_block};
#[cfg(feature = "voice")]
use crate::screens::transmit::TxRefused;
use crate::slot::{mode_narrow, DMR, M17};
use ferrite_core::msg::DecoderKind;
use ferrite_core::txplan::{Refusal, Region};

fn digi_channel(rx: Freq10, mode: u8) -> Channel {
    let cfg = crate::slot::SlotCfg { mode, narrow: mode_narrow(mode), ..DEFAULT_CFG };
    channel(7, 0, rx, "Digi", cfg)
}

/// The channel editor's Mode cell steps through DMR and M17 on a VHF/UHF channel, saves the channel with the mode
/// and narrow clear; the channel's rules allow them there and refuse them on an HF channel.
#[test]
fn channel_editor_selects_dmr_and_m17() {
    let mut t = T::new();
    t.app.set_channel(0, 0, 0, &store());
    t.wait(100);
    t.hold(Key::Slot);
    assert_eq!(t.app.screen().name(), "Channel editor");
    t.app.screen = Screen::ChEdit(ChEdit { cell: 3 }); // Mode (the grid's first cell)
    while t.app.pop_write().is_some() {}
    // Sample channel 0 is NFM (slot index 1): AM, NAM, WFM, DMR.
    for _ in 0..4 {
        t.knob(1);
        while t.app.pop_write().is_some() {}
    }
    let c = t.app.slots[0].ch.unwrap();
    assert_eq!((c.cfg.mode, c.cfg.narrow), (DMR, false));
    t.knob(-1);
    assert_eq!(t.app.slots[0].ch.unwrap().cfg.mode, crate::slot::WFM);
    t.knob(1);
    t.knob(1); // DMR -> M17
    let c = t.app.slots[0].ch.unwrap();
    assert_eq!((c.cfg.mode, c.cfg.narrow), (M17, false));
    assert!(matches!(t.app.pop_write(), Some(crate::chan::ChanWrite::Put { ch, .. }) if ch.cfg.mode == M17), "the channel is saved with M17");
    // The channel rules: VHF/UHF takes them, HF does not.
    assert_eq!(crate::chfield::check_edit(&digi_channel(mhz(445), DMR)), Ok(()));
    assert_eq!(crate::chfield::check_edit(&digi_channel(mhz(445), M17)), Ok(()));
    let hf = digi_channel(mhz(28) + 40_000, DMR);
    assert_eq!(crate::chfield::check_edit(&hf), Err(crate::chfield::Refusal::HfMode));
}

/// The active slot's digital mode asks for its 4FSK decoder (DMR or M17); a plain mode, Low Power Mode and HF
/// mode ask for none. A VFO in a digital mode asks for it too (the VFO can pick the slot modes).
#[test]
fn digi_decoder_follows_the_active_slot() {
    let mut t = T::new();
    assert_eq!(t.app.digi_decoder(), None, "a plain VFO wants no digital decoder");
    t.app.slots[0].ch = Some(digi_channel(mhz(445), DMR));
    t.app.slots[0].vfo_mode = false;
    assert_eq!(t.app.digi_decoder(), Some(DecoderKind::Dmr));
    t.app.slots[0].ch = Some(digi_channel(mhz(445), M17));
    assert_eq!(t.app.digi_decoder(), Some(DecoderKind::M17));
    t.app.slots[0].vfo_mode = true;
    t.app.slots[0].cfg.mode = DMR;
    assert_eq!(t.app.digi_decoder(), Some(DecoderKind::Dmr), "a digital VFO too");
    t.app.slots[0].cfg.mode = 1;
    assert_eq!(t.app.digi_decoder(), None);
    t.app.slots[0].vfo_mode = false;
    t.app.set_lpm_mode(1);
    t.app.slots[0].ch = Some(digi_channel(mhz(445), DMR));
    assert_eq!(t.app.digi_decoder(), None, "Low Power Mode stops the decoders (PWR-24)");
    t.app.set_lpm_mode(0);
    t.app.radio.mode = crate::screens::activity::Mode::Hf;
    assert_eq!(t.app.digi_decoder(), None, "HF mode pauses them (HF-6.1)");
}

/// DEC-18, revised: the active slot's digital decoder (DMR or M17) takes the one decoder slot over APRS's AFSK,
/// so a DMR/M17 channel receives voice and messages with APRS mode still on; on any other active slot APRS keeps
/// the slot first, and Low Power Mode pauses both.
#[test]
fn active_digital_slot_wins_over_aprs_decoder() {
    let mut t = T::new();
    t.app.set.aprs_mode = true;
    assert!(t.app.aprs_decoding());
    assert_eq!(t.app.decoder_wanted(), DecoderKind::Afsk, "APRS on a plain active slot");
    t.app.slots[0].ch = Some(digi_channel(mhz(445), DMR));
    t.app.slots[0].vfo_mode = false;
    assert_eq!(t.app.decoder_wanted(), DecoderKind::Dmr, "the active DMR slot wins over APRS");
    t.app.slots[0].ch = Some(digi_channel(mhz(445), M17));
    assert_eq!(t.app.decoder_wanted(), DecoderKind::M17, "the active M17 slot too");
    t.app.slots[0].vfo_mode = true;
    t.app.slots[0].cfg.mode = 1; // NFM VFO
    assert_eq!(t.app.decoder_wanted(), DecoderKind::Afsk, "APRS gets the slot back on an analog slot");
    t.app.set_lpm_mode(1);
    assert_eq!(t.app.decoder_wanted(), DecoderKind::Off, "Low Power Mode pauses the decoders");
    t.app.set_lpm_mode(0);
    t.app.set.aprs_mode = false;
    assert_eq!(t.app.decoder_wanted(), DecoderKind::Off, "nothing wants the slot");
}

/// TX-20: PTT on a digital channel or VFO is refused with a clear toast (no digital voice), nothing keys, and the
/// power chip says No TX; the Radio task's own check refuses voice too while a data key-up stays allowed. With
/// `voice`, M17 keys voice (test below) and DMR needs its ID and destination (its own refusals).
#[test]
fn ptt_on_digital_is_refused_with_a_toast() {
    let mut t = T::new();
    t.app.radio.tx_built = true;
    t.app.set_region(Some(Region::Us), false);
    t.app.set.set_callsign(b"VA7FER");
    for mode in [DMR, M17] {
        if cfg!(feature = "voice") {
            continue; // with the private `voice` feature M17 keys voice and DMR has its own refusals
        }
        t.app.slots[0].ch = Some(digi_channel(mhz(445), mode));
        t.app.slots[0].vfo_mode = false;
        t.cmds();
        assert_eq!(tx_block(&t.app, 0), Some(Refusal::DigitalRxOnly));
        assert_eq!(power_name(&t.app, 0), "No TX");
        assert_eq!(short(Refusal::DigitalRxOnly), "no digital voice");
        t.press(Key::PTT, 100);
        assert!(matches!(t.app.screen(), Screen::Home), "a toast, not the refused screen");
        let toast = t.app.toast.expect("a toast");
        assert_eq!(toast.head.as_bytes(), b"No voice TX");
        assert_eq!(toast.body.as_bytes(), b"SMS sends data");
        assert!(!t.cmds().iter().any(|c| matches!(c, RadioCmd::Transmit { on: true, .. })), "never keyed");
    }
    // Auto transmissions are refused too (the same refusal's words).
    if cfg!(feature = "voice") {
        t.app.slots[0].ch = Some(digi_channel(mhz(445), DMR));
        t.app.slots[0].vfo_mode = false;
        t.cmds();
    }
    assert!(!crate::screens::transmit::auto_tx(&mut t.app, 0, b"Beacon"));
    assert_eq!(
        t.app.toast.expect("a toast").body.as_bytes(),
        if cfg!(feature = "voice") { &b"no DMR ID"[..] } else { &b"no digital voice"[..] }
    );

    // Voice branch: a DMR channel or VFO with no DMR ID or no destination is refused with its own reason on the
    // refused screen, nothing keys, and the power chip says No TX.
    #[cfg(feature = "voice")]
    {
        t.app.slots[0].ch = Some(digi_channel(mhz(445), DMR));
        t.app.slots[0].vfo_mode = false;
        t.app.set.dmr_id = 0;
        t.cmds();
        assert_eq!(tx_block(&t.app, 0), Some(Refusal::NoDmrId));
        assert_eq!(power_name(&t.app, 0), "No TX");
        assert_eq!(short(Refusal::NoDmrId), "no DMR ID");
        t.app.go_home();
        t.press(Key::PTT, 100);
        assert!(
            matches!(t.app.screen(), Screen::TxRefused(TxRefused { why: Refusal::NoDmrId, slot: 0 })),
            "{:?}",
            t.app.screen()
        );
        assert!(!t.cmds().iter().any(|c| matches!(c, RadioCmd::Transmit { on: true, .. })), "never keyed");
        let mut t2 = T::new();
        t2.app.radio.tx_built = true;
        t2.app.set_region(Some(Region::Us), false);
        t2.app.slots[0].ch = Some(digi_channel(mhz(445), DMR));
        t2.app.slots[0].vfo_mode = false;
        t2.app.set.dmr_id = 1_234_567;
        t2.app.set.dmr_tg = 0;
        t2.cmds();
        assert_eq!(tx_block(&t2.app, 0), Some(Refusal::NoDmrDest));
        assert_eq!(power_name(&t2.app, 0), "No TX");
        assert_eq!(short(Refusal::NoDmrDest), "no DMR target");
        t2.app.go_home();
        t2.press(Key::PTT, 100);
        assert!(
            matches!(t2.app.screen(), Screen::TxRefused(TxRefused { why: Refusal::NoDmrDest, slot: 0 })),
            "{:?}",
            t2.app.screen()
        );
        assert!(!t2.cmds().iter().any(|c| matches!(c, RadioCmd::Transmit { on: true, .. })), "never keyed");
    }
}

/// Voice branch: an M17 channel (or VFO) with `voice` keys a voice PTT: the
/// UI sends the source/destination addresses (DigiCfg), the TX plan and the
/// key-up, then on PTT release the unkey; DMR needs its own ID and destination.
#[cfg(feature = "voice")]
#[test]
fn m17_voice_ptt_keys_and_unkeys() {
    let mut t = T::new();
    t.app.radio.tx_built = true;
    t.app.set_region(Some(Region::Us), false);
    t.app.set.set_callsign(b"VA7FER");
    t.app.set.m17_dst = {
        let mut x = crate::settings::Text::EMPTY;
        for &c in b"VE7ABC" {
            x.push(c);
        }
        x
    };
    // M17 VFO (and the same test covers a channel via the slot config).
    t.app.slots[0].vfo_mode = true;
    t.app.slots[0].cfg.mode = M17;
    t.cmds();
    assert_eq!(tx_block(&t.app, 0), None, "M17 voice may key");
    assert_eq!(power_name(&t.app, 0), "LOW");
    let s = store();
    t.app.key_down(Key::PTT, t.t, &s);
    let cmds = t.cmds();
    let src = ferrite_core::digitx::m17_address("VA7FER").unwrap();
    let dst = ferrite_core::digitx::m17_address("VE7ABC").unwrap();
    let cfg = |what: u8| cmds.iter().find_map(|c| match c {
        RadioCmd::DigiCfg(x) if x.what == what => Some(x.value()),
        _ => None,
    });
    assert_eq!(cfg(ferrite_core::msg::DigiCfg::M17_SRC), Some(ferrite_core::digitx::addr_value(&src)));
    assert_eq!(cfg(ferrite_core::msg::DigiCfg::M17_DST), Some(ferrite_core::digitx::addr_value(&dst)));
    assert!(cmds.iter().any(|c| matches!(c, RadioCmd::TxPlan { .. })));
    assert!(cmds.contains(&RadioCmd::Transmit { slot: 0, on: true }), "the key-up is sent");
    assert_eq!(t.app.radio.keyed, Some(0));
    // On release the UI asks for the unkey (the Radio task closes with EOS and unkeys).
    t.t += 200;
    t.app.key_up(Key::PTT, t.t, &s);
    let cmds = t.cmds();
    assert!(cmds.contains(&RadioCmd::Transmit { slot: 0, on: false }), "the release is sent");

    // DMR on the same slot with no ID yet: its own refusal, nothing keyed.
    t.app.slots[0].cfg.mode = DMR;
    t.cmds();
    assert_eq!(tx_block(&t.app, 0), Some(Refusal::NoDmrId));
    // An M17 channel (not just the VFO) keys voice too.
    t.app.slots[0].ch = Some(digi_channel(mhz(445), M17));
    t.app.slots[0].vfo_mode = false;
    assert_eq!(tx_block(&t.app, 0), None);
}

/// Voice branch: a DMR channel's table entry supplies CC, TS and TG to the voice key-up's DigiCfg (as the SMS
/// screen does), the quick target overrides the talkgroup and its kind picks group or unit-to-unit, and a VFO
/// sends the radio's defaults; `DMR_UNIT` marks a private call. Power reads LOW while DMR voice may key.
#[cfg(feature = "voice")]
#[test]
fn dmr_voice_ptt_sends_cfg_from_table_and_quick_target() {
    use crate::data::Op;
    use crate::sample::Sample;
    let mut t = T::new();
    t.app.radio.tx_built = true;
    t.app.set_region(Some(Region::Us), false);
    t.app.set.dmr_id = 2_145_014;
    t.app.set.dmr_cc = 3;
    t.app.set.dmr_ts = 1;
    t.app.set.dmr_tg = 999;
    let s = Sample::new();
    // Active slot A on sample channel 0 with a DMR table entry; make its config DMR (the sample channel is NFM).
    assert!(s.request(Op::DmrChannel(crate::dmr::DmrChannel { num: 0, cc: 7, ts: 2, tg: 4242 })));
    t.app.set_channel(0, 0, 0, &s);
    {
        let ch = t.app.slots[0].ch.as_mut().expect("channel 0");
        ch.cfg.mode = DMR;
        ch.cfg.narrow = false;
    }
    assert_eq!(t.app.slot(0).ch.map(|c| c.num), Some(0));
    t.app.slots[0].vfo_mode = false;
    t.cmds();
    assert_eq!(tx_block(&t.app, 0), None, "DMR voice may key");
    assert_eq!(power_name(&t.app, 0), "LOW");

    let cfg = |cmds: &[RadioCmd], what: u8| -> Option<u64> {
        cmds.iter().find_map(|c| match c {
            RadioCmd::DigiCfg(x) if x.what == what => Some(x.value()),
            _ => None,
        })
    };
    // Group call (no quick target): the channel table's CC 7, TS 2 and TG 4242, unit flag 0.
    t.app.key_down(Key::PTT, t.t, &s);
    let cmds = t.cmds();
    assert_eq!(cfg(&cmds, ferrite_core::msg::DigiCfg::DMR_ID), Some(2_145_014));
    assert_eq!(cfg(&cmds, ferrite_core::msg::DigiCfg::DMR_TG), Some(4242), "channel table TG");
    assert_eq!(cfg(&cmds, ferrite_core::msg::DigiCfg::DMR_CC_TS), Some(7 | (2 << 4)), "channel table CC/TS");
    assert_eq!(cfg(&cmds, ferrite_core::msg::DigiCfg::DMR_UNIT), Some(0), "group call");
    assert!(cmds.iter().any(|c| matches!(c, RadioCmd::TxPlan { .. })));
    assert!(cmds.contains(&RadioCmd::Transmit { slot: 0, on: true }));
    assert_eq!(t.app.radio.keyed, Some(0));
    t.t += 200;
    t.app.key_up(Key::PTT, t.t, &s);
    assert!(t.cmds().contains(&RadioCmd::Transmit { slot: 0, on: false }), "unkey sent");

    // A quick contact target: private call, its ID in DMR_TG, table CC/TS kept, unit flag 1.
    t.app.set.dmr_to_kind = crate::screens::dmr::TO_CONTACT;
    t.app.set.dmr_tg = 2_145_015;
    t.app.key_down(Key::PTT, t.t, &s);
    let cmds = t.cmds();
    assert_eq!(cfg(&cmds, ferrite_core::msg::DigiCfg::DMR_TG), Some(2_145_015), "quick target ID");
    assert_eq!(cfg(&cmds, ferrite_core::msg::DigiCfg::DMR_CC_TS), Some(7 | (2 << 4)), "channel table CC/TS");
    assert_eq!(cfg(&cmds, ferrite_core::msg::DigiCfg::DMR_UNIT), Some(1), "unit-to-unit");
    t.t += 200;
    t.app.key_up(Key::PTT, t.t, &s);
    t.cmds();

    // A quick talkgroup target: group call, its ID in DMR_TG.
    t.app.set.dmr_to_kind = crate::screens::dmr::TO_TG;
    t.app.set.dmr_tg = 91;
    t.app.key_down(Key::PTT, t.t, &s);
    let cmds = t.cmds();
    assert_eq!(cfg(&cmds, ferrite_core::msg::DigiCfg::DMR_TG), Some(91), "quick talkgroup");
    assert_eq!(cfg(&cmds, ferrite_core::msg::DigiCfg::DMR_UNIT), Some(0), "group call");
    t.t += 200;
    t.app.key_up(Key::PTT, t.t, &s);
    t.cmds();

    // A DMR VFO (no channel table): the radio's settings defaults go out; group with TO_NONE.
    t.app.set.dmr_to_kind = crate::screens::dmr::TO_NONE;
    t.app.set.dmr_to_idx = 0xFF;
    t.app.set.dmr_tg = 999;
    t.app.slots[0].ch = None;
    t.app.slots[0].vfo_mode = true;
    t.app.slots[0].cfg.mode = DMR;
    t.app.key_down(Key::PTT, t.t, &s);
    let cmds = t.cmds();
    assert_eq!(cfg(&cmds, ferrite_core::msg::DigiCfg::DMR_TG), Some(999), "settings TG");
    assert_eq!(cfg(&cmds, ferrite_core::msg::DigiCfg::DMR_CC_TS), Some(3 | (1 << 4)), "settings CC/TS");
    assert_eq!(cfg(&cmds, ferrite_core::msg::DigiCfg::DMR_UNIT), Some(0), "group call");
    t.t += 200;
    t.app.key_up(Key::PTT, t.t, &s);
}
