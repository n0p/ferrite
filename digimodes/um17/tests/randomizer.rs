//! The randomizer: the specification's sequence, the round trip, what it does to a run of equal bits, and where it
//! sits in a frame (after the interleaver, so the payload a modem sends is the randomized one).

mod common;

use um17::{bits, conv, interleave, randomizer, Lsf, Meta, StreamFrame, Type, PAYLOAD_BITS, PAYLOAD_BYTES};

/// The longest run of equal bits in `payload`.
fn longest_run(payload: &[u8; PAYLOAD_BYTES]) -> usize {
    let (mut best, mut run) = (1, 1);
    for i in 1..PAYLOAD_BITS {
        run = if bits::get(payload, i) == bits::get(payload, i - 1) { run + 1 } else { 1 };
        best = best.max(run);
    }
    best
}

/// Ones, and changes of bit, in a payload.
fn ones_and_transitions(payload: &[u8; PAYLOAD_BYTES]) -> (usize, usize) {
    let ones = (0..PAYLOAD_BITS).filter(|&i| bits::get(payload, i) != 0).count();
    let changes = (1..PAYLOAD_BITS).filter(|&i| bits::get(payload, i) != bits::get(payload, i - 1)).count();
    (ones, changes)
}

#[test]
fn the_sequence_is_the_specifications() {
    // 46 bytes, 368 bits: exactly one frame's payload, which is why it starts again at every frame
    // (M17 spec Part I §1.4.4 Randomizer, Appendix B "Randomizer Sequence").
    assert_eq!((randomizer::BYTES, randomizer::BITS), (46, 368));
    assert_eq!(randomizer::BITS, PAYLOAD_BITS);
    // Sequence 0 is 0xD6 and sequence 45 0xC3, as the table gives them.
    assert_eq!((randomizer::SEQUENCE[0], randomizer::SEQUENCE[45]), (0xD6, 0xC3));
    // A zero payload comes out as the sequence itself, and its first eight bits are 0xD6's, most significant first:
    // the first payload bit is XORed with bit 7 of sequence byte 0 (§1.4.4).
    let mut zeros = [0u8; PAYLOAD_BYTES];
    randomizer::randomize(&mut zeros);
    assert_eq!(zeros, randomizer::SEQUENCE);
    let first: [u8; 8] = core::array::from_fn(|i| bits::get(&zeros, i));
    assert_eq!(first, [1, 1, 0, 1, 0, 1, 1, 0]);
    // The sequence is not a constant and has no long run of its own: it is there to break runs, and a sequence with
    // 368 equal bits in it would not.
    assert!(longest_run(&zeros) < 16, "the sequence's longest run: {}", longest_run(&zeros));
}

#[test]
fn randomize_and_derandomize_are_each_other() {
    let mut rng = common::Rng::new(0x0BAD_F00D);
    let mut payload = [0u8; PAYLOAD_BYTES];
    rng.bytes(&mut payload);
    let original = payload;
    randomizer::randomize(&mut payload);
    assert_ne!(payload, original, "a payload of noise is not left alone");
    randomizer::derandomize(&mut payload);
    assert_eq!(payload, original);
    // The stateful form: any length, and it wraps at 368 so a second pass undoes the first.
    for n in [1usize, 7, 8, 100, 367, 368] {
        let mut a = original;
        randomizer::Randomizer::new().apply(&mut a, n);
        assert_ne!(a, original, "{n} bits randomized");
        randomizer::Randomizer::new().apply(&mut a, n);
        assert_eq!(a, original, "{n} bits, twice");
    }
    // Bit by bit: the state says which sequence bit is next, and it starts at the first.
    let mut r = randomizer::Randomizer::new();
    assert_eq!(r.at(), 0);
    for i in 0..PAYLOAD_BITS {
        assert_eq!(r.bit(0), bits::get(&randomizer::SEQUENCE, i));
    }
    assert_eq!(r.at(), 0, "the sequence wrapped");
}

#[test]
fn a_run_of_equal_bits_is_broken() {
    // 368 equal bits would be 184 symbols of one level on the air: nothing for a receiver's timing loop to lock on,
    // and all of the payload's energy at one frequency. Randomized, a run of zeros is the sequence itself, and a run
    // of ones is its complement: both are close to balanced and change often, and neither has a run worth the name.
    let mut zeros = [0u8; PAYLOAD_BYTES];
    randomizer::randomize(&mut zeros);
    let (ones, changes) = ones_and_transitions(&zeros);
    std::println!("zeros: {ones} ones, {changes} changes, longest run {}", longest_run(&zeros));
    assert_eq!((ones, changes, longest_run(&zeros)), (176, 190, 9));
    assert!(longest_run(&zeros) <= 10, "longest run {}", longest_run(&zeros));
    // A run of ones (the sequence complemented, which is what randomizing 368 ones gives) is the same shape.
    let mut all = [0xFFu8; PAYLOAD_BYTES];
    randomizer::randomize(&mut all);
    let (all_ones, all_changes) = ones_and_transitions(&all);
    assert_eq!((all_ones, all_changes, longest_run(&all)), (368 - ones, changes, longest_run(&zeros)));
}

#[test]
fn the_frames_are_randomized_after_interleaving() {
    // An LSF's payload is the interleaved bits XORed with the sequence, and nothing else: undoing the randomizer
    // gives the chain's output back bit for bit (M17 spec Part I §2.7, the LSF's Type 4 bits randomized in the
    // physical layer).
    let mut lsf = Lsf::new();
    lsf.dst = um17::address::encode("M17-M17 C").unwrap();
    lsf.src = um17::address::encode("AB1CD").unwrap();
    lsf.kind = Type::stream(um17::lsf::DATA_TYPE_VOICE, Meta::Text);
    for (i, b) in lsf.meta.iter_mut().enumerate() {
        *b = i as u8 * 5;
    }
    let mut payload = [0u8; PAYLOAD_BYTES];
    lsf.encode(&mut payload);
    let mut plain = [0u8; PAYLOAD_BYTES];
    {
        let bytes = lsf.to_bytes();
        let mut coded = [0u8; conv::Scheme::P1.coded().div_ceil(8)];
        conv::encode(&bytes, um17::lsf::BITS, &mut coded);
        let mut punctured = [0u8; PAYLOAD_BYTES];
        conv::puncture(conv::Scheme::P1, &coded, conv::Scheme::P1.coded(), &mut punctured);
        interleave::interleave(&punctured, &mut plain);
    }
    let mut undone = payload;
    randomizer::derandomize(&mut undone);
    assert_eq!(undone, plain);
    // The payload does not decode as the interleaved bits: a receiver that forgot the randomizer sees a frame whose
    // CRC fails, never a frame with wrong contents (the LSF's check is what makes the two polarities and the two
    // orders safe to get wrong).
    assert!(Lsf::decode(&common::soft(&plain)).is_none());
    assert_eq!(Lsf::decode(&common::soft(&payload)), Some(lsf));
    // A stream frame's payload is randomized too, LICH and all (§2.8.1).
    let frame = StreamFrame { number: 3, end: false, payload: [0xA5; 16] };
    let lich = um17::stream::Lich::of(&lsf.to_bytes(), 2).unwrap();
    frame.encode(&lich, &mut payload);
    let mut plain = [0u8; PAYLOAD_BYTES];
    {
        let bits18 = frame.to_bits();
        let mut coded = [0u8; conv::Scheme::P2.coded() / 8 + 1];
        conv::encode(&bits18, um17::stream::BITS, &mut coded);
        let mut punctured = [0u8; PAYLOAD_BYTES];
        conv::puncture(conv::Scheme::P2, &coded, conv::Scheme::P2.coded(), &mut punctured);
        let mut combined = [0u8; PAYLOAD_BYTES];
        bits::copy(&mut combined, 0, &lich.encode(), 0, um17::stream::LICH_CODED_BYTES * 8);
        bits::copy(&mut combined, um17::stream::LICH_CODED_BYTES * 8, &punctured, 0, PAYLOAD_BITS - um17::stream::LICH_CODED_BYTES * 8);
        interleave::interleave(&combined, &mut plain);
    }
    let mut undone = payload;
    randomizer::derandomize(&mut undone);
    assert_eq!(undone, plain);
    assert!(StreamFrame::decode(&common::soft(&plain)).is_none(), "the LICH's Golay refuses the Type 4 bits");
}

#[test]
fn soft_bits_are_derandomized_without_losing_confidence() {
    let mut rng = common::Rng::new(0xFEED_FACE);
    let mut payload = [0u8; PAYLOAD_BYTES];
    rng.bytes(&mut payload);
    // Soft bits at two confidences, a third of them halved: the sign is what the randomizer turns, never the
    // magnitude (the one exception is the most negative soft bit, checked below).
    let mut soft: [um17::Soft; PAYLOAD_BITS] = core::array::from_fn(|i| {
        let bit = bits::get(&payload, i) != 0;
        let confidence = if i % 3 == 0 { 40 } else { 90 };
        if bit {
            confidence
        } else {
            -confidence
        }
    });
    let confidence: [u8; PAYLOAD_BITS] = core::array::from_fn(|i| soft[i].unsigned_abs());
    randomizer::derandomize_soft(&mut soft);
    let after: [u8; PAYLOAD_BITS] = core::array::from_fn(|i| soft[i].unsigned_abs());
    assert_eq!(confidence, after);
    // And its signs are the bit-wise derandomizer's, bit for bit.
    let mut want = payload;
    randomizer::derandomize(&mut want);
    for (i, s) in soft.iter().enumerate() {
        assert_eq!(um17::hard(*s), bits::get(&want, i), "bit {i}");
    }
    // Twice undoes it, over a payload that is all erasures but one: a zero stays a zero.
    let mut erased = [0; PAYLOAD_BITS];
    erased[100] = um17::Soft::MIN;
    randomizer::derandomize_soft(&mut erased);
    assert_eq!(erased.iter().filter(|s| **s == 0).count(), PAYLOAD_BITS - 1);
    assert_eq!(erased[100], um17::Soft::MAX, "a saturated soft bit turns round without overflowing");
    randomizer::derandomize_soft(&mut erased);
    assert_eq!(erased[100], -um17::Soft::MAX, "and back, one step short of the full-confidence zero");
}
