mod common;
use common::{encode_all, signal, LOCK};
use uambe::{AmbeEnc, AmbeScratch, FRAME_BYTES, SAMPLES_PER_FRAME};

#[test]
fn deterministic_repeat_and_panic_free() {
    let _guard = LOCK.lock().unwrap();
    for name in ["sine", "noise", "silence", "complex"] {
        let pcm = signal(name, 12);
        let mut a = AmbeEnc::new();
        let mut b = AmbeEnc::new();
        let mut sa = AmbeScratch::new();
        let mut sb = AmbeScratch::new();
        let fa = encode_all(&mut a, &mut sa, &pcm);
        let fb = encode_all(&mut b, &mut sb, &pcm);
        assert_eq!(fa, fb, "{name}: two fresh encoders differ");
        assert_eq!(fa.len(), pcm.len());

        // A fresh encoder re-run with the same (now reused) scratch stays identical.
        let mut c = AmbeEnc::new();
        let fc = encode_all(&mut c, &mut sa, &pcm);
        assert_eq!(fa, fc, "{name}: repeat run with reused scratch differs");
        eprintln!("{name}: {} frames, deterministic", fa.len());
    }

    // Extreme samples and a zeroed-but-initialised state must not panic.
    let mut enc = AmbeEnc::zeroed();
    enc.init();
    let mut scratch = AmbeScratch::zeroed();
    let mut out = [0u8; FRAME_BYTES];
    for k in 0..8 {
        let mut pcm = [0i16; SAMPLES_PER_FRAME];
        for (i, s) in pcm.iter_mut().enumerate() {
            *s = match (k + i) % 4 {
                0 => i16::MAX,
                1 => i16::MIN,
                2 => if (i & 1) == 0 { i16::MAX } else { i16::MIN },
                _ => ((i * 9371 + k * 1237) as i16).wrapping_mul(37),
            };
        }
        let got = enc.encode_with_scratch(&mut scratch, &pcm, &mut out);
        if k == 0 {
            assert!(!got);
        } else {
            assert!(got, "look-ahead should be full after the first call");
        }
    }
}

/// Two encoders with their own scratch are independent: interleaving their frames must give exactly the
/// frames each gives alone.  This is the reentrancy check the old shared C statics could not pass.
#[test]
fn two_encoders_with_own_scratch_are_independent() {
    let _guard = LOCK.lock().unwrap();
    let pa = signal("sine", 12);
    let pb = signal("noise", 12);
    let mut a = AmbeEnc::new();
    let mut b = AmbeEnc::new();
    let mut sa = AmbeScratch::new();
    let mut sb = AmbeScratch::new();
    let want_a = encode_all(&mut a, &mut sa, &pa);
    let want_b = encode_all(&mut b, &mut sb, &pb);

    let mut ai = AmbeEnc::new();
    let mut bi = AmbeEnc::new();
    let mut sai = AmbeScratch::new();
    let mut sbi = AmbeScratch::new();
    let (mut got_a, mut got_b) = (Vec::new(), Vec::new());
    let mut frame = [0u8; FRAME_BYTES];
    for i in 0..=pa.len() {
        let (block_a, block_b) = if i < pa.len() {
            (&pa[i], &pb[i])
        } else {
            (&[0i16; SAMPLES_PER_FRAME], &[0i16; SAMPLES_PER_FRAME])
        };
        if ai.encode_with_scratch(&mut sai, block_a, &mut frame) {
            got_a.push(frame);
        }
        if bi.encode_with_scratch(&mut sbi, block_b, &mut frame) {
            got_b.push(frame);
        }
    }
    assert_eq!(got_a, want_a, "sine encoder interleaved with another");
    assert_eq!(got_b, want_b, "noise encoder interleaved with another");
}

#[test]
fn state_sizes_agree() {
    assert_eq!(AmbeEnc::c_state_size(), AmbeEnc::STATE_BYTES);
    assert_eq!(core::mem::size_of::<AmbeEnc>(), AmbeEnc::STATE_BYTES);
    const { assert!(AmbeEnc::STATE_BYTES <= 11_176, "must fit the shared voice arena") };
    assert_eq!(core::mem::align_of::<AmbeEnc>(), 8);
    assert_eq!(AmbeScratch::c_scratch_size(), AmbeScratch::BYTES);
    assert_eq!(core::mem::size_of::<AmbeScratch>(), AmbeScratch::BYTES);
    assert_eq!(AmbeScratch::BYTES, 10_968);
    assert_eq!(core::mem::align_of::<AmbeScratch>(), 8);
}
