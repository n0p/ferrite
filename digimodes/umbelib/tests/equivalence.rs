mod common;
use common::{frames, Ref, BITS};
use umbelib::{Ambe2450, SAMPLES_PER_FRAME};

/// One test function per binary so the untouched reference's file-scope PRNG
/// starts at seed 1 and advances in lockstep with the optimised decoder.
#[test]
fn matches_unoptimised_mbelib_uvq3() {
    let mut ours = Ambe2450::new();
    let mut refd = Ref::new();
    let mut a = [0i16; SAMPLES_PER_FRAME];
    let mut b = [0i16; SAMPLES_PER_FRAME];
    let mut worst = 0i32;
    let mut worst_frame = 0usize;
    let mut nonzero_frames = 0usize;
    let mut differing_frames = 0usize;
    for (i, ambe) in frames().iter().enumerate() {
        ours.decode(ambe, &mut a);
        refd.decode(ambe, &mut b, 3);
        assert_eq!(a.len(), b.len());
        if b.iter().any(|&s| s != 0) {
            nonzero_frames += 1;
        }
        let mut fd = 0i32;
        for (&x, &y) in a.iter().zip(b.iter()) {
            let d = (x as i32 - y as i32).abs();
            if d > fd {
                fd = d;
            }
            if d > worst {
                worst = d;
                worst_frame = i;
            }
        }
        if fd != 0 {
            differing_frames += 1;
            if fd > 2 {
                eprintln!("frame {i} (b0/b1 pattern {i}): max diff {fd}");
            }
        }
        // "equivalent up to rounding": the rotor recursion differs from a
        // per-sample libm cosf() only in the last float bits.
        assert!(
            fd <= 8,
            "frame {i}: max sample difference {fd} (ours vs mbelib) exceeds rounding"
        );
    }
    assert!(nonzero_frames >= 20, "test frames produced too much silence");
    eprintln!(
        "uvq=3: {} frames compared, worst |diff| = {worst} at frame {worst_frame}, \
         {differing_frames} frames differ by >0, {nonzero_frames} non-silent",
        frames().len()
    );
}

#[test]
fn state_sizes_agree() {
    assert_eq!(Ambe2450::c_state_size(), Ambe2450::STATE_BYTES);
    assert!(core::mem::size_of::<Ambe2450>() >= Ambe2450::STATE_BYTES);
    const { assert!(Ambe2450::STATE_BYTES >= 3 * 1164) };
    assert_eq!(BITS, umbelib::AMBE_BITS);
}
