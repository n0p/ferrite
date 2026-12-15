//! M17 voice receive's PCM path (private experimental `voice` branch).
//!
//! The DSP task hands the 16-byte stream payload of an M17 voice frame to the
//! voice task; the two Codec 2 3200 frames (160 samples at 8 kHz each) are
//! decoded and pushed into [`Pcm`], a small PCM ring.  The DSP task drains it
//! six output samples per input sample (8 kHz -> 48 kHz, linear interpolation)
//! into DAC1 while the audio route is requested.  The ring, the route request
//! and the resampler live here so the host tests can run the whole path
//! without registers; the codec decode helper is behind `voice` (or `test`
//! for the host unit tests).

/// Codec 2 3200's sample rate.
pub const RATE_HZ: u32 = 8_000;
/// DAC1's sample rate.
pub const DAC_HZ: u32 = 48_000;
/// 48 kHz output samples per 8 kHz input sample.
pub const UPSAMPLE: i32 = (DAC_HZ / RATE_HZ) as i32;
/// 16-bit samples in one 20 ms Codec 2 frame.
pub const SAMPLES: usize = 160;
/// Bytes in one 20 ms Codec 2 frame.
pub const BYTES: usize = 8;
/// Samples in one M17 voice stream payload (two 20 ms frames).
pub const PAYLOAD_SAMPLES: usize = 2 * SAMPLES;
/// M17 stream DATA TYPE `voice + data` (M17 spec Part I §2.7): the first 8 payload bytes are one Codec 2 frame,
/// the other 8 bytes are data.
pub const M17_DATA_TYPE_VOICE_DATA: u8 = 3;
/// The PCM ring: two M17 voice frames (40 ms each), enough to ride out one
/// late decode without dropping samples.
pub const RING: usize = 2 * PAYLOAD_SAMPLES;

/// The 8 kHz PCM ring and its 6x linear interpolator.
///
/// `enabled` is the DSP task's gate (the M17 decoder owns the slot and the
/// squelch is open); `route` is the request for the DAC1-to-speaker audio
/// route, which stays up from the first voice samples until the stream's EOS
/// has drained or [`Pcm::stop`] is called.
pub struct Pcm {
    ring: [i16; RING],
    rd: usize,
    len: usize,
    prev: i16,
    cur: i16,
    primed: bool,
    /// 0..5 within the six 48 kHz samples one 8 kHz sample produces.
    phase: u8,
    enabled: bool,
    route: bool,
    ending: bool,
    dropped: u32,
}

impl Pcm {
    pub const fn new() -> Self {
        Pcm {
            ring: [0; RING],
            rd: 0,
            len: 0,
            prev: 0,
            cur: 0,
            primed: false,
            phase: 0,
            enabled: true,
            route: false,
            ending: false,
            dropped: 0,
        }
    }

    fn clear(&mut self) {
        self.rd = 0;
        self.len = 0;
        self.prev = 0;
        self.cur = 0;
        self.primed = false;
        self.phase = 0;
        self.route = false;
        self.ending = false;
    }

    /// Enable or disable the path.  Disabling drops buffered audio and drops
    /// the route request at once (squelch closed, decoder changed): queued
    /// frames decoded after it are ignored until it is enabled again.
    pub fn set_enabled(&mut self, on: bool) {
        if !on && self.enabled {
            self.clear();
        }
        self.enabled = on;
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// Push 8 kHz samples decoded from one M17 voice payload (or one Codec 2
    /// frame for voice+data).  Starts the route request and clears any EOS
    /// still draining.  A full ring drops its oldest samples for the newest.
    pub fn push(&mut self, samples: &[i16]) {
        if !self.enabled || samples.is_empty() {
            return;
        }
        self.route = true;
        self.ending = false;
        for &s in samples {
            if self.len == RING {
                self.rd = (self.rd + 1) % RING;
                self.len -= 1;
                self.dropped = self.dropped.saturating_add(1);
            }
            let at = (self.rd + self.len) % RING;
            self.ring[at] = s;
            self.len += 1;
        }
    }

    /// The stream's EOS was heard: stop when the ring has drained.
    pub fn end(&mut self) {
        if self.enabled && self.route {
            self.ending = true;
        }
    }

    /// Whether the route must be up now.
    pub fn route(&self) -> bool {
        self.enabled && self.route
    }

    /// Whether EOS was heard and the ring is still draining.
    pub fn ending(&self) -> bool {
        self.ending
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn dropped(&self) -> u32 {
        self.dropped
    }

    /// Stop now: drop buffered audio and the route request.
    pub fn stop(&mut self) {
        self.clear();
    }

    /// Fill `out` with 48 kHz samples (six per 8 kHz input sample, linear
    /// interpolation).  Returns how many samples were written; a short count
    /// means the stream ended or is not active.  While streaming with an empty
    /// ring (underrun) the last sample is held and the route stays up.
    pub fn fill(&mut self, out: &mut [i16]) -> usize {
        if !self.enabled || !self.route {
            return 0;
        }
        let mut n = 0;
        for slot in out.iter_mut() {
            if self.phase == 0 {
                if self.len > 0 {
                    let s = self.ring[self.rd];
                    self.rd = (self.rd + 1) % RING;
                    self.len -= 1;
                    if !self.primed {
                        self.prev = s;
                        self.cur = s;
                        self.primed = true;
                    } else {
                        self.prev = self.cur;
                        self.cur = s;
                    }
                } else if !self.primed {
                    self.route = false;
                    self.ending = false;
                    break;
                } else if self.ending {
                    self.route = false;
                    self.ending = false;
                    self.primed = false;
                    self.phase = 0;
                    break;
                } else {
                    // Underrun: hold the last sample until the next frame.
                    self.prev = self.cur;
                }
            }
            let k = self.phase as i32;
            let v = self.prev as i32 + ((self.cur as i32 - self.prev as i32) * k) / UPSAMPLE;
            *slot = v.clamp(-32768, 32767) as i16;
            n += 1;
            self.phase += 1;
            if self.phase as i32 == UPSAMPLE {
                self.phase = 0;
            }
        }
        n
    }
}

impl Default for Pcm {
    fn default() -> Self {
        Self::new()
    }
}

/// Decode one M17 voice stream payload into 8 kHz PCM: two Codec 2 3200
/// frames for `DATA_TYPE_VOICE` (16 bytes), the first frame alone for
/// `DATA_TYPE_VOICE_DATA` (the second 8 bytes are data).  Returns the samples
/// written to `out` (160 or 320).
#[cfg(any(feature = "voice", test))]
pub fn decode_payload(
    codec: &mut ucodec2::Codec2_3200,
    payload: &[u8; 16],
    voice_data: bool,
    out: &mut [i16; PAYLOAD_SAMPLES],
) -> usize {
    let frames = if voice_data { 1 } else { 2 };
    let mut n = 0;
    for i in 0..frames {
        let mut bits = [0u8; BYTES];
        bits.copy_from_slice(&payload[i * BYTES..(i + 1) * BYTES]);
        let mut pcm = [0i16; SAMPLES];
        codec.decode_into(&bits, &mut pcm);
        out[i * SAMPLES..(i + 1) * SAMPLES].copy_from_slice(&pcm);
        n += SAMPLES;
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    extern crate std;
    use std::vec;
    use std::vec::Vec;

    fn pcm() -> Pcm {
        Pcm::new()
    }

    /// The ring/resampler: pushing samples requests the route, fills six
    /// 48 kHz samples per input sample, and EOS clears the route once drained.
    #[test]
    fn pcm_resamples_and_requests_route() {
        let mut p = pcm();
        assert!(!p.route());
        let ramp: [i16; 32] = core::array::from_fn(|i| (i as i16 - 16) * 100);
        p.push(&ramp);
        assert!(p.route() && !p.ending());
        let mut out = [0i16; 96];
        let n = p.fill(&mut out);
        assert_eq!(n, 96, "six output samples per input");
        assert!(out.iter().any(|&s| s != 0), "the ramp came out");
        p.end();
        assert!(p.ending());
        let mut total = 0usize;
        loop {
            let mut buf = [0i16; 64];
            let n = p.fill(&mut buf);
            if n == 0 {
                break;
            }
            total += n;
        }
        assert_eq!(total, 32 * 6 - 96, "the rest of the frame's six-times samples");
        assert!(!p.route(), "EOS drained: the route is released");
        p.push(&ramp);
        assert!(p.route());
        p.stop();
        assert!(!p.route() && p.is_empty());
        p.set_enabled(false);
        p.push(&ramp);
        assert!(!p.route(), "disabled: frames are ignored");
    }

    /// A synthetic M17 transmission (LSF stream voice + two stream frames with
    /// Codec 2 3200 payloads) through the real decoder slot: the voice payloads
    /// come out, decode to PCM, request the route, and EOS releases it.
    #[test]
    fn m17_voice_stream_decodes_pcm_and_requests_route() {
        // Ten M17 frames would be overkill; two stream frames carry four 1 kHz
        // Codec 2 frames, which the decoder turns into 2 x 320 samples.
        use crate::decoders::{Decoder, Found};
        use u4fsk::{DibitMap, Modulator, TxConfig};

        #[derive(Default)]
        struct Bits {
            b: Vec<u8>,
            len: usize,
        }
        impl Bits {
            fn push(&mut self, bit: u8) {
                if self.len % 8 == 0 {
                    self.b.push(0);
                }
                if bit & 1 != 0 {
                    self.b[self.len / 8] |= 0x80 >> (self.len % 8);
                }
                self.len += 1;
            }
            fn push_u16(&mut self, w: u16) {
                for i in 0..16 {
                    self.push((w >> (15 - i)) as u8 & 1);
                }
            }
            fn push_bytes(&mut self, bytes: &[u8], n: usize) {
                for i in 0..n {
                    self.push((bytes[i / 8] >> (7 - i % 8)) & 1);
                }
            }
            fn symbols(&self, map: DibitMap) -> Vec<i8> {
                (0..self.len / 2)
                    .map(|i| {
                        let d = (self.b[i / 4] >> (6 - 2 * (i % 4))) & 3;
                        map.symbol(d)
                    })
                    .collect()
            }
        }
        fn samples(syms: &[i8], cfg: TxConfig) -> Vec<i16> {
            let mut m = Modulator::new(cfg);
            let mut out = vec![0i16; syms.len() * m.samples_per_symbol() + m.tail_samples()];
            let mut n = m.push(syms, &mut out);
            n += m.flush(&mut out[n..]);
            out.truncate(n);
            out
        }

        let mut enc = ucodec2::Codec2_3200::new();
        let mut voice_payloads = [[0u8; 16]; 2];
        for f in 0..4usize {
            let mut frame = [0i16; 160];
            for (i, s) in frame.iter_mut().enumerate() {
                let t = (f * 160 + i) as f64;
                *s = (6000.0 * (2.0 * core::f64::consts::PI * 1000.0 * t / 8000.0).sin()) as i16;
            }
            let bits = enc.encode(&frame);
            let m17 = f / 2;
            let half = f % 2;
            voice_payloads[m17][half * 8..(half + 1) * 8].copy_from_slice(&bits);
        }

        let mut lsf = um17::Lsf::new();
        lsf.dst = um17::address::encode("@ALL").unwrap();
        lsf.src = um17::address::encode("AB1CD").unwrap();
        lsf.kind = um17::Type::stream(um17::lsf::DATA_TYPE_VOICE, um17::Meta::Text);
        let lsf_bytes = lsf.to_bytes();
        let mut payload = [0u8; um17::PAYLOAD_BYTES];
        let mut bits = Bits::default();
        lsf.encode(&mut payload);
        bits.push_u16(um17::sync::LSF);
        bits.push_bytes(&payload, um17::PAYLOAD_BITS);
        for i in 0..2usize {
            let frame = um17::StreamFrame { number: i as u16, end: i == 1, payload: voice_payloads[i] };
            let lich = um17::Lich::of(&lsf_bytes, i as u8).expect("a LICH chunk");
            frame.encode(&lich, &mut payload);
            bits.push_u16(um17::sync::STREAM);
            bits.push_bytes(&payload, um17::PAYLOAD_BITS);
        }
        let cfg = TxConfig::m17(24_000);
        let preamble: Vec<i8> = (0..192).map(|i| if i % 2 == 0 { 3 } else { -3 }).collect();
        let mut audio = samples(&preamble, cfg);
        audio.extend(samples(&bits.symbols(DibitMap::M17), cfg));
        audio.extend(core::iter::repeat(0i16).take(16 * (cfg.rate_hz / 4800) as usize));

        let mut d = Decoder::m17();
        let mut codec = ucodec2::Codec2_3200::new();
        let mut pcm = pcm();
        let mut found = 0usize;
        for block in audio.chunks(192) {
            d.push(block, |f| {
                if let Found::M17(f) = f {
                    if let Some(voice) = f.voice {
                        found += 1;
                        let mut out = [0i16; PAYLOAD_SAMPLES];
                        let n = decode_payload(&mut codec, &voice, f.data_type == um17::lsf::DATA_TYPE_VOICE_DATA, &mut out);
                        pcm.push(&out[..n]);
                        if f.end {
                            pcm.end();
                        }
                    }
                }
            });
        }
        assert_eq!(found, 2, "two voice stream frames with payloads");
        assert!(pcm.route(), "the voice route was requested");
        let mut got = Vec::new();
        loop {
            let mut buf = [0i16; 128];
            let n = pcm.fill(&mut buf);
            if n == 0 {
                break;
            }
            got.extend_from_slice(&buf[..n]);
        }
        assert_eq!(got.len(), 2 * PAYLOAD_SAMPLES * 6, "two M17 frames at 48 kHz");
        assert!(got.iter().any(|&s| s != 0), "decoded samples came out");
        assert!(!pcm.route(), "EOS drained: route restored");
    }
}
