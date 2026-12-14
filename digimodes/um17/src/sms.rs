//! Short messages, M17's way: as a packet whose data type specifier says SMS and whose payload is the text, or
//! spread over the LSF's META fields (M17 spec, Packet Data and LSF META > Text Data).
//!
//! A packet is the simple way: the data type specifier 0x05 marks a null-terminated UTF-8 string, so the payload of
//! a message is that byte, the text and a zero. A packet carries 823 bytes, far more than a message needs.
//!
//! The META field carries a message in blocks: a control byte, then up to 13 bytes of UTF-8. The top nibble of the
//! control byte is a bitmap of the blocks the whole message uses (0001 for one block up to 1111 for four), the
//! bottom nibble says which block this is (one bit, 0001 for the first to 1000 for the fourth). A receiver ORs the
//! control bytes together and has the whole message when the two nibbles are equal; 52 bytes at most, one block
//! per LSF, so one block per superframe. A control byte of zero says there is no text at all.

use crate::lsf::META_BYTES;

/// The data type specifier that marks a text message.
pub const PROTOCOL: u8 = 0x05;
/// Bytes of text in one META block.
pub const BLOCK_BYTES: usize = 13;
/// Blocks in a message.
pub const BLOCKS: usize = 4;
/// Longest message the META field carries: 52 bytes.
pub const MAX_TEXT: usize = BLOCK_BYTES * BLOCKS;
/// Bytes a packet payload takes besides the text: the type specifier and the terminator.
pub const OVERHEAD: usize = 2;
/// Longest message a packet carries.
pub const MAX_PACKET: usize = crate::packet::MAX_DATA - OVERHEAD;

/// The packet payload of a text message: the type specifier, the text, a zero. Returns its length, or `None` if it
/// does not fit (the text is longer than [`MAX_PACKET`]).
pub fn packet(text: &str, out: &mut [u8]) -> Option<usize> {
    let t = text.as_bytes();
    if t.len() > MAX_PACKET || out.len() < t.len() + OVERHEAD {
        return None;
    }
    out[0] = PROTOCOL;
    out[1..][..t.len()].copy_from_slice(t);
    out[t.len() + 1] = 0;
    Some(t.len() + OVERHEAD)
}

/// The text of a packet payload: `None` unless the data type specifier is [`PROTOCOL`], the string ends in a zero
/// in `payload`, and the bytes before it are UTF-8.
pub fn text(payload: &[u8]) -> Option<&str> {
    if payload.first() != Some(&PROTOCOL) {
        return None;
    }
    let rest = &payload[1..];
    let end = rest.iter().position(|&b| b == 0)?;
    core::str::from_utf8(&rest[..end]).ok()
}

/// The blocks a text takes: 1 to [`BLOCKS`], or `None` for an empty or too long text.
pub fn blocks(text: &str) -> Option<usize> {
    let n = text.len().div_ceil(BLOCK_BYTES);
    (1..=BLOCKS).contains(&n).then_some(n)
}

/// One META field of a text message: the control byte for `block` of `blocks`, then that block's 13 bytes, padded
/// with spaces if the text ends in it.
pub fn meta_block(block: usize, count: usize, text: &str) -> Option<[u8; META_BYTES]> {
    if !(1..=BLOCKS).contains(&count) || block >= count || blocks(text) != Some(count) {
        return None;
    }
    let t = text.as_bytes();
    let mut out = [b' '; META_BYTES];
    out[0] = (((1u8 << count) - 1) << 4) | (1 << block);
    let src = &t[block * BLOCK_BYTES..];
    let n = src.len().min(BLOCK_BYTES);
    out[1..][..n].copy_from_slice(&src[..n]);
    Some(out)
}

/// A text message being put back together from the META fields of successive LSFs.
#[derive(Clone, Copy)]
pub struct Sms {
    text: [u8; MAX_TEXT],
    seen: u8,
}

impl Sms {
    pub const fn new() -> Self {
        Sms { text: [0; MAX_TEXT], seen: 0 }
    }

    /// Forget any part of a message received so far.
    pub fn clear(&mut self) {
        self.text = [0; MAX_TEXT];
        self.seen = 0;
    }

    /// Add a META field's block, and return the whole message once every block has arrived. Trailing spaces (the
    /// padding of the last block) are not part of it.
    pub fn push(&mut self, meta: &[u8; META_BYTES]) -> Option<&str> {
        let control = meta[0];
        if control == 0 {
            return None;
        }
        let index = (control & 0x0F).trailing_zeros() as usize;
        // One bit, in the bottom nibble, naming one of the four blocks.
        if control & 0x0F != 1 << index || index >= BLOCKS {
            return None;
        }
        self.text[index * BLOCK_BYTES..][..BLOCK_BYTES].copy_from_slice(&meta[1..1 + BLOCK_BYTES]);
        self.seen |= control;
        if self.seen >> 4 != self.seen & 0x0F {
            return None;
        }
        let n = (self.seen >> 4).count_ones() as usize;
        let mut len = n * BLOCK_BYTES;
        while len > 0 && self.text[len - 1] == b' ' {
            len -= 1;
        }
        core::str::from_utf8(&self.text[..len]).ok()
    }
}
