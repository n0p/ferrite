//! DMR per-channel settings (chapter 28b, DMR-1): the ten-byte record the flash table holds for each channel.
//!
//! The record: the channel number, little-endian (2) · a byte with the colour code in bits 3:0 and the timeslot in
//! bit 4 (clear TS1, set TS2), bits 7:5 reserved, zero · the talkgroup, 24 bits, little-endian (3) · three bytes
//! reserved, zero · and the tenth byte reserved too, zero: the fields make nine, and the record is ten.

use ferrite_ui::text::Buf;

/// The length of one DMR channel record.
pub const DMR_CH_LEN: usize = 10;
/// DMR channel slots 0 to this - 1 (the channel region's 64 sectors of 63).
pub const DMR_CHANNELS: u16 = 4032;
/// The length of one DMR contact or talkgroup record.
pub const DMR_CONTACT_LEN: usize = 20;
/// The most DMR contacts and talkgroups.
pub const DMR_CONTACTS: u16 = 256;
/// A contact or talkgroup name's most characters.
pub const DMR_CONTACT_NAME_MAX: usize = 16;

/// The bit of the record's third byte that says TS2 (clear: TS1).
pub const DMR_TS2: u8 = 1 << 4;
/// A talkgroup's most: 24 bits.
pub const DMR_TG_MAX: u32 = 0x00FF_FFFF;
/// A contact or talkgroup ID's most: 24 bits.
pub const DMR_CONTACT_ID_MAX: u32 = 0x00FF_FFFF;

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

/// A DMR contact or talkgroup (chapter 28b, DMR-1): kind 0 is a private contact, 1 a talkgroup; the 24-bit
/// subscriber or group ID; the name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DmrContact {
    /// 0 a private contact, 1 a talkgroup.
    pub kind: u8,
    /// The 24-bit subscriber or group ID.
    pub id: u32,
    /// The name, 1 to 16 printable ASCII characters.
    pub name: Buf<DMR_CONTACT_NAME_MAX>,
}

impl DmrContact {
    /// Checked as the radio keeps one: kind 0 or 1, a 24-bit ID and a name of 1 to 16 printable ASCII characters;
    /// why not, in the radio's words.
    pub fn check(kind: u8, id: u32, name: &[u8]) -> Result<DmrContact, &'static str> {
        if kind > 1 {
            return Err("kind: 0 private, 1 talkgroup");
        }
        if id > DMR_CONTACT_ID_MAX {
            return Err("id: 24 bits");
        }
        if name.is_empty() || name.len() > DMR_CONTACT_NAME_MAX || !name.iter().all(|c| (0x20..0x7F).contains(c)) {
            return Err("name: 1 to 16 printable characters");
        }
        Ok(DmrContact { kind, id, name: Buf::from(name) })
    }
}

/// The record for `c`: the kind, the ID in three little-endian bytes, the name zero-padded to sixteen.
pub fn dmr_contact_encode(c: &DmrContact) -> [u8; DMR_CONTACT_LEN] {
    let mut b = [0u8; DMR_CONTACT_LEN];
    b[0] = c.kind;
    b[1..4].copy_from_slice(&(c.id & DMR_CONTACT_ID_MAX).to_le_bytes()[..3]);
    let n = c.name.as_bytes();
    let k = n.len().min(DMR_CONTACT_NAME_MAX);
    b[4..4 + k].copy_from_slice(&n[..k]);
    b
}

/// The contact a record holds; the name runs to the first zero byte.
pub fn dmr_contact_decode(b: &[u8; DMR_CONTACT_LEN]) -> DmrContact {
    let n = b[4..].iter().position(|&c| c == 0).unwrap_or(DMR_CONTACT_NAME_MAX);
    DmrContact {
        kind: b[0],
        id: u32::from_le_bytes([b[1], b[2], b[3], 0]),
        name: Buf::from(&b[4..4 + n]),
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

    /// The DMR contact record is twenty bytes: kind, 24-bit ID little-endian, then the name zero-padded to
    /// sixteen; its fields round trip, and the name of sixteen characters fills the record without a zero.
    #[test]
    fn dmr_contact_record_round_trips() {
        assert_eq!(DMR_CONTACT_LEN, 20);
        for c in [
            DmrContact { kind: 0, id: 0, name: Buf::from(b"A") },
            DmrContact { kind: 1, id: DMR_CONTACT_ID_MAX, name: Buf::from(b"ABCDEFGHIJKLMNOP") },
            DmrContact { kind: 0, id: 123_456, name: Buf::from(b"Alice") },
            DmrContact { kind: 1, id: 9, name: Buf::from(b"Local 9") },
        ] {
            assert_eq!(dmr_contact_decode(&dmr_contact_encode(&c)), c, "{c:?}");
        }
        let c = DmrContact { kind: 1, id: 0x00AB_CDEF, name: Buf::from(b"TG 9") };
        let b = dmr_contact_encode(&c);
        assert_eq!(b[0], 1);
        assert_eq!(b[1..4], [0xEF, 0xCD, 0xAB], "the ID, 24 bits, little-endian");
        assert_eq!(&b[4..8], b"TG 9");
        assert_eq!(b[8..], [0; 12], "zero-padded");
        assert_eq!(dmr_contact_decode(&b), c);
        // The checks speak in the radio's words.
        assert_eq!(DmrContact::check(2, 1, b"x").unwrap_err(), "kind: 0 private, 1 talkgroup");
        assert_eq!(DmrContact::check(0, DMR_CONTACT_ID_MAX + 1, b"x").unwrap_err(), "id: 24 bits");
        assert_eq!(DmrContact::check(0, 1, b"").unwrap_err(), "name: 1 to 16 printable characters");
        assert_eq!(DmrContact::check(0, 1, b"a\x7fb").unwrap_err(), "name: 1 to 16 printable characters");
        assert_eq!(DmrContact::check(0, 1, &[b'a'; 17]).unwrap_err(), "name: 1 to 16 printable characters");
        assert_eq!(DmrContact::check(1, DMR_CONTACT_ID_MAX, b"ABCDEFGHIJKLMNOP").unwrap().kind, 1);
    }
}
