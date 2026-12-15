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
/// Bytes in one DMR voice burst's 216-bit vocoder socket (three 72-bit AMBE+2 frames).
pub const DMR_BYTES: usize = udmr::ambe::BURST_BYTES;
/// Samples one DMR voice burst decodes to (three 20 ms frames, 60 ms at 8 kHz).
pub const DMR_SAMPLES: usize = udmr::ambe::FRAMES_PER_BURST * SAMPLES;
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
    /// The ring holds captured microphone samples for M17 voice TX (half-duplex with RX playback).
    mic: bool,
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
            mic: false,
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
        self.mic = false;
    }

    /// Start capturing microphone samples into the ring (M17 voice TX): clears
    /// any decoded RX audio and drops the route request.
    pub fn start_mic(&mut self) {
        self.clear();
        self.enabled = true;
        self.mic = true;
    }

    /// Stop microphone capture and drop buffered samples.
    pub fn stop_mic(&mut self) {
        if self.mic {
            self.clear();
        }
    }

    /// Push 8 kHz microphone samples into the ring (oldest dropped when full).
    pub fn push_mic(&mut self, samples: &[i16]) {
        if !self.enabled || !self.mic || samples.is_empty() {
            return;
        }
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

    /// Samples captured for TX waiting in the ring.
    pub fn mic_len(&self) -> usize {
        if self.mic {
            self.len
        } else {
            0
        }
    }

    /// Pop up to `out.len()` captured microphone samples; returns how many.
    pub fn pop_mic(&mut self, out: &mut [i16]) -> usize {
        if !self.mic {
            return 0;
        }
        let n = out.len().min(self.len);
        for slot in out.iter_mut().take(n) {
            *slot = self.ring[self.rd];
            self.rd = (self.rd + 1) % RING;
        }
        self.len -= n;
        n
    }

    /// Whether the ring is in microphone capture mode.
    pub fn mic_mode(&self) -> bool {
        self.mic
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
        if !self.enabled || self.mic || samples.is_empty() {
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
        if self.enabled && !self.mic && self.route {
            self.ending = true;
        }
    }

    /// Whether the route must be up now.
    pub fn route(&self) -> bool {
        self.enabled && !self.mic && self.route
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
        if !self.enabled || self.mic || !self.route {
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

/// Decode one DMR voice burst's 216 vocoder bits (27 bytes, three contiguous 72-bit AMBE+2 frames, VS(215)
/// first) into 480 samples at 8 kHz: FEC 72->49 per frame (ETSI TS 102 361-1 §6.1 layout, AMBE 3600x2450
/// channel coding in `udmr::ambe`) through `umbelib::Ambe2450::decode`, three 20 ms frames = 60 ms.
#[cfg(any(feature = "voice", test))]
pub fn decode_dmr_burst(
    decoder: &mut umbelib::Ambe2450,
    payload: &[u8; DMR_BYTES],
    out: &mut [i16; DMR_SAMPLES],
) -> usize {
    let (frames, _errs) = udmr::ambe::decode_burst(payload);
    for (i, bits) in frames.iter().enumerate() {
        let mut pcm = [0i16; SAMPLES];
        decoder.decode(bits, &mut pcm);
        out[i * SAMPLES..(i + 1) * SAMPLES].copy_from_slice(&pcm);
    }
    DMR_SAMPLES
}

/// Microphone capture decimation: ADC1's PA2 samples at 48 kHz down to Codec 2's
/// 8 kHz.  One low-pass tap per sixth ADC sample is enough: 41 taps, Kaiser
/// beta 6, 3.7 kHz (flat to 2 kHz, -2.3 dB at 3 kHz, -60 dB at 6 kHz).
#[cfg(feature = "voice")]
const MIC_N_TAPS: usize = 41;
/// Decimator taps (Q15, summing to 1): a named `static` so the DSP task reads it
/// from the fast zero-wait flash.
#[cfg(feature = "voice")]
static MIC_TAPS: [i32; MIC_N_TAPS] = [
    -2, 4, 20, 47, 77, 95, 77, 3, -134, -317, -500, -608, -554, -260, 316, 1157, 2181, 3247, 4183, 4825, 5054,
    4825, 4183, 3247, 2181, 1157, 316, -260, -554, -608, -500, -317, -134, 3, 77, 95, 77, 47, 20, 4, -2,
];
/// 48 kHz ADC samples per 8 kHz microphone sample.
#[cfg(feature = "voice")]
pub const MIC_DECIM: usize = (DAC_HZ / RATE_HZ) as usize;

/// The 48 kHz PA2 tap down to 8 kHz for the Codec 2 encoder: DC removal and a
/// 3.7 kHz low-pass, one output every [`MIC_DECIM`] inputs.  The idle BK4829's
/// microphone codec puts the microphone on PA2; its pre-emphasis is undone by
/// the low-pass's low-frequency shape only partly (bench to confirm).
#[cfg(feature = "voice")]
pub struct MicDecim {
    hist: [i16; MIC_N_TAPS],
    at: u8,
    phase: u8,
    dc_q16: i32,
    primed: bool,
}

#[cfg(feature = "voice")]
impl MicDecim {
    pub const fn new() -> Self {
        MicDecim { hist: [0; MIC_N_TAPS], at: 0, phase: 0, dc_q16: 2048 << 16, primed: false }
    }

    /// One 12-bit ADC sample in; one 8 kHz signed sample out for every sixth.
    #[inline]
    pub fn push(&mut self, adc: u16, mut out: impl FnMut(i16)) {
        let x = (adc as i32) << 16;
        if !self.primed {
            self.dc_q16 = x;
            self.primed = true;
        }
        self.dc_q16 += (x - self.dc_q16) >> 11;
        let s = ((x - self.dc_q16) >> 12).clamp(-32768, 32767) as i16;
        self.hist[self.at as usize] = s;
        self.at = if self.at as usize + 1 == MIC_N_TAPS { 0 } else { self.at + 1 };
        self.phase += 1;
        if self.phase as usize == MIC_DECIM {
            self.phase = 0;
            let mut acc = 0i32;
            let mut j = self.at as usize;
            for &t in MIC_TAPS.iter() {
                acc += t * self.hist[j] as i32;
                j = if j + 1 == MIC_N_TAPS { 0 } else { j + 1 };
            }
            out((acc >> 15).clamp(-32768, 32767) as i16);
        }
    }

    /// A block of ADC counts; calls `out` for each 8 kHz sample (64 for 384).
    pub fn block(&mut self, adc: &[u16], mut out: impl FnMut(i16)) {
        for &a in adc {
            self.push(a, &mut out);
        }
    }
}

#[cfg(feature = "voice")]
impl Default for MicDecim {
    fn default() -> Self {
        Self::new()
    }
}

/// M17 stream payload bytes after its sync burst (46).
#[cfg(feature = "voice")]
pub const M17_PAYLOAD_BYTES: usize = um17::PAYLOAD_BYTES;
/// Bytes of the LSF with its CRC (30), the LICH's source.
#[cfg(feature = "voice")]
pub const M17_LSF_BYTES: usize = um17::lsf::BYTES;

/// The M17 link set-up frame for a voice stream: stream mode, DATA TYPE voice,
/// text META (empty), between `src` and `dst`.  `None` for the reserved zero
/// address.
#[cfg(feature = "voice")]
pub fn voice_lsf(src: &[u8; 6], dst: &[u8; 6]) -> Option<um17::Lsf> {
    if *src == [0; 6] || *dst == [0; 6] {
        return None;
    }
    Some(um17::Lsf {
        dst: *dst,
        src: *src,
        kind: um17::Type::stream(um17::lsf::DATA_TYPE_VOICE, um17::Meta::Text),
        meta: [0; um17::lsf::META_BYTES],
    })
}

/// The 30 bytes of the voice stream's LSF (with its CRC), which the LICH
/// repeats six chunks at a time.
#[cfg(feature = "voice")]
pub fn voice_lsf_bytes(src: &[u8; 6], dst: &[u8; 6]) -> Option<[u8; um17::lsf::BYTES]> {
    Some(voice_lsf(src, dst)?.to_bytes())
}

/// Encode one M17 voice stream frame: 16 bytes (two Codec 2 3200 frames) with
/// frame number `number`, the EOS bit when `end`, and the LICH chunk of the
/// LSF (`lsf_bytes`, index `number % 6`).  The returned 46 bytes are the
/// randomized payload that follows the stream sync burst.
#[cfg(feature = "voice")]
pub fn encode_voice_payload(
    lsf_bytes: &[u8; um17::lsf::BYTES],
    number: u16,
    end: bool,
    voice: &[u8; 16],
) -> Option<[u8; um17::PAYLOAD_BYTES]> {
    let lich = um17::Lich::of(lsf_bytes, ((number & 0x7FFF) % um17::stream::CHUNKS as u16) as u8)?;
    let frame = um17::StreamFrame { number: number & 0x7FFF, end, payload: *voice };
    let mut out = [0u8; um17::PAYLOAD_BYTES];
    frame.encode(&lich, &mut out);
    Some(out)
}

/// Encode one M17 voice payload: 320 samples at 8 kHz as two Codec 2 3200
/// frames, 16 bytes.
#[cfg(feature = "voice")]
pub fn encode_voice_samples(codec: &mut ucodec2::Codec2_3200, pcm: &[i16; PAYLOAD_SAMPLES]) -> [u8; 16] {
    let mut out = [0u8; 16];
    for i in 0..2 {
        let mut frame = [0i16; SAMPLES];
        frame.copy_from_slice(&pcm[i * SAMPLES..(i + 1) * SAMPLES]);
        let mut bits = [0u8; BYTES];
        codec.encode_into(&frame, &mut bits);
        out[i * BYTES..(i + 1) * BYTES].copy_from_slice(&bits);
    }
    out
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

    /// The microphone decimator gives one 8 kHz sample per six 48 kHz inputs
    /// (64 from an 8 ms half) and removes a DC offset.
    #[cfg(feature = "voice")]
    #[test]
    fn mic_decimator_takes_48k_to_8k() {
        let mut d = MicDecim::new();
        let mut out = Vec::new();
        for _ in 0..384 {
            d.push(2048, |x| out.push(x));
        }
        assert_eq!(out.len(), 64, "64 samples of 8 kHz per 384 of 48 kHz");
        assert!(out.iter().all(|&x| x.abs() < 100), "DC removed: {:?}", &out[..8]);
        let mut out = Vec::new();
        for i in 0..384u32 {
            let adc = (2048.0 + 600.0 * (core::f64::consts::TAU * 1000.0 * i as f64 / 48_000.0).sin()) as u16;
            d.push(adc, |x| out.push(x));
        }
        assert_eq!(out.len(), 64);
        assert!(out.iter().any(|&x| x.abs() > 1000), "a 1 kHz tone survives");
    }

    /// The PCM ring serves microphone capture for TX: push/pop at 8 kHz, full
    /// ring drops the oldest, and RX playback ignores it meanwhile.
    #[test]
    fn pcm_mic_ring_capture_and_pop() {
        let mut p = Pcm::new();
        p.start_mic();
        let mut ramp = [0i16; 320];
        for (i, s) in ramp.iter_mut().enumerate() {
            *s = i as i16;
        }
        p.push_mic(&ramp);
        assert_eq!(p.mic_len(), 320);
        let mut out = [0i16; 320];
        assert_eq!(p.pop_mic(&mut out), 320);
        assert_eq!(out, ramp);
        assert_eq!(p.mic_len(), 0);
        p.push(&ramp[..10]);
        assert!(!p.route(), "RX push ignored in microphone mode");
        let mut rx = [0i16; 16];
        assert_eq!(p.fill(&mut rx), 0);
        p.stop_mic();
        assert!(!p.mic_mode());
    }

    /// M17 voice TX host loop: Codec 2 3200 encode -> stream frames with
    /// LSF/LICH/FN/EOS -> streaming generator -> u4fsk demodulator -> M17
    /// decoder -> `M17Frame.voice` recovers each 16-byte payload exactly.
    #[cfg(feature = "voice")]
    #[test]
    fn m17_voice_tx_roundtrip_recovers_payloads() {
        use crate::decoders::{Decoder, Found, M17Kind};
        use crate::digitx::{M17VoiceGen, M17_EOT_SYMBOLS, M17_PREAMBLE_SYMBOLS};

        let src = um17::address::encode("AB1CD").unwrap();
        let dst = um17::address::encode("@ALL").unwrap();
        let lsf_bytes = voice_lsf_bytes(&src, &dst).expect("LSF bytes");
        let mut enc = ucodec2::Codec2_3200::new();

        // Three M17 stream frames: two 40 ms voice frames and the EOS frame.
        let mut payloads = [[0u8; 16]; 3];
        let mut pcm = [0i16; PAYLOAD_SAMPLES];
        for (f, payload) in payloads.iter_mut().enumerate() {
            for (i, s) in pcm.iter_mut().enumerate() {
                let t = (f * PAYLOAD_SAMPLES + i) as f64;
                let hz = if f == 2 { 700.0 } else { 1000.0 };
                *s = (7000.0 * (core::f64::consts::TAU * hz * t / 8000.0).sin()) as i16;
            }
            *payload = encode_voice_samples(&mut enc, &pcm);
        }
        let ends = [false, false, true];
        let mut g = M17VoiceGen::new(&src, &dst).expect("generator");
        for i in 0..3 {
            let p = encode_voice_payload(&lsf_bytes, i as u16, ends[i], &payloads[i]).expect("stream frame");
            assert!(g.push_payload(&p, ends[i]), "room for frame {i}");
        }
        let mut audio = Vec::new();
        while let Some(s) = g.next_sample() {
            audio.push(s);
        }
        // Preamble + LSF + 3 stream frames + EoT, ten 48 kHz samples per symbol,
        // plus the modulator's 4-symbol flush tail.
        let want_symbols = M17_PREAMBLE_SYMBOLS + 4 * 192 + M17_EOT_SYMBOLS;
        assert_eq!(audio.len(), want_symbols * 10 + 40);
        assert!(audio.iter().any(|&x| x.abs() > 3_000), "calibrated amplitude");

        // The DAC-to-air chain inverts; the decoder slot runs at 24 kHz.
        let mut air: Vec<i16> = audio.iter().step_by(2).map(|&x| x.saturating_neg()).collect();
        air.extend(core::iter::repeat(0i16).take(192 * 2));
        let mut d = Decoder::m17();
        let mut lsfs = 0;
        let mut seen: Vec<(u16, bool, [u8; 16])> = Vec::new();
        for block in air.chunks(192) {
            d.push(block, |f| {
                if let Found::M17(m) = f {
                    match m.kind {
                        M17Kind::Lsf => {
                            lsfs += 1;
                            assert!(m.stream, "stream mode LSF");
                            assert_eq!(m.data_type, um17::lsf::DATA_TYPE_VOICE);
                            assert_eq!(m.src.as_str(), "AB1CD");
                            assert_eq!(m.dst.as_str(), "@ALL");
                        }
                        M17Kind::Stream => {
                            let p = m.voice.expect("voice payload");
                            seen.push((m.number, m.end, p));
                        }
                        _ => {}
                    }
                }
            });
        }
        assert_eq!(lsfs, 1, "one LSF frame");
        assert_eq!(seen.len(), 3, "three stream frames");
        for (i, (num, end, p)) in seen.iter().enumerate() {
            assert_eq!(*num, i as u16, "frame number");
            assert_eq!(*end, ends[i], "EOS bit");
            assert_eq!(p, &payloads[i], "payload {i} recovered");
        }
    }
}
