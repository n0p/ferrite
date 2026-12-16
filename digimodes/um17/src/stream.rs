//! Stream frames: a link that keeps going, whose every frame repeats a slice of the link set-up so that a receiver
//! arriving late can still learn what it is listening to (M17 spec, Stream Mode).
//!
//! A frame carries a 48-bit LICH and 144 bits of stream contents. The LICH is 40 bits of the LSF (chunk `n` of
//! six, 240 bits in all, picked by a 3-bit counter that runs 0 to 5 and starts again: a superframe) plus five
//! reserved bits, and it is protected by Golay(24,12), which is what makes it readable on its own. The stream
//! contents are a 16-bit frame number, whose most significant bit marks the end of the stream, and 128 bits of
//! payload; they are convolutionally coded and punctured with P2. The LICH's 96 coded bits come first, then the
//! stream's 272, the 368 together are interleaved, and the physical layer randomizes them (M17 spec Part I §2.8.1),
//! which [`StreamFrame::encode`] and [`StreamFrame::decode`] do, so a payload here is what a modem sends.

use crate::bits::{Reader, Writer};
use crate::{conv, golay, interleave, lsf, randomizer, Soft, PAYLOAD_BITS, PAYLOAD_BYTES};

/// Bits of LSF in one LICH.
pub const CHUNK_BITS: usize = 40;
/// Frames in a superframe: the six chunks of the LSF.
pub const CHUNKS: u8 = 6;
/// Bits of LICH contents: the chunk, the counter and five reserved bits.
pub const LICH_BITS: usize = 48;
/// Bytes of LICH contents.
pub const LICH_BYTES: usize = LICH_BITS / 8;
/// Bytes of LICH once coded with Golay.
pub const LICH_CODED_BYTES: usize = 12;
/// Bytes of stream payload in a frame.
pub const DATA_BYTES: usize = 16;
/// Bits of stream payload in a frame.
pub const DATA_BITS: usize = DATA_BYTES * 8;
/// Bytes of frame contents: the frame number and the payload.
pub const BYTES: usize = 18;
/// Bits of frame contents.
pub const BITS: usize = BYTES * 8;

/// The Link Information Channel of one stream frame.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Lich {
    /// Which chunk of the LSF this frame repeats (0 to 5).
    pub count: u8,
    /// The 40 bits of the LSF.
    pub chunk: [u8; 5],
}

impl Lich {
    /// The LICH that stream frame `count` of a superframe carries from `lsf` (its 30 bytes, CRC included).
    pub fn of(lsf: &[u8; lsf::BYTES], count: u8) -> Option<Self> {
        if count >= CHUNKS {
            return None;
        }
        let mut chunk = [0u8; 5];
        crate::bits::copy(&mut chunk, 0, lsf, count as usize * CHUNK_BITS, CHUNK_BITS);
        Some(Lich { count, chunk })
    }

    /// The 96 bits of the four codewords, ready for the frame (they go in front of the stream contents, and the
    /// randomizer comes after the interleaver, over all 368).
    pub fn encode(&self) -> [u8; LICH_CODED_BYTES] {
        let mut bits = [0u8; LICH_BYTES];
        crate::bits::copy(&mut bits, 0, &self.chunk, 0, CHUNK_BITS);
        crate::bits::set_u32(&mut bits, CHUNK_BITS, 3, self.count as u32);
        let mut out = [0u8; LICH_CODED_BYTES];
        golay::encode_block(&bits, &mut out);
        out
    }

    /// The LICH from its 96 received bits; `None` if a codeword has more than three errors.
    pub fn decode(bits: &[u8; LICH_CODED_BYTES]) -> Option<Self> {
        let (data, _corrected) = golay::decode_block(bits)?;
        let mut chunk = [0u8; 5];
        crate::bits::copy(&mut chunk, 0, &data, 0, CHUNK_BITS);
        Some(Lich { count: crate::bits::get_u32(&data, CHUNK_BITS, 3) as u8, chunk })
    }
}

/// One stream frame's contents.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct StreamFrame {
    /// Frame number, 0 to 0x7FFF; it counts the frames of the stream.
    pub number: u16,
    /// End of stream: the top bit of the frame number, set in the last frame only.
    pub end: bool,
    /// 128 bits of stream: a Codec 2 frame, or two halves of voice and data, or anything else the application says.
    pub payload: [u8; DATA_BYTES],
}

impl StreamFrame {
    /// The end-of-stream bit of the frame number field.
    pub const EOS: u16 = 0x8000;

    /// The frame contents as they go into the coder: 16 bits of frame number and the payload, 18 bytes.
    pub fn to_bits(&self) -> [u8; BYTES] {
        let mut b = [0u8; BYTES];
        let mut w = Writer::new(&mut b, 0);
        w.put((((self.end as u16) << 15) | (self.number & 0x7FFF)) as u32, 16);
        w.put_bytes(&self.payload);
        b
    }

    /// The frame contents from their 18 bytes.
    pub fn from_bits(b: &[u8; BYTES]) -> Self {
        let mut r = Reader::new(b, 0);
        let number = r.get(16) as u16;
        let mut payload = [0u8; DATA_BYTES];
        r.get_bytes(&mut payload);
        StreamFrame { number: number & 0x7FFF, end: number & Self::EOS != 0, payload }
    }

    /// Code a frame into a payload: LICH, stream contents, convolutional code, P2 puncturing, interleaving,
    /// randomizing. Stack: 18 bytes of contents, 37 of coded bits and 34 of punctured ones.
    pub fn encode(&self, lich: &Lich, out: &mut [u8; PAYLOAD_BYTES]) {
        let bits = self.to_bits();
        let mut coded = [0u8; conv::Scheme::P2.coded() / 8 + 1];
        conv::encode(&bits, BITS, &mut coded);
        let mut punctured = [0u8; PAYLOAD_BYTES];
        conv::puncture(conv::Scheme::P2, &coded, conv::Scheme::P2.coded(), &mut punctured);
        let mut payload = [0u8; PAYLOAD_BYTES];
        crate::bits::copy(&mut payload, 0, &lich.encode(), 0, LICH_CODED_BYTES * 8);
        crate::bits::copy(&mut payload, LICH_CODED_BYTES * 8, &punctured, 0, PAYLOAD_BITS - LICH_CODED_BYTES * 8);
        interleave::interleave(&payload, out);
        randomizer::randomize(out);
    }

    /// Decode a payload from the demodulator's soft bits. `None` if the LICH cannot be corrected or the Viterbi
    /// decoder overflows. The frame number says how many frames were missed, so a receiver can carry on.
    ///
    /// Stack: 736 soft bits (the received ones and their derandomized copy), 368 gathered ones, 296 depunctured
    /// ones and 18 bytes. Kept out of line (`#[inline(never)]`), as `Lsf::decode`.
    #[inline(never)]
    pub fn decode(soft: &[Soft; PAYLOAD_BITS]) -> Option<(Self, Lich)> {
        let mut received = *soft;
        randomizer::derandomize_soft(&mut received);
        let mut gathered = [0; PAYLOAD_BITS];
        interleave::deinterleave(&received, &mut gathered);
        // The LICH is a Golay code: hard decisions only, from the sign of the soft bits.
        let mut lich_bits = [0u8; LICH_CODED_BYTES];
        for i in 0..LICH_CODED_BYTES * 8 {
            crate::bits::set(&mut lich_bits, i, crate::hard(gathered[i]));
        }
        let lich = Lich::decode(&lich_bits)?;
        let mut soft_coded = [0; conv::Scheme::P2.coded()];
        conv::depuncture(conv::Scheme::P2, &gathered[LICH_CODED_BYTES * 8..], conv::Scheme::P2.coded(), &mut soft_coded);
        let mut bits = [0u8; BYTES];
        if conv::viterbi(&soft_coded, &mut bits)? != BITS {
            return None;
        }
        Some((StreamFrame::from_bits(&bits), lich))
    }
}
