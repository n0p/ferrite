//! Bit strings in transmission order.
//!
//! DMR numbers a field from its most significant bit and sends that bit first: "the content of an information
//! element is represented by a binary value and the Most Significant Bit (MSB) of that binary value shall be
//! transmitted first" (ETSI TS 102 361-1 §9.0,
//! `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`). These types
//! keep that order — bit 0 of a [`Bits`] is the first bit to go out, and it is stored in bit 7 of the first byte —
//! so a burst reads in the order its bytes are written.

use core::fmt;

/// A borrowed bit string: `len` bits starting at bit `off` of `bytes`, most significant bit of a byte first.
#[derive(Clone, Copy)]
pub struct Bits<'a> {
    bytes: &'a [u8],
    off: usize,
    len: usize,
}

impl<'a> Bits<'a> {
    /// The first `len` bits of `bytes`, clamped to what `bytes` holds.
    pub const fn new(bytes: &'a [u8], len: usize) -> Self {
        let cap = bytes.len() * 8;
        Bits {
            bytes,
            off: 0,
            len: if len < cap { len } else { cap },
        }
    }

    /// Every bit of `bytes`.
    pub const fn full(bytes: &'a [u8]) -> Self {
        Bits {
            bytes,
            off: 0,
            len: bytes.len() * 8,
        }
    }

    /// No bits at all.
    pub const fn empty() -> Self {
        Bits {
            bytes: &[],
            off: 0,
            len: 0,
        }
    }

    /// How many bits.
    pub const fn len(&self) -> usize {
        self.len
    }

    /// No bits at all.
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// How many bytes cover the bits; the unused low bits of the last byte are not part of the string.
    pub const fn byte_len(&self) -> usize {
        self.len.div_ceil(8)
    }

    /// The bytes behind the bits, from the one holding the first bit.
    pub const fn bytes(&self) -> &'a [u8] {
        self.bytes
    }

    /// Bit `i`; `false` past the end (see [`Bits::try_get`] when that matters).
    #[inline]
    pub fn get(&self, i: usize) -> bool {
        if i >= self.len {
            return false;
        }
        let b = self.off + i;
        (self.bytes[b >> 3] >> (7 - (b & 7))) & 1 != 0
    }

    /// Bit `i`, or `None` past the end.
    #[inline]
    pub fn try_get(&self, i: usize) -> Option<bool> {
        (i < self.len).then(|| self.get(i))
    }

    /// Up to 64 bits as an integer, the first bit the most significant; `None` if they are not all there.
    pub fn get_bits(&self, at: usize, n: usize) -> Option<u64> {
        if n > 64 || at.checked_add(n)? > self.len {
            return None;
        }
        let mut v = 0u64;
        for i in at..at + n {
            v = (v << 1) | self.get(i) as u64;
        }
        Some(v)
    }

    /// `n` bits from `at` as a window on the same bytes.
    pub fn slice(&self, at: usize, n: usize) -> Option<Bits<'a>> {
        (at.checked_add(n)? <= self.len).then_some(Bits {
            bytes: self.bytes,
            off: self.off + at,
            len: n,
        })
    }

    /// The bits copied into `out`, most significant bit of the first byte first; returns the bytes used, or `None`
    /// if `out` is too small. Bits past the end of `out`'s last used byte are left as they were.
    pub fn copy_to(&self, out: &mut [u8]) -> Option<usize> {
        if out.len() < self.byte_len() {
            return None;
        }
        for (i, b) in out.iter_mut().enumerate().take(self.byte_len()) {
            *b = 0;
            for k in 0..8 {
                if self.get(i * 8 + k) {
                    *b |= 0x80 >> k;
                }
            }
        }
        Some(self.byte_len())
    }
}

impl PartialEq for Bits<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.len == other.len && (0..self.len).all(|i| self.get(i) == other.get(i))
    }
}

impl Eq for Bits<'_> {}

impl fmt::Debug for Bits<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for i in 0..self.len {
            f.write_str(if self.get(i) { "1" } else { "0" })?;
        }
        Ok(())
    }
}

/// A fixed-capacity bit string in transmission order: [`Bits`] that owns its bytes.
///
/// `N` is the capacity in bytes, so `BitBuf<25>` holds 200 bits (196 of them a BPTC code word, say).
pub struct BitBuf<const N: usize> {
    b: [u8; N],
    len: usize,
}

impl<const N: usize> BitBuf<N> {
    /// An empty buffer.
    pub const fn new() -> Self {
        BitBuf { b: [0; N], len: 0 }
    }

    /// Capacity in bits.
    pub const fn capacity(&self) -> usize {
        N * 8
    }

    /// Bits stored.
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Nothing stored.
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Drop every bit.
    pub fn clear(&mut self) {
        self.b = [0; N];
        self.len = 0;
    }

    /// Append one bit; `false` (and nothing appended) when full.
    #[inline]
    pub fn push(&mut self, bit: bool) -> bool {
        if self.len == N * 8 {
            return false;
        }
        if bit {
            self.b[self.len >> 3] |= 0x80 >> (self.len & 7);
        }
        self.len += 1;
        true
    }

    /// Append the low `n` bits of `v`, most significant of those first; `false` when they do not fit.
    pub fn push_bits(&mut self, v: u64, n: usize) -> bool {
        if n > 64 || self.len + n > N * 8 {
            return false;
        }
        for i in (0..n).rev() {
            self.push((v >> i) & 1 != 0);
        }
        true
    }

    /// Append another bit string; `false` when it does not fit.
    pub fn push_slice(&mut self, src: Bits<'_>) -> bool {
        if self.len + src.len() > N * 8 {
            return false;
        }
        for i in 0..src.len() {
            self.push(src.get(i));
        }
        true
    }

    /// Append `n` zero bits.
    pub fn push_zeros(&mut self, n: usize) -> bool {
        if self.len + n > N * 8 {
            return false;
        }
        self.len += n;
        true
    }

    /// Replace bit `i`; `false` past the end (use [`BitBuf::push`] to grow).
    pub fn set(&mut self, i: usize, bit: bool) -> bool {
        if i >= self.len {
            return false;
        }
        let mask = 0x80 >> (i & 7);
        if bit {
            self.b[i >> 3] |= mask;
        } else {
            self.b[i >> 3] &= !mask;
        }
        true
    }

    /// Bit `i`, `false` past the end.
    #[inline]
    pub fn get(&self, i: usize) -> bool {
        i < self.len && (self.b[i >> 3] >> (7 - (i & 7))) & 1 != 0
    }

    /// The bits as a borrowed string.
    pub fn bits(&self) -> Bits<'_> {
        Bits {
            bytes: &self.b,
            off: 0,
            len: self.len,
        }
    }

    /// The bytes behind the bits; unused trailing bits are zero.
    pub fn as_bytes(&self) -> &[u8] {
        &self.b[..self.len.div_ceil(8)]
    }

    /// The whole array, used or not (the parts past [`BitBuf::len`] are zero).
    pub fn raw(&self) -> &[u8; N] {
        &self.b
    }
}

impl<const N: usize> Default for BitBuf<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> Clone for BitBuf<N> {
    fn clone(&self) -> Self {
        BitBuf {
            b: self.b,
            len: self.len,
        }
    }
}

impl<const N: usize> PartialEq for BitBuf<N> {
    fn eq(&self, other: &Self) -> bool {
        self.bits() == other.bits()
    }
}

impl<const N: usize> Eq for BitBuf<N> {}

impl<const N: usize> fmt::Debug for BitBuf<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.bits(), f)
    }
}

/// Reads fields, in transmission order, out of a [`Bits`].
///
/// Every read is checked: a field that runs past the end gives `None`, which is how the parsers in this crate turn a
/// short frame into [`crate::Error::Length`] instead of reading whatever follows in memory.
pub struct BitReader<'a> {
    bits: Bits<'a>,
    pos: usize,
}

impl<'a> BitReader<'a> {
    /// A reader at the first bit.
    pub const fn new(bits: Bits<'a>) -> Self {
        BitReader { bits, pos: 0 }
    }

    /// Bits not read yet.
    pub const fn remaining(&self) -> usize {
        self.bits.len() - self.pos
    }

    /// How many bits have been read.
    pub const fn pos(&self) -> usize {
        self.pos
    }

    /// Skip `n` bits; `false` if they are not there.
    pub fn skip(&mut self, n: usize) -> bool {
        if n > self.remaining() {
            return false;
        }
        self.pos += n;
        true
    }

    /// Read one bit.
    pub fn read_bool(&mut self) -> Option<bool> {
        let b = self.bits.try_get(self.pos)?;
        self.pos += 1;
        Some(b)
    }

    /// Read `n` (at most 64) bits as an integer, the first one the most significant.
    pub fn read(&mut self, n: usize) -> Option<u64> {
        if n > 64 || n > self.remaining() {
            return None;
        }
        let v = self.bits.get_bits(self.pos, n)?;
        self.pos += n;
        Some(v)
    }

    /// Read `n` bits as a borrowed string.
    pub fn read_bits(&mut self, n: usize) -> Option<Bits<'a>> {
        let b = self.bits.slice(self.pos, n)?;
        self.pos += n;
        Some(b)
    }

    /// The rest of the string.
    pub fn rest(&self) -> Bits<'a> {
        self.bits
            .slice(self.pos, self.remaining())
            .unwrap_or(Bits::empty())
    }
}
