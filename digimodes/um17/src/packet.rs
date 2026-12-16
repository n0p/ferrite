//! Packet mode: one message in a burst of 1 to 33 frames, each carrying 25 bytes (M17 spec, Packet Mode).
//!
//! The packet data is a data type specifier and up to 823 bytes of payload in all; a CRC goes after it and the
//! whole is cut in 25-byte chunks, the last one padded with zeros. Every frame holds a 200-bit chunk and six bits
//! of metadata: the EOF flag, and either the frame's counter (0 to 31, incremented per frame) or, in the last
//! frame, the number of valid bytes in its chunk (1 to 25). The 206 bits are convolutionally coded, punctured with
//! P3 and interleaved, and the physical layer randomizes the 368 (M17 spec Part I §2.9.1), which
//! [`PacketFrame::encode`] and [`PacketFrame::decode`] do.
//!
//! Splitting a message into frames is [`Splitter`]; putting it back together is [`Assembler`], which rejects a
//! packet that arrives with a frame missing and checks the CRC before handing it over.

use crate::bits::{Reader, Writer};
use crate::{conv, crc, interleave, randomizer, Soft, PAYLOAD_BITS, PAYLOAD_BYTES};

/// Bytes of chunk in a frame.
pub const CHUNK_BYTES: usize = 25;
/// Bits of chunk in a frame.
pub const CHUNK_BITS: usize = CHUNK_BYTES * 8;
/// Bits of metadata: the EOF flag and the counter.
pub const META_BITS: usize = 6;
/// Bits of frame contents: the chunk and the metadata.
pub const BITS: usize = CHUNK_BITS + META_BITS;
/// Bytes a frame's contents take in a buffer (the last two bits are not sent).
pub const BYTES: usize = 26;
/// Most data one packet carries: the type specifier and the payload.
pub const MAX_DATA: usize = 823;
/// Frames a packet takes at most.
pub const MAX_FRAMES: usize = 33;

/// One packet frame.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct PacketFrame {
    /// End of frame: the last frame of the packet, whose `count` is then the number of valid bytes in the chunk.
    pub end: bool,
    /// Frame counter (0 to 31) while the packet continues, or the number of valid bytes at the end.
    pub count: u8,
    /// 25 bytes: a chunk of the packet data, the CRC, and zeros to fill the chunk.
    pub chunk: [u8; CHUNK_BYTES],
}

impl PacketFrame {
    /// The frame contents: 200 bits of chunk, the EOF flag, five bits of counter.
    pub fn to_bits(&self) -> [u8; BYTES] {
        let mut b = [0u8; BYTES];
        let mut w = Writer::new(&mut b, 0);
        w.put_bytes(&self.chunk);
        w.put(self.end as u32, 1);
        w.put((self.count & 0x1F) as u32, 5);
        b
    }

    /// The frame contents from their 26 bytes.
    pub fn from_bits(b: &[u8; BYTES]) -> Self {
        let mut r = Reader::new(b, 0);
        let mut chunk = [0u8; CHUNK_BYTES];
        r.get_bytes(&mut chunk);
        PacketFrame { end: r.get(1) != 0, count: r.get(5) as u8, chunk }
    }

    /// Code a frame into a payload: convolutional code, P3 puncturing, interleaving, randomizing. Stack: 26 bytes
    /// of contents and 53 of coded bits.
    pub fn encode(&self, out: &mut [u8; PAYLOAD_BYTES]) {
        let bits = self.to_bits();
        let mut coded = [0u8; conv::Scheme::P3.coded() / 8 + 1];
        conv::encode(&bits, BITS, &mut coded);
        let mut punctured = [0u8; PAYLOAD_BYTES];
        conv::puncture(conv::Scheme::P3, &coded, conv::Scheme::P3.coded(), &mut punctured);
        interleave::interleave(&punctured, out);
        randomizer::randomize(out);
    }

    /// Decode a payload from the demodulator's soft bits. `None` if the Viterbi decoder overflows.
    ///
    /// Stack: 736 soft bits (the received ones and their derandomized copy), 368 gathered ones, 420 depunctured
    /// ones and 26 bytes. Kept out of line (`#[inline(never)]`), as `Lsf::decode`.
    #[inline(never)]
    pub fn decode(soft: &[Soft; PAYLOAD_BITS]) -> Option<Self> {
        let mut received = *soft;
        randomizer::derandomize_soft(&mut received);
        let mut gathered = [0; PAYLOAD_BITS];
        interleave::deinterleave(&received, &mut gathered);
        let mut soft_coded = [0; conv::Scheme::P3.coded()];
        conv::depuncture(conv::Scheme::P3, &gathered, conv::Scheme::P3.coded(), &mut soft_coded);
        let mut bits = [0u8; BYTES];
        if conv::viterbi(&soft_coded, &mut bits)? != BITS {
            return None;
        }
        Some(PacketFrame::from_bits(&bits))
    }
}

/// Splits packet data into frames: the CRC is computed over the data (the type specifier and the payload) and
/// appended to it, and the result is cut in 25-byte chunks.
pub struct Splitter<'a> {
    data: &'a [u8],
    crc: [u8; 2],
    at: usize,
    count: u8,
}

impl<'a> Splitter<'a> {
    /// Split `data` (at most [`MAX_DATA`] bytes), or `None` if it is longer.
    pub fn new(data: &'a [u8]) -> Option<Self> {
        if data.is_empty() || data.len() > MAX_DATA {
            return None;
        }
        let c = crc::crc(data);
        Some(Splitter { data, crc: [(c >> 8) as u8, c as u8], at: 0, count: 0 })
    }

    /// Bytes to send: the data and its CRC.
    pub fn total(&self) -> usize {
        self.data.len() + 2
    }

    /// Frames this splitter will make: 1 to [`MAX_FRAMES`].
    pub fn frames(&self) -> usize {
        self.total().div_ceil(CHUNK_BYTES)
    }
}

impl Iterator for Splitter<'_> {
    type Item = PacketFrame;

    fn next(&mut self) -> Option<PacketFrame> {
        let total = self.total();
        if self.at >= total {
            return None;
        }
        let n = (total - self.at).min(CHUNK_BYTES);
        let mut chunk = [0u8; CHUNK_BYTES];
        for i in 0..n {
            let k = self.at + i;
            chunk[i] = if k < self.data.len() { self.data[k] } else { self.crc[k - self.data.len()] };
        }
        let end = self.at + n == total;
        self.at += n;
        let frame = PacketFrame { end, count: if end { n as u8 } else { self.count }, chunk };
        self.count = self.count.wrapping_add(1) & 0x1F;
        Some(frame)
    }
}

/// Why a packet was dropped.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lost {
    /// A frame of the packet was missed (the counter jumped).
    Gap,
    /// The CRC does not check: at least one bit arrived wrong.
    Crc,
    /// More data than a packet holds.
    Long,
}

/// Puts a packet back together from its frames, in order. RAM: 825 bytes.
pub struct Assembler {
    buf: [u8; MAX_DATA + 2],
    len: usize,
    next: u8,
    complete: bool,
}

impl Assembler {
    pub const fn new() -> Self {
        Assembler { buf: [0; MAX_DATA + 2], len: 0, next: 0, complete: false }
    }

    /// The data of the packet that just completed: the type specifier and the payload, without the CRC. Empty
    /// until one does.
    pub fn data(&self) -> &[u8] {
        if self.complete && self.len >= 2 {
            &self.buf[..self.len - 2]
        } else {
            &[]
        }
    }

    /// Add the next frame of a packet. `None` while the packet is incomplete; `Some(Ok(n))` when the frame with
    /// the EOF flag ends a packet whose CRC checks, `n` being the bytes of [`data`](Assembler::data); `Some(Err(..))`
    /// when the packet is dropped.
    pub fn push(&mut self, frame: &PacketFrame) -> Option<Result<usize, Lost>> {
        // A first frame, or one after a packet was handed over, starts a new packet.
        if self.complete || (!frame.end && frame.count == 0) {
            self.clear();
        }
        if frame.end && (frame.count == 0 || frame.count as usize > CHUNK_BYTES) {
            self.clear();
            return Some(Err(Lost::Crc));
        }
        if !frame.end && frame.count != self.next {
            self.clear();
            return Some(Err(Lost::Gap));
        }
        let n = if frame.end { frame.count as usize } else { CHUNK_BYTES };
        if self.len + n > self.buf.len() {
            self.clear();
            return Some(Err(Lost::Long));
        }
        self.buf[self.len..][..n].copy_from_slice(&frame.chunk[..n]);
        self.len += n;
        self.next = self.next.wrapping_add(1) & 0x1F;
        if !frame.end {
            return None;
        }
        // The last frame ends the packet: the CRC covers everything before it, and a packet is never shorter than
        // its two CRC bytes.
        self.next = 0;
        if self.len < 2 || crc::update(crc::INIT, &self.buf[..self.len]) != crc::GOOD {
            self.clear();
            return Some(Err(Lost::Crc));
        }
        self.complete = true;
        Some(Ok(self.len - 2))
    }

    fn clear(&mut self) {
        self.len = 0;
        self.next = 0;
        self.complete = false;
    }
}
