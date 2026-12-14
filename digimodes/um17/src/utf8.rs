//! UTF-8 validation without `core::str::from_utf8`: the firmware keeps that function in the slow flash
//! (`firmware/memory.x`), and the 4FSK decoders and the transmitter check text from interrupt context. The byte
//! patterns below are those of RFC 3629: no overlong forms, no surrogates, nothing above U+10FFFF.

/// `bytes` as text when they are well-formed UTF-8, else `None`.
pub fn decode(bytes: &[u8]) -> Option<&str> {
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b < 0x80 {
            i += 1;
            continue;
        }
        let (n, lo, hi) = match b {
            0xC2..=0xDF => (2, 0x80, 0xBF),
            0xE0 => (3, 0xA0, 0xBF),
            0xE1..=0xEC => (3, 0x80, 0xBF),
            0xED => (3, 0x80, 0x9F),
            0xEE..=0xEF => (3, 0x80, 0xBF),
            0xF0 => (4, 0x90, 0xBF),
            0xF1..=0xF3 => (4, 0x80, 0xBF),
            0xF4 => (4, 0x80, 0x8F),
            _ => return None,
        };
        let second = *bytes.get(i + 1)?;
        if second < lo || second > hi {
            return None;
        }
        let mut k = 2;
        while k < n {
            let c = *bytes.get(i + k)?;
            if c & 0xC0 != 0x80 {
                return None;
            }
            k += 1;
        }
        i += n;
    }
    // SAFETY: the byte patterns checked above are exactly those of well-formed UTF-8 (RFC 3629).
    Some(unsafe { core::str::from_utf8_unchecked(bytes) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_and_invalid_sequences() {
        assert_eq!(decode(b"AB\xc3\xa9\xe2\x82\xac\xf0\x9f\x98\x80"), Some("ABé€😀"));
        assert_eq!(decode(b""), Some(""));
        for bad in [
            &b"\x80"[..],
            &b"\xC0\x80"[..],
            &b"\xC1\xBF"[..],
            &b"\xC3\x28"[..],
            &b"\xE0\x80\x80"[..],
            &b"\xED\xA0\x80"[..],
            &b"\xF0\x80\x80\x80"[..],
            &b"\xF4\x90\x80\x80"[..],
            &b"\xF5\x80\x80\x80"[..],
        ] {
            assert_eq!(decode(bad), None, "{bad:02x?}");
        }
        // A sequence cut short is refused too.
        assert_eq!(decode(&[0xC3]), None);
        assert_eq!(decode(&[0xE2, 0x82]), None);
    }
}
