#![allow(clippy::needless_range_loop)] // bit positions are indexes, not elements
//! The three frame types: what goes into their fields, what comes out of a payload with and without errors, and the
//! parts of a frame that are named rather than spelled (TYPE bits, the LICH counter, the packet EOF bit).

mod common;

use um17::address::{self, ALPHABET};
use um17::packet::{Assembler, Lost, PacketFrame, Splitter};
use um17::stream::{Lich, StreamFrame, CHUNKS};
use um17::{bits, crc, lsf, Lsf, Meta, Soft, Type, PAYLOAD_BITS, PAYLOAD_BYTES};

/// A link set-up frame to work with: a stream of voice to a reflector module, from a plain callsign.
fn lsf() -> Lsf {
    let mut l = Lsf::new();
    l.dst = address::encode("M17-M17 C").unwrap();
    l.src = address::encode("AB1CD").unwrap();
    l.kind = Type::stream(lsf::DATA_TYPE_VOICE, Meta::Text);
    l.kind.can = 3;
    for (i, b) in l.meta.iter_mut().enumerate() {
        *b = i as u8 * 7;
    }
    l
}

#[test]
fn sync_bursts() {
    use um17::sync::{self, Sync};
    // The four words, as the specification's table gives them (M17 spec, Synchronization Burst).
    assert_eq!(Sync::Lsf.word(), 0x55F7);
    assert_eq!(Sync::Bert.word(), 0xDF55);
    assert_eq!(Sync::Stream.word(), 0xFF5D);
    assert_eq!(Sync::Packet.word(), 0x75FF);
    assert_eq!((sync::LSF, sync::BERT, sync::STREAM, sync::PACKET), (0x55F7, 0xDF55, 0xFF5D, 0x75FF));
    for s in [Sync::Lsf, Sync::Bert, Sync::Stream, Sync::Packet] {
        assert_eq!(Sync::of(s.word()), Some(s));
        // The word goes on the air most significant bit first.
        let b = s.to_bytes();
        assert_eq!(u16::from_be_bytes(b), s.word());
        assert_eq!(b[0], (s.word() >> 8) as u8);
    }
    // No two are equal, but they are not far apart: the LSF's and the packet's words differ in two bits, which is
    // why a receiver matches them exactly rather than within a few errors.
    let words = [sync::LSF, sync::BERT, sync::STREAM, sync::PACKET];
    for i in 0..4 {
        for j in i + 1..4 {
            assert!(words[i] != words[j], "{i} and {j}");
            assert!((words[i] ^ words[j]).count_ones() >= 2, "{i} and {j}");
        }
    }
    assert_eq!((sync::LSF ^ sync::PACKET).count_ones(), 2);
    assert_eq!(Sync::of(0), None);
    assert_eq!(Sync::of(0xFFFF), None);
}

#[test]
fn an_inverted_baseband_turns_one_sync_burst_into_another() {
    use um17::sync::{self, Sync};
    // Inverting the baseband turns the first bit of each of the eight symbols round, which is XORing the burst with
    // 0xAAAA (M17 spec Part I §1.6, Tolerances and Polarity) — and that turns the LSF's burst into the stream's and
    // the packet's into the BERT's. This is why the specification says a receiver cannot read the polarity off the
    // burst: both readings are one of the four words.
    assert_eq!(Sync::Lsf.inverted_word(), sync::STREAM);
    assert_eq!(Sync::Stream.inverted_word(), sync::LSF);
    assert_eq!(Sync::Packet.inverted_word(), sync::BERT);
    assert_eq!(Sync::Bert.inverted_word(), sync::PACKET);
    assert_eq!((Sync::Lsf.inverted(), Sync::Stream.inverted()), (Sync::Stream, Sync::Lsf));
    assert_eq!((Sync::Packet.inverted(), Sync::Bert.inverted()), (Sync::Bert, Sync::Packet));
    for s in [Sync::Lsf, Sync::Bert, Sync::Stream, Sync::Packet] {
        assert_eq!(s.inverted_word(), s.word() ^ sync::INVERT);
        assert_eq!(s.inverted().inverted(), s);
        assert_eq!(Sync::of(s.inverted_word()), Some(s.inverted()));
        assert_eq!(Sync::of(s.word()), Some(s));
        // and the burst as bytes is the word, most significant bit first, either way round
        assert_eq!(u16::from_be_bytes(s.inverted().to_bytes()), s.inverted_word());
    }
}

#[test]
fn type_field_bits() {
    // Bit 0 is the mode, 1..2 the data type, 3..4 the encryption type, 5..6 its subtype (the META type), 7..10 the
    // channel access number, 11 the signature flag (M17 spec, LSF TYPE).
    let t = Type { packet_stream: true, data_type: 2, encryption: 1, subtype: 2, can: 9, signed: true };
    let w = t.to_u16();
    assert_eq!(w & 1, 1);
    assert_eq!((w >> 1) & 3, 2);
    assert_eq!((w >> 3) & 3, 1);
    assert_eq!((w >> 5) & 3, 2);
    assert_eq!((w >> 7) & 0xF, 9);
    assert_eq!((w >> 11) & 1, 1);
    assert_eq!((w >> 12) & 0xF, 0, "reserved bits are zero");
    assert_eq!(Type::from_u16(w), t);
    // A packet mode field: the stream bit clear, encryption none, the subtype is the META type.
    let p = Type::packet(Meta::Gnss);
    assert!(!p.is_stream());
    assert_eq!(p.meta(), Meta::Gnss);
    assert_eq!(p.to_u16() & 1, 0);
    assert_eq!((p.to_u16() >> 5) & 3, Meta::Gnss.value() as u16);
    // Every value survives a round trip.
    for w in [0u16, 1, 0x7FF, 0x800, 0x0801, 0x0F5A, 0xFFFF] {
        assert_eq!(Type::from_u16(w).to_u16(), w & 0x0FFF);
    }
    assert_eq!(Type::stream(lsf::DATA_TYPE_VOICE_DATA, Meta::Callsigns).meta(), Meta::Callsigns);
    assert_eq!(Meta::of(3), Meta::Reserved);
}

#[test]
fn lsf_bytes_and_crc() {
    let l = lsf();
    let bytes = l.to_bytes();
    assert_eq!(bytes.len(), lsf::BYTES);
    assert_eq!(bytes.len(), 30);
    // DST and SRC are the first twelve bytes, big endian.
    assert_eq!(&bytes[..6], &l.dst);
    assert_eq!(&bytes[6..12], &l.src);
    // The CRC of the first 28 bytes is the last two, and the whole 30 bytes check to zero.
    assert_eq!(crc::crc(&bytes[..28]), l.crc());
    assert_eq!(u16::from_be_bytes([bytes[28], bytes[29]]), l.crc());
    assert_eq!(crc::update(crc::INIT, &bytes), crc::GOOD);
    assert_eq!(Lsf::from_bytes(&bytes), Some(l));
    // One bit wrong anywhere in the CRC and the frame is refused.
    for i in 28 * 8..30 * 8 {
        let mut b = bytes;
        b[i / 8] ^= 1 << (7 - i % 8);
        assert_eq!(Lsf::from_bytes(&b), None, "bit {i}");
    }
    // A bit wrong in the data is caught by the CRC as well.
    let mut b = bytes;
    b[20] ^= 0x10;
    assert_eq!(Lsf::from_bytes(&b), None);
}

#[test]
fn lsf_round_trips_through_the_air() {
    let l = lsf();
    let mut payload = [0u8; PAYLOAD_BYTES];
    l.encode(&mut payload);
    assert_eq!(Lsf::decode(&common::soft(&payload)), Some(l));
    // One bit wrong: the code corrects it and the CRC confirms.
    let mut rng = common::Rng::new(1);
    for _ in 0..20 {
        let mut hurt = payload;
        rng.flip(&mut hurt, 1);
        assert_eq!(Lsf::decode(&common::soft(&hurt)), Some(l));
    }
    // Many bits wrong: the frame is dropped, never handed over wrong.
    for _ in 0..20 {
        let mut hurt = payload;
        rng.flip(&mut hurt, 40);
        if let Some(got) = Lsf::decode(&common::soft(&hurt)) {
            assert_eq!(got, l);
        }
    }
    // The payload is the coded frame, not the 30 bytes: read as one it does not check.
    let mut plain = [0u8; 30];
    bits::copy(&mut plain, 0, &payload, 0, 240);
    assert_eq!(Lsf::from_bytes(&plain), None);
}

#[test]
fn lsf_fields_are_where_they_say() {
    // A hand-built frame of 30 bytes: 48 bits of DST, 48 of SRC, 16 of TYPE, 112 of META (M17 spec, Link Setup).
    let mut b = [0u8; 30];
    let dst = address::encode("AB1CD").unwrap();
    let src = address::encode("@ALL").unwrap();
    b[..6].copy_from_slice(&dst);
    b[6..12].copy_from_slice(&src);
    b[12] = 0x00;
    b[13] = 0x07; // stream, voice+data, no encryption, META type text
    for i in 0..14 {
        b[14 + i] = ALPHABET[i % 40];
    }
    let c = crc::crc(&b[..28]);
    b[28..].copy_from_slice(&c.to_be_bytes());
    let l = Lsf::from_bytes(&b).expect("checks");
    assert_eq!(l.dst, dst);
    assert_eq!(l.src, src);
    assert!(l.kind.is_stream());
    assert_eq!(l.kind.data_type, lsf::DATA_TYPE_VOICE_DATA);
    assert_eq!(l.kind.meta(), Meta::Text);
    assert_eq!(l.meta[3], ALPHABET[3]);
}

#[test]
fn lich_carries_the_lsf_in_six_chunks() {
    let l = lsf();
    let bytes = l.to_bytes();
    let mut whole = [0u8; 30];
    for count in 0..CHUNKS {
        let lich = Lich::of(&bytes, count).expect("a chunk");
        assert_eq!(lich.count, count);
        // The chunk is bits 40 * count .. 40 * count + 39 of the LSF, most significant first.
        let mut want = [0u8; 5];
        bits::copy(&mut want, 0, &bytes, count as usize * 40, 40);
        assert_eq!(lich.chunk, want);
        // Coded with Golay and read back, it is the same chunk and counter.
        assert_eq!(Lich::decode(&lich.encode()), Some(lich));
        bits::copy(&mut whole, count as usize * 40, &lich.chunk, 0, 40);
    }
    assert_eq!(whole, bytes);
    assert_eq!(Lich::of(&bytes, 6), None);
}

#[test]
fn lich_survives_three_errors_per_codeword() {
    let bytes = lsf().to_bytes();
    let lich = Lich::of(&bytes, 4).unwrap();
    let coded = lich.encode();
    let mut rng = common::Rng::new(8);
    for _ in 0..50 {
        // Three errors in each of the four codewords, spread over the 96 bits.
        let mut hurt = coded;
        for w in 0..4 {
            let mut picked = 0;
            while picked < 3 {
                let at = w * 24 + rng.below(24);
                let b = bits::get(&hurt, at) ^ 1;
                bits::set(&mut hurt, at, b);
                picked += 1;
            }
        }
        assert_eq!(Lich::decode(&hurt), Some(lich));
    }
    // Four errors in one codeword: no codeword, so no LICH.
    let mut hurt = coded;
    for i in 0..4 {
        let b = bits::get(&hurt, i) ^ 1;
        bits::set(&mut hurt, i, b);
    }
    assert_eq!(Lich::decode(&hurt), None);
}

#[test]
fn stream_frame_fields() {
    let mut f = StreamFrame { number: 0x1234, end: false, payload: [0u8; 16] };
    f.payload[0] = 0xAA;
    f.payload[15] = 0x55;
    let b = f.to_bits();
    assert_eq!(b.len(), 18);
    assert_eq!(StreamFrame::from_bits(&b), f);
    // The frame number is sixteen bits; its top bit is the end of stream (M17 spec, Stream Mode).
    assert_eq!(bits::get_u32(&b, 0, 16), 0x1234);
    f.end = true;
    let b = f.to_bits();
    assert_eq!(bits::get_u32(&b, 0, 16), 0x8000 | 0x1234);
    assert_eq!(StreamFrame::from_bits(&b), f);
    assert_eq!(StreamFrame::from_bits(&b).number, 0x1234);
    assert!(StreamFrame::from_bits(&b).end);
}

#[test]
fn stream_frames_round_trip_and_correct() {
    let l = lsf();
    let bytes = l.to_bytes();
    let mut payload = [0u8; PAYLOAD_BYTES];
    let mut rng = common::Rng::new(3);
    for (count, number, end) in [(0u8, 0u16, false), (5, 0x7FFE, false), (2, 0x7FFF, true)] {
        let mut f = StreamFrame { number, end, payload: [0u8; 16] };
        rng.bytes(&mut f.payload);
        let lich = Lich::of(&bytes, count).unwrap();
        f.encode(&lich, &mut payload);
        assert_eq!(StreamFrame::decode(&common::soft(&payload)), Some((f, lich)));
        // One error in the LICH and one in the stream part: both codes cope.
        let mut hurt = payload;
        rng.flip(&mut hurt, 2);
        assert_eq!(StreamFrame::decode(&common::soft(&hurt)), Some((f, lich)));
        // Enough errors to break it: no frame at all (the LICH is the first thing to go).
        let mut hurt = payload;
        rng.flip(&mut hurt, 60);
        assert!(StreamFrame::decode(&common::soft(&hurt)).is_none());
    }
}

#[test]
fn a_late_listener_rebuilds_the_lsf_from_one_superframe() {
    // Six frames carry the whole LSF between them: that is what a superframe is for.
    let l = lsf();
    let bytes = l.to_bytes();
    let mut payload = [0u8; PAYLOAD_BYTES];
    let mut rebuilt = [0u8; 30];
    for count in 0..CHUNKS {
        let f = StreamFrame { number: count as u16, end: false, payload: [0u8; 16] };
        let lich = Lich::of(&bytes, count).unwrap();
        f.encode(&lich, &mut payload);
        let (got, lich) = StreamFrame::decode(&common::soft(&payload)).expect("decodes");
        assert_eq!(got.number, count as u16);
        assert_eq!(lich.count, count);
        bits::copy(&mut rebuilt, count as usize * 40, &lich.chunk, 0, 40);
    }
    assert_eq!(Lsf::from_bytes(&rebuilt), Some(l));
}

#[test]
fn packet_frame_fields() {
    let mut f = PacketFrame { end: false, count: 17, chunk: [0u8; 25] };
    f.chunk[0] = 0x11;
    f.chunk[24] = 0x22;
    let b = f.to_bits();
    assert_eq!(b.len(), 26);
    assert_eq!(PacketFrame::from_bits(&b), f);
    // 200 bits of chunk, then the EOF flag, then five bits of counter (M17 spec, Packet Layout).
    assert_eq!(bits::get_u32(&b, 200, 1), 0);
    assert_eq!(bits::get_u32(&b, 201, 5), 17);
    f.end = true;
    f.count = 25;
    let b = f.to_bits();
    assert_eq!(bits::get_u32(&b, 200, 1), 1);
    assert_eq!(bits::get_u32(&b, 201, 5), 25);
    assert_eq!(PacketFrame::from_bits(&b).count, 25);
    assert!(PacketFrame::from_bits(&b).end);
    // The two bits after the metadata are not sent.
    assert_eq!(bits::get_u32(&b, 206, 2), 0);
}

#[test]
fn packet_frames_round_trip_and_correct() {
    let mut rng = common::Rng::new(4);
    let mut f = PacketFrame { end: true, count: 25, chunk: [0u8; 25] };
    rng.bytes(&mut f.chunk);
    let mut payload = [0u8; PAYLOAD_BYTES];
    f.encode(&mut payload);
    assert_eq!(PacketFrame::decode(&common::soft(&payload)), Some(f));
    let mut hurt = payload;
    rng.flip(&mut hurt, 2);
    assert_eq!(PacketFrame::decode(&common::soft(&hurt)), Some(f));
    // Beyond the code's reach the bits come out wrong; only the packet's CRC can say so (see the assembler tests).
    let mut hurt = payload;
    rng.flip(&mut hurt, 60);
    assert_ne!(PacketFrame::decode(&common::soft(&hurt)), Some(f));
}

#[test]
fn splitting_a_packet() {
    let mut rng = common::Rng::new(5);
    for len in [1usize, 24, 25, 26, 49, 50, 51, 823] {
        let mut data = vec![0u8; len];
        rng.bytes(&mut data);
        let split = Splitter::new(&data).expect("fits");
        assert_eq!(split.frames(), (len + 2).div_ceil(25));
        let frames: Vec<PacketFrame> = split.collect();
        assert_eq!(frames.len(), (len + 2).div_ceil(25));
        // Every frame but the last counts itself; the last carries the number of bytes it holds.
        for (i, f) in frames.iter().enumerate() {
            if i + 1 < frames.len() {
                assert!(!f.end);
                assert_eq!(f.count, (i & 0x1F) as u8);
            } else {
                assert!(f.end);
                let used = (len + 2) - 25 * i;
                assert_eq!(f.count as usize, used);
                // The rest of the chunk is zeros.
                for k in used..25 {
                    assert_eq!(f.chunk[k], 0);
                }
            }
        }
        // The last frame's bytes are the CRC, big endian, and the CRC checks over data and CRC together.
        let mut whole = Vec::new();
        for f in &frames {
            let n = if f.end { f.count as usize } else { 25 };
            whole.extend_from_slice(&f.chunk[..n]);
        }
        assert_eq!(whole.len(), len + 2);
        assert_eq!(&whole[..len], &data[..]);
        assert_eq!(crc::update(crc::INIT, &whole), crc::GOOD);
        // And it goes back together.
        let mut asm = Assembler::new();
        let mut done = None;
        for f in &frames {
            if let Some(r) = asm.push(f) {
                done = Some(r);
            }
        }
        assert_eq!(done, Some(Ok(len)));
        assert_eq!(asm.data(), &data[..]);
    }
    assert!(Splitter::new(&[0u8; 824]).is_none());
    assert!(Splitter::new(&[]).is_none());
}

#[test]
fn a_packet_with_a_missing_frame_is_dropped() {
    // Five frames of 25 bytes each: lose the second and the third says so, its counter jumping from 0 to 2.
    let data = [0x5Au8; 123];
    let frames: Vec<PacketFrame> = Splitter::new(&data).unwrap().collect();
    assert_eq!(frames.len(), 5);
    let mut asm = Assembler::new();
    assert_eq!(asm.push(&frames[0]), None);
    assert_eq!(asm.push(&frames[2]), Some(Err(Lost::Gap)));
    assert!(asm.data().is_empty());
    // A packet of three frames whose middle is lost can only be caught at the end, by the CRC: the last frame
    // counts its own bytes, not its place in the packet.
    let data = [0x5Au8; 60];
    let frames: Vec<PacketFrame> = Splitter::new(&data).unwrap().collect();
    assert_eq!(frames.len(), 3);
    let mut asm = Assembler::new();
    assert_eq!(asm.push(&frames[0]), None);
    assert_eq!(asm.push(&frames[2]), Some(Err(Lost::Crc)));
    assert!(asm.data().is_empty());
}

#[test]
fn two_packets_on_one_assembler() {
    // The next packet starts clean: a receiver does not need to be rebuilt between messages.
    let first = [0x11u8; 30];
    let second = [0x22u8; 40];
    let mut asm = Assembler::new();
    let mut got: Vec<Vec<u8>> = Vec::new();
    for data in [&first[..], &second[..]] {
        for f in Splitter::new(data).unwrap() {
            if let Some(Ok(_)) = asm.push(&f) {
                got.push(asm.data().to_vec());
            }
        }
    }
    assert_eq!(got, vec![first.to_vec(), second.to_vec()]);
    // A frame arriving after a complete packet but with a counter that does not start at zero still begins a new
    // one; its CRC then decides.
    let frames: Vec<PacketFrame> = Splitter::new(&second).unwrap().collect();
    let mut asm = Assembler::new();
    assert_eq!(asm.push(&frames[0]), None);
    assert_eq!(asm.push(&frames[1]), Some(Ok(second.len())));
}

#[test]
fn a_packet_with_a_wrong_bit_is_dropped() {
    let data = [0x5Au8; 40];
    let mut frames: Vec<PacketFrame> = Splitter::new(&data).unwrap().collect();
    frames[0].chunk[3] ^= 1;
    let mut asm = Assembler::new();
    assert_eq!(asm.push(&frames[0]), None);
    assert_eq!(asm.push(&frames[1]), Some(Err(Lost::Crc)));
    // An EOF frame that claims more bytes than a chunk holds is not a frame at all.
    let mut asm = Assembler::new();
    let mut bad = frames[1];
    bad.count = 0;
    assert_eq!(asm.push(&bad), Some(Err(Lost::Crc)));
    // Nor is one that claims 26.
    bad.count = 26;
    assert_eq!(asm.push(&bad), Some(Err(Lost::Crc)));
}

#[test]
fn a_packet_survives_the_air() {
    // A whole message: split, coded into payloads, decoded and put back together.
    let data = [0x42u8; 55];
    let frames: Vec<PacketFrame> = Splitter::new(&data).unwrap().collect();
    let mut asm = Assembler::new();
    let mut done = None;
    for f in &frames {
        let mut payload = [0u8; PAYLOAD_BYTES];
        f.encode(&mut payload);
        let got = PacketFrame::decode(&common::soft(&payload)).expect("decodes");
        assert_eq!(&got, f);
        if let Some(r) = asm.push(&got) {
            done = Some(r);
        }
    }
    assert_eq!(done, Some(Ok(data.len())));
    assert_eq!(asm.data(), &data[..]);
}

#[test]
fn soft_bits_of_a_frame_payload() {
    // The payload API takes soft bits: a certainty decodes, and the polarity is what the demodulator gives.
    let l = lsf();
    let mut payload = [0u8; PAYLOAD_BYTES];
    l.encode(&mut payload);
    let mut soft: [Soft; PAYLOAD_BITS] = common::soft(&payload);
    assert_eq!(Lsf::decode(&soft), Some(l));
    // Inverting every bit is not a frame.
    for s in soft.iter_mut() {
        *s = if *s > 0 { Soft::MIN } else { Soft::MAX };
    }
    assert_eq!(Lsf::decode(&soft), None);
}
