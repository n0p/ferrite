use umbelib::{Ambe2450, SAMPLES_PER_FRAME};

#[test]
fn deterministic_repeat_and_panic_free() {
    let mut d1 = Ambe2450::new();
    let mut d2 = Ambe2450::new();
    let mut a = [0i16; SAMPLES_PER_FRAME];
    let mut b = [0i16; SAMPLES_PER_FRAME];
    // Fixed normal voiced-ish frame (b0=40, b1=0) and silence frame.
    let mut frame = [0u8; 49];
    for (j, bit) in frame[..4].iter_mut().enumerate() {
        *bit = (40u8 >> (3 - j)) & 1;
    }
    frame[37] = 1; // b0 = 40
    for f in 0..4 {
        let ambe = if f == 3 {
            let mut s = [0u8; 49];
            s[0] = 1;
            s[1] = 1;
            s[2] = 1;
            s[3] = 1;
            s[37] = 1;
            s[38] = 0;
            s[39] = 0; // b0 = 124 (silence)
            s
        } else {
            frame
        };
        d1.decode(&ambe, &mut a);
        d2.decode(&ambe, &mut b);
        assert_eq!(a, b, "two fresh decoders differ at frame {f}");
    }
    // Two independent fresh decoders stay identical.
    let mut d3 = Ambe2450::new();
    let mut c = [0i16; SAMPLES_PER_FRAME];
    d3.decode(&frame, &mut c);
    let mut d4 = Ambe2450::new();
    let mut e = [0i16; SAMPLES_PER_FRAME];
    d4.decode(&frame, &mut e);
    assert_eq!(c, e);
}
