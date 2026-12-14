//! Reed-Solomon (12,9) over GF(2^8): the 24-bit checksum of a link control header or terminator.
//!
//! Nine information symbols and three parity symbols, shortened from RS(255,252). The field is GF(2^8) with the
//! primitive polynomial x^8 + x^4 + x^3 + x^2 + 1 (0x11D) and α = 2: the standard's generator polynomial,
//! g(x) = x^3 + 0x0E·x^2 + 0x38·x + 0x40, is exactly (x + α)(x + α²)(x + α³) in that field, which a test here
//! checks — and that is what pins the field polynomial down, since the standard does not print it.
//!
//! One symbol error is corrected: two syndromes give its position (`S2/S1 = α^p`) and the third has to agree, so two
//! errors are always *detected* instead of being miscorrected. There are no tables: multiplication is eight shifts
//! and a reduction, and the logarithm walks the 255-element cycle, which is a handful of microseconds once per link
//! control on the radio and saves the 768 bytes a log/exp table would take in flash.
//!
//! ETSI TS 102 361-1 §B.3.6 (B.6, B.7, table B.18),
//! `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.

use crate::Error;

/// Information symbols in a code word: the nine octets of a full link control.
pub const DATA_SYMBOLS: usize = 9;

/// Parity symbols in a code word: the 24-bit checksum.
pub const PARITY_SYMBOLS: usize = 3;

/// Symbols in a code word: 12 octets, 96 bits.
pub const CODE_SYMBOLS: usize = DATA_SYMBOLS + PARITY_SYMBOLS;

/// The field's primitive polynomial, x^8 + x^4 + x^3 + x^2 + 1, without its top bit.
/// §B.3.6 does not print it; this is the value its generator polynomial requires (test `generator_is_alpha_cubed`).
/// `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.
pub const PRIMITIVE: u16 = 0x11D;

/// The generator polynomial's coefficients, highest power first, its leading 1 omitted: g(x) = x^3 + 0x0E·x^2 +
/// 0x38·x + 0x40.
/// ETSI TS 102 361-1 §B.3.6 (B.7), `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.
pub const GENERATOR: [u8; PARITY_SYMBOLS] = [0x0E, 0x38, 0x40];

/// Multiply in GF(2^8) modulo [`PRIMITIVE`].
pub const fn mul(a: u8, b: u8) -> u8 {
    let mut a = a;
    let mut b = b;
    let mut p = 0u8;
    let mut i = 0;
    while i < 8 {
        if b & 1 != 0 {
            p ^= a;
        }
        let hi = a & 0x80;
        a <<= 1;
        if hi != 0 {
            a ^= (PRIMITIVE & 0xFF) as u8;
        }
        b >>= 1;
        i += 1;
    }
    p
}

/// α raised to `n`, α = 2, reduced modulo the field polynomial.
pub fn alpha(n: usize) -> u8 {
    let mut v = 1u8;
    for _ in 0..n % 255 {
        v = mul(v, 2);
    }
    v
}

/// The power of α that equals a non-zero symbol: its discrete logarithm, found by walking the multiplicative cycle.
pub fn log(x: u8) -> Option<usize> {
    if x == 0 {
        return None;
    }
    let mut v = 1u8;
    for k in 0..255 {
        if v == x {
            return Some(k);
        }
        v = mul(v, 2);
    }
    None
}

/// The inverse of a non-zero symbol, or `None` for zero (`a^255 = 1`, so `a^-1 = a^254`).
pub fn inv(a: u8) -> Option<u8> {
    let mut v = 1u8;
    for _ in 0..254 {
        v = mul(v, a);
    }
    (a != 0).then_some(v)
}

/// The three parity symbols of a nine-symbol message, most significant symbol first: the remainder of
/// m(x)·x^3 divided by g(x).
pub fn encode(data: &[u8; DATA_SYMBOLS]) -> [u8; PARITY_SYMBOLS] {
    let mut rem = [0u8; PARITY_SYMBOLS];
    for &d in data {
        let fb = d ^ rem[0];
        rem[0] = rem[1];
        rem[1] = rem[2];
        rem[2] = 0;
        rem[0] ^= mul(fb, GENERATOR[0]);
        rem[1] ^= mul(fb, GENERATOR[1]);
        rem[2] ^= mul(fb, GENERATOR[2]);
    }
    rem
}

/// Encode into a full code word: the message, then its parity.
pub fn codeword(data: &[u8; DATA_SYMBOLS]) -> [u8; CODE_SYMBOLS] {
    let mut c = [0u8; CODE_SYMBOLS];
    c[..DATA_SYMBOLS].copy_from_slice(data);
    c[DATA_SYMBOLS..].copy_from_slice(&encode(data));
    c
}

/// The three syndromes of a code word — c(α), c(α²) and c(α³) — all zero when it is valid.
pub fn syndromes(code: &[u8; CODE_SYMBOLS]) -> [u8; PARITY_SYMBOLS] {
    let mut s = [0u8; PARITY_SYMBOLS];
    for (j, sj) in s.iter_mut().enumerate() {
        let x = alpha(j + 1);
        let mut acc = 0u8;
        for &c in code.iter() {
            acc = mul(acc, x) ^ c;
        }
        *sj = acc;
    }
    s
}

/// Whether a code word is a valid one.
pub fn check(code: &[u8; CODE_SYMBOLS]) -> bool {
    syndromes(code) == [0; PARITY_SYMBOLS]
}

/// Correct one symbol error in place: `Ok(0)` when none was needed, `Ok(1)` when one was repaired, and
/// `Err(`[`Error::Fec`]`)` when the syndromes fit no single symbol — two or more errors, which this code detects
/// but does not correct.
pub fn decode(code: &mut [u8; CODE_SYMBOLS]) -> Result<u8, Error> {
    let [s1, s2, s3] = syndromes(code);
    if s1 == 0 && s2 == 0 && s3 == 0 {
        return Ok(0);
    }
    // A single error of value e at power p gives S1 = e·X, S2 = e·X², S3 = e·X³ with X = α^p.
    let x = mul(s2, inv(s1).ok_or(Error::Fec)?);
    if mul(s2, x) != s3 {
        return Err(Error::Fec);
    }
    let p = log(x).ok_or(Error::Fec)?;
    if p >= CODE_SYMBOLS {
        return Err(Error::Fec);
    }
    // Symbol i carries x^(11 - i), so p = 11 - i; its error value is S1 / X.
    let i = CODE_SYMBOLS - 1 - p;
    code[i] ^= mul(s1, inv(x).ok_or(Error::Fec)?);
    if check(code) {
        Ok(1)
    } else {
        Err(Error::Fec)
    }
}
