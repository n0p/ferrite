//! The 48-bit frame sync patterns and a detector for a stream of bits.
//!
//! Every burst carries one of these in its centre (24 dibits), and which one it is tells the receiver what the burst
//! is: voice or data, and from a base station or a mobile. They are chosen to stand far apart — any two differ in at
//! least 12 of their 48 bits — so a match may allow a few wrong bits and still be sure.
//!
//! The receive side may see the signal inverted (a spectrum-inverted front end, or the opposite deviation sense), which
//! swaps every dibit `d` for `d + 2 mod 4`: that is a whole-word exclusive-or with `0xAAAA_AAAA_AAAA`, and it maps
//! each voice pattern exactly onto its data twin. A sync search therefore tries both senses and reports which one
//! matched; the payload's own checks (the Slot Type's colour code, the BPTC, the CRC) settle which of the two a burst
//! really was.
//!
//! Not covered: direct mode. Some later editions of the standard add patterns of their own for it, and this table has
//! none, so a direct-mode burst is matched with the mobile station's patterns (see §4.3) and nothing more.
//!
//! Patterns: ETSI TS 102 361-1 §9.1.1 (table 9.2),
//! `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.

use crate::bits::Bits;

/// Bits in a sync pattern.
pub const BITS: usize = 48;

/// The dibit complement: a whole-word exclusive-or with this swaps every symbol `d` for `d + 2 mod 4`.
pub const DIBIT_COMPLEMENT: u64 = 0xAAAA_AAAA_AAAA;

/// Which sync pattern a burst carries.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// Base station outbound, voice.
    BsVoice,
    /// Base station outbound, data and control.
    BsData,
    /// Mobile station, voice.
    MsVoice,
    /// Mobile station, data and control.
    MsData,
    /// Mobile station, standalone reverse channel burst.
    MsReverseChannel,
    /// The reserved pattern, for future use.
    Reserved,
}

impl Kind {
    /// Every kind, in the order of the standard's table.
    pub const ALL: [Kind; 6] = [
        Kind::BsVoice,
        Kind::BsData,
        Kind::MsVoice,
        Kind::MsData,
        Kind::MsReverseChannel,
        Kind::Reserved,
    ];

    /// The 48-bit pattern, its most significant bit sent first.
    ///
    /// ETSI TS 102 361-1 §9.1.1 (table 9.2), `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.
    pub const fn pattern(self) -> u64 {
        match self {
            Kind::BsVoice => 0x755F_D7DF_75F7,
            Kind::BsData => 0xDFF5_7D75_DF5D,
            Kind::MsVoice => 0x7F7D_5DD5_7DFD,
            Kind::MsData => 0xD5D7_F77F_D757,
            Kind::MsReverseChannel => 0x77D5_5F7D_FD77,
            Kind::Reserved => 0xDD7F_F5D7_57DD,
        }
    }

    /// Voice or data/control: what the payload halves hold.
    pub const fn is_voice(self) -> bool {
        matches!(self, Kind::BsVoice | Kind::MsVoice)
    }

    /// Whether the pattern belongs to a base station's outbound bursts (the reverse channel one does not).
    pub const fn is_outbound(self) -> bool {
        matches!(self, Kind::BsVoice | Kind::BsData)
    }

    /// A short name for logs.
    pub const fn name(self) -> &'static str {
        match self {
            Kind::BsVoice => "BS voice",
            Kind::BsData => "BS data",
            Kind::MsVoice => "MS voice",
            Kind::MsData => "MS data",
            Kind::MsReverseChannel => "MS RC",
            Kind::Reserved => "reserved",
        }
    }

    /// The kind from a 3-bit index, as [`Kind::ALL`] orders them.
    pub const fn from_index(i: usize) -> Option<Kind> {
        if i < Kind::ALL.len() {
            Some(Kind::ALL[i])
        } else {
            None
        }
    }
}

/// A sync match: which pattern, how many of its bits were wrong, and whether the stream was inverted.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Hit {
    /// The pattern that matched (in the stream's own sense).
    pub kind: Kind,
    /// How many of the 48 bits did not match.
    pub errors: u8,
    /// The window had to be dibit-complemented first: the stream is inverted, so what was sent was this pattern's
    /// complement — a voice sync arrives as its data twin, which only the payload can settle.
    pub inverted: bool,
    /// Position of the window's first bit in the stream (the sync's first bit).
    pub at: u64,
}

/// The best match for a 48-bit window, at most `max_errors` wrong bits, in either sense.
///
/// `window` holds the 48 bits with the first one received in bit 47. On a tie the uninverted match wins, and then the
/// pattern that comes first in [`Kind::ALL`].
pub fn best(window: u64, max_errors: u8) -> Option<Hit> {
    let mut best: Option<(Kind, u8, bool)> = None;
    for kind in Kind::ALL {
        for inverted in [false, true] {
            let pattern = if inverted {
                kind.pattern() ^ DIBIT_COMPLEMENT
            } else {
                kind.pattern()
            };
            let e = (window ^ pattern).count_ones() as u8;
            if e <= max_errors
                && best.is_none_or(|(_, be, bi)| e < be || (e == be && bi && !inverted))
            {
                best = Some((kind, e, inverted));
            }
        }
    }
    best.map(|(kind, errors, inverted)| Hit {
        kind,
        errors,
        inverted,
        at: 0,
    })
}

/// Check a window against one expected pattern, in the stream's sense or inverted. There is no stream here, so the
/// hit's `at` is 0; use [`SyncDetector`] or [`find`] to locate one.
pub fn expect(window: u64, kind: Kind, max_errors: u8) -> Option<Hit> {
    let mut best: Option<(u8, bool)> = None;
    for inverted in [false, true] {
        let pattern = if inverted {
            kind.pattern() ^ DIBIT_COMPLEMENT
        } else {
            kind.pattern()
        };
        let e = (window ^ pattern).count_ones() as u8;
        if e <= max_errors && best.is_none_or(|(be, bi)| e < be || (e == be && bi && !inverted)) {
            best = Some((e, inverted));
        }
    }
    best.map(|(errors, inverted)| Hit {
        kind,
        errors,
        inverted,
        at: 0,
    })
}

/// The 48 bits of a pattern as a bit string, for placing in a burst.
pub fn pattern_bits(kind: Kind) -> [u8; BITS / 8] {
    let p = kind.pattern();
    let mut out = [0u8; BITS / 8];
    for (i, b) in out.iter_mut().enumerate() {
        *b = (p >> (40 - 8 * i)) as u8;
    }
    out
}

/// Looks for sync patterns in a stream of bits, one bit at a time.
///
/// It keeps the last 48 bits and reports every window that matches within `max_errors`, so a caller pushing a
/// demodulated burst stream gets a hit at each sync it contains with the stream position of its first bit. Positions
/// count bits from the first one pushed.
pub struct SyncDetector {
    window: u64,
    filled: u8,
    max_errors: u8,
    pos: u64,
}

impl SyncDetector {
    /// A detector that accepts up to `max_errors` wrong bits in 48 (4 is a good default: the patterns are 12 bits
    /// apart, and 4 of 48 wrong bits happens in noise about once in 10^9 windows).
    pub const fn new(max_errors: u8) -> Self {
        SyncDetector {
            window: 0,
            filled: 0,
            max_errors: if max_errors > BITS as u8 {
                BITS as u8
            } else {
                max_errors
            },
            pos: 0,
        }
    }

    /// Feed one bit; `Some(hit)` when the window ending here is a sync. The hit's `at` is the position of the sync's
    /// first bit, so the burst centre is 24 bits after it (the pattern is centred on the burst).
    pub fn push(&mut self, bit: bool) -> Option<Hit> {
        self.window = ((self.window << 1) | bit as u64) & 0xFFFF_FFFF_FFFF;
        self.pos += 1;
        if self.filled < BITS as u8 {
            self.filled += 1;
        }
        if (self.filled as usize) < BITS {
            return None;
        }
        let mut hit = best(self.window, self.max_errors)?;
        hit.at = self.pos - BITS as u64;
        Some(hit)
    }

    /// Forget the bits so far (the position counter keeps counting, so `at` stays a stream position); nothing matches
    /// again until 48 more bits have arrived.
    pub fn reset(&mut self) {
        self.window = 0;
        self.filled = 0;
    }

    /// The window as it stands, the first bit received in bit 47.
    pub const fn window(&self) -> u64 {
        self.window
    }
}

/// The first sync in `bits`, searching from the start: its bit position in `bits` and the hit.
pub fn find(bits: Bits<'_>, max_errors: u8) -> Option<(usize, Hit)> {
    let mut d = SyncDetector::new(max_errors);
    for i in 0..bits.len() {
        if let Some(hit) = d.push(bits.get(i)) {
            return Some((hit.at as usize, hit));
        }
    }
    None
}
