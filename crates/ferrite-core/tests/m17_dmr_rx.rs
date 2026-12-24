//! M17-1, DMR-1: a transmission of each mode, made with the digimodes crates' own encoders and modulators, put
//! through the decoder slot in the DSP task's blocks (192 samples at 24 kHz), and the findings it hands over.
//!
//! Nothing here transmits: `u4fsk::Modulator` makes the discriminator-baseband samples a transmitter would, and the
//! slot's `Decoder` takes them as ADC1's decimated audio delivers them.

use ferrite_core::decoders::{Callsign, Claim, Decoder, DmrData, DmrFrame, Found, M17Frame, M17Kind, SmsText};
use ferrite_core::ifrx::IfDemod;
use ferrite_core::msg::DecoderKind;
use u4fsk::{Alpha, DibitMap, Modulator, TxConfig};

/// A bit stream built one bit at a time: eight to a byte, the first in the most significant.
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

    /// The first `n` bits of `bytes`, most significant first: a frame's payload as it was coded.
    fn push_bytes(&mut self, bytes: &[u8], n: usize) {
        for i in 0..n {
            self.push((bytes[i / 8] >> (7 - i % 8)) & 1);
        }
    }

    /// A 16-bit word, most significant bit first (M17's sync bursts).
    fn push_u16(&mut self, w: u16) {
        for i in 0..16 {
            self.push((w >> (15 - i)) as u8 & 1);
        }
    }

    /// The stream as dibits (two bits each, the first the more significant), through `map` as symbol levels.
    fn symbols(&self, map: DibitMap) -> Vec<i8> {
        (0..self.len / 2)
            .map(|i| {
                let d = (self.b[i / 4] >> (6 - 2 * (i % 4))) & 3;
                map.symbol(d)
            })
            .collect()
    }
}

/// `syms` as the samples a transmitter puts on the air at `cfg.rate_hz`, its tail included (the modulator runs
/// `span` symbols behind its input, and without the tail the last few bits of a frame are still inside it).
fn samples(syms: &[i8], cfg: TxConfig) -> Vec<i16> {
    let mut m = Modulator::new(cfg);
    let mut out = vec![0i16; syms.len() * m.samples_per_symbol() + m.tail_samples()];
    let mut n = m.push(syms, &mut out);
    n += m.flush(&mut out[n..]);
    out.truncate(n);
    out
}

/// The alternating outer symbols a receiver's timing loop pulls in on, before a transmission: the specification's
/// preamble is at least 40 ms of them, 192 symbols (M17 spec Part I §1.4.1), and that is what these tests send. The
/// 16 bits that follow it are the sync burst, 8 symbols, not a preamble.
fn preamble(cfg: TxConfig, n: usize) -> Vec<i16> {
    let syms: Vec<i8> = (0..n).map(|i| if i % 2 == 0 { 3 } else { -3 }).collect();
    samples(&syms, cfg)
}

/// The same audio with the discriminator's polarity the other way round: every sample negated, as an inverted
/// baseband (or an inverted FSK deviation) delivers a transmission. The specification fixes the polarity and gives a
/// receiver no way to read it off the sync burst (Part I §1.6), so this is what the evil twin of a transmission is.
fn inverted(audio: &[i16]) -> Vec<i16> {
    audio.iter().map(|x| x.saturating_neg()).collect()
}

/// Silence after the last frame: the demodulator runs a few symbols behind the audio it is given (the matched
/// filter's delay), so the last bits of a burst only come out once there is audio after them.
fn silence(cfg: TxConfig) -> Vec<i16> {
    vec![0i16; 16 * (cfg.rate_hz / 4800) as usize]
}

/// A whole transmission through the slot: the findings, copied out of the references it hands over.
fn run(mut d: Decoder, audio: &[i16]) -> (Vec<M17Frame>, Vec<DmrFrame>) {
    let (mut m17, mut dmr) = (Vec::new(), Vec::new());
    for block in audio.chunks(192) {
        d.push(block, |f| match f {
            Found::M17(f) => m17.push(*f),
            Found::Dmr(f) => dmr.push(*f),
            _ => {}
        });
    }
    (m17, dmr)
}

/// An M17 transmission: a link set-up frame (a stream of voice from AB1CD to a reflector module, with a message in
/// its META) and then a packet frame carrying another one.
fn m17_audio() -> Vec<i16> {
    let cfg = TxConfig::m17(24_000);
    let mut lsf = um17::Lsf::new();
    lsf.dst = um17::address::encode("M17-M17 C").unwrap();
    lsf.src = um17::address::encode("AB1CD").unwrap();
    lsf.kind = um17::Type::stream(um17::lsf::DATA_TYPE_VOICE, um17::Meta::Text);
    lsf.kind.can = 9;
    lsf.meta = um17::sms::meta_block(0, 1, "Hola M17").unwrap();
    let mut payload = [0u8; um17::PAYLOAD_BYTES];
    lsf.encode(&mut payload);
    let mut bits = Bits::default();
    bits.push_u16(um17::sync::LSF);
    bits.push_bytes(&payload, um17::PAYLOAD_BITS);

    // A packet frame: an SMS in one frame (a type specifier, the text, a terminator, the packet's CRC).
    let mut data = [0u8; 128];
    let n = um17::sms::packet("Hola desde Ferrite", &mut data).expect("a message");
    let frame = um17::packet::Splitter::new(&data[..n]).expect("fits").next().expect("one frame");
    assert!(frame.end, "one frame carries it");
    frame.encode(&mut payload);
    bits.push_u16(um17::sync::PACKET);
    bits.push_bytes(&payload, um17::PAYLOAD_BITS);

    let mut audio = preamble(cfg, 192);
    audio.extend(samples(&bits.symbols(DibitMap::M17), cfg));
    audio.extend(silence(cfg));
    audio
}

/// A DMR transmission: an outbound slot with a CSBK, then a short message in two slots, colour code 5, channel 2.
fn dmr_audio() -> Vec<i16> {
    use udmr::cach::{AccessType, Cach, Lcss, TdmaChannel};
    use udmr::csbk::ServiceOptions;
    use udmr::slot::{DataType, SlotType};
    use udmr::{Csbk, Kind, Pdu, ShortData};

    let cfg = TxConfig::dmr(24_000);
    let cach = Cach { access: AccessType::Busy, channel: TdmaChannel::Two, lcss: Lcss::Single, payload: 0x42 };
    let mut bits = Bits::default();
    let mut slots = Vec::new();

    let call = Csbk::new(Pdu::UuVoiceRequest { service: ServiceOptions::default(), target: 0x00AB_CDEF, source: 0x0000_1234 });
    slots.push(udmr::OutboundSlot::new(cach, call.to_burst(5, Kind::BsData).expect("a burst")));

    // "Hola desde Ferrite" is 18 octets: a header and two blocks (10 + 12 octets of room).
    let msg = ShortData::with_text(0x0000_0042, 0x0000_0007, "Hola desde Ferrite").expect("a message");
    assert_eq!(msg.header.appended, 2);
    for (i, pdu) in msg.blocks().expect("blocks").iter().enumerate().take(msg.header.appended as usize + 1) {
        let dt = if i == 0 { DataType::DataHeader } else { DataType::RateHalfData };
        let burst = udmr::Burst::data_pdu(pdu.raw(), &SlotType::new(5, dt), Kind::BsData).expect("a burst");
        slots.push(udmr::OutboundSlot::new(cach, burst));
    }
    for slot in &slots {
        let s = slot.to_bits();
        for i in 0..udmr::SLOT_BITS {
            bits.push(s.get(i) as u8);
        }
    }
    let mut audio = preamble(cfg, 192);
    audio.extend(samples(&bits.symbols(DibitMap::DMR), cfg));
    audio.extend(silence(cfg));
    audio
}

#[test]
fn m17_lsf_and_packet_come_through() {
    let (m17, dmr) = run(Decoder::m17(), &m17_audio());
    assert!(dmr.is_empty());
    let lsf = m17.iter().find(|f| f.kind == M17Kind::Lsf).unwrap_or_else(|| panic!("no LSF: {m17:?}"));
    assert_eq!(lsf.src, Callsign::of(&um17::address::encode("AB1CD").unwrap()));
    assert_eq!(lsf.src.as_str(), "AB1CD");
    assert_eq!(lsf.dst.as_str(), "M17-M17 C");
    assert!(lsf.stream);
    assert_eq!(lsf.data_type, um17::lsf::DATA_TYPE_VOICE);
    assert_eq!(lsf.can, 9);
    assert!(!lsf.encrypted);
    // The message in the LSF's META: one block, so it is whole at that frame.
    assert_eq!(lsf.sms.as_str(), Some("Hola M17"));
    assert!(lsf.confidence > 32, "a clean frame: confidence {}", lsf.confidence);
    // The packet frame after it: the addresses come from the LSF heard before, and the text from the packet's CRC.
    let packet = m17.iter().find(|f| f.kind == M17Kind::Packet).unwrap_or_else(|| panic!("no packet: {m17:?}"));
    assert_eq!(packet.src.as_str(), "AB1CD");
    assert_eq!(packet.sms.as_str(), Some("Hola desde Ferrite"));
    assert!(!packet.sms.cut());
}

/// The same transmission with the baseband inverted. Every sync burst is then another frame type's — an LSF's is
/// heard as the stream frame's, a packet's as the BERT's (M17 spec Part I §1.6) — and the frames' own checks, the
/// LSF's CRC and the LICH's Golay code, are what put it right. The choice is kept for the transmission, so the
/// packet frame after the LSF, whose contents are a slice of a packet and carry no check of their own, is read the
/// same way round and its message comes through too.
#[test]
fn m17_inverted_signal_decodes_the_same() {
    let mut straight_rx = Decoder::m17();
    let straight = run_ref(&mut straight_rx, &m17_audio()).0;
    let mut flipped_rx = Decoder::m17();
    let (flipped, dmr) = run_ref(&mut flipped_rx, &inverted(&m17_audio()));
    assert!(dmr.is_empty());
    assert_eq!(flipped.len(), straight.len(), "the same frames: {flipped:?}");
    // The confidence is the demodulator's, and an inverted signal is inverted audio to it too: everything else
    // matches, field for field.
    for (a, b) in straight.iter().zip(&flipped) {
        let (mut a, mut b) = (*a, *b);
        a.confidence = 0;
        b.confidence = 0;
        assert_eq!(a, b);
    }
    // Both receivers read two frames (the LSF and the packet) and missed none: the inverted one did not spend a
    // frame's worth of sync bursts finding out which way round it was.
    let (Decoder::M17(a), Decoder::M17(b)) = (&straight_rx, &flipped_rx) else { panic!("two M17 receivers") };
    assert_eq!(a.counts(), (2, 0));
    assert_eq!(b.counts(), (2, 0));
}

#[test]
fn dmr_csbk_and_short_message_come_through() {
    let (m17, dmr) = run(Decoder::dmr(), &dmr_audio());
    assert!(m17.is_empty());
    let csbk = dmr
        .iter()
        .find(|f| matches!(f.data, DmrData::Csbk { .. }))
        .unwrap_or_else(|| panic!("no CSBK: {dmr:?}"));
    assert_eq!(csbk.cc, 5);
    assert_eq!(csbk.slot, 2);
    assert_eq!(csbk.sync, udmr::sync::Kind::BsData);
    assert_eq!(
        csbk.data,
        DmrData::Csbk { opcode: udmr::Opcode::UuVoiceRequest.bits(), target: 0x00AB_CDEF, source: 0x0000_1234, group: false }
    );
    assert_eq!(csbk.sync_errors, 0);
    // A clean burst right after the preamble: the level loop is still settling, and the mean is over every bit
    // of the slot (a quarter of them at the outer levels, where the dibit's second bit has least to say).
    assert!(csbk.confidence > 48, "a clean burst: confidence {}", csbk.confidence);
    let sms = dmr
        .iter()
        .find(|f| matches!(f.data, DmrData::Sms { .. }))
        .expect("the short message");
    assert_eq!(sms.cc, 5);
    assert_eq!(sms.slot, 2);
    match sms.data {
        DmrData::Sms { dest, source, group, text } => {
            assert_eq!((dest, source, group), (0x42, 0x07, false));
            assert_eq!(text.as_str(), Some("Hola desde Ferrite"));
        }
        _ => unreachable!(),
    }
    assert!(sms.confidence > 48, "a clean message: confidence {}", sms.confidence);
    // The header alone is not handed over: the message is, once its last block's CRC checks.
    assert_eq!(dmr.iter().filter(|f| matches!(f.data, DmrData::Sms { .. })).count(), 1);
}

/// A superframe of six stream frames with no LSF before them: each frame's LICH carries 40 bits of the link set-up,
/// and the six rebuild it, so a receiver that arrived late learns who it is listening to.
fn stream_superframe_audio() -> Vec<i16> {
    let cfg = TxConfig::m17(24_000);
    let mut lsf = um17::Lsf::new();
    lsf.dst = um17::address::encode("@ALL").unwrap();
    lsf.src = um17::address::encode("EA4ABC-7").unwrap();
    lsf.kind = um17::Type::stream(um17::lsf::DATA_TYPE_VOICE_DATA, um17::Meta::Callsigns);
    let bytes = lsf.to_bytes();
    let mut payload = [0u8; um17::PAYLOAD_BYTES];
    let mut bits = Bits::default();
    for count in 0..um17::stream::CHUNKS {
        let frame = um17::stream::StreamFrame { number: count as u16, end: count + 1 == um17::stream::CHUNKS, payload: [0x5A; 16] };
        let lich = um17::stream::Lich::of(&bytes, count).expect("a chunk");
        frame.encode(&lich, &mut payload);
        bits.push_u16(um17::sync::STREAM);
        bits.push_bytes(&payload, um17::PAYLOAD_BITS);
    }
    let mut audio = preamble(cfg, 192);
    audio.extend(samples(&bits.symbols(DibitMap::M17), cfg));
    audio.extend(silence(cfg));
    audio
}

#[test]
fn m17_stream_superframe_rebuilds_the_lsf() {
    let (m17, _) = run(Decoder::m17(), &stream_superframe_audio());
    let frames: Vec<&M17Frame> = m17.iter().filter(|f| f.kind == M17Kind::Stream).collect();
    assert_eq!(frames.len(), um17::stream::CHUNKS as usize, "six stream frames: {m17:?}");
    for (i, f) in frames.iter().enumerate() {
        assert_eq!(f.number as usize, i);
        assert_eq!(f.lich as usize, i);
        assert_eq!(f.end, i + 1 == frames.len(), "only the last ends the stream");
    }
    // The sixth frame's LICH completed the set-up: the frames' addresses were unknown before it.
    assert!(frames[0].src.is_empty() && frames[0].dst.is_empty());
    let last = frames.last().expect("a frame");
    assert_eq!((last.src.as_str(), last.dst.as_str()), ("EA4ABC-7", "@ALL"));
    assert!(last.stream);
    assert_eq!(last.data_type, um17::lsf::DATA_TYPE_VOICE_DATA);
}

/// The same superframe through an inverted baseband, with no LSF to say which way round it is: every burst arrives
/// as the LSF's, and the LICH's Golay code is the only check there is. It picks the reading, and the frames after the
/// first are read in the polarity it picked.
#[test]
fn m17_inverted_stream_superframe_rebuilds_the_lsf() {
    let straight = run(Decoder::m17(), &stream_superframe_audio()).0;
    let (flipped, _) = run(Decoder::m17(), &inverted(&stream_superframe_audio()));
    assert_eq!(flipped.len(), straight.len(), "six stream frames: {flipped:?}");
    let stripped = |v: &[M17Frame]| {
        v.iter()
            .map(|f| {
                let mut f = *f;
                f.confidence = 0;
                f
            })
            .collect::<Vec<M17Frame>>()
    };
    assert_eq!(stripped(&flipped), stripped(&straight));
    let last = flipped.last().expect("a frame");
    assert_eq!((last.kind, last.src.as_str(), last.dst.as_str()), (M17Kind::Stream, "EA4ABC-7", "@ALL"));
}

/// A noisy stream makes no findings at all — no sync, or a sync whose frame fails its own check — and never
/// panics: the slot is fed 2 s of it, and a burst of full-scale square waves after.
#[test]
fn noise_makes_no_findings_and_never_panics() {
    let mut seed = 0x2545_F491u32;
    let noise: Vec<i16> = (0..48_000)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (seed >> 16) as i16
        })
        .collect();
    let mut audio = noise;
    audio.extend((0..4800).map(|i| if (i / 40) % 2 == 0 { 32767 } else { -32768 }));
    for mut d in [Decoder::m17(), Decoder::dmr()] {
        let (m17, dmr) = run_ref(&mut d, &audio);
        assert!(m17.is_empty(), "{} M17 findings from noise", m17.len());
        assert!(dmr.is_empty(), "{} DMR findings from noise", dmr.len());
    }
    // Silence too, and the slot's own change of decoder mid-stream.
    for mut d in [Decoder::m17(), Decoder::dmr()] {
        let (m17, dmr) = run_ref(&mut d, &[0i16; 24_000]);
        assert!(m17.is_empty() && dmr.is_empty());
        d.set(Claim::None, DecoderKind::Off);
    }
}

/// The same M17 transmission as a real 8 kHz IF sampled at 48 kHz (the BK4829 mixer output with its LO 8 kHz
/// below the signal), through [`IfDemod`]: the discriminator baseband it produces is what the M17 decoder gets.
#[test]
fn m17_low_if_demod_decodes() {
    let baseband = m17_audio();
    let mut phase = 0.0f64;
    let mut ifd = IfDemod::new();
    let mut audio = Vec::with_capacity(baseband.len());
    for i in 0..baseband.len() * 2 {
        let pos = i as f64 * 0.5;
        let k = pos as usize;
        let frac = pos - k as f64;
        let b = if k + 1 < baseband.len() { baseband[k] as f64 * (1.0 - frac) + baseband[k + 1] as f64 * frac } else { baseband[k] as f64 };
        // u4fsk's M17 modulator puts an outer symbol at +-16000; the specification's is +-2400 Hz.
        let hz = 8_000.0 + b * (2_400.0 / 16_000.0);
        phase += 2.0 * core::f64::consts::PI * hz / 48_000.0;
        let adc = (2048.0 + 1000.0 * phase.cos()).round().clamp(0.0, 4095.0) as u16;
        ifd.push(adc, |x| audio.push(x));
    }
    let (m17, dmr) = run(Decoder::m17(), &audio);
    assert!(dmr.is_empty());
    let lsf = m17.iter().find(|f| f.kind == M17Kind::Lsf).unwrap_or_else(|| panic!("no LSF via IF: {m17:?}"));
    assert_eq!((lsf.src.as_str(), lsf.dst.as_str()), ("AB1CD", "M17-M17 C"));
    assert_eq!(lsf.sms.as_str(), Some("Hola M17"));
    let packet = m17.iter().find(|f| f.kind == M17Kind::Packet).unwrap_or_else(|| panic!("no packet via IF: {m17:?}"));
    assert_eq!(packet.sms.as_str(), Some("Hola desde Ferrite"));
}

/// As [`run`], on a slot the caller keeps (the counts a mode keeps are readable).
fn run_ref(d: &mut Decoder, audio: &[i16]) -> (Vec<M17Frame>, Vec<DmrFrame>) {
    let (mut m17, mut dmr) = (Vec::new(), Vec::new());
    for block in audio.chunks(192) {
        d.push(block, |f| match f {
            Found::M17(f) => m17.push(*f),
            Found::Dmr(f) => dmr.push(*f),
            _ => {}
        });
    }
    (m17, dmr)
}

/// The slot stays inside its budget with the two 4FSK receivers in it, and each fits the budget on its own: the
/// number the RAM audit reads.
#[test]
fn slot_size_with_the_4fsk_modes() {
    extern crate std;
    let (slot, m17, dmr) = (
        core::mem::size_of::<Decoder>(),
        core::mem::size_of::<ferrite_core::decoders::M17Rx>(),
        core::mem::size_of::<ferrite_core::decoders::DmrRx>(),
    );
    std::println!("slot {slot} B (budget {}), M17 {m17} B, DMR {dmr} B", ferrite_core::decoders::BUDGET);
    assert!(slot <= ferrite_core::decoders::BUDGET);
    assert!(m17 <= ferrite_core::decoders::BUDGET && dmr <= ferrite_core::decoders::BUDGET);
}

/// A text longer than a finding holds is cut, and says so.
#[test]
fn sms_text_is_cut_and_marked() {
    let long = [b'A'; 100];
    let t = SmsText::of(&long);
    assert_eq!(t.len(), ferrite_core::decoders::SMS_BYTES);
    assert!(t.cut() && t.as_str() == Some("A".repeat(ferrite_core::decoders::SMS_BYTES).as_str()));
    let none = SmsText::NONE;
    assert!(none.is_empty() && !none.cut() && none.as_str() == Some(""));
    // An address with no text form: no callsign, not a panic.
    assert!(Callsign::of(&[0u8; 6]).is_empty());
    assert_eq!(Callsign::of(&um17::address::encode("@ALL").unwrap()).as_str(), "@ALL");
    // The modulators' setting both modes share, so the tests' transmissions are what the slot expects.
    assert_eq!(TxConfig::m17(24_000).alpha, Alpha::Rc05);
    assert_eq!(TxConfig::dmr(24_000).alpha, Alpha::Rc02);
}
