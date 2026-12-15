mod common;
use common::{encode_all, signal, unpack_b, RefEnc, LOCK};
use uambe::{AmbeEnc, AmbeScratch, FRAME_BYTES, SAMPLES_PER_FRAME};

fn encode_ref_all(pcm: &[[i16; SAMPLES_PER_FRAME]]) -> Vec<[u8; FRAME_BYTES]> {
    let mut enc = RefEnc::new();
    let mut out = Vec::with_capacity(pcm.len());
    let mut frame = [0u8; FRAME_BYTES];
    for (i, block) in pcm.iter().enumerate() {
        let got = enc.encode(block, &mut frame);
        assert_eq!(got, i > 0, "reference look-ahead timing");
        if got {
            out.push(frame);
        }
    }
    let zeros = [0i16; SAMPLES_PER_FRAME];
    assert!(enc.encode(&zeros, &mut frame));
    out.push(frame);
    assert_eq!(out.len(), pcm.len());
    out
}

fn fields(frame: &[u8; FRAME_BYTES]) -> ([u8; 9], u8) {
    let (bits, errs) = udmr::ambe::decode_frame(frame);
    (unpack_b(&bits), errs)
}

/// Fixed-point encoder vs the untouched double-precision reference oracle on
/// synthetic frames: silence must match bit for bit; voiced/noise frames are
/// compared field by field (`b0..b8`, the repository's c_eval.py criterion).
#[test]
fn matches_double_reference_on_synthetic_frames() {
    let _guard = LOCK.lock().unwrap();
    let specs = [
        ("sine", 12usize, 60.0f64, 0.80f64, 0.90f64),
        ("noise", 12usize, 60.0f64, 0.80f64, 0.90f64),
        ("complex", 12usize, 60.0f64, 0.80f64, 0.90f64),
        ("silence", 6usize, 100.0f64, 1.0f64, 1.0f64),
    ];
    for (name, nframes, min_mean, min_b0, min_b1) in specs {
        let pcm = signal(name, nframes);
        let mut fixed = AmbeEnc::new();
        let mut scratch = AmbeScratch::new();
        let ff = encode_all(&mut fixed, &mut scratch, &pcm);
        let rf = encode_ref_all(&pcm);
        assert_eq!(ff.len(), rf.len(), "{name}: frame count");

        let mut field_hits = [0usize; 9];
        let mut exact = 0usize;
        let mut exact_bytes = 0usize;
        for (i, (a, b)) in ff.iter().zip(rf.iter()).enumerate() {
            if a == b {
                exact_bytes += 1;
            }
            let (fa, ea) = fields(a);
            let (fb, eb) = fields(b);
            assert_eq!(ea, 0, "{name} frame {i}: fixed FEC should have no errors");
            assert_eq!(eb, 0, "{name} frame {i}: reference FEC should have no errors");
            if fa == fb {
                exact += 1;
            }
            for j in 0..9 {
                if fa[j] == fb[j] {
                    field_hits[j] += 1;
                }
            }
            if name == "silence" {
                assert_eq!(a, b, "silence frame {i} must be bit-identical");
                assert_eq!(fa[0], 124, "silence frames use b0 = 124");
            }
        }
        let rates: Vec<f64> = field_hits
            .iter()
            .map(|&h| h as f64 / ff.len() as f64)
            .collect();
        let mean = rates.iter().sum::<f64>() / 9.0;
        eprintln!(
            "{name}: {} frames, exact fields {exact}/{}, exact bytes {exact_bytes}/{}, mean field \
             agreement {:.1}%, per-field {:?}",
            ff.len(),
            ff.len(),
            ff.len(),
            mean * 100.0,
            rates
                .iter()
                .map(|r| (r * 100.0).round() as u32)
                .collect::<Vec<_>>()
        );
        assert!(
            mean * 100.0 >= min_mean,
            "{name}: mean field agreement {:.1}% below {min_mean}%",
            mean * 100.0
        );
        assert!(
            rates[0] * 100.0 >= min_b0,
            "{name}: b0 agreement {:.1}% below {min_b0}%",
            rates[0] * 100.0
        );
        assert!(
            rates[1] * 100.0 >= min_b1,
            "{name}: b1 agreement {:.1}% below {min_b1}%",
            rates[1] * 100.0
        );
    }
}
