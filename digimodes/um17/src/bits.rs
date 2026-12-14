//! Bits in a buffer: eight to a byte, most significant bit first, the order M17 sends them in.
//!
//! [`get`]/[`set`] address one bit by index; [`Writer`] and [`Reader`] walk a buffer field by field, which is how
//! the frames are laid out and taken apart.

/// Bit `i` of `buf`.
#[inline]
pub const fn get(buf: &[u8], i: usize) -> u8 {
    (buf[i >> 3] >> (7 - (i & 7))) & 1
}

/// Set bit `i` of `buf`.
#[inline]
pub fn set(buf: &mut [u8], i: usize, bit: u8) {
    let mask = 1u8 << (7 - (i & 7));
    if bit & 1 != 0 {
        buf[i >> 3] |= mask;
    } else {
        buf[i >> 3] &= !mask;
    }
}

/// `n` bits from `i`, the first read as the most significant.
#[inline]
pub fn get_u32(buf: &[u8], i: usize, n: u8) -> u32 {
    let mut v = 0;
    for k in 0..n as usize {
        v = (v << 1) | get(buf, i + k) as u32;
    }
    v
}

/// Write the low `n` bits of `v` at `i`, the most significant first.
#[inline]
pub fn set_u32(buf: &mut [u8], i: usize, n: u8, v: u32) {
    for k in 0..n as usize {
        set(buf, i + k, ((v >> (n as usize - 1 - k)) & 1) as u8);
    }
}

/// Copy `n` bits from `src` at `sbit` to `dst` at `dbit`.
pub fn copy(dst: &mut [u8], dbit: usize, src: &[u8], sbit: usize, n: usize) {
    for k in 0..n {
        let b = get(src, sbit + k);
        set(dst, dbit + k, b);
    }
}

/// Writes fields into a buffer, most significant bit first.
pub struct Writer<'a> {
    buf: &'a mut [u8],
    at: usize,
}

impl<'a> Writer<'a> {
    /// A writer that starts at bit `at`.
    pub const fn new(buf: &'a mut [u8], at: usize) -> Self {
        Writer { buf, at }
    }

    /// Write the low `n` bits of `v` (1 to 32).
    #[inline]
    pub fn put(&mut self, v: u32, n: u8) {
        set_u32(self.buf, self.at, n, v);
        self.at += n as usize;
    }

    /// Write bytes, most significant bit first.
    #[inline]
    pub fn put_bytes(&mut self, data: &[u8]) {
        for &b in data {
            set_u32(self.buf, self.at, 8, b as u32);
            self.at += 8;
        }
    }

    /// Bits written so far (the position of the next one).
    #[inline]
    pub const fn at(&self) -> usize {
        self.at
    }
}

/// Reads fields from a buffer, most significant bit first.
pub struct Reader<'a> {
    buf: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    /// A reader that starts at bit `at`.
    pub const fn new(buf: &'a [u8], at: usize) -> Self {
        Reader { buf, at }
    }

    /// Read `n` bits (1 to 32), the first as the most significant.
    #[inline]
    pub fn get(&mut self, n: u8) -> u32 {
        let v = get_u32(self.buf, self.at, n);
        self.at += n as usize;
        v
    }

    /// Read `n` bytes into `out`, most significant bit first.
    #[inline]
    pub fn get_bytes(&mut self, out: &mut [u8]) {
        for b in out.iter_mut() {
            *b = self.get(8) as u8;
        }
    }

    /// Bits read so far (the position of the next one).
    #[inline]
    pub const fn at(&self) -> usize {
        self.at
    }
}
