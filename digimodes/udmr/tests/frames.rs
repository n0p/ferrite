//! Whole frames over a bit stream: a slot found by its sync, a text message read back, and damage the layer must
//! survive or refuse without panicking.

use udmr::burst::{Burst, OutboundSlot};
use udmr::cach::{AccessType, Cach, Lcss, TdmaChannel};
use udmr::csbk::{Csbk, Pdu, ServiceOptions};
use udmr::shortdata::ShortData;
use udmr::slot::{DataType, SlotType};
use udmr::sync::{self, Kind, SyncDetector};
use udmr::{Bits, Error};

/// xorshift64*.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// Bytes to bits, so a stream can be scanned the way a demodulator delivers it.
fn to_bytes(bits: Bits<'_>) -> Vec<u8> {
    let mut v = vec![0u8; bits.byte_len()];
    bits.copy_to(&mut v).unwrap();
    v
}

#[test]
fn a_csbk_slot_is_found_by_its_sync_and_read_back() {
    let call = Csbk::new(Pdu::UuVoiceRequest {
        service: ServiceOptions {
            priority: 1,
            ..Default::default()
        },
        target: 0x0000_ABCD,
        source: 0x0000_1234,
    });
    let burst = call.to_burst(6, Kind::BsData).unwrap();
    let cach = Cach {
        access: AccessType::Busy,
        channel: TdmaChannel::One,
        lcss: Lcss::Single,
        payload: 0x42,
    };
    let slot = OutboundSlot::new(cach, burst);
    let stream = to_bytes(slot.to_bits().bits());

    // The sync points at the middle of the burst: 24 bits of pattern either side, 24 bits of CACH before it.
    let (at, hit) = sync::find(Bits::full(&stream), 3).unwrap();
    assert_eq!((hit.kind, hit.errors), (Kind::BsData, 0));
    assert_eq!(at, 24 + 108);
    // Cut the slot out around the sync and read it as the layer says: 132 bits before the sync's first bit.
    let start = at - 132;
    let (back, fixed) =
        OutboundSlot::parse(Bits::full(&stream).slice(start, 288).unwrap()).unwrap();
    assert_eq!(fixed, 0);
    assert_eq!(back.cach.payload, 0x42);
    assert_eq!(back.cach.access, AccessType::Busy);
    assert_eq!(Csbk::from_burst(&back.burst, Some(6)), Ok(call));
    // The colour code is checked where it belongs: in the Slot Type, not the CSBK.
    assert_eq!(Csbk::from_burst(&back.burst, Some(7)), Err(Error::Mismatch));
}

#[test]
fn an_sms_slot_pair_is_found_by_its_sync_and_read_back() {
    let m = ShortData::with_text(0x0000_0042, 0x0000_0007, "Hola desde Ferrite").unwrap();
    let pdus = m.blocks().unwrap();
    let n = m.header.appended as usize;
    let mut stream_bits: Vec<bool> = Vec::new();
    let mut pdus_seen: Vec<[u8; 12]> = Vec::new();
    for (i, pdu) in pdus.iter().take(n + 1).enumerate() {
        let dt = if i == 0 {
            DataType::DataHeader
        } else {
            DataType::RateHalfData
        };
        let burst = Burst::data_pdu(pdu.raw(), &SlotType::new(1, dt), Kind::BsData).unwrap();
        let slot = OutboundSlot::new(Cach::idle(), burst);
        let bits = slot.to_bits();
        for k in 0..288 {
            stream_bits.push(bits.get(k));
        }
    }
    let mut stream = vec![0u8; stream_bits.len().div_ceil(8)];
    for (i, &b) in stream_bits.iter().enumerate() {
        if b {
            stream[i / 8] |= 0x80 >> (i % 8);
        }
    }
    // Walk the stream: each sync marks the centre of a burst, and the whole slot follows its CACH.
    let mut d = SyncDetector::new(3);
    let mut slots = 0;
    for &bit in stream_bits.iter() {
        if let Some(hit) = d.push(bit) {
            assert_eq!(hit.kind, Kind::BsData);
            let start = hit.at as usize - 132;
            let (slot, _) =
                OutboundSlot::parse(Bits::full(&stream).slice(start, 288).unwrap()).unwrap();
            let (pdu, _) = slot.burst.pdu().unwrap();
            pdus_seen.push(pdu);
            slots += 1;
        }
    }
    assert_eq!(slots, n + 1);
    let slices: Vec<Bits> = pdus_seen.iter().map(|p| Bits::full(p)).collect();
    let back = ShortData::parse(&slices).unwrap();
    let mut out = [0u8; 64];
    let len = back.text(&mut out).unwrap();
    assert_eq!(&out[..len], b"Hola desde Ferrite");
}

#[test]
fn a_voice_superframe_has_one_sync_in_six_bursts() {
    // Bursts A to F: A carries the frame sync, the others embedded signalling with the link control fragments.
    let mut bits: Vec<bool> = Vec::new();
    for b in 0..6 {
        let mut vs = [0u8; 27];
        for (i, byte) in vs.iter_mut().enumerate() {
            *byte = (b * 27 + i) as u8;
        }
        let burst = if b == 0 {
            Burst::voice_with_sync(Bits::full(&vs), Kind::BsVoice).unwrap()
        } else {
            let emb = udmr::Emb::new(
                4,
                if b == 5 {
                    Lcss::Last
                } else {
                    Lcss::Continuation
                },
            );
            let mut lc = udmr::BitBuf::<4>::new();
            for i in 0..32 {
                lc.push((b + i) % 2 == 0);
            }
            Burst::voice_with_emb(Bits::full(&vs), &emb, lc.bits()).unwrap()
        };
        for k in 0..264 {
            bits.push(burst.bits().get(k));
        }
    }
    let mut d = SyncDetector::new(2);
    let mut found = Vec::new();
    for (i, &b) in bits.iter().enumerate() {
        if let Some(hit) = d.push(b) {
            found.push(hit.at as usize);
            assert_eq!(i + 1 - 48, hit.at as usize);
        }
    }
    assert_eq!(found, vec![108]);
    // A short slice is not a burst.
    assert_eq!(
        Burst::from_bits(Bits::full(&[0u8; 32])).unwrap_err(),
        Error::Length
    );
    // Every burst still gives its vocoder bits and its EMB back.
    for b in 0..6 {
        let at = b * 264;
        let mut buf = [0u8; 33];
        for k in 0..264 {
            if bits[at + k] {
                buf[k / 8] |= 0x80 >> (k % 8);
            }
        }
        let burst = Burst::from_bits(Bits::full(&buf)).unwrap();
        let vs = burst.vocoder();
        assert_eq!(vs.len(), 216);
        if b == 0 {
            assert_eq!(burst.sync(0).map(|h| h.kind), Some(Kind::BsVoice));
        } else {
            let (emb, _) = burst.emb().unwrap();
            assert_eq!(emb.cc, 4);
            assert_eq!(burst.embedded().len(), 32);
        }
    }
}

#[test]
fn damage_is_repaired_or_refused_never_guessed() {
    let call = Csbk::new(Pdu::BsOutboundActivation { bs: 1, source: 2 });
    let burst = call.to_burst(9, Kind::BsData).unwrap();
    let mut rng = Rng(0x0BAD_C0DE_1234_5678);
    let mut ok = 0;
    let mut refused = 0;
    for _ in 0..500 {
        let mut buf = [0u8; 33];
        burst.bits().copy_to(&mut buf).unwrap();
        // One to four bits wrong, anywhere in the burst.
        for _ in 0..1 + rng.below(4) {
            let bit = rng.below(264);
            buf[bit / 8] ^= 0x80 >> (bit % 8);
        }
        let hurt = Burst::from_bits(Bits::full(&buf)).unwrap();
        match Csbk::from_burst(&hurt, Some(9)) {
            // Either the right CSBK comes back, or the burst is refused: a wrong one would need a CRC-CRC
            // coincidence the layer is built to make unlikely.
            Ok(got) => {
                assert_eq!(got, call);
                ok += 1;
            }
            Err(_) => refused += 1,
        }
    }
    // Four scattered bit errors are inside what BPTC and Golay (20,8) repair, so most cases come back.
    assert!(ok > 300, "repaired {ok}, refused {refused}");
}

#[test]
fn random_bytes_never_panic() {
    let mut rng = Rng(0xFEED_FACE_DEAD_BEEF);
    let mut csbks = 0;
    for _ in 0..2000 {
        let mut slot = [0u8; 36];
        for b in slot.iter_mut() {
            *b = rng.next() as u8;
        }
        if let Ok((s, _)) = OutboundSlot::from_bytes(&slot) {
            // Anything that parses must give its fields back without complaint. (Every CACH parses: Hamming (7,4)
            // is perfect, so any 7-bit word is a code word or one bit from one.)
            let _ = s.cach.tact();
            let _ = s.burst.slot_type();
            let _ = s.burst.pdu();
            let _ = s.burst.emb();
            let _ = s.burst.vocoder();
        }
        let mut pdu = [0u8; 12];
        for b in pdu.iter_mut() {
            *b = rng.next() as u8;
        }
        if Csbk::from_bytes(&pdu).is_ok() {
            csbks += 1;
        }
        let _ = udmr::shortdata::UdtHeader::parse(Bits::full(&pdu));
        let _ = udmr::Emb::parse(rng.next() as u16);
        let _ = SlotType::parse(rng.next() as u32 & 0xF_FFFF);
        let _ = Cach::parse(Bits::new(&slot[..3], 24));
        let _ = Burst::from_bits(Bits::new(&slot[3..], 264));
        let _ = udmr::rs::decode(&mut pdu);
        let _ = udmr::bptc::decode(Bits::new(&slot[3..], 196));
    }
    // A 16-bit CRC over 80 random bits lets almost nothing through: the layer refuses noise quietly.
    assert!(csbks <= 2, "{csbks} random PDUs passed their CRC");
}
