//! DMR per-channel settings (chapter 28b, DMR-1): the ten-byte record the flash table holds for each channel.
//!
//! The record: the channel number, little-endian (2) · a byte with the colour code in bits 3:0 and the timeslot in
//! bit 4 (clear TS1, set TS2), bits 7:5 reserved, zero · the talkgroup, 24 bits, little-endian (3) · three bytes
//! reserved, zero · and the tenth byte reserved too, zero: the fields make nine, and the record is ten.

/// The length of one DMR channel record.
pub const DMR_CH_LEN: usize = 10;
/// DMR channel slots 0 to this - 1 (the channel region's 64 sectors of 63).
pub const DMR_CHANNELS: u16 = 4032;

/// The bit of the record's third byte that says TS2 (clear: TS1).
pub const DMR_TS2: u8 = 1 << 4;
/// A talkgroup's most: 24 bits.
pub const DMR_TG_MAX: u32 = 0x00FF_FFFF;

/// A DMR channel's settings, as its [`DMR_CH_LEN`]-byte record holds them (the radio's own ID is a setting, not
/// this: [`crate::settings::Settings::dmr_id`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DmrChannel {
    /// The channel number the record belongs to (a channel record's number, 0-3999; the table has 4,032 places).
    pub num: u16,
    /// Colour code, 0-15: the one every burst of the channel carries.
    pub cc: u8,
    /// Timeslot, 1 or 2 (any other value is stored as TS1).
    pub ts: u8,
    /// The talkgroup called, 24 bits.
    pub tg: u32,
}

impl DmrChannel {
    /// The fields held to what the record can carry: the colour code to four bits, the timeslot to 1 or 2, the
    /// talkgroup to 24 bits.
    pub fn clamped(self) -> DmrChannel {
        DmrChannel { num: self.num, cc: self.cc & 0x0F, ts: if self.ts == 2 { 2 } else { 1 }, tg: self.tg & DMR_TG_MAX }
    }
}

/// The record for `c`: the colour code's low four bits, the timeslot as bit 4 (set for TS2), the talkgroup's low
/// 24 bits; every reserved bit and byte zero.
pub fn dmr_ch_encode(c: &DmrChannel) -> [u8; DMR_CH_LEN] {
    let mut b = [0u8; DMR_CH_LEN];
    b[..2].copy_from_slice(&c.num.to_le_bytes());
    b[2] = (c.cc & 0x0F) | if c.ts == 2 { DMR_TS2 } else { 0 };
    b[3..6].copy_from_slice(&(c.tg & DMR_TG_MAX).to_le_bytes()[..3]);
    b
}

/// The settings a record holds. Its reserved bits and bytes are not read: what a later firmware puts there changes
/// nothing here.
pub fn dmr_ch_decode(b: &[u8; DMR_CH_LEN]) -> DmrChannel {
    DmrChannel {
        num: u16::from_le_bytes([b[0], b[1]]),
        cc: b[2] & 0x0F,
        ts: if b[2] & DMR_TS2 != 0 { 2 } else { 1 },
        tg: u32::from_le_bytes([b[3], b[4], b[5], 0]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The DMR channel record is ten bytes with its fields where the format puts them, and each setting comes back
    /// as it went in, the ends of their ranges too.
    #[test]
    fn dmr_channel_record_round_trips() {
        assert_eq!(DMR_CH_LEN, 10);
        for c in [
            DmrChannel { num: 0, cc: 0, ts: 1, tg: 0 },
            DmrChannel { num: 3999, cc: 15, ts: 2, tg: DMR_TG_MAX },
            DmrChannel { num: 1234, cc: 7, ts: 2, tg: 42 },
            DmrChannel { num: u16::MAX, cc: 1, ts: 1, tg: 1 },
        ] {
            assert_eq!(dmr_ch_decode(&dmr_ch_encode(&c)), c, "{c:?}");
        }
        let c = DmrChannel { num: 0x1234, cc: 0x0A, ts: 2, tg: 0x00AB_CDEF };
        let b = dmr_ch_encode(&c);
        assert_eq!(b[..2], [0x34, 0x12], "the channel number, little-endian");
        assert_eq!(b[2], 0x1A, "colour code 10 in bits 3:0, TS2 in bit 4");
        assert_eq!(b[3..6], [0xEF, 0xCD, 0xAB], "the talkgroup, 24 bits, little-endian");
        assert_eq!(b[6..], [0; 4], "reserved, and the tenth byte, zero");
        let mut t = c;
        t.ts = 1;
        assert_eq!(dmr_ch_encode(&t)[2], 0x0A, "TS1: bit 4 clear");
        assert_eq!(dmr_ch_decode(&b), c);
    }

    /// The record's reserved bits and bytes go out zero; a record holding something in them (a later firmware's)
    /// still reads, its own fields unchanged, and is written back canonical.
    #[test]
    fn dmr_channel_record_reserved_values() {
        let c = DmrChannel { num: 7, cc: 3, ts: 2, tg: 0x00C0_FFEE };
        let b = dmr_ch_encode(&c);
        assert_eq!(b[2] & 0xE0, 0, "bits 7:5, reserved");
        let mut odd = b;
        odd[2] |= 0xE0;
        odd[6..].fill(0x5A);
        assert_eq!(dmr_ch_decode(&odd), c, "reserved bits and bytes: not read");
        assert_eq!(dmr_ch_encode(&dmr_ch_decode(&odd)), b, "written back zero");
        let wide = DmrChannel { num: 7, cc: 0xFF, ts: 3, tg: u32::MAX };
        assert_eq!(dmr_ch_decode(&dmr_ch_encode(&wide)), DmrChannel { num: 7, cc: 15, ts: 1, tg: DMR_TG_MAX });
        assert_eq!(wide.clamped(), DmrChannel { num: 7, cc: 15, ts: 1, tg: DMR_TG_MAX });
    }
}
