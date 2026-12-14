//! Round trips, error injection and the bounds of every buffer.

use udmr::bits::{BitBuf, BitReader};
use udmr::blocks::{GOLAY_20_8, QR_16_7};
use udmr::bptc;
use udmr::burst::{Burst, OutboundSlot};
use udmr::cach::{AccessType, Cach, Lcss, TdmaChannel};
use udmr::crc;
use udmr::csbk::{Answer, Csbk, Opcode, Pdu, ServiceOptions};
use udmr::emb::Emb;
use udmr::hamming::{H139, H1511, H74};
use udmr::rc::Rc;
use udmr::rs;
use udmr::shortdata::{self, ShortData, UdtFormat};
use udmr::slot::{DataType, SlotType};
use udmr::sync::{self, Kind, SyncDetector};
use udmr::{Bits, Error};

/// xorshift64*: the same generator the other crates' tests use.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn byte(&mut self) -> u8 {
        self.next() as u8
    }
}

#[test]
fn bits_pack_in_transmission_order() {
    let mut b = BitBuf::<2>::new();
    assert!(b.push_bits(0b1011, 4));
    assert!(b.push_slice(Bits::full(&[0xF0])));
    assert_eq!(b.len(), 12);
    assert_eq!(b.as_bytes(), &[0b1011_1111, 0b0000_0000]);
    assert!(b.get(0) && !b.get(1));
    // A window that does not start on a byte boundary reads the same bits.
    let w = b.bits().slice(3, 6).unwrap();
    assert_eq!(w.len(), 6);
    assert_eq!(w.get_bits(0, 6), Some(0b111110));
    // A reader stops at the end instead of running into the next byte.
    let mut r = BitReader::new(b.bits());
    assert_eq!(r.read(4), Some(0b1011));
    assert_eq!(r.read(8), Some(0b1111_0000));
    assert_eq!(r.read(1), None);
    // Past the end is false, not a panic.
    assert!(!b.get(12));
    // A push that does not fit leaves the buffer alone.
    let mut small = BitBuf::<1>::new();
    assert!(small.push_bits(0, 8));
    assert!(!small.push(true));
    assert_eq!(small.len(), 8);
}

#[test]
fn crcs_match_the_catalogue() {
    // CRC-16/XMODEM ("123456789") is 0x31C3; DMR's CRC-CCITT is the same remainder with the final inversion, and
    // CRC-8/SMBUS is 0xF4 (same generator 0x07, initial 0, no inversion).
    let check = Bits::full(b"123456789");
    assert_eq!(crc::crc16_raw(check), 0x31C3);
    assert_eq!(crc::crc16_ccitt(check), 0x31C3 ^ 0xFFFF);
    assert_eq!(crc::crc8(check), 0xF4);
    // A PDU with its CRC appended checks out, and one bit off does not.
    let mut b = BitBuf::<4>::new();
    b.push_bits(0x1234, 16);
    let c = crc::crc16_ccitt(b.bits());
    b.push_bits(c as u64, 16);
    assert!(crc::crc16_ccitt_ok(b.bits()));
    b.set(3, !b.get(3));
    assert!(!crc::crc16_ccitt_ok(b.bits()));
}

#[test]
fn hamming_corrects_one_bit() {
    for code in [&H74, &H1511, &H139] {
        for data in 0..(1u32 << code.k()) {
            let cw = code.encode(data);
            assert_eq!(code.data(cw), data);
            assert_eq!(code.syndrome(cw), 0);
            let mut clean = cw;
            assert!(!code.fix(&mut clean), "no error to fix");
            for bit in 0..code.n() {
                let mut bad = cw ^ 1 << (code.n() - 1 - bit);
                assert!(code.fix(&mut bad), "k={} bit={bit}", code.k());
                assert_eq!(bad, cw);
            }
        }
    }
}

#[test]
fn block_codes_correct_their_design_distance() {
    // Golay (20,8): three errors are corrected anywhere.
    for data in 0..256u32 {
        let cw = GOLAY_20_8.encode(data);
        assert_eq!(GOLAY_20_8.decode(cw, 3), Some((cw, 0)));
    }
    for data in [0u32, 1, 0x5A, 0xA5, 0xFF] {
        let cw = GOLAY_20_8.encode(data);
        for a in 0..20 {
            for b in a + 1..20 {
                for c in b + 1..20 {
                    let bad = cw ^ (1 << a) ^ (1 << b) ^ (1 << c);
                    assert_eq!(
                        GOLAY_20_8.decode(bad, 3),
                        Some((cw, 3)),
                        "{data:#04X} {a} {b} {c}"
                    );
                }
            }
        }
        // Four errors are past the design distance: refused, not guessed.
        assert_eq!(GOLAY_20_8.decode(cw ^ 0b1111, 3), None);
    }
    // Quadratic residue (16,7): two errors anywhere.
    for data in 0..128u32 {
        let cw = QR_16_7.encode(data);
        assert_eq!(QR_16_7.decode(cw, 2), Some((cw, 0)));
        for a in 0..16 {
            for b in a + 1..16 {
                let bad = cw ^ (1 << a) ^ (1 << b);
                assert_eq!(QR_16_7.decode(bad, 2), Some((cw, 2)));
            }
        }
    }
}

#[test]
fn bptc_round_trips_and_repairs() {
    let mut rng = Rng(0x1234_5678_9ABC_DEF0);
    for _ in 0..32 {
        let mut info = [0u8; 12];
        for b in info.iter_mut() {
            *b = rng.byte();
        }
        let code = bptc::encode(&info);
        assert_eq!(code.len(), 196);
        let (back, fixed) = bptc::decode(code.bits()).unwrap();
        assert_eq!(back, info);
        assert_eq!(fixed, 0);
        // One wrong bit anywhere is repaired.
        for bit in 0..196 {
            let mut bad = code.clone();
            bad.set(bit, !bad.get(bit));
            assert_eq!(bptc::decode(bad.bits()).unwrap().0, info, "bit {bit}");
        }
        // A burst of four errors down one row, and a scattered set with at most one per row and column.
        let mut row_burst = code.clone();
        for bit in 20..24 {
            row_burst.set(bit, !row_burst.get(bit));
        }
        assert_eq!(bptc::decode(row_burst.bits()).unwrap().0, info, "row burst");
        let mut spread = code.clone();
        for (r, c) in [(1, 0), (4, 3), (6, 7), (8, 10)] {
            let i = r * 15 + c + 1;
            let p = (13 * i) % 196;
            spread.set(p, !spread.get(p));
        }
        assert_eq!(bptc::decode(spread.bits()).unwrap().0, info, "scattered");
    }
    // 196 bits are required, no more and no less.
    assert_eq!(
        bptc::decode(Bits::full(&[0u8; 24])).unwrap_err(),
        Error::Length
    );
}

#[test]
fn rs_round_trips_and_repairs_one_symbol() {
    let mut rng = Rng(0xDEAD_BEEF_CAFE_1234);
    for _ in 0..32 {
        let mut data = [0u8; 9];
        for b in data.iter_mut() {
            *b = rng.byte();
        }
        let cw = rs::codeword(&data);
        assert!(rs::check(&cw));
        let mut ok = cw;
        assert_eq!(rs::decode(&mut ok), Ok(0));
        // Every position, with a few values.
        for pos in 0..12 {
            for value in [0x01u8, 0x80, 0xFF, rng.byte() | 1] {
                let mut bad = cw;
                bad[pos] ^= value;
                assert_eq!(rs::decode(&mut bad), Ok(1), "pos {pos}");
                assert_eq!(bad, cw, "pos {pos} value {value:#04X}");
            }
        }
        // Two errors are detected, never miscorrected: the third syndrome cannot agree with a single error.
        for a in 0..12 {
            for b in a + 1..12 {
                let mut bad = cw;
                bad[a] ^= 0x11;
                bad[b] ^= 0x22;
                assert_eq!(rs::decode(&mut bad), Err(Error::Fec), "two at {a} and {b}");
            }
        }
    }
}

#[test]
fn sync_detects_with_tolerance() {
    // A stream: some noise, a BS voice sync, payload, an MS data sync with four wrong bits, more bits.
    let mut bits: Vec<bool> = (0..37).map(|i| i % 3 == 0).collect();
    let at1 = bits.len();
    for k in 0..48 {
        bits.push((Kind::BsVoice.pattern() >> (47 - k)) & 1 != 0);
    }
    bits.extend((0..100).map(|i| i % 5 == 2));
    let at2 = bits.len();
    let mut second = Kind::MsData.pattern();
    for k in [0, 7, 19, 47] {
        second ^= 1 << k;
    }
    for k in 0..48 {
        bits.push((second >> (47 - k)) & 1 != 0);
    }
    let mut d = SyncDetector::new(4);
    let mut hits = Vec::new();
    for &b in &bits {
        if let Some(h) = d.push(b) {
            hits.push(h);
        }
    }
    assert_eq!(hits.len(), 2, "{hits:?}");
    assert_eq!(
        (hits[0].kind, hits[0].errors, hits[0].at as usize),
        (Kind::BsVoice, 0, at1)
    );
    assert_eq!(
        (hits[1].kind, hits[1].errors, hits[1].at as usize),
        (Kind::MsData, 4, at2)
    );
    assert!(!hits[1].inverted);
    // Five wrong bits is out of tolerance for a 4-bit limit.
    let mut w = Kind::BsData.pattern();
    for k in [1, 9, 17, 25, 47] {
        w ^= 1 << k;
    }
    assert!(sync::best(w, 4).is_none());
    assert_eq!(
        sync::best(w, 5).map(|h| (h.kind, h.errors)),
        Some((Kind::BsData, 5))
    );
    // Bounded search over a bit string gives the same position.
    let mut packed = vec![0u8; bits.len().div_ceil(8)];
    for (i, &b) in bits.iter().enumerate() {
        if b {
            packed[i / 8] |= 0x80 >> (i % 8);
        }
    }
    let (pos, hit) = sync::find(Bits::new(&packed, bits.len()), 4).unwrap();
    assert_eq!((pos, hit.kind), (at1, Kind::BsVoice));
}

#[test]
fn sync_survives_an_inverted_stream() {
    // The signal inverted: every dibit + 2, which sends a voice pattern as its data twin. The detector reports the
    // pattern the stream looks like; asking for the pattern actually sent tells it the stream is inverted.
    let inverted = Kind::BsVoice.pattern() ^ sync::DIBIT_COMPLEMENT;
    assert_eq!(inverted, Kind::BsData.pattern());
    let hit = sync::best(inverted, 0).unwrap();
    assert_eq!((hit.kind, hit.inverted), (Kind::BsData, false));
    let hit = sync::expect(inverted, Kind::BsVoice, 0).unwrap();
    assert_eq!(
        (hit.kind, hit.inverted, hit.errors),
        (Kind::BsVoice, true, 0)
    );
    assert!(sync::expect(inverted, Kind::MsVoice, 0).is_none());
}

/// The transmitted positions of the seven TACT bits in the 24-bit CACH (figure B.9).
const TACT_AT: [usize; 7] = [0, 4, 8, 12, 14, 18, 22];

#[test]
fn cach_round_trips_and_repairs_its_tact() {
    for tact in 0..16u8 {
        for &payload in &[0u32, 1, 0x1FFFF, 0x0AAAA] {
            let mut c = Cach::from_tact(tact);
            c.payload = payload;
            assert_eq!(c.tact(), tact);
            let bytes = c.to_bytes();
            let (back, fixed) = Cach::parse(Bits::full(&bytes)).unwrap();
            assert_eq!(back, c);
            assert_eq!(fixed, 0);
            // One wrong TACT bit is repaired and leaves the payload alone.
            for &bit in TACT_AT.iter() {
                let mut bad = bytes;
                bad[bit / 8] ^= 0x80 >> (bit % 8);
                let (b2, fixed) = Cach::parse(Bits::full(&bad)).unwrap();
                assert_eq!(b2.tact(), tact, "bit {bit}");
                assert_eq!(b2.payload, payload, "bit {bit}");
                assert_eq!(fixed, 1, "bit {bit}");
            }
            // Payload bits are not protected by the CACH: a wrong one arrives as it is.
            for bit in (0..24).filter(|b| !TACT_AT.contains(b)) {
                let mut bad = bytes;
                bad[bit / 8] ^= 0x80 >> (bit % 8);
                let (b2, fixed) = Cach::parse(Bits::full(&bad)).unwrap();
                assert_eq!(b2.tact(), tact, "payload bit {bit}");
                assert_ne!(b2.payload, payload, "payload bit {bit}");
                assert_eq!(fixed, 0, "payload bit {bit}");
            }
        }
    }
    // Two wrong TACT bits: a Hamming (7,4) code cannot place them, so the pair is either refused or lands on a third
    // value with a repair reported — never passed off as the bits that were sent.
    for (a, b) in [(0usize, 4usize), (8, 14), (12, 18), (0, 22)] {
        let mut c = Cach::from_tact(0b1010);
        c.payload = 0x55;
        let mut bytes = c.to_bytes();
        for bit in [a, b] {
            bytes[bit / 8] ^= 0x80 >> (bit % 8);
        }
        match Cach::parse(Bits::full(&bytes)) {
            Err(e) => assert_eq!(e, Error::Fec),
            Ok((got, fixed)) => {
                assert!(fixed > 0, "reported as clean");
                assert_ne!(got.tact(), 0b1010, "two errors came back as the bits sent");
            }
        }
    }
}

#[test]
fn slot_type_round_trips_and_repairs_three_bits() {
    for cc in 0..16u8 {
        for dt in 0..16u8 {
            let slot = SlotType::new(cc, DataType::from_bits(dt));
            let w = slot.to_u32();
            assert!(w >> 20 == 0);
            assert_eq!((w >> 16) as u8, cc);
            assert_eq!(SlotType::parse(w), Ok((slot, 0)));
            assert_eq!(SlotType::from_bytes(&slot.to_bytes()), Ok((slot, 0)));
            for bit in 0..20 {
                assert_eq!(
                    SlotType::parse(w ^ 1 << bit),
                    Ok((slot, 1)),
                    "cc {cc} dt {dt} bit {bit}"
                );
            }
            // Three errors, which the code's distance 8 allows.
            let three = w ^ (1 << 0) ^ (1 << 5) ^ (1 << 13);
            assert_eq!(SlotType::parse(three), Ok((slot, 3)));
            // Four errors are past the limit: reported, not guessed.
            assert_eq!(SlotType::parse(three ^ 1 << 19), Err(Error::Fec));
        }
    }
}

#[test]
fn emb_round_trips_and_repairs_two_bits() {
    for cc in 0..16u8 {
        for lcss in [Lcss::Single, Lcss::First, Lcss::Last, Lcss::Continuation] {
            let emb = Emb::new(cc, lcss);
            let w = emb.to_u16();
            assert_eq!((w >> 12) as u8, cc);
            assert_eq!(Emb::parse(w), Ok((emb, 0)));
            assert_eq!(Emb::from_bytes(&emb.to_bytes()), Ok((emb, 0)));
            for a in 0..16 {
                for b in a + 1..16 {
                    assert_eq!(
                        Emb::parse(w ^ 1 << a ^ 1 << b),
                        Ok((emb, 2)),
                        "cc {cc} {a} {b}"
                    );
                }
            }
            // Three errors are beyond the design distance, so they are refused rather than passed off as clean.
            assert_eq!(Emb::parse(w ^ 0b111), Err(Error::Fec));
        }
    }
}

/// 216 bits of vocoder payload.
fn vocoder(seed: u8) -> [u8; 27] {
    let mut v = [0u8; 27];
    for (i, b) in v.iter_mut().enumerate() {
        *b = seed.wrapping_add(i as u8).rotate_left(3);
    }
    v
}

/// 196 bits of payload.
fn payload(seed: u8) -> BitBuf<25> {
    let mut p = BitBuf::new();
    for i in 0..196 {
        p.push((seed as usize + i * 7) % 3 == 0);
    }
    p
}

#[test]
fn voice_bursts_put_sync_and_emb_in_place() {
    let vs = vocoder(0x21);
    let b = Burst::voice_with_sync(Bits::full(&vs), Kind::MsVoice).unwrap();
    // The sync sits at bits 108..156, the vocoder either side.
    assert_eq!(b.bits().get_bits(108, 48), Some(Kind::MsVoice.pattern()));
    assert_eq!(
        b.bits().slice(0, 108).unwrap(),
        Bits::full(&vs).slice(0, 108).unwrap()
    );
    assert_eq!(
        b.bits().slice(156, 108).unwrap(),
        Bits::new(&vs, 216).slice(108, 108).unwrap()
    );
    assert_eq!(
        b.sync(2).map(|h| (h.kind, h.errors)),
        Some((Kind::MsVoice, 0))
    );
    assert_eq!(b.shape(2), Some(Kind::MsVoice));
    // The vocoder bits come back in order, VS(215) first.
    assert_eq!(b.vocoder().bits(), Bits::full(&vs));
    assert_eq!(b.left().len(), 108);
    assert_eq!(b.right().len(), 108);
    assert_eq!(b.to_bytes().len(), 33, "264 bits, every one used");

    // With embedded signalling: EMB 8 | 32 bits | EMB 8.
    let emb = Emb::new(9, Lcss::Continuation);
    let mut lc = BitBuf::<4>::new();
    for i in 0..32 {
        lc.push(i % 2 == 0);
    }
    let b = Burst::voice_with_emb(Bits::full(&vs), &emb, lc.bits()).unwrap();
    assert_eq!(b.emb(), Ok((emb, 0)));
    assert_eq!(b.embedded(), lc.bits());
    assert_eq!(b.vocoder().bits(), Bits::full(&vs));
    assert!(b.sync(0).is_none(), "embedded signalling is not a sync");
    let e = emb.to_bytes();
    assert_eq!(b.bits().get_bits(108, 8), Some(e[0] as u64));
    assert_eq!(b.bits().get_bits(148, 8), Some(e[1] as u64));
    // One wrong EMB bit is repaired on the way in.
    let mut bits = [0u8; 33];
    b.bits().copy_to(&mut bits).unwrap();
    bits[13] ^= 0x02; // burst bit 110, inside the first EMB half
    let hurt = Burst::from_bits(Bits::full(&bits)).unwrap();
    assert_eq!(hurt.emb(), Ok((emb, 1)));
    assert_eq!(hurt.vocoder().bits(), Bits::full(&vs));
}

#[test]
fn data_bursts_put_slot_type_and_payload_in_place() {
    let p = payload(0x5A);
    let slot = SlotType::new(7, DataType::DataHeader);
    let b = Burst::data_with_sync(p.bits(), &slot, Kind::BsData).unwrap();
    // Payload: 98 bits, Slot Type half, sync, Slot Type half, 98 bits.
    assert_eq!(
        b.bits().slice(0, 98).unwrap(),
        p.bits().slice(0, 98).unwrap()
    );
    assert_eq!(
        b.bits().slice(166, 98).unwrap(),
        p.bits().slice(98, 98).unwrap()
    );
    assert_eq!(b.bits().get_bits(108, 48), Some(Kind::BsData.pattern()));
    let st = slot.to_u32();
    assert_eq!(b.bits().get_bits(98, 10), Some((st >> 10) as u64));
    assert_eq!(b.bits().get_bits(156, 10), Some((st & 0x3FF) as u64));
    assert_eq!(b.slot_type(), Ok((slot, 0)));
    assert_eq!(b.payload().bits(), p.bits());
    assert_eq!(b.shape(0), Some(Kind::BsData));
}

#[test]
fn reverse_channel_round_trips_and_repairs() {
    for info in 0..(1u16 << udmr::rc::INFO_BITS) {
        let rc = Rc::new(info);
        let bits = rc.to_bits();
        assert_eq!(Rc::parse(Bits::full(&bits)), Ok((rc, 0)));
        // One bit wrong in the code word, or in its copy, is repaired.
        for bit in 0..32 {
            let mut bad = bits;
            bad[bit / 8] ^= 0x80 >> (bit % 8);
            assert_eq!(
                Rc::parse(Bits::full(&bad)),
                Ok((rc, 1)),
                "info {info:#05X} bit {bit}"
            );
        }
    }
    // 32 bits are required.
    assert_eq!(Rc::parse(Bits::full(&[0u8; 3])), Err(Error::Length));
    // Two bits wrong in the copy cannot be placed.
    let rc = Rc::new(0x2A5);
    let mut bits = rc.to_bits();
    bits[3] ^= 0b11;
    assert_eq!(Rc::parse(Bits::full(&bits)), Err(Error::Fec));
}

#[test]
fn data_burst_with_reverse_channel_puts_emb_and_rc_in_place() {
    let p = payload(0x33);
    let slot = SlotType::new(5, DataType::RateOneData);
    let emb = Emb::new(12, Lcss::Last);
    let rc = Rc::new(0b101_1010_0110);
    let b = Burst::data_with_rc(p.bits(), &slot, &emb, &rc).unwrap();
    let cw = rc.codeword();
    let e = emb.to_u16();
    // Table E.2: EMB(0) is the centre's first bit, RC(10) its ninth, PC(7) its tenth, QR(7) its forty-first.
    assert_eq!(
        b.bits().get(108),
        (e >> 15) & 1 != 0,
        "EMB colour code top bit"
    );
    assert_eq!(b.bits().get(108 + 7), (e >> 8) & 1 != 0, "QR(8)");
    assert_eq!(b.bits().get(108 + 8), (cw >> 15) & 1 != 0, "RC(10)");
    assert_eq!(
        b.bits().get(108 + 9),
        (cw >> 8) & 1 != 0,
        "PC(7), the code word's bit 7"
    );
    assert_eq!(b.bits().get(108 + 40), (e >> 7) & 1 != 0, "QR(7)");
    // Round trip, with the slot type and payload untouched.
    assert_eq!(b.rc_centre(), Ok((emb, rc, 0)));
    assert_eq!(b.slot_type(), Ok((slot, 0)));
    assert_eq!(b.payload().bits(), p.bits());
    assert!(b.sync(0).is_none(), "this centre is signalling, not a sync");
    // An error in the code word, in its copy or in the EMB is repaired.
    for bit in [108 + 8, 108 + 9, 108 + 2, 108 + 41] {
        let mut bytes = b.to_bytes();
        bytes[bit / 8] ^= 0x80 >> (bit % 8);
        let hurt = Burst::from_bits(Bits::full(&bytes)).unwrap();
        let (e2, rc2, fixed) = hurt.rc_centre().unwrap();
        assert_eq!((e2, rc2), (emb, rc), "bit {bit}");
        assert_eq!(fixed, 1, "bit {bit}");
        assert_eq!(hurt.payload().bits(), p.bits(), "bit {bit}");
    }
}

#[test]
fn outbound_slot_is_cach_then_burst() {
    let p = payload(0x11);
    let slot = SlotType::new(3, DataType::Csbk);
    let burst = Burst::data_with_sync(p.bits(), &slot, Kind::BsData).unwrap();
    let cach = Cach {
        access: AccessType::Busy,
        channel: TdmaChannel::Two,
        lcss: Lcss::First,
        payload: 0x1234,
    };
    let s = OutboundSlot::new(cach, burst.clone());
    let bytes = s.to_bytes();
    assert_eq!(bytes.len(), 36);
    // The CACH first, its own 24 bits, then the burst.
    assert_eq!(&bytes[..3], &cach.to_bytes()[..]);
    assert_eq!(&bytes[3..], &burst.to_bytes()[..]);
    let (back, fixed) = OutboundSlot::from_bytes(&bytes).unwrap();
    assert_eq!(back.cach, cach);
    assert_eq!(back.burst, burst);
    assert_eq!(fixed, 0);
    assert_eq!(
        OutboundSlot::parse(Bits::full(&[0u8; 35])),
        Err(Error::Length)
    );
}

fn csbk_pdus() -> Vec<Pdu> {
    vec![
        Pdu::UuVoiceRequest {
            service: ServiceOptions {
                priority: 2,
                ..Default::default()
            },
            target: 0x0000_ABCD,
            source: 0x0000_1234,
        },
        Pdu::UuVoiceAnswer {
            service: ServiceOptions::default(),
            answer: Answer::Proceed,
            target: 0x0000_1234,
            source: 0x0000_ABCD,
        },
        Pdu::UuVoiceAnswer {
            service: ServiceOptions {
                emergency: true,
                ..Default::default()
            },
            answer: Answer::Deny,
            target: 1,
            source: 2,
        },
        Pdu::BsOutboundActivation {
            bs: 0x0000_0001,
            source: 0x00FF_FFFF,
        },
        Pdu::Preamble {
            data: true,
            group: false,
            blocks: 4,
            target: 0x0000_0042,
            source: 0x0000_0007,
        },
        Pdu::Nack {
            source_is_ms: true,
            service: 0b000100,
            reason: 0x21,
            target: 0x0000_0042,
            source: 0x0000_0007,
        },
    ]
}

#[test]
fn csbk_pdus_round_trip() {
    for pdu in csbk_pdus() {
        let c = Csbk::new(pdu);
        let bytes = c.to_bytes();
        assert_eq!(bytes.len(), 12);
        assert_eq!(Csbk::from_bytes(&bytes), Ok(c), "{pdu:?}");
        // A wrong bit in the CRC is refused, and so is one in the body.
        let mut bad = bytes;
        bad[11] ^= 1;
        assert_eq!(Csbk::from_bytes(&bad), Err(Error::Crc));
        let mut bad = bytes;
        bad[4] ^= 0x10;
        assert_eq!(Csbk::from_bytes(&bad), Err(Error::Crc));
    }
    // An opcode this crate does not interpret is still carried faithfully.
    let unknown = Csbk {
        last: true,
        pdu: Pdu::Unknown {
            opcode: 0x3F,
            fid: 0x20,
            data: [1, 2, 3, 4, 5, 6, 7, 8],
        },
    };
    let back = Csbk::from_bytes(&unknown.to_bytes()).unwrap();
    assert_eq!(back.pdu, unknown.pdu);
    assert_eq!(back.opcode(), Opcode::Other(0x3F));
}

#[test]
fn csbk_travels_in_a_data_burst_with_the_colour_code() {
    for pdu in csbk_pdus() {
        let c = Csbk::new(pdu);
        let burst = c.to_burst(11, Kind::BsData).unwrap();
        // The Slot Type says CSBK with colour code 11, and the sync is the data sync.
        assert_eq!(
            burst.slot_type(),
            Ok((SlotType::new(11, DataType::Csbk), 0))
        );
        assert_eq!(burst.shape(0), Some(Kind::BsData));
        assert_eq!(Csbk::from_burst(&burst, Some(11)), Ok(c));
        // Another colour code is another site's transmission.
        assert_eq!(Csbk::from_burst(&burst, Some(12)), Err(Error::Mismatch));
        // So is a burst whose Slot Type is not CSBK.
        let other = Burst::data_pdu(
            &c.to_bytes(),
            &SlotType::new(11, DataType::DataHeader),
            Kind::BsData,
        )
        .unwrap();
        assert_eq!(Csbk::from_burst(&other, None), Err(Error::Mismatch));
        // BPTC repairs a burst with errors in it, and the colour code survives too.
        let mut bits = [0u8; 33];
        burst.bits().copy_to(&mut bits).unwrap();
        bits[5] ^= 0x40;
        bits[20] ^= 0x02;
        let hurt = Burst::from_bits(Bits::full(&bits)).unwrap();
        assert_eq!(Csbk::from_burst(&hurt, Some(11)), Ok(c));
    }
}

#[test]
fn short_data_carries_text_in_udt() {
    for (text, blocks) in [("A", 1), ("12345678", 1), ("123456789", 1), ("x", 1)] {
        // One block holds ten octets: the last block spends two of its twelve on the CRC.
        let m = ShortData::with_text(0x0000_0042, 0x0000_0007, text).unwrap();
        assert_eq!(m.header.appended as usize, blocks, "{text:?}");
        let pdus = m.blocks().unwrap();
        let slices: Vec<Bits> = (0..=m.header.appended as usize)
            .map(|i| pdus[i].bits())
            .collect();
        let back = ShortData::parse(&slices).unwrap();
        assert_eq!(back.len, text.len(), "{text:?}");
        let mut out = [0u8; 64];
        let n = back.text(&mut out).unwrap();
        assert_eq!(&out[..n], text.as_bytes());
        assert_eq!((back.header.dest, back.header.source), (0x42, 0x07));
        assert_eq!(back.header.udt_format, UdtFormat::Iso7);
    }
    // An empty message is just its header.
    let empty = ShortData::new(1, 2);
    assert_eq!(empty.header.appended, 0);
    let blocks = empty.blocks().unwrap();
    let slices: Vec<Bits> = vec![blocks[0].bits()];
    assert_eq!(ShortData::parse(&slices).unwrap().len, 0);
    // 34 octets is the most a message holds (ten in the last block, twelve before it); 35 is refused.
    let longest = "abcdefghijklmnopqrstuvwxyz01234567";
    assert_eq!(longest.len(), 34);
    let m = ShortData::with_text(1, 2, longest).unwrap();
    assert_eq!(m.header.appended, 3);
    assert_eq!(m.blocks().unwrap()[3].len(), 96);
    let pdus = m.blocks().unwrap();
    let slices: Vec<Bits> = (0..=m.header.appended as usize)
        .map(|i| pdus[i].bits())
        .collect();
    let mut out = [0u8; 64];
    let back = ShortData::parse(&slices).unwrap();
    assert_eq!(back.len, 34);
    let n = back.text(&mut out).unwrap();
    assert_eq!(&out[..n], longest.as_bytes());
    assert_eq!(
        ShortData::with_text(1, 2, "abcdefghijklmnopqrstuvwxyz012345678"),
        Err(Error::Length)
    );
}

#[test]
fn short_data_text_codecs() {
    // ISO 7-bit: one octet per character, ASCII only.
    let mut buf = [0u8; 16];
    assert_eq!(shortdata::text_encode_iso7("Hola", &mut buf), Ok(4));
    assert_eq!(&buf[..4], b"Hola");
    assert_eq!(
        shortdata::text_encode_iso7("ñ", &mut buf),
        Err(Error::Reserved)
    );
    let mut out = [0u8; 16];
    assert_eq!(shortdata::text_decode_iso7(b"Hola", &mut out), Ok(4));
    assert_eq!(&out[..4], b"Hola");
    // ISO 8859-1: one octet per character, up to 0xFF, decoded to UTF-8.
    let mut m = ShortData::new(1, 2);
    m.header.udt_format = UdtFormat::Iso8;
    m.set_text("Señal").unwrap();
    let n = m.text(&mut out).unwrap();
    assert_eq!(std::str::from_utf8(&out[..n]).unwrap(), "Señal");
    assert_eq!(m.len, 5);
    // A format this crate does not code yet is refused rather than guessed.
    m.header.udt_format = UdtFormat::Utf16;
    assert_eq!(m.set_text("x"), Err(Error::Reserved));
    assert_eq!(m.text(&mut out), Err(Error::Reserved));
    assert_eq!(
        shortdata::text_encode_iso7("toolong", &mut [0u8; 4]),
        Err(Error::Length)
    );
}

#[test]
fn short_data_message_blocks_match_their_header() {
    // Twenty octets: two blocks hold twenty-two, so two pad octets, counted as four nibbles.
    let text = "abcdefghijklmnopqrst";
    let m = ShortData::with_text(0x10, 0x20, text).unwrap();
    assert_eq!(m.header.appended, 2);
    assert_eq!(m.header.pad_nibbles, 4);
    assert_eq!(m.header.sap, shortdata::SAP_UDT);
    assert_eq!(m.header.format, shortdata::FORMAT_UDT);
    // The header says UDT with the ISO 7-bit format, and its CRC is good.
    let h = m.header.to_bits();
    assert_eq!(h.len(), 96);
    assert_eq!(shortdata::UdtHeader::parse(h.bits()), Ok(m.header));
    // A damaged header is refused.
    let mut bad = h.clone();
    bad.set(70, !bad.get(70));
    assert_eq!(shortdata::UdtHeader::parse(bad.bits()), Err(Error::Crc));
    // A damaged data block fails the message CRC.
    let pdus = m.blocks().unwrap();
    let mut blocks = pdus.clone();
    blocks[1].set(3, !blocks[1].get(3));
    let slices: Vec<Bits> = (0..=m.header.appended as usize)
        .map(|i| blocks[i].bits())
        .collect();
    assert_eq!(ShortData::parse(&slices), Err(Error::Crc));
    let slices: Vec<Bits> = (0..=m.header.appended as usize)
        .map(|i| pdus[i].bits())
        .collect();
    assert_eq!(ShortData::parse(&slices).unwrap().len, 20);
}

#[test]
fn short_data_travels_in_bursts() {
    // A text message through the whole stack: PDUs, BPTC, bursts, an outbound slot, and back.
    let m = ShortData::with_text(0x0000_0042, 0x0000_0007, "Hola desde Ferrite").unwrap();
    assert_eq!(m.len, 18);
    let pdus = m.blocks().unwrap();
    let n = m.header.appended as usize;
    let mut bursts = Vec::new();
    for (i, pdu) in pdus.iter().take(n + 1).enumerate() {
        let dt = if i == 0 {
            DataType::DataHeader
        } else {
            DataType::RateHalfData
        };
        bursts.push(Burst::data_pdu(pdu.raw(), &SlotType::new(2, dt), Kind::BsData).unwrap());
    }
    // Each burst gives its PDU back with the payload intact.
    for (i, b) in bursts.iter().enumerate() {
        let dt = if i == 0 {
            DataType::DataHeader
        } else {
            DataType::RateHalfData
        };
        assert_eq!(b.slot_type().unwrap().0.data_type, dt);
        assert_eq!(b.pdu().unwrap().0, *pdus[i].raw());
    }
    let slot = OutboundSlot::new(Cach::idle(), bursts[0].clone());
    let (back, _) = OutboundSlot::from_bytes(&slot.to_bytes()).unwrap();
    assert_eq!(back.burst.pdu().unwrap().0, *pdus[0].raw());
    // An error in the burst's payload is repaired before the header is read.
    let mut hurt = [0u8; 33];
    bursts[0].bits().copy_to(&mut hurt).unwrap();
    hurt[10] ^= 0x01;
    let hurt = Burst::from_bits(Bits::full(&hurt)).unwrap();
    let (pdu, fixed) = hurt.pdu().unwrap();
    assert!(fixed > 0);
    let mut slices: Vec<Bits> = vec![Bits::full(&pdu)];
    for pdu in pdus.iter().take(n + 1).skip(1) {
        slices.push(pdu.bits());
    }
    assert_eq!(ShortData::parse(&slices).unwrap().len, m.len);
}

#[test]
#[ignore = "TODO(source): the pad nibble rules and the 16-bit Unicode octet order live in TS 102 361-3, which was not readable from here"]
fn short_data_padding_follows_part_3() {
    // Placeholder: the two conventions this crate assumes (whole pad octets counted as two nibbles each, and the
    // UTF-16 format's octet order) have to be checked against TS 102 361-3 before either is trusted off the air.
    panic!("TS 102 361-3 not consulted");
}
