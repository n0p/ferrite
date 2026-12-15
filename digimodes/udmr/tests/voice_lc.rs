//! Voice Link Control and voice superframe round trips.

use udmr::bits::{BitBuf, Bits};
use udmr::cach::{AccessType, Cach, Lcss, TdmaChannel};
use udmr::lc::{
    checksum5, decode_embedded, encode_embedded, LinkControl, VoiceSuperframe, EMBEDDED_FRAGMENTS,
    FRAMES_PER_SUPERFRAME, RS_MASK_TERMINATOR, RS_MASK_VOICE_LC_HEADER,
};
use udmr::rs;
use udmr::slot::DataType;
use udmr::sync::Kind;
use udmr::{Error, OutboundSlot};

fn rng(state: &mut u32) -> u32 {
    *state = state.wrapping_mul(1664525).wrapping_add(1013904223);
    *state
}

#[test]
fn full_lc_header_and_terminator_round_trip() {
    let group = LinkControl::group(0x00AB_CDEF, 0x0012_3456).with_service(0x04);
    assert_eq!(group.info_bytes(), [0x00, 0x00, 0x04, 0xAB, 0xCD, 0xEF, 0x12, 0x34, 0x56]);
    let info = group.info_bytes();
    let parity = rs::encode(&info);

    // Voice LC Header: RS(12,9) parity XOR-ed with 0x96, and back.
    let h = group.header_bytes();
    assert_eq!(&h[..9], &info);
    for i in 0..3 {
        assert_eq!(h[9 + i], parity[i] ^ RS_MASK_VOICE_LC_HEADER);
        assert_eq!(group.code_bytes(RS_MASK_VOICE_LC_HEADER)[9 + i], h[9 + i]);
    }
    assert_eq!(group.header_bits().len(), 96);
    assert_eq!(LinkControl::parse_header(Bits::full(&h)), Ok((group, 0)));

    // One octet error anywhere (information or parity) is repaired by RS(12,9).
    for at in 0..12 {
        let mut hurt = h;
        hurt[at] ^= 0x5A;
        let (got, fixed) = LinkControl::parse_header(Bits::full(&hurt)).expect("one symbol error");
        assert_eq!(got, group, "error at octet {at}");
        assert_eq!(fixed, 1);
    }
    let mut two = h;
    two[1] ^= 0x01;
    two[7] ^= 0x80;
    assert_eq!(LinkControl::parse_header(Bits::full(&two)), Err(Error::Fec));

    // Unit to Unit uses FLCO 0x03 and the same layout.
    let unit = LinkControl::unit(0x0000_0007, 0x123456);
    assert_eq!(unit.info_bytes()[0], 0x03);
    assert!(unit.is_unit());
    assert!(!unit.is_group());
    assert_eq!(LinkControl::parse_header(Bits::full(&unit.header_bytes())), Ok((unit, 0)));

    // Terminator: FLCO 0x30, same addresses and options, RS parity seed 0x99.
    let term = unit.terminator();
    assert!(term.is_terminator());
    assert_eq!(term.info_bytes()[0], 0x30);
    let tb = term.terminator_bytes();
    assert_eq!(&tb[..9], &term.info_bytes());
    let tparity = rs::encode(&term.info_bytes());
    for i in 0..3 {
        assert_eq!(tb[9 + i], tparity[i] ^ RS_MASK_TERMINATOR);
    }
    assert_eq!(LinkControl::parse_terminator(Bits::full(&tb)), Ok((term, 0)));
    // A terminator code word checked as a voice header fails (wrong parity mask).
    assert!(LinkControl::parse_header(Bits::full(&tb)).is_err());
}

#[test]
fn embedded_lc_bptc_round_trip_and_repair() {
    let lc = LinkControl::group(0x0000_000A, 0x0000_0099).with_service(0x40);
    let block = encode_embedded(&lc);
    assert_eq!(block.len(), 128);
    assert_eq!(decode_embedded(block.bits()), Ok((lc, 0)));
    // The checksum is the sum of the nine octets modulo 31.
    let sum: u32 = lc.info_bytes().iter().map(|&b| b as u32).sum();
    assert_eq!(checksum5(&lc.info_bytes()), (sum % 31) as u8);

    // A single bit error in a Hamming row (the first seven rows of each 8-bit column) is repaired; a bit
    // error in the column-parity row is refused.
    let raw = *block.raw();
    for at in 0..128usize {
        let mut hurt = raw;
        hurt[at / 8] ^= 0x80 >> (at % 8);
        let got = decode_embedded(Bits::full(&hurt));
        if at % 8 == 7 {
            assert_eq!(got, Err(Error::Fec), "parity-row bit {at}");
        } else {
            assert_eq!(got, Ok((lc, 1)), "data-row bit {at}");
        }
    }

    // A short or long block is not an embedded LC.
    assert_eq!(decode_embedded(Bits::full(&[0u8; 15])), Err(Error::Length));
    assert_eq!(decode_embedded(Bits::full(&[0u8; 17])), Err(Error::Length));
}

#[test]
fn superframe_carries_18_frames_and_embedded_lc() {
    let mut frames = [[0u8; 9]; FRAMES_PER_SUPERFRAME];
    let mut seed = 0x1357_9BDFu32;
    for frame in frames.iter_mut() {
        for b in frame.iter_mut() {
            *b = rng(&mut seed) as u8;
        }
    }
    let lc = LinkControl::unit(0x00AB_CDEF, 0x0012_3456);
    let sf = VoiceSuperframe::ms(&frames, &lc, 5).expect("a superframe");
    assert_eq!(sf.bursts().len(), 6);
    assert_eq!(sf.bursts[0].sync(0).map(|h| h.kind), Some(Kind::MsVoice));
    let lcss = [Lcss::First, Lcss::Continuation, Lcss::Continuation, Lcss::Last, Lcss::Single];
    for b in 0..6 {
        let mut want = [0u8; 27];
        for i in 0..3 {
            want[i * 9..(i + 1) * 9].copy_from_slice(&frames[b * 3 + i]);
        }
        assert_eq!(*sf.bursts[b].vocoder().raw(), want, "burst {b} vocoder payload");
        if b == 0 {
            assert_eq!(sf.bursts[b].sync(0).map(|h| h.kind), Some(Kind::MsVoice));
        } else {
            let (emb, fixed) = sf.bursts[b].emb().expect("an EMB");
            assert_eq!(fixed, 0);
            assert_eq!(emb.cc, 5);
            assert_eq!(emb.lcss, lcss[b - 1], "burst {b} LCSS");
        }
    }
    // Bursts B..E carry the four 32-bit fragments of one BPTC(128,72) block; F carries zeroes.
    assert!(sf.bursts[5].embedded().get_bits(0, 32) == Some(0));
    let mut block = BitBuf::<16>::new();
    for burst in sf.bursts.iter().take(EMBEDDED_FRAGMENTS + 1).skip(1) {
        assert_eq!(burst.embedded().len(), 32);
        block.push_slice(burst.embedded());
    }
    assert_eq!(block.len(), 128);
    assert_eq!(decode_embedded(block.bits()), Ok((lc, 0)));

    // The same six bursts as outbound slots with a CACH: 288 bits each, CACH first, and the channel survives.
    let cach = Cach {
        access: AccessType::Busy,
        channel: TdmaChannel::Two,
        lcss: Lcss::Single,
        payload: 0x1A5A5,
    };
    let slots = sf.slots(cach);
    for (i, slot) in slots.iter().enumerate() {
        let bytes = slot.to_bytes();
        let (back, fixed) = OutboundSlot::from_bytes(&bytes).expect("an outbound slot");
        assert_eq!(fixed, 0);
        assert_eq!(back.cach, cach);
        assert_eq!(back.burst, sf.bursts[i], "slot {i} burst");
    }

    // BS voice sync form and rejection of a data kind.
    let bs = VoiceSuperframe::outbound(&frames, &lc, 5).expect("a BS superframe");
    assert_eq!(bs.bursts[0].sync(0).map(|h| h.kind), Some(Kind::BsVoice));
    assert_eq!(VoiceSuperframe::new(&frames, &lc, 5, Kind::MsData), Err(Error::Mismatch));
}

#[test]
fn header_and_terminator_data_bursts_round_trip() {
    let lc = LinkControl::group(0x0000_0009, 0x00AA_BBCC);
    let hb = lc.header_burst(4, Kind::MsData).expect("a header burst");
    let (st, fixed) = hb.slot_type().expect("slot type");
    assert_eq!((st.cc, st.data_type, fixed), (4, DataType::VoiceLcHeader, 0));
    let (got, fixed) = LinkControl::from_burst(&hb, DataType::VoiceLcHeader).expect("header LC");
    assert_eq!((got, fixed), (lc, 0));
    assert_eq!(LinkControl::from_burst(&hb, DataType::TerminatorWithLc), Err(Error::Mismatch));

    let term = lc.terminator();
    let tb = term.terminator_burst(12, Kind::BsData).expect("a terminator burst");
    let (st, fixed) = tb.slot_type().expect("slot type");
    assert_eq!((st.cc, st.data_type, fixed), (12, DataType::TerminatorWithLc, 0));
    assert_eq!(LinkControl::from_burst(&tb, DataType::TerminatorWithLc), Ok((term, 0)));
    // One bit flipped in the BPTC-protected PDU is repaired by BPTC(196,96).
    let mut bytes = tb.to_bytes();
    bytes[5] ^= 0x08;
    let hurt = udmr::Burst::from_bits(Bits::full(&bytes)).expect("a burst");
    let (got, fixed) = LinkControl::from_burst(&hurt, DataType::TerminatorWithLc).expect("repaired");
    assert_eq!(got, term);
    assert!(fixed <= 1);
}
