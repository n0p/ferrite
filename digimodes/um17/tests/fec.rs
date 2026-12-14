#![allow(clippy::needless_range_loop)] // bit positions are indexes, not elements
//! The convolutional code, its puncturing schemes and the interleaver: known vectors, a round trip, and what the
//! soft decoder does with noise.

mod common;

use um17::conv::{self, Scheme};
use um17::interleave;
use um17::{bits, sure, Soft, PAYLOAD_BITS, PAYLOAD_BYTES};

/// Coded bits as a string of '0' and '1', for the vectors below.
fn string(buf: &[u8], n: usize) -> String {
    (0..n).map(|i| if bits::get(buf, i) != 0 { '1' } else { '0' }).collect()
}

/// Encode `input` bits and give the coded bits back as text.
fn coded(input: &[u8], n: usize) -> String {
    let mut out = [0u8; 128];
    let len = conv::encode(input, n, &mut out);
    string(&out, len)
}

/// Encode, and decode again with no puncturing in between: the code itself.
fn codec(input: &[u8], n: usize) -> String {
    let mut t2 = [0u8; 64];
    let len = conv::encode(input, n, &mut t2);
    assert!(len <= 512);
    let mut soft = [0; 512];
    for i in 0..len {
        soft[i] = sure(bits::get(&t2, i));
    }
    let mut out = [0u8; 64];
    let got = conv::viterbi(&soft[..len], &mut out).expect("decodes");
    string(&out, got)
}

/// A payload of 368 bits from `n` information bits with one of the schemes that fills a whole payload.
fn frame(scheme: Scheme, info: &[u8], n: usize) -> [u8; PAYLOAD_BYTES] {
    assert!(matches!(scheme, Scheme::P1 | Scheme::P3), "P2 leaves room for the LICH");
    let mut t2 = [0u8; 64];
    assert_eq!(conv::encode(info, n, &mut t2), scheme.coded());
    let mut t3 = [0u8; PAYLOAD_BYTES];
    assert_eq!(conv::puncture(scheme, &t2, scheme.coded(), &mut t3), PAYLOAD_BITS);
    let mut out = [0u8; PAYLOAD_BYTES];
    interleave::interleave(&t3, &mut out);
    out
}

/// The reverse of [`frame`].
fn unframe(scheme: Scheme, soft: &[Soft; PAYLOAD_BITS]) -> [u8; 64] {
    let mut gathered = [0; PAYLOAD_BITS];
    interleave::deinterleave(soft, &mut gathered);
    let mut t2 = [0; 512];
    conv::depuncture(scheme, &gathered, scheme.coded(), &mut t2);
    let mut out = [0u8; 64];
    conv::viterbi(&t2[..scheme.coded()], &mut out).expect("decodes");
    out
}

#[test]
fn encoder_vectors() {
    // One input bit and the four flush bits. G1 = 1 + D^3 + D^4 and G2 = 1 + D + D^2 + D^4, read G1 first: the
    // single one shows up again in G1 three and four steps later, and in G2 one, two and four steps later.
    assert_eq!(coded(&[0x80], 1), "1101011011");
    assert_eq!(coded(&[0b1101_0000], 4), "1110000000101011");
    // All zeros in, all zeros out, and two output bits per input bit plus four flush bits.
    assert_eq!(coded(&[0], 1), "0000000000");
    let mut out = [0u8; 128];
    assert_eq!(conv::encode(&[0; 30], 240, &mut out), 488);
    assert_eq!(conv::encode(&[0; 18], 144, &mut out), 296);
    assert_eq!(conv::encode(&[0; 26], 206, &mut out), 420);
}

#[test]
fn puncturing_patterns() {
    // P1: a leading one and fifteen times 1, 0, 1, 1. P2: eleven of twelve. P3: seven of eight.
    let p1: Vec<bool> = (0..61).map(|j| Scheme::P1.keep(j)).collect();
    assert!(p1[0] && p1[1] && !p1[2] && p1[3] && p1[4] && p1[5] && !p1[6]);
    assert_eq!(p1.iter().filter(|&&k| k).count(), 46);
    let p2: Vec<bool> = (0..12).map(|j| Scheme::P2.keep(j)).collect();
    assert_eq!(p2, [true, true, true, true, true, true, true, true, true, true, true, false]);
    let p3: Vec<bool> = (0..8).map(|j| Scheme::P3.keep(j)).collect();
    assert_eq!(p3, [true, true, true, true, true, true, true, false]);
    // How many survive each scheme, of how many (M17 spec, Code Puncturing).
    for (scheme, coded, kept) in [(Scheme::P1, 488, 368), (Scheme::P2, 296, 272), (Scheme::P3, 420, 368)] {
        assert_eq!(scheme.coded(), coded);
        assert_eq!((0..coded).filter(|&j| scheme.keep(j)).count(), kept);
    }
}

#[test]
fn puncturing_keeps_what_it_says() {
    let mut rng = common::Rng::new(11);
    let mut t2 = [0u8; 64];
    rng.bytes(&mut t2);
    for scheme in [Scheme::P1, Scheme::P2, Scheme::P3] {
        let n = scheme.coded();
        let mut t3 = [0u8; PAYLOAD_BYTES];
        let kept = conv::puncture(scheme, &t2, n, &mut t3);
        // The kept bits come out in order, and nothing else does.
        let want: Vec<u8> = (0..n).filter(|&j| scheme.keep(j)).map(|j| bits::get(&t2, j)).collect();
        assert_eq!(kept, want.len());
        for (i, &b) in want.iter().enumerate() {
            assert_eq!(bits::get(&t3, i), b);
        }
        // And the erasures go back in the right places.
        let mut back = [0; 512];
        let used = conv::depuncture(scheme, &common::soft(&t3), n, &mut back);
        assert_eq!(used, kept);
        for j in 0..n {
            if scheme.keep(j) {
                assert_eq!(um17::hard(back[j]), bits::get(&t2, j), "bit {j}");
            } else {
                assert_eq!(back[j], 0, "bit {j} is an erasure");
            }
        }
    }
}

#[test]
fn interleaver_permutes() {
    // The first rows of the specification's table, and some from further down (M17 spec, Interleaving).
    assert_eq!(interleave::index(0), 0);
    assert_eq!(interleave::index(1), 137);
    assert_eq!(interleave::index(2), 90);
    assert_eq!(interleave::index(3), 227);
    assert_eq!(interleave::index(4), 180);
    assert_eq!(interleave::index(5), 317);
    assert_eq!(interleave::index(23), 23);
    assert_eq!(interleave::index(45), 277);
    assert_eq!(interleave::index(231), 183);
    assert_eq!(interleave::index(323), 275);
    assert_eq!(interleave::index(366), 278);
    // It is a permutation: every position is used once.
    let mut seen = [false; PAYLOAD_BITS];
    for x in 0..PAYLOAD_BITS {
        let y = interleave::index(x);
        assert!(!seen[y], "position {y} twice");
        seen[y] = true;
    }
    // Scatter and gather are inverses.
    let mut rng = common::Rng::new(99);
    let mut a = [0u8; PAYLOAD_BYTES];
    rng.bytes(&mut a);
    let mut b = [0u8; PAYLOAD_BYTES];
    interleave::interleave(&a, &mut b);
    let mut soft = [0; PAYLOAD_BITS];
    interleave::deinterleave(&common::soft(&b), &mut soft);
    assert_eq!(common::hard(&soft), a);
    // A single bit moves where the polynomial says.
    let mut one = [0u8; PAYLOAD_BYTES];
    bits::set(&mut one, 7, 1);
    let mut out = [0u8; PAYLOAD_BYTES];
    interleave::interleave(&one, &mut out);
    let at: Vec<usize> = (0..PAYLOAD_BITS).filter(|&i| bits::get(&out, i) != 0).collect();
    assert_eq!(at, [interleave::index(7)]);
}

#[test]
fn every_block_length_round_trips() {
    // Short blocks flush the encoder at every length, which is where an off-by-one in the tail would show.
    let mut rng = common::Rng::new(5);
    for n in 1usize..=64 {
        for _ in 0..4 {
            let mut input = [0u8; 128];
            for b in input.iter_mut().take(n.div_ceil(8)) {
                *b = rng.byte();
            }
            let want: String = (0..n).map(|i| if bits::get(&input, i) != 0 { '1' } else { '0' }).collect();
            assert_eq!(codec(&input, n), want, "{n} bits");
        }
    }
}

#[test]
fn long_blocks_round_trip() {
    let mut rng = common::Rng::new(6);
    for n in [206, 240] {
        for _ in 0..20 {
            let mut info = [0u8; 32];
            rng.bytes(&mut info);
            let want: String = (0..n).map(|i| if bits::get(&info, i) != 0 { '1' } else { '0' }).collect();
            assert_eq!(codec(&info, n), want);
        }
    }
}

#[test]
fn noiseless_frames_round_trip() {
    let mut rng = common::Rng::new(2);
    for (scheme, n) in [(Scheme::P1, 240), (Scheme::P3, 206)] {
        for _ in 0..20 {
            let mut info = [0u8; 32];
            rng.bytes(&mut info);
            let payload = frame(scheme, &info, n);
            let out = unframe(scheme, &common::soft(&payload));
            let want: String = (0..n).map(|i| if bits::get(&info, i) != 0 { '1' } else { '0' }).collect();
            assert_eq!(string(&out, n), want, "{scheme:?}");
        }
    }
    // P2's 272 bits, without the LICH that shares the payload with them.
    let mut t2 = [0u8; 37];
    let mut info = [0u8; 18];
    rng.bytes(&mut info);
    assert_eq!(conv::encode(&info, 144, &mut t2), 296);
    let mut t3 = [0u8; 34];
    assert_eq!(conv::puncture(Scheme::P2, &t2, 296, &mut t3), 272);
    let mut t3_soft = [0 as Soft; 272];
    for i in 0..272 {
        t3_soft[i] = sure(bits::get(&t3, i));
    }
    let mut t2b = [0; 296];
    conv::depuncture(Scheme::P2, &t3_soft, 296, &mut t2b);
    let mut out = [0u8; 18];
    assert_eq!(conv::viterbi(&t2b, &mut out), Some(144));
    assert_eq!(string(&out, 144), string(&info, 144));
}

#[test]
fn a_soft_erasure_carries_no_information() {
    // Every other coded bit erased: half the code is gone, and the rest still says what the frame was.
    let input = [0b1011_0010, 0b0100_1101, 0, 0];
    let n = 17;
    let mut t2 = [0u8; 64];
    let len = conv::encode(&input, n, &mut t2);
    let mut soft = [0; 128];
    for i in 0..len {
        soft[i] = if i % 2 == 0 { 0 } else { sure(bits::get(&t2, i)) };
    }
    let mut out = [0u8; 64];
    assert_eq!(conv::viterbi(&soft[..len], &mut out), Some(n));
    assert_eq!(string(&out, n), string(&input, n));
}

#[test]
fn noise_is_survived_up_to_a_point() {
    // What the code takes: single errors always (the punctured LSF code has minimum distance four), and more where
    // the code is stronger. The numbers are asserted so a change in puncturing or interleaving shows up.
    let limits: [(Scheme, usize, usize); 2] = [(Scheme::P1, 240, 1), (Scheme::P3, 206, 2)];
    for (scheme, n, errors) in limits {
        let mut rng = common::Rng::new(0xABCD);
        for _ in 0..100 {
            let mut info = [0u8; 32];
            for b in info.iter_mut().take(n.div_ceil(8)) {
                *b = rng.byte();
            }
            let mut payload = frame(scheme, &info, n);
            rng.flip(&mut payload, errors);
            let out = unframe(scheme, &common::soft(&payload));
            let want: String = (0..n).map(|i| if bits::get(&info, i) != 0 { '1' } else { '0' }).collect();
            assert_eq!(string(&out, n), want, "{scheme:?} with {errors} bit errors");
        }
    }
}

#[test]
fn a_few_errors_are_usually_survived() {
    // Two errors can sit exactly between two codewords of the LSF's code (minimum distance four), so a receiver
    // must expect some frames to need their CRC. Four scattered errors still get through most of the time.
    let mut rng = common::Rng::new(0xABCD);
    let mut good = 0;
    let trials = 100;
    for _ in 0..trials {
        let mut info = [0u8; 32];
        rng.bytes(&mut info);
        let mut payload = frame(Scheme::P1, &info, 240);
        rng.flip(&mut payload, 4);
        let out = unframe(Scheme::P1, &common::soft(&payload));
        let want: String = (0..240).map(|i| if bits::get(&info, i) != 0 { '1' } else { '0' }).collect();
        if string(&out, 240) == want {
            good += 1;
        }
    }
    assert!(good >= 90, "{good} of {trials} with four bit errors");
}

#[test]
fn heavy_noise_is_not_decoded() {
    // Far beyond what the code can correct: most frames come out wrong, and a frame's own CRC is what rejects them
    // (the LSF test checks that). The decoder itself never refuses: it always walks back a path.
    let mut rng = common::Rng::new(0x11);
    let mut exact = 0;
    for _ in 0..100 {
        let mut info = [0u8; 32];
        rng.bytes(&mut info);
        let mut payload = frame(Scheme::P1, &info, 240);
        rng.flip(&mut payload, 40);
        let out = unframe(Scheme::P1, &common::soft(&payload));
        let want: String = (0..240).map(|i| if bits::get(&info, i) != 0 { '1' } else { '0' }).collect();
        if string(&out, 240) == want {
            exact += 1;
        }
    }
    assert!(exact <= 5, "{exact} of 100 came through 40 bit errors");
}

#[test]
fn soft_magnitudes_do_not_change_the_answer() {
    // The sign of a soft bit is the decision and the magnitude is only its confidence: halving every magnitude
    // decodes the same frame.
    let mut rng = common::Rng::new(0x77);
    let mut info = [0u8; 32];
    rng.bytes(&mut info);
    let payload = frame(Scheme::P3, &info, 206);
    let mut weak: [Soft; PAYLOAD_BITS] = common::soft(&payload);
    for s in weak.iter_mut() {
        *s /= 2;
    }
    let a = unframe(Scheme::P3, &common::soft(&payload));
    let b = unframe(Scheme::P3, &weak);
    assert_eq!(a, b);
    assert_eq!(sure(1), Soft::MAX);
    assert_eq!(sure(0), Soft::MIN);
}
