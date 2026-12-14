#![allow(clippy::needless_range_loop)] // bit positions are indexes, not elements
//! Callsigns: the vectors the M17 specification works out, the padding rules, the parts of the address space that
//! are not text, and a round trip across the alphabet.

mod common;

use um17::address::{self, Bad, Kind};

fn value(text: &str) -> u64 {
    address::value(&address::encode(text).expect("encodable"))
}

fn text(addr: &address::Address) -> String {
    address::decode(addr).expect("decodable").as_str().to_string()
}

#[test]
fn spec_vectors() {
    // M17 spec, Callsign Encoding: characters are worth 1 (A) to 39 (.), and the text is read last character
    // first, so AB1CD is 0x9FDD51 (10476881).
    assert_eq!(value("AB1CD"), 0x9F_DD51);
    assert_eq!(address::encode("AB1CD").unwrap(), [0, 0, 0, 0x9F, 0xDD, 0x51]);
    // The ends of the standard range: the first address, and the last one.
    assert_eq!(address::encode("A").unwrap(), [0, 0, 0, 0, 0, 1]);
    assert_eq!(value("........."), 0xEE6B_27FF_FFFF);
    // The named addresses (M17 spec, Encoded Addresses).
    assert_eq!(address::encode("@ALL").unwrap(), address::BROADCAST);
    assert_eq!(address::encode("@all").unwrap(), address::BROADCAST);
    assert_eq!(value("#A"), 0xEE6B_2800_0001);
    assert_eq!(value("#........"), 0xF461_08FF_FFFF);
}

#[test]
fn alphabet_values() {
    // ' ' and A..Z and 0..9 and -/.: 0 to 39 in that order (M17 spec, The M17 alphabet).
    assert_eq!(value("Z"), 26);
    assert_eq!(value("0"), 27);
    assert_eq!(value("9"), 36);
    assert_eq!(value("-"), 37);
    assert_eq!(value("/"), 38);
    assert_eq!(value("."), 39);
    // Two characters: the first of the text is the least significant digit.
    assert_eq!(value("AA"), 1 + 40);
    assert_eq!(value("BA"), 2 + 40);
    assert_eq!(value("AB"), 1 + 2 * 40);
}

#[test]
fn the_alphabet_and_the_encoder_agree() {
    // The table the decoder draws characters from and the values the encoder gives them are the same table.
    for (i, &c) in address::ALPHABET.iter().enumerate() {
        let s = String::from_utf8(vec![c]).unwrap();
        if i == 0 {
            // A space alone is the reserved address zero.
            assert_eq!(address::encode(&s), Err(Bad::Empty));
        } else {
            assert_eq!(value(&s), i as u64, "{c:?}");
        }
    }
}

#[test]
fn trailing_spaces_add_nothing() {
    assert_eq!(address::encode("ABC").unwrap(), address::encode("ABC ").unwrap());
    assert_eq!(address::encode("ABC").unwrap(), address::encode("ABC      ").unwrap());
    assert_eq!(text(&address::encode("ABC").unwrap()), "ABC");
    // Spaces inside are digits like any other, and the decoder keeps them.
    assert_eq!(text(&address::encode("M17-M17 C").unwrap()), "M17-M17 C");
    assert_eq!(text(&address::encode("AB C").unwrap()), "AB C");
}

#[test]
fn lowercase_is_uppercase() {
    assert_eq!(address::encode("ab1cd").unwrap(), address::encode("AB1CD").unwrap());
    assert_eq!(address::encode("#aBc").unwrap(), address::encode("#ABC").unwrap());
    assert_eq!(address::encode("@All").unwrap(), address::BROADCAST);
}

#[test]
fn rejects_what_it_cannot_encode() {
    assert_eq!(address::encode(""), Err(Bad::Empty));
    assert_eq!(address::encode("   "), Err(Bad::Empty));
    assert_eq!(address::encode("#"), Err(Bad::Empty));
    assert_eq!(address::encode("#   "), Err(Bad::Empty));
    // Nine characters is the most; a hash address keeps one place for its '#'.
    assert!(address::encode("ABCDEFGHI").is_ok());
    assert_eq!(address::encode("ABCDEFGHIJ"), Err(Bad::Long));
    assert!(address::encode("#ABCDEFGH").is_ok());
    assert_eq!(address::encode("#ABCDEFGHI"), Err(Bad::Long));
    assert_eq!(address::encode("A!"), Err(Bad::Char));
    assert_eq!(address::encode("@"), Err(Bad::Char));
    assert_eq!(address::encode("A#"), Err(Bad::Char));
    assert_eq!(address::encode("A_B"), Err(Bad::Char));
    assert_eq!(address::encode("Ñ"), Err(Bad::Char));
}

#[test]
fn kinds() {
    let k = |text: &str| address::kind(&address::encode(text).unwrap());
    assert_eq!(k("AB1CD"), Kind::Standard);
    assert_eq!(k("@ALL"), Kind::Broadcast);
    assert_eq!(k("#A"), Kind::Hash);
    // The reserved values, and the space applications get (M17 spec, Encoded Addresses).
    assert_eq!(address::kind(&[0; 6]), Kind::Reserved);
    assert_eq!(address::kind(&address::from_value(0xEE6B_2800_0000)), Kind::Reserved);
    assert_eq!(address::kind(&address::from_value(0xF461_0900_0000)), Kind::Extended);
    assert_eq!(address::kind(&address::from_value(0xFFFF_FFFF_FFFE)), Kind::Extended);
    assert_eq!(address::kind(&address::from_value(0xFFFF_FFFF_FFFF)), Kind::Broadcast);
    // Neither reserved nor application-extended addresses have text here.
    assert!(address::decode(&[0; 6]).is_none());
    assert!(address::decode(&address::from_value(0xEE6B_2800_0000)).is_none());
    assert!(address::decode(&address::from_value(0xF461_0900_0000)).is_none());
    assert_eq!(text(&address::BROADCAST), "@ALL");
}

#[test]
fn every_short_text_round_trips() {
    // All texts of one, two and three characters: 39 + 1521 + 60840 addresses.
    let alphabet: Vec<u8> = address::ALPHABET.to_vec();
    for &a in &alphabet[1..] {
        let s = String::from_utf8(vec![a]).unwrap();
        assert_eq!(text(&address::encode(&s).unwrap()), s);
        for &b in &alphabet[1..] {
            let s = String::from_utf8(vec![a, b]).unwrap();
            assert_eq!(text(&address::encode(&s).unwrap()), s);
            for &c in &alphabet {
                let s = String::from_utf8(vec![a, b, c]).unwrap();
                assert_eq!(text(&address::encode(&s).unwrap()), s.trim_end());
            }
        }
    }
}

#[test]
fn the_standard_range_decodes() {
    // Every standard address names some text, and encoding that text gives the address back. A generator walks the
    // range instead of all 262 trillion values.
    let mut rng = common::Rng::new(0x5EED);
    for _ in 0..20_000 {
        let v = 1 + rng.next() % 0xEE6B_27FF_FFFF;
        let addr = address::from_value(v);
        assert_eq!(address::kind(&addr), Kind::Standard);
        let t = address::decode(&addr).expect("standard addresses have text");
        assert!(!t.as_str().is_empty() && t.as_str().len() <= address::CHARS);
        assert_eq!(address::value(&address::encode(t.as_str()).unwrap()), v);
    }
}

#[test]
fn the_hash_range_decodes() {
    let mut rng = common::Rng::new(0x1234);
    for _ in 0..20_000 {
        let v = address::HASH_OFFSET + 1 + rng.next() % (address::HASH_TOP - address::HASH_OFFSET);
        let addr = address::from_value(v);
        assert_eq!(address::kind(&addr), Kind::Hash);
        let t = address::decode(&addr).expect("hash addresses have text");
        assert_eq!(t.as_str().as_bytes()[0], b'#');
        assert_eq!(address::value(&address::encode(t.as_str()).unwrap()), v);
    }
}
