use ucodec2::Codec2_3200;

include!("data/known.rs");

#[test]
fn state_sizes_agree() {
    assert_eq!(Codec2_3200::c_state_size(), Codec2_3200::STATE_BYTES);
    assert!(core::mem::size_of::<Codec2_3200>() >= Codec2_3200::STATE_BYTES);
}

/// The host codec2 1.2.0 reference (third_party sources untouched, no cuts)
/// encoded four 1 kHz tone frames and decoded them with a fresh decoder; our
/// trimmed decoder must produce the same samples.
#[test]
fn known_host_decode_vector_matches() {
    let mut c = Codec2_3200::new();
    for f in 0..4 {
        let pcm = c.decode(&BITS[f]);
        assert_eq!(pcm, PCM[f], "frame {f} differs");
    }
}
