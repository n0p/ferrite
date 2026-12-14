//! The sync burst that starts every frame: 16 bits, one pattern per frame type (M17 spec, Data Link Layer >
//! Synchronization Burst).
//!
//! An LSF and a BERT frame may follow the preamble, and each of those needs its own preamble pattern; stream and
//! packet frames follow their own sync burst directly. A receiver looks for the four patterns in the symbol stream
//! and treats the 368 bits after the match as the payload of the frame type the pattern announces.

/// Link set-up frame sync burst (after the +3, -3 preamble).
pub const LSF: u16 = 0x55F7;
/// Bit error rate test frame sync burst (after the -3, +3 preamble).
pub const BERT: u16 = 0xDF55;
/// Stream frame sync burst.
pub const STREAM: u16 = 0xFF5D;
/// Packet frame sync burst.
pub const PACKET: u16 = 0x75FF;

/// The frame type a sync burst announces.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Sync {
    Lsf,
    Bert,
    Stream,
    Packet,
}

impl Sync {
    /// The sync burst, as a 16-bit word.
    pub const fn word(self) -> u16 {
        match self {
            Sync::Lsf => LSF,
            Sync::Bert => BERT,
            Sync::Stream => STREAM,
            Sync::Packet => PACKET,
        }
    }

    /// The sync burst as it goes on the air: two bytes, most significant bit first.
    pub const fn to_bytes(self) -> [u8; 2] {
        let w = self.word();
        [(w >> 8) as u8, w as u8]
    }

    /// The frame type for a received sync burst, or `None` if the word is not one of the four.
    pub const fn of(word: u16) -> Option<Sync> {
        match word {
            LSF => Some(Sync::Lsf),
            BERT => Some(Sync::Bert),
            STREAM => Some(Sync::Stream),
            PACKET => Some(Sync::Packet),
            _ => None,
        }
    }
}
