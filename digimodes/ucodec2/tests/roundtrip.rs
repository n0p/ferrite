use ucodec2::{Codec2_3200, SAMPLES_PER_FRAME};

fn energy(pcm: &[i16; SAMPLES_PER_FRAME]) -> f64 {
    pcm.iter().map(|&s| (s as f64) * (s as f64)).sum()
}

fn largest(pcm: &[i16; SAMPLES_PER_FRAME]) -> i32 {
    pcm.iter().map(|&s| (s as i32).abs()).max().unwrap_or(0)
}

fn tone(phase_start: usize) -> [i16; SAMPLES_PER_FRAME] {
    let mut pcm = [0i16; SAMPLES_PER_FRAME];
    for (i, s) in pcm.iter_mut().enumerate() {
        let n = (phase_start + i) as f64;
        *s = (8000.0 * (2.0 * core::f64::consts::PI * 1000.0 * n / 8000.0).sin()) as i16;
    }
    pcm
}

#[test]
fn roundtrip_tone() {
    let mut tx = Codec2_3200::new();
    let mut rx = Codec2_3200::new();
    let mut last_bits = [0u8; 8];
    let mut decoded = [0i16; SAMPLES_PER_FRAME];
    let mut out_energy = 0.0;
    let mut nonzero_frames = 0;
    for f in 0..12 {
        let pcm = tone(f * SAMPLES_PER_FRAME);
        let bits = tx.encode(&pcm);
        last_bits = bits;
        decoded = rx.decode(&bits);
        if f >= 4 {
            out_energy += energy(&decoded);
            if decoded.iter().any(|&s| s != 0) {
                nonzero_frames += 1;
            }
        }
    }
    assert!(
        last_bits.iter().any(|&b| b != 0),
        "encoded bits are all zero"
    );
    assert!(nonzero_frames >= 4, "decoded tone is mostly silent");
    assert!(out_energy > 1e5, "tone energy too low: {out_energy}");
    let rms = (out_energy / (8.0 * 160.0)).sqrt();
    assert!(
        (200.0..12000.0).contains(&rms),
        "tone RMS out of range: {rms}"
    );
    assert!(largest(&decoded) < 32767, "decoded tone saturated");
    // One 20 ms frame is exactly 20 cycles of 1 kHz: the energy should sit at
    // that DFT bin (not just broadband energy).
    let (mut re, mut im) = (0.0f64, 0.0f64);
    for (n, &s) in decoded.iter().enumerate() {
        let ph = 2.0 * core::f64::consts::PI * 20.0 * n as f64 / 160.0;
        re += s as f64 * ph.cos();
        im += s as f64 * ph.sin();
    }
    let tone_power = re * re + im * im;
    let total = energy(&decoded) * 160.0;
    let ratio = tone_power / total;
    assert!(
        ratio > 0.15,
        "1 kHz tone is not the dominant component: {ratio}"
    );
}

#[test]
fn roundtrip_silence() {
    let mut tx = Codec2_3200::new();
    let mut rx = Codec2_3200::new();
    for _ in 0..6 {
        let bits = tx.encode(&[0i16; SAMPLES_PER_FRAME]);
        let pcm = rx.decode(&bits);
        let peak = largest(&pcm);
        assert!(peak < 200, "silence decoded with peak {peak}");
    }
}

#[test]
fn roundtrip_noise() {
    let mut tx = Codec2_3200::new();
    let mut rx = Codec2_3200::new();
    let mut state: u32 = 0x1234_5678;
    let mut out_energy = 0.0;
    for f in 0..10 {
        let mut pcm = [0i16; SAMPLES_PER_FRAME];
        for s in pcm.iter_mut() {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            *s = (state >> 16) as i16;
        }
        let bits = tx.encode(&pcm);
        let decoded = rx.decode(&bits);
        if f >= 3 {
            out_energy += energy(&decoded);
        }
        assert!(largest(&decoded) < 32767);
    }
    let rms = (out_energy / (7.0 * 160.0)).sqrt();
    assert!(rms > 100.0, "noise roundtrip too quiet: {rms}");
    assert!(rms < 12000.0, "noise roundtrip too loud: {rms}");
}
