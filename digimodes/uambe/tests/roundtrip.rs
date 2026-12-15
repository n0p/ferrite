mod common;
use common::{encode_all, signal, LOCK};
use uambe::{AmbeEnc, AmbeScratch, SAMPLES_PER_FRAME};
use umbelib::Ambe2450;

/// Encoded DMR AMBE+2 frames must go through udmr's 72->49 FEC and
/// umbelib's AMBE 2450 synthesis (the receive path of the radio) without FEC
/// errors, deterministically and with real audio out.
#[test]
fn roundtrip_through_udmr_and_umbelib() {
    let _guard = LOCK.lock().unwrap();
    for name in ["sine", "noise", "complex"] {
        let pcm = signal(name, 20);
        let mut enc = AmbeEnc::new();
        let mut scratch = AmbeScratch::new();
        let frames = encode_all(&mut enc, &mut scratch, &pcm);
        let mut dec = Ambe2450::new();
        let mut dec2 = Ambe2450::new();
        let mut total_energy: u64 = 0;
        let mut nonzero_frames = 0usize;
        for (i, frame) in frames.iter().enumerate() {
            let (bits, errs) = udmr::ambe::decode_frame(frame);
            assert_eq!(errs, 0, "{name} frame {i}: FEC errors after encoding");
            let mut out = [0i16; SAMPLES_PER_FRAME];
            let mut out2 = [0i16; SAMPLES_PER_FRAME];
            dec.decode(&bits, &mut out);
            dec2.decode(&bits, &mut out2);
            assert_eq!(out, out2, "{name} frame {i}: decoder not deterministic");
            let energy: u64 = out.iter().map(|&s| (s as i64 * s as i64) as u64).sum();
            total_energy += energy;
            if energy > 10_000 {
                nonzero_frames += 1;
            }
        }
        let rms = ((total_energy as f64) / ((frames.len() * SAMPLES_PER_FRAME) as f64)).sqrt();
        eprintln!(
            "{name}: {} frames decoded, RMS {:.0}, {nonzero_frames} non-silent frames",
            frames.len(),
            rms
        );
        assert!(
            nonzero_frames * 2 >= frames.len(),
            "{name}: too few non-silent decoded frames ({nonzero_frames}/{})",
            frames.len()
        );
        assert!(rms > 100.0, "{name}: decoded audio RMS {rms:.1} too low");
    }
}
