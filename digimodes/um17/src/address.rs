//! M17 addresses: the 48-bit DST and SRC fields of an LSF, which hold up to nine characters of a 40-symbol alphabet
//! (M17 spec, Address Encoding).
//!
//! The alphabet is space, `A`-`Z`, `0`-`9`, `-`, `/` and `.`, in that order with values 0 to 39; text is encoded
//! last character first, so the first character ends up in the least significant bits. A trailing space adds
//! nothing, so `"ABC"`, `"ABC "` and `"ABC      "` are the same address, and a decoder stops at the first zero,
//! which is why it never produces trailing spaces. An address of zero is reserved, so a text of nothing but spaces
//! is rejected at encode time. Lowercase letters are taken as uppercase.
//!
//! Three values are named rather than spelled: `@ALL` (all ones) is the broadcast destination, and `#` followed by
//! up to eight characters is a hash address, in a block of the address space offset by 40^9. Everything else in the
//! address space is either a reserved value or left to applications, and has no text form here.

/// Bytes in an address.
pub const BYTES: usize = 6;
/// Characters an address holds (besides a hash address's `#`).
pub const CHARS: usize = 9;
/// Symbols in the alphabet.
pub const BASE: u64 = 40;
/// 40^9: the first value of the hash block, and a reserved address in its own right.
pub const HASH_OFFSET: u64 = 40 * 40 * 40 * 40 * 40 * 40 * 40 * 40 * 40;
/// The last hash address, 40^9 + 40^8 - 1 (0xF46108FFFFFF).
pub const HASH_TOP: u64 = HASH_OFFSET + 40 * 40 * 40 * 40 * 40 * 40 * 40 * 40 - 1;
/// The broadcast address, `@ALL`; valid as a destination only.
pub const BROADCAST: Address = [0xFF; BYTES];
/// The alphabet by value: space, `A`-`Z`, `0`-`9`, `-`, `/`, `.` (M17 spec, Table "Callsign Alphabet").
pub const ALPHABET: [u8; 40] = *b" ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-/.";
/// Address bytes, big endian.
pub type Address = [u8; BYTES];

/// What an address is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// Text from the alphabet: a callsign, or any other string that fits.
    Standard,
    /// `#` and up to eight characters in the hash block.
    Hash,
    /// `@ALL`.
    Broadcast,
    /// Zero, or 40^9: no meaning yet.
    Reserved,
    /// Left to applications, which must give it a text form of their own.
    Extended,
}

/// Why text cannot be encoded.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Bad {
    /// Nothing, or only spaces: that is the reserved address zero.
    Empty,
    /// More characters than an address holds.
    Long,
    /// A character outside the alphabet (or a `@`, or a second `#`).
    Char,
}

/// An address as text: at most nine characters, plus a leading `#` for a hash address.
#[derive(Clone, Copy)]
pub struct Text {
    buf: [u8; CHARS + 1],
    len: u8,
}

impl Text {
    /// The characters as bytes, always from the alphabet and '#'.
    #[inline]
    pub fn as_bytes(&self) -> &[u8] {
        &self.buf[..self.len as usize]
    }

    /// The characters, always ASCII.
    #[inline]
    pub fn as_str(&self) -> &str {
        crate::utf8::decode(self.as_bytes()).unwrap_or("")
    }
}

impl core::fmt::Debug for Text {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{:?}", self.as_str())
    }
}

impl core::fmt::Display for Text {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl PartialEq for Text {
    fn eq(&self, other: &Self) -> bool {
        self.as_str() == other.as_str()
    }
}

impl Eq for Text {}

impl PartialEq<&str> for Text {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

/// The value of an address, big endian.
#[inline]
pub const fn value(addr: &Address) -> u64 {
    let mut v = 0;
    let mut i = 0;
    while i < BYTES {
        v = (v << 8) | addr[i] as u64;
        i += 1;
    }
    v
}

/// An address from its value, big endian.
#[inline]
pub const fn from_value(v: u64) -> Address {
    let mut a = [0u8; BYTES];
    let mut i = 0;
    while i < BYTES {
        a[i] = (v >> (8 * (BYTES - 1 - i))) as u8;
        i += 1;
    }
    a
}

/// What an address is.
pub const fn kind(addr: &Address) -> Kind {
    let v = value(addr);
    if v == value(&BROADCAST) {
        Kind::Broadcast
    } else if v == 0 || v == HASH_OFFSET {
        Kind::Reserved
    } else if v > HASH_OFFSET && v <= HASH_TOP {
        Kind::Hash
    } else if v > HASH_TOP {
        Kind::Extended
    } else {
        Kind::Standard
    }
}

/// The value of one character, uppercase only.
const fn digit(c: u8) -> Option<u64> {
    match c {
        b' ' => Some(0),
        b'A'..=b'Z' => Some((c - b'A') as u64 + 1),
        b'0'..=b'9' => Some((c - b'0') as u64 + 27),
        b'-' => Some(37),
        b'/' => Some(38),
        b'.' => Some(39),
        _ => None,
    }
}

/// Base-40 value of `text`, reading it last character first. `None` for a character outside the alphabet or a text
/// longer than `max`.
fn base40(text: &[u8], max: usize) -> Result<u64, Bad> {
    if text.len() > max {
        return Err(Bad::Long);
    }
    let mut v = 0u64;
    for &c in text.iter().rev() {
        let d = digit(c.to_ascii_uppercase()).ok_or(Bad::Char)?;
        v = v * BASE + d;
    }
    Ok(v)
}

/// The address of `text`: a callsign or other alphabet text, `@ALL`, or `#` and up to eight characters.
pub fn encode(text: &str) -> Result<Address, Bad> {
    let s = text.as_bytes();
    if s.is_empty() {
        return Err(Bad::Empty);
    }
    if s.eq_ignore_ascii_case(b"@ALL") {
        return Ok(BROADCAST);
    }
    let v = if s[0] == b'#' {
        let v = base40(&s[1..], CHARS - 1)?;
        if v == 0 {
            return Err(Bad::Empty);
        }
        v + HASH_OFFSET
    } else {
        base40(s, CHARS)?
    };
    if v == 0 {
        return Err(Bad::Empty);
    }
    Ok(from_value(v))
}

/// The text of an address, or `None` for a reserved or application-extended one. The broadcast address reads as
/// `@ALL`, and a hash address as `#` and its characters.
pub fn decode(addr: &Address) -> Option<Text> {
    let mut out = Text { buf: [0; CHARS + 1], len: 0 };
    if kind(addr) == Kind::Broadcast {
        out.buf[..4].copy_from_slice(b"@ALL");
        out.len = 4;
        return Some(out);
    }
    let (mut v, mut len) = match kind(addr) {
        Kind::Standard => (value(addr), 0),
        Kind::Hash => {
            out.buf[0] = b'#';
            (value(addr) - HASH_OFFSET, 1)
        }
        _ => return None,
    };
    while v != 0 {
        // At most nine characters come out: the value is below 40^9 (or 40^8 past the hash offset).
        out.buf[len] = ALPHABET[(v % BASE) as usize];
        v /= BASE;
        len += 1;
    }
    out.len = len as u8;
    Some(out)
}
