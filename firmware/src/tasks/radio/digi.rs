//! M17-1, DMR-1: the 4FSK decoders' findings, from the DSP task, and the short messages the SMS screen writes,
//! into the snapshot their screens read ([`LiveAll::digi`]).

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
    /// message into the ring once its last part is in, pending (nothing transmits it: an SMS goes nowhere in this
    /// build) and at the time it completed.
    pub(super) fn digi_sms(&mut self, p: &DigiSmsPart, at: u16) {
        if let Some(mut e) = self.sms_asm.push(p) {
            e.at = at;
            e.flags |= SmsEntry::PENDING;
            self.live.digi.sms.push(e);
        }
    }
}
