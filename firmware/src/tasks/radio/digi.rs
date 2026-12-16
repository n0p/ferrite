//! M17-1, DMR-1: the 4FSK decoders' findings, from the DSP task, and the short messages the SMS screen writes,
//! into the snapshot their screens read ([`LiveAll::digi`]); and the short-message transmission (`DigiSend`):
//! the Radio task keys as data, plays the mode's generator on DAC1, unkeys without tail and clears the pending
//! mark once the burst is out.

use super::*;

impl Radio {
    /// Drains what the DSP task found since the last pass, and any part of a short message sent on its channel,
    /// before the snapshot goes out: each mode's last finding and the short messages in the ring. Cheap when
    /// nothing came (two empty queues).
    ///
    /// The DSP task sends without waiting, so a finding that finds its queue full is dropped: the screens keep the
    /// one before it, and the DSP task's own counters (`M17_FRAMES`, `DMR_FRAMES`) still count it.
    #[inline(never)]
    pub(super) fn digi(&mut self) {
        while let Ok(p) = crate::tasks::dsp::DIGI_SMS.try_receive() {
            self.digi_sms(&p, now_s());
        }
        while let Ok(f) = crate::tasks::dsp::DIGI_RX.try_receive() {
            self.live.digi.found(&f, now_s());
        }
    }

    /// One part of a short message the SMS screen wrote ([`RadioCmd::DigiSms`]): into [`Radio::sms_asm`], and the
    /// message into the ring once its last part is in, pending until its [`RadioCmd::DigiSend`] is carried out,
    /// and at the time it completed.
    pub(super) fn digi_sms(&mut self, p: &DigiSmsPart, at: u16) {
        if let Some(mut e) = self.sms_asm.push(p) {
            e.at = at;
            e.flags |= SmsEntry::PENDING;
            self.live.digi.sms.push(e);
        }
    }

    /// One of the mode's transmit settings ([`RadioCmd::DigiCfg`]): packed into 48 bits by the UI just before its
    /// [`RadioCmd::DigiSend`]. Fields as [`DigiCfg`]'s constants: DMR ID, talkgroup, colour code/timeslot, M17
    /// source and destination addresses.
    pub(super) fn digi_cfg(&mut self, c: &DigiCfg) {
        match c.what {
            DigiCfg::DMR_ID => self.digi_id = c.value() as u32 & 0x00FF_FFFF,
            DigiCfg::DMR_TG => self.digi_tg = c.value() as u32 & 0x00FF_FFFF,
            DigiCfg::DMR_CC_TS => {
                self.digi_cc = (c.value() & 0x0F) as u8;
                self.digi_ts = if (c.value() >> 4) & 0x0F == 2 { 2 } else { 1 };
            }
            #[cfg(feature = "voice")]
            DigiCfg::DMR_UNIT => self.digi_dmr_unit = c.value() != 0,
            DigiCfg::M17_SRC => self.digi_m17_src = ferrite_core::digitx::value_addr(c.value()),
            DigiCfg::M17_DST => self.digi_m17_dst = ferrite_core::digitx::value_addr(c.value()),
            _ => {}
        }
    }

    /// Send the newest pending short message of `mode` ([`SmsEntry::M17`] or [`SmsEntry::DMR`]) over DAC1
    /// (M17-1, DMR-1): build the mode's generator from the message's text and the settings the UI sent, key the
    /// active slot as a data key-up, bypass the chip's TX limiter/filters for the 4FSK peaks, hand the generator
    /// to the DSP task, wait for [`crate::tasks::dsp::DIGI_DONE`], then unkey without tail (a data key-up) and
    /// clear the message's pending mark. Nothing keyed, or nothing pending/built: leaves the message pending.
    #[cfg(feature = "tx")]
    pub(super) async fn digi_send(&mut self, mode: u8) {
        use ferrite_core::digitx::{DigiGen, DmrGen, M17Gen};
        let Some(at) = self.live.digi.sms.pending_at(mode) else {
            log(b"digi send: none pending ", mode as u32);
            return;
        };
        let entry = *self.live.digi.sms.get(at).expect("the pending entry");
        let Some(text) = ferrite_core::utf8::decode(entry.text()) else {
            log(b"digi send: bad utf8 ", mode as u32);
            return;
        };
        let gen = match mode {
            SmsEntry::M17 => match M17Gen::with_addrs(text, &self.digi_m17_src, &self.digi_m17_dst) {
                Some(g) => DigiGen::M17(g),
                None => {
                    log(b"digi send: m17 build failed", 0);
                    return;
                }
            },
            SmsEntry::DMR => match DmrGen::new(text, self.digi_cc, self.digi_ts, self.digi_id, self.digi_tg) {
                Some(g) => DigiGen::Dmr(g),
                None => {
                    log(b"digi send: dmr build failed", 0);
                    return;
                }
            },
            _ => return,
        };
        let slot = self.active;
        let power = self.tx.power[slot as usize % SLOTS].min(2);
        self.transmit(slot, true, Some(power)).await;
        if !self.live.tx.keyed {
            log(b"digi send: key refused ", slot as u32);
            return; // the message stays pending
        }
        // The 4FSK peaks need the chip's soft limiter and AF TX filters off (REG_2F/REG_47), put back at unkey.
        if let Some(n) = self.tx.chip.filter(|&n| self.has(n)) {
            let r = radio_chip::tx_data_extra(&mut self.chip(n));
            self.tx.test_extra = Some((n, r));
        }
        crate::tasks::dsp::DIGI_DONE.reset();
        crate::tasks::dsp::DIGI_TX.signal(gen);
        let sent = crate::tasks::dsp::DIGI_DONE.wait().await;
        self.transmit(slot, false, Some(power)).await; // data unkey: no end tone, CW ID or carrier hold
        if sent {
            self.live.digi.sms.mark_sent(at);
            log(b"digi sent mode ", mode as u32);
        }
    }
}
