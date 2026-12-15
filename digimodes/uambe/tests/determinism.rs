mod common;
use common::{encode_all, signal, LOCK};
use uambe::{AmbeEnc, FRAME_BYTES, SAMPLES_PER_FRAME};

#[test]
fn deterministic_repeat_and_panic_free() {
    let _guard = LOCK.lock().unwrap();
    for name in ["sine", "noise", "silence", "complex"] {
        let pcm = signal(name, 12);
        let mut a = AmbeEnc::new();
        let mut b = AmbeEnc::new();
        let fa = encode_all(&mut a, &pcm);
        let fb = encode_all(&mut b, &pcm);
        assert_eq!(fa, fb, "{name}: two fresh encoders differ");
        assert_eq!(fa.len(), pcm.len());

        // A fresh encoder re-run on the same signal stays identical.
        let mut c = AmbeEnc::new();
        let fc = encode_all(&mut c, &pcm);
        assert_eq!(fa, fc, "{name}: repeat run differs");
        eprintln!("{name}: {} frames, deterministic", fa.len());
    }

    // Extreme samples and a zeroed-but-initialised state must not panic.
    let mut enc = AmbeEnc::zeroed();
    enc.init();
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
        let got = enc.encode(&pcm, &mut out);
        if k == 0 {
            assert!(!got);
        } else {
            assert!(got, "look-ahead should be full after the first call");
        }
    }
}

#[test]
fn state_sizes_agree() {
    assert_eq!(AmbeEnc::c_state_size(), AmbeEnc::STATE_BYTES);
    assert_eq!(core::mem::size_of::<AmbeEnc>(), AmbeEnc::STATE_BYTES);
    const { assert!(AmbeEnc::STATE_BYTES <= 11_176, "must fit the shared voice arena") };
    assert_eq!(core::mem::align_of::<AmbeEnc>(), 8);
}
