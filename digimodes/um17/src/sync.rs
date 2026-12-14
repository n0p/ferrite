//! The sync burst that starts every frame: 16 bits, one pattern per frame type (M17 spec, Data Link Layer >
//! Synchronization Burst).
//!
//! An LSF and a BERT frame may follow the preamble, and each of those needs its own preamble pattern; stream and
//! packet frames follow their own sync burst directly. A receiver looks for the four patterns in the symbol stream
//! and treats the 368 bits after the match as the payload of the frame type the pattern announces.
//!
//! The polarity is fixed by the specification and a receiver cannot read it off the burst: inverting the baseband
//! turns each symbol's first bit round, and that turns the LSF's burst into the stream's and the packet's into the
//! BERT's (§1.6, Tolerances and Polarity). [`Sync::inverted`] is that mapping, which is how a receiver tells the
//! two readings of one burst apart — by which frame's own check (the LSF's CRC, the LICH's Golay code) the contents
//! then pass.

/// Link set-up frame sync burst (after the +3, -3 preamble).
pub const LSF: u16 = 0x55F7;
/// Bit error rate test frame sync burst (after the -3, +3 preamble).
pub const BERT: u16 = 0xDF55;
/// Stream frame sync burst.
pub const STREAM: u16 = 0xFF5D;
/// Packet frame sync burst.
pub const PACKET: u16 = 0x75FF;

/// The mask an inverted baseband puts on a sync burst: every symbol's first bit turns round, its second does not
/// (M17 spec Part I §1.6). XORing a burst with it gives the burst of the frame type [`Sync::inverted`] names.
pub const INVERT: u16 = 0xAAAA;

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

    /// The burst as it arrives through an inverted baseband: the first bit of every symbol turned round, which
    /// makes it the burst of another frame type (M17 spec Part I §1.6).
    pub const fn inverted_word(self) -> u16 {
        self.word() ^ INVERT
    }

    /// The frame type whose burst, received through an inverted baseband, this frame type's burst is: an LSF's is
    /// heard as a stream frame's, a packet's as a BERT one, and either back again.
    pub const fn inverted(self) -> Sync {
        match self {
            Sync::Lsf => Sync::Stream,
            Sync::Stream => Sync::Lsf,
            Sync::Packet => Sync::Bert,
            Sync::Bert => Sync::Packet,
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
