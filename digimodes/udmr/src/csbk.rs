//! Control Signalling Blocks: the 96-bit control messages a data burst carries — unit-to-unit (P2P) call set-up
//! and answers, the base station's broadcast activation, preambles and negative acknowledgements.
//!
//! A CSBK is 96 bits: last block, protect flag, six-bit opcode, eight-bit feature set ID, 64 bits of opcode-specific
//! data and a CRC-CCITT over the first 80, exclusive-ored with the CSBK mask 0xA5A5 (so a PDU read as the wrong data
//! type fails its CRC). It travels in a data burst whose Slot Type says "CSBK" and carries the colour code — that is
//! where the colour check belongs, and [`Csbk::to_burst`] / [`Csbk::from_burst`] do both ends of it.
//!
//! PDUs and opcodes: ETSI TS 102 361-1 §9.1.8 (table 9.9) and §B.3.12 (table B.21) for the CRC and mask;
//! ETSI TS 102 361-2 §7.1.2 (tables 7.5a to 7.7) and annex B.2 (table B.2) for the opcodes and field layouts,
//! `https://www.etsi.org/deliver/etsi_ts/102300_102399/10236102/02.05.01_60/ts_10236102v020501p.pdf`.

use crate::bits::{BitBuf, BitReader, Bits};
use crate::burst::Burst;
use crate::crc::{self, mask};
use crate::slot::DataType;
use crate::slot::SlotType;
use crate::sync::Kind;
use crate::Error;

/// Bits in a CSBK PDU, CRC included.
pub const BITS: usize = 96;

/// Bytes a CSBK fills.
pub const BYTES: usize = BITS / 8;

/// Bits before the CRC: what the CRC covers.
pub const DATA_BITS: usize = BITS - 16;

/// The feature set ID of the services in TS 102 361-2: the standardised feature set.
/// ETSI TS 102 361-2 §9.3.5 / TS 102 361-1 §9.3.5 (table 9.21), `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.
pub const FID_STANDARD: u8 = 0x00;

/// A CSBK opcode.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Opcode {
    /// Unit to unit voice service request: a mobile asks another to take a call (the P2P set-up).
    UuVoiceRequest,
    /// Unit to unit voice service answer response: the called unit accepts or denies.
    UuVoiceAnswer,
    /// Channel timing CSBK, for direct mode timing distribution.
    ChannelTiming,
    /// Negative acknowledgement response.
    Nack,
    /// Base station outbound activation: the broadcast that wakes every unit on the channel.
    BsOutboundActivation,
    /// Preamble CSBK: a run of these precedes a data or CSBK message for scanning receivers.
    Preamble,
    /// An opcode this crate does not decode; the raw six bits are kept.
    Other(u8),
}

impl Opcode {
    /// The six bits.
    /// ETSI TS 102 361-2 annex B.2 (table B.2), `https://www.etsi.org/deliver/etsi_ts/102300_102399/10236102/02.05.01_60/ts_10236102v020501p.pdf`.
    pub const fn bits(self) -> u8 {
        match self {
            Opcode::UuVoiceRequest => 0b000100,
            Opcode::UuVoiceAnswer => 0b000101,
            Opcode::ChannelTiming => 0b000111,
            Opcode::Nack => 0b100110,
            Opcode::BsOutboundActivation => 0b111000,
            Opcode::Preamble => 0b111101,
            Opcode::Other(v) => v & 0x3F,
        }
    }

    /// From the six bits.
    pub const fn from_bits(b: u8) -> Opcode {
        match b & 0x3F {
            0b000100 => Opcode::UuVoiceRequest,
            0b000101 => Opcode::UuVoiceAnswer,
            0b000111 => Opcode::ChannelTiming,
            0b100110 => Opcode::Nack,
            0b111000 => Opcode::BsOutboundActivation,
            0b111101 => Opcode::Preamble,
            v => Opcode::Other(v),
        }
    }
}

/// The eight-bit service options field of a unit-to-unit call (emergency, broadcast, OVCM, priority).
/// ETSI TS 102 361-2 §7.2.1 (table 7.11), `https://www.etsi.org/deliver/etsi_ts/102300_102399/10236102/02.05.01_60/ts_10236102v020501p.pdf`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct ServiceOptions {
    /// Emergency call.
    pub emergency: bool,
    /// Broadcast service (group calls only).
    pub broadcast: bool,
    /// Open voice call mode.
    pub ovcm: bool,
    /// Priority level, 0 (none) to 3 (highest).
    pub priority: u8,
}

impl ServiceOptions {
    /// The eight bits: emergency, privacy, two reserved, broadcast, OVCM, two priority bits.
    pub const fn bits(self) -> u8 {
        (self.emergency as u8) << 7
            | (self.broadcast as u8) << 3
            | (self.ovcm as u8) << 2
            | (self.priority & 3)
    }

    /// From the eight bits.
    pub const fn from_bits(b: u8) -> Self {
        ServiceOptions {
            emergency: b & 0x80 != 0,
            broadcast: b & 0x08 != 0,
            ovcm: b & 0x04 != 0,
            priority: b & 3,
        }
    }
}

/// The answer in a unit-to-unit answer response.
/// ETSI TS 102 361-2 §7.2.2 (table 7.12), `https://www.etsi.org/deliver/etsi_ts/102300_102399/10236102/02.05.01_60/ts_10236102v020501p.pdf`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Answer {
    /// The call may proceed (0x20).
    Proceed,
    /// The called unit refuses (0x21).
    Deny,
}

impl Answer {
    /// The eight bits.
    pub const fn bits(self) -> u8 {
        match self {
            Answer::Proceed => 0x20,
            Answer::Deny => 0x21,
        }
    }

    /// From the eight bits; anything else is not an answer this crate knows.
    pub const fn from_bits(b: u8) -> Option<Answer> {
        match b {
            0x20 => Some(Answer::Proceed),
            0x21 => Some(Answer::Deny),
            _ => None,
        }
    }
}

/// A decoded CSBK.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pdu {
    /// Unit to unit voice service request: `target` is the called unit, `source` the caller.
    UuVoiceRequest {
        /// Service options of the call.
        service: ServiceOptions,
        /// Called unit's address.
        target: u32,
        /// Calling unit's address.
        source: u32,
    },
    /// Unit to unit voice service answer: the called unit's reply.
    UuVoiceAnswer {
        /// Service options, echoed from the request.
        service: ServiceOptions,
        /// Accept or deny.
        answer: Answer,
        /// Address of the unit that asked.
        target: u32,
        /// Address of the unit answering.
        source: u32,
    },
    /// Base station outbound activation, broadcast to every unit on the channel.
    BsOutboundActivation {
        /// The base station's address.
        bs: u32,
        /// The source address (the base station or the console behind it).
        source: u32,
    },
    /// Preamble CSBK: how many blocks follow and for whom.
    Preamble {
        /// The preamble introduces a CSBK (true) or data (false).
        data: bool,
        /// The target address is a group (true) or an individual (false).
        group: bool,
        /// CSBK blocks to follow.
        blocks: u8,
        /// Target address.
        target: u32,
        /// Source address.
        source: u32,
    },
    /// Negative acknowledgement: which service failed and why.
    Nack {
        /// The source is a base station (false) or a mobile (true).
        source_is_ms: bool,
        /// The service the answer refers to (a CSBK opcode).
        service: u8,
        /// Why it was refused.
        reason: u8,
        /// Address of the unit that asked.
        target: u32,
        /// Address of the unit that refused.
        source: u32,
    },
    /// An opcode this crate keeps but does not interpret: the 64 data bits as they came.
    Unknown {
        /// Opcode.
        opcode: u8,
        /// Feature set ID.
        fid: u8,
        /// The 64 data bits, most significant byte first.
        data: [u8; 8],
    },
}

/// A CSBK: its last-block flag and its PDU.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Csbk {
    /// The last block flag. A CSBK has it set — table 9.9 says "this bit shall be set to 1" — and a block with it
    /// clear is a multi-block control fragment (table 9.43), which this crate does not decode.
    pub last: bool,
    /// The PDU.
    pub pdu: Pdu,
}

impl Csbk {
    /// A single-block CSBK.
    pub const fn new(pdu: Pdu) -> Self {
        Csbk { last: true, pdu }
    }

    /// The opcode of the PDU.
    pub const fn opcode(&self) -> Opcode {
        match self.pdu {
            Pdu::UuVoiceRequest { .. } => Opcode::UuVoiceRequest,
            Pdu::UuVoiceAnswer { .. } => Opcode::UuVoiceAnswer,
            Pdu::BsOutboundActivation { .. } => Opcode::BsOutboundActivation,
            Pdu::Preamble { .. } => Opcode::Preamble,
            Pdu::Nack { .. } => Opcode::Nack,
            Pdu::Unknown { opcode, .. } => Opcode::Other(opcode),
        }
    }

    /// The 80 bits before the CRC: flag, opcode, feature set ID and the opcode's data.
    fn body(&self) -> BitBuf<{ DATA_BITS / 8 }> {
        let fid = match self.pdu {
            Pdu::Unknown { fid, .. } => fid,
            _ => FID_STANDARD,
        };
        let mut b = BitBuf::new();
        b.push(self.last);
        b.push(false); // protect flag: reserved, sent as 0
        b.push_bits(self.opcode().bits() as u64, 6);
        b.push_bits(fid as u64, 8);
        match self.pdu {
            Pdu::UuVoiceRequest {
                service,
                target,
                source,
            } => {
                b.push_bits(service.bits() as u64, 8);
                b.push_bits(0, 8); // reserved
                b.push_bits(target as u64, 24);
                b.push_bits(source as u64, 24);
            }
            Pdu::UuVoiceAnswer {
                service,
                answer,
                target,
                source,
            } => {
                b.push_bits(service.bits() as u64, 8);
                b.push_bits(answer.bits() as u64, 8);
                b.push_bits(target as u64, 24);
                b.push_bits(source as u64, 24);
            }
            Pdu::BsOutboundActivation { bs, source } => {
                b.push_bits(0, 16); // reserved
                b.push_bits(bs as u64, 24);
                b.push_bits(source as u64, 24);
            }
            Pdu::Preamble {
                data,
                group,
                blocks,
                target,
                source,
            } => {
                b.push(data);
                b.push(group);
                b.push_bits(0, 6); // reserved
                b.push_bits(blocks as u64, 8);
                b.push_bits(target as u64, 24);
                b.push_bits(source as u64, 24);
            }
            Pdu::Nack {
                source_is_ms,
                service,
                reason,
                target,
                source,
            } => {
                b.push(true); // additional information field present
                b.push(source_is_ms);
                b.push_bits(service as u64, 6);
                b.push_bits(reason as u64, 8);
                b.push_bits(source as u64, 24);
                b.push_bits(target as u64, 24);
            }
            Pdu::Unknown { data, .. } => {
                for byte in data {
                    b.push_bits(byte as u64, 8);
                }
            }
        }
        b
    }

    /// The 96 bits with the CRC and its mask, in transmission order.
    pub fn to_bits(&self) -> BitBuf<BYTES> {
        let b = self.body();
        let crc = crc::crc16_ccitt(b.bits()) ^ mask::CSBK;
        let mut out = BitBuf::new();
        out.push_slice(b.bits());
        out.push_bits(crc as u64, 16);
        out
    }

    /// The bytes of [`Csbk::to_bits`].
    pub fn to_bytes(&self) -> [u8; BYTES] {
        *self.to_bits().raw()
    }

    /// Read a CSBK, checking its CRC and the block flags: the PDU, and nothing else — a CSBK has no colour code of
    /// its own (see [`Csbk::from_burst`]).
    pub fn parse(bits: Bits<'_>) -> Result<Self, Error> {
        if bits.len() != BITS {
            return Err(Error::Length);
        }
        let mut body = BitReader::new(bits.slice(0, DATA_BITS).ok_or(Error::Length)?);
        let last = body.read_bool().ok_or(Error::Length)?;
        let protect = body.read_bool().ok_or(Error::Length)?;
        let opcode = body.read(6).ok_or(Error::Length)? as u8;
        let fid = body.read(8).ok_or(Error::Length)? as u8;
        let d1 = body.read(8).ok_or(Error::Length)? as u8;
        let d2 = body.read(8).ok_or(Error::Length)? as u8;
        let a = body.read(24).ok_or(Error::Length)? as u32;
        let b = body.read(24).ok_or(Error::Length)? as u32;
        if protect {
            return Err(Error::Reserved);
        }
        let mut data = [0u8; 8];
        data[0] = d1;
        data[1] = d2;
        data[2..5].copy_from_slice(&a.to_be_bytes()[1..]);
        data[5..8].copy_from_slice(&b.to_be_bytes()[1..]);
        let opcode = Opcode::from_bits(opcode);
        // The CRC covers the 80 bits before it, exclusive-ored with the CSBK mask.
        let want = crc::crc16_ccitt(bits.slice(0, DATA_BITS).ok_or(Error::Length)?) ^ mask::CSBK;
        if want != bits.get_bits(DATA_BITS, 16).ok_or(Error::Length)? as u16 {
            return Err(Error::Crc);
        }
        if !last {
            // Not a CSBK: the last-block flag clear means a multi-block control header or continuation (table 9.43).
            return Err(Error::Mismatch);
        }
        if fid != FID_STANDARD {
            // A manufacturer's feature set redefines the PDU; keep it as it came.
            return Ok(Csbk {
                last,
                pdu: Pdu::Unknown {
                    opcode: opcode.bits(),
                    fid,
                    data,
                },
            });
        }
        let pdu = match opcode {
            Opcode::UuVoiceRequest => Pdu::UuVoiceRequest {
                service: ServiceOptions::from_bits(d1),
                target: a,
                source: b,
            },
            Opcode::UuVoiceAnswer => Pdu::UuVoiceAnswer {
                service: ServiceOptions::from_bits(d1),
                answer: Answer::from_bits(d2).ok_or(Error::Reserved)?,
                target: a,
                source: b,
            },
            Opcode::BsOutboundActivation => Pdu::BsOutboundActivation { bs: a, source: b },
            Opcode::Preamble => Pdu::Preamble {
                data: d1 & 0x80 != 0,
                group: d1 & 0x40 != 0,
                blocks: d2,
                target: a,
                source: b,
            },
            Opcode::Nack => Pdu::Nack {
                source_is_ms: d1 & 0x40 != 0,
                service: d1 & 0x3F,
                reason: d2,
                target: b,
                source: a,
            },
            _ => Pdu::Unknown {
                opcode: opcode.bits(),
                fid,
                data,
            },
        };
        Ok(Csbk { last, pdu })
    }

    /// Read a CSBK from its bytes.
    pub fn from_bytes(b: &[u8; BYTES]) -> Result<Self, Error> {
        Csbk::parse(Bits::full(b))
    }

    /// A burst carrying this CSBK: Slot Type "CSBK" with `cc`, BPTC(196,96), and `sync` in the centre (a data sync).
    pub fn to_burst(&self, cc: u8, sync: Kind) -> Result<Burst, Error> {
        Burst::data_pdu(&self.to_bytes(), &SlotType::new(cc, DataType::Csbk), sync)
    }

    /// Read the CSBK out of a burst: checks the Slot Type says CSBK, that the colour code is the expected one when
    /// `cc` is given, and the PDU's CRC.
    pub fn from_burst(burst: &Burst, cc: Option<u8>) -> Result<Self, Error> {
        let (slot, _) = burst.slot_type()?;
        if slot.data_type != DataType::Csbk {
            return Err(Error::Mismatch);
        }
        if let Some(cc) = cc {
            if slot.cc != cc & 0x0F {
                return Err(Error::Mismatch);
            }
        }
        let (pdu, _) = burst.pdu()?;
        Csbk::from_bytes(&pdu)
    }
}
