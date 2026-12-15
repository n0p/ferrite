mod common;
use common::{frames, Ref};
use umbelib::{Ambe2450, SAMPLES_PER_FRAME};

/// Separate test binary: the untouched reference's static PRNG seed starts at
/// 1 here too, and both decoders advance it in lockstep with uvq=1.
#[test]
fn matches_unoptimised_mbelib_uvq1() {
    let mut ours = Ambe2450::new();
    let mut refd = Ref::new();
    let mut a = [0i16; SAMPLES_PER_FRAME];
    let mut b = [0i16; SAMPLES_PER_FRAME];
    let mut worst = 0i32;
    let mut nonzero_frames = 0usize;
    for (i, ambe) in frames().iter().enumerate() {
        ours.decode_with_uvquality(ambe, &mut a, 1);
        refd.decode(ambe, &mut b, 1);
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
            }
        }
        assert!(
            fd <= 8,
            "frame {i}: max sample difference {fd} (ours vs mbelib uvq=1) exceeds rounding"
        );
    }
    assert!(nonzero_frames >= 20, "test frames produced too much silence");
    eprintln!(
        "uvq=1: {} frames compared, worst |diff| = {worst}, {nonzero_frames} non-silent",
        frames().len()
    );
}
