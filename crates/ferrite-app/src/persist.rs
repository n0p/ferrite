//! What survives a power cycle, as bytes: the radio-wide settings and the slots (frequencies, VFO settings, the
//! channel each is on, watch and Battery Save). Each type writes its fields in a fixed order, little-endian, so
//! the format doesn't depend on the compiler's struct layout; a reader that runs out of bytes leaves the rest at
//! their current values (the defaults), so a record from an older firmware that had fewer fields still loads
//! (a version change migrates what it can). Values are not trusted: everything that indexes a table is taken
//! modulo or checked where it is used, as for a fresh setting.
//!
//! The storage crate streams these through its own sink and source, so no buffer of the whole record exists.

use crate::chan::ChannelStore;
use crate::screens::hf::HfMem;
use crate::settings::{Settings, Text};
use crate::slot::SlotCfg;
use crate::{App, SLOTS};
use ferrite_core::msg::{RadioCmd, XbCfg};

/// Where bytes go (a CRC, a flash page buffer, a test vector).
pub trait Sink {
    fn put(&mut self, b: &[u8]);
}

/// Where bytes come from. `take` fills `out` and returns true, or returns false (and leaves `out`) when fewer
/// bytes are left.
pub trait Source {
    fn take(&mut self, out: &mut [u8]) -> bool;
}

/// A type that saves and loads itself, field by field.
pub trait Persist {
    fn save(&self, s: &mut dyn Sink);
    fn load(&mut self, r: &mut dyn Source);
}

macro_rules! int {
    ($($t:ty),*) => {$(
        impl Persist for $t {
            fn save(&self, s: &mut dyn Sink) {
                s.put(&self.to_le_bytes());
            }
            fn load(&mut self, r: &mut dyn Source) {
                let mut b = [0u8; core::mem::size_of::<$t>()];
                if r.take(&mut b) {
                    *self = <$t>::from_le_bytes(b);
                }
            }
        }
    )*};
}
int!(u8, i8, u16, i16, u32, i32);

impl Persist for bool {
    fn save(&self, s: &mut dyn Sink) {
        s.put(&[*self as u8]);
    }
    fn load(&mut self, r: &mut dyn Source) {
        let mut b = [0u8];
        if r.take(&mut b) {
            *self = b[0] != 0;
        }
    }
}

/// A channel number or none: 0xFFFF is none.
impl Persist for Option<u16> {
    fn save(&self, s: &mut dyn Sink) {
        self.unwrap_or(0xFFFF).save(s);
    }
    fn load(&mut self, r: &mut dyn Source) {
        let mut v = self.unwrap_or(0xFFFF);
        v.load(r);
        *self = (v != 0xFFFF).then_some(v);
    }
}

impl<T: Persist, const N: usize> Persist for [T; N] {
    fn save(&self, s: &mut dyn Sink) {
        self.iter().for_each(|x| x.save(s));
    }
    fn load(&mut self, r: &mut dyn Source) {
        self.iter_mut().for_each(|x| x.load(r));
    }
}

impl<const N: usize> Persist for Text<N> {
    fn save(&self, s: &mut dyn Sink) {
        s.put(&self.0);
    }
    fn load(&mut self, r: &mut dyn Source) {
        let mut b = [0u8; N];
        if r.take(&mut b) {
            self.0 = b;
        }
    }
}

/// `persist!(Type { field, ... })`: saves and loads the fields in this order. New fields go at the end only.
macro_rules! persist {
    // Booleans after the fields share one byte, bit 0 first, each stored as "differs from the type's DEFAULT": a
    // record from before a flag joined reads the old byte (one bool, 0 or 1) as the first flag, and the flags it
    // didn't have read 0, their defaults.
    // Fields in `then` come after the flag byte, so an older record's flag byte stays where it was.
    ($t:ty { $($f:ident),* $(,)? } bits { $($b:ident),* $(,)? } $(then { $($g:ident),* $(,)? })?) => {
        impl Persist for $t {
            fn save(&self, s: &mut dyn Sink) {
                $(self.$f.save(s);)*
                let d = <$t>::DEFAULT;
                let mut v = 0u8;
                let mut _i = 0;
                $(v |= ((self.$b != d.$b) as u8) << _i; _i += 1;)*
                v.save(s);
                $($(self.$g.save(s);)*)?
            }
            fn load(&mut self, r: &mut dyn Source) {
                $(self.$f.load(r);)*
                let d = <$t>::DEFAULT;
                let mut v = 0u8;
                let mut _i = 0;
                $(v |= ((self.$b != d.$b) as u8) << _i; _i += 1;)*
                v.load(r);
                let mut _i = 0;
                $(self.$b = d.$b ^ (v >> _i & 1 != 0); _i += 1;)*
                $($(self.$g.load(r);)*)?
            }
        }
    };
    ($t:ty { $($f:ident),* $(,)? }) => {
        impl Persist for $t {
            fn save(&self, s: &mut dyn Sink) {
                $(self.$f.save(s);)*
            }
            fn load(&mut self, r: &mut dyn Source) {
                $(self.$f.load(r);)*
            }
        }
    };
}

persist!(crate::data::Pos { lat, lon });
persist!(XbCfg { side1, side2, power, timeout_10s, hang_ds, flags });
persist!(HfMem { freq, mode, step, bw, agc, lna, bfo, recent, bands, band_bfo });
/// A slot's settings. Split rides in the reverse byte (bit 0 reverse, bit 1 split) so the record keeps its
/// length and older records (0 or 1 there) read as not split.
impl Persist for SlotCfg {
    fn save(&self, s: &mut dyn Sink) {
        self.mode.save(s);
        self.narrow.save(s);
        self.rx_tone.save(s);
        self.tx_tone.save(s);
        self.offset.save(s);
        self.power.save(s);
        self.step.save(s);
        self.squelch.save(s);
        self.busy.save(s);
        (self.reverse as u8 | (self.split as u8) << 1).save(s);
    }
    fn load(&mut self, r: &mut dyn Source) {
        self.mode.load(r);
        self.narrow.load(r);
        self.rx_tone.load(r);
        self.tx_tone.load(r);
        self.offset.load(r);
        self.power.load(r);
        self.step.load(r);
        self.squelch.load(r);
        self.busy.load(r);
        let mut f = self.reverse as u8 | (self.split as u8) << 1;
        f.load(r);
        (self.reverse, self.split) = (f & 1 != 0, f & 2 != 0);
        self.fold_bw(); // VFO-20: a saved FM + narrow reads as NFM
    }
}

/// The settings record's fields, in their order: `$m!(Type { ... } bits { ... } then { ... })`. One list for the
/// table the radio saves and loads by ([`SETTINGS`]) and, in the tests, the field-by-field [`persist!`] it replaced.
macro_rules! settings_fields {
    ($m:ident, $t:ty) => {
        $m! { $t {
            callsign, owner, boot_card, region, extend_tx, extend_warned, tz, clock, clock_gps, units,
            layout, theme, pin_mode, pin, pin_len, pin_misses, pin_wait, bt, same, fm_freq, fm_step,
            fm_agc, fm_monitor, setup_done, home_ch, xb, hf, cable_port, coord_fmt, fixed_on, fixed,
            fixed_alt, same_codes, scope_bars, scope_step, scope_dwell, scope_trig, scope_line, scope_wf,
            scope_mode, spare_colour, aprs_mode, predictive, lpm, lpm_below, spare_tokens, backlight,
            keypad_light, leds, auto_off, auto_lock, dtmf_sidetone, arrival_tone,
        } bits {
            show_hidden, chan_only, cable_log, aprs_fixed, scan_tx, acars_text, pocsag_named,
        } then {
            pon, pon_text, tone_level, scan_resume, scan_prio, tail_mode, tail_phase, end_tone, dtmf_ms,
            dtmf_delay, cw_id, gps, gps_rxtx, arrival, kiss_port, pocsag_on, pocsag_freq, pocsag_cap,
            popups, key_beep, beep_vol, alert_tones, vox, vox_level, vox_tail, fm_sleep, brightness,
            brightness_night, tx_light, wake_on, spare_temp, mic_gain, tx_timeout, menu_timeout,
            pause_time, spare_lock, busy_default, smeter_dbm, ch_display, scan_down, scan_return_hit,
            msg_vol, mcu_fixed, sq_chip_old, aprs_mute, dtmf_rx, aprs_share, local, sat_min_el,
            decode_log, sq_soft, tracker, kiss_via, mic_v2, pocsag_fast, acars_freq, resume_tool,
            theme_color, air_freq, email_more, permit_on, permit_hz, permit_ms, ptt_b, dim, dim_off,
            tx_hpf, preemph, rx_hpf, deemph, dmr_id, dmr_cc, dmr_ts, dmr_tg, m17_dst,
            dmr_to_kind, dmr_to_idx,
        } }
    };
}

impl Persist for Settings {
    fn save(&self, s: &mut dyn Sink) {
        // SAFETY: SETTINGS is Settings' own table (built by `fields!` from its fields, each by `offset_of!`).
        unsafe { table_save((self as *const Settings).cast(), (&Settings::DEFAULT as *const Settings).cast(), &SETTINGS, s) }
    }
    fn load(&mut self, r: &mut dyn Source) {
        // SAFETY: as in `save`.
        unsafe { table_load((self as *mut Settings).cast(), (&Settings::DEFAULT as *const Settings).cast(), &SETTINGS, r) }
    }
}

// ---- Persisting by a table (ferrite#470: the settings' ~130 fields saved and loaded by one loop, not by code per
// field: about 3 KB less) ----

/// One field of a table: where it is in its struct and how it is stored. `code` is the kind (top 3 bits) and the
/// size of one element in bytes, or for [`K_SUB`] the nested struct's index in [`SUBS`] (low 5 bits); `n` is the
/// number of elements (an array's length, 1 for a plain field), or for [`K_FLAGS`] the bools after it in the table.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Field {
    off: u16,
    code: u8,
    n: u8,
}

/// Little-endian bytes, as `to_le_bytes`: copied as they are in memory (the radio and the hosts are little-endian).
const K_BYTES: u8 = 0;
/// A bool: one byte, 0 or 1; a stored byte loads as `!= 0`.
const K_BOOL: u8 = 1;
/// An `Option<u16>`: 2 bytes, 0xFFFF none (as its [`Persist`]).
const K_OPT16: u8 = 2;
/// A nested struct, by its own table ([`SUBS`]).
const K_SUB: u8 = 3;
/// The flag byte: the `n` bools after it, bit 0 first, each "differs from the type's DEFAULT" (see [`persist!`]).
const K_FLAGS: u8 = 4;
const _: () = assert!(cfg!(target_endian = "little"));

/// A type a table can hold, with its [`Field::code`] and element count.
pub(crate) trait Leaf {
    const CODE: u8;
    const N: u8 = 1;
}

macro_rules! leaf {
    ($($t:ty),*) => {$(
        impl Leaf for $t {
            const CODE: u8 = K_BYTES << 5 | core::mem::size_of::<$t>() as u8;
        }
    )*};
}
leaf!(u8, i8, u16, i16, u32, i32);

impl Leaf for bool {
    const CODE: u8 = K_BOOL << 5 | 1;
}

impl Leaf for Option<u16> {
    const CODE: u8 = K_OPT16 << 5 | 2;
}

impl<const N: usize> Leaf for Text<N> {
    const CODE: u8 = {
        assert!(N < 32 && core::mem::size_of::<Text<N>>() == N && core::mem::offset_of!(Text<N>, 0) == 0);
        K_BYTES << 5 | N as u8
    };
}

/// An array: its elements one after another, each loaded on its own (a short record loads the ones it has).
impl<T: Leaf, const N: usize> Leaf for [T; N] {
    const CODE: u8 = {
        // plain bytes or bools only: their stride is their size
        assert!(T::N == 1 && (T::CODE >> 5 == K_BYTES || T::CODE >> 5 == K_BOOL) && N < 256);
        assert!((T::CODE & 31) as usize == core::mem::size_of::<T>());
        T::CODE
    };
    const N: u8 = N as u8;
}

/// The nested structs' tables, each by its index ([`K_SUB`]): their [`Leaf`] and their table made together.
macro_rules! subs {
    ($($i:literal => $t:ty { $($f:ident),* $(,)? }),* $(,)?) => {
        $(impl Leaf for $t {
            const CODE: u8 = K_SUB << 5 | $i;
        })*
        /// The nested structs' tables, by their [`K_SUB`] index.
        #[cfg_attr(target_os = "none", link_section = ".slow_rodata")]
        static SUBS: [&[Field]; [$($i),*].len()] = [$(&[$(field::<$t, _>(|s| &s.$f, core::mem::offset_of!($t, $f))),*]),*];
        const _: () = { let mut k = 0; $(assert!($i == k); k += 1;)* let _ = k; };
    };
}
subs! {
    0 => crate::data::Pos { lat, lon },
    1 => XbCfg { side1, side2, power, timeout_10s, hang_ds, flags },
    2 => HfMem { freq, mode, step, bw, agc, lna, bfo, recent, bands, band_bfo },
}

/// A field of `S` at `off`: its type `T` (from the accessor) gives its kind. Type-checked: the accessor names the
/// same field as the offset (`fields!`).
const fn field<S, T: Leaf>(_: fn(&S) -> &T, off: usize) -> Field {
    assert!(off <= u16::MAX as usize);
    Field { off: off as u16, code: T::CODE, n: T::N }
}

/// A bool of the flag byte.
const fn flag<S>(_: fn(&S) -> &bool, off: usize) -> Field {
    assert!(off <= u16::MAX as usize);
    Field { off: off as u16, code: K_BOOL << 5 | 1, n: 1 }
}

/// The table of `persist!`'s three-part form: the fields, the flag byte and its bools, the fields after it.
macro_rules! fields {
    ($t:ty { $($f:ident),* $(,)? } bits { $($b:ident),* $(,)? } then { $($g:ident),* $(,)? }) => {
        [
            $(field::<$t, _>(|s| &s.$f, core::mem::offset_of!($t, $f)),)*
            Field { off: 0, code: K_FLAGS << 5, n: { let n = [$(stringify!($b)),*].len(); assert!(n <= 8); n as u8 } },
            $(flag::<$t>(|s| &s.$b, core::mem::offset_of!($t, $b)),)*
            $(field::<$t, _>(|s| &s.$g, core::mem::offset_of!($t, $g)),)*
        ]
    };
}

/// The number of entries `fields!` makes.
macro_rules! fields_len {
    ($t:ty { $($f:ident),* $(,)? } bits { $($b:ident),* $(,)? } then { $($g:ident),* $(,)? }) => {
        [$(stringify!($f),)* "flags", $(stringify!($b),)* $(stringify!($g),)*].len()
    };
}

/// The settings record's table. Read only when the settings are saved or loaded: slow flash.
#[cfg_attr(target_os = "none", link_section = ".slow_rodata")]
static SETTINGS: [Field; settings_fields!(fields_len, Settings)] = settings_fields!(fields, Settings);

/// What `persist!` saves, by `t`: the struct at `base`, its type's DEFAULT at `dflt` (for the flag byte).
///
/// # Safety
/// `t` is the table of the struct `base` and `dflt` point to.
#[inline(never)]
unsafe fn table_save(base: *const u8, dflt: *const u8, t: &[Field], s: &mut dyn Sink) {
    let mut i = 0;
    while i < t.len() {
        let f = t[i];
        let (off, size, n) = (f.off as usize, (f.code & 31) as usize, f.n as usize);
        // SAFETY: the table's offsets and kinds are its struct's fields' (`field`, `offset_of!`)
        unsafe {
            match f.code >> 5 {
                K_SUB => table_save(base.add(off), dflt.add(off), SUBS[size], s),
                K_OPT16 => base.add(off).cast::<Option<u16>>().read().save(s),
                K_FLAGS => {
                    let mut v = 0u8;
                    for (j, e) in t[i + 1..i + 1 + n].iter().enumerate() {
                        v |= ((*base.add(e.off as usize) != *dflt.add(e.off as usize)) as u8) << j;
                    }
                    s.put(&[v]);
                    i += n;
                }
                // bytes, and a bool's 0 or 1
                _ => (0..n).for_each(|k| s.put(core::slice::from_raw_parts(base.add(off + k * size), size))),
            }
        }
        i += 1;
    }
}

/// What `persist!` loads, by `t`: each field (each array element) from the bytes it takes; one past the record's
/// end keeps its current value.
///
/// # Safety
/// `t` is the table of the struct `base` and `dflt` point to.
#[inline(never)]
unsafe fn table_load(base: *mut u8, dflt: *const u8, t: &[Field], r: &mut dyn Source) {
    let mut i = 0;
    while i < t.len() {
        let f = t[i];
        let (off, size, n) = (f.off as usize, (f.code & 31) as usize, f.n as usize);
        // SAFETY: the table's offsets and kinds are its struct's fields' (`field`, `offset_of!`); a bool is written
        // 0 or 1 only
        unsafe {
            match f.code >> 5 {
                K_SUB => table_load(base.add(off), dflt.add(off), SUBS[size], r),
                K_OPT16 => {
                    let p = base.add(off).cast::<Option<u16>>();
                    let mut v = p.read();
                    v.load(r);
                    p.write(v);
                }
                K_FLAGS => {
                    let bits = &t[i + 1..i + 1 + n];
                    let mut v = 0u8;
                    for (j, e) in bits.iter().enumerate() {
                        v |= ((*base.add(e.off as usize) != *dflt.add(e.off as usize)) as u8) << j;
                    }
                    v.load(r);
                    for (j, e) in bits.iter().enumerate() {
                        *base.add(e.off as usize) = *dflt.add(e.off as usize) ^ (v >> j & 1);
                    }
                    i += n;
                }
                kind => {
                    let mut b = [0u8; 31];
                    for k in 0..n {
                        if r.take(&mut b[..size]) {
                            if kind == K_BOOL {
                                b[0] = (b[0] != 0) as u8;
                            }
                            core::ptr::copy_nonoverlapping(b.as_ptr(), base.add(off + k * size), size);
                        }
                    }
                }
            }
        }
        i += 1;
    }
}

/// TONE-21: the talk permit's bytes at the settings record's end (0 7 5 7's on/off, then each step's pitch and
/// length): a test that cuts a record to an older one's length cuts these too.
#[cfg(test)]
pub(crate) const PERMIT_BYTES: usize = 1 + 4 * ferrite_core::permit::SLOTS;

/// KEY-7.7, DISP-15.8, DISP-15.9, SND-15: the bytes after the talk permit (0 9 1 4's PTT B, 0 7 4 6's Dim, 0 7 4 7's
/// time, then 0 8 8 6 to 0 8 8 9's four filters), a byte each: a test that cuts a record to an older one's length
/// cuts these too.
#[cfg(test)]
pub(crate) const KEYS_DIM_AF_BYTES: usize = 7;

/// The digital modes' bytes at the settings record's end: the DMR ID (4, 24 bits used), its colour code and
/// timeslot (a byte each), the talkgroup (4, 24 bits used), then M17's destination (10). A test that cuts a record
/// to a version before them cuts these too.
#[cfg(test)]
pub(crate) const DMR_M17_BYTES: usize = 4 + 1 + 1 + 4 + 10;
/// The DMR quick target's bytes at the settings record's end (kind and contact index; its ID is `dmr_tg`): after
/// DMR and M17's.
#[cfg(test)]
pub(crate) const DMR_TARGET_BYTES: usize = 1 + 1;
/// Everything the digital modes added at the record's end, for tests that cut a record to a version before them.
#[cfg(test)]
pub(crate) const DIGI_TAIL_BYTES: usize = DMR_M17_BYTES + DMR_TARGET_BYTES;

/// The format of [`App::save_state`]; a reader of a different one keeps the defaults. 2 (decision 333): a slot's
/// zone is 2 bytes; version 1's one byte (255 no zone, 254 Local) still reads, so a settings record copied over
/// from layout 2 by Console's update keeps its slots.
pub const STATE_VERSION: u8 = 2;

impl App {
    /// The App's part of what survives a power cycle: the active slot, watch, Battery Save and each slot (VFO or
    /// channel mode, its VFO, the VFO's settings and band memories, its zone and position, the channel it is
    /// on). The radio-wide [`Settings`] are saved apart, as the boot screen needs them before the App exists.
    pub fn save_state(&self, s: &mut dyn Sink) {
        STATE_VERSION.save(s);
        (SLOTS as u8).save(s);
        self.active.save(s);
        self.watch.save(s);
        self.bsave.save(s);
        for sl in &self.slots {
            sl.vfo_mode.save(s);
            sl.vfo.save(s);
            sl.cfg.save(s);
            sl.mem.save(s);
            sl.zone.save(s);
            sl.pos.save(s);
            sl.ch.map(|c| c.num).save(s);
        }
    }

    /// The saved state back, at power on before the first draw. A slot on a channel reads that channel from the
    /// store again (edits not saved to it are gone, as on the radio); a channel that no longer exists leaves the
    /// slot on its VFO. Then the radio gets every slot again.
    pub fn restore_state(&mut self, r: &mut dyn Source, store: &impl ChannelStore) {
        let (mut ver, mut n) = (0u8, 0u8);
        ver.load(r);
        n.load(r);
        if !(1..=STATE_VERSION).contains(&ver) || n as usize != SLOTS {
            return;
        }
        // MODE-6.5: everything App::new queued for the Radio task goes again below; its copies would overflow the
        // queue at power-on and push out the settings that matter (the active slot, the watch set, the APRS slot).
        self.out.q = ferrite_core::cmdq::CmdRing::new();
        self.active.load(r);
        self.active %= SLOTS as u8;
        self.watch.load(r);
        self.watch %= 3;
        self.bsave.load(r);
        self.bsave %= 4;
        for sl in &mut self.slots {
            sl.vfo_mode.load(r);
            sl.vfo.load(r);
            sl.cfg.load(r);
            sl.mem.load(r);
            if ver == 1 {
                let mut z = 0u8;
                z.load(r);
                sl.zone = match z {
                    255 => crate::chan::NO_ZONE,
                    254 => crate::local::LOCAL,
                    z => z as crate::chan::ZoneId,
                };
            } else {
                sl.zone.load(r);
            }
            sl.pos.load(r);
            let mut num: Option<u16> = None;
            num.load(r);
            sl.ch = None;
            if let Some((c, pos)) = num.and_then(|n| store.by_num(n)) {
                (sl.ch, sl.zone, sl.pos) = (Some(c), c.zone, pos);
            } else {
                sl.vfo_mode = true;
            }
        }
        for s in 0..SLOTS as u8 {
            self.send_slot(s);
        }
        self.out.push(RadioCmd::Active(self.active));
        self.out.push(RadioCmd::Watch(self.watch_mask()));
        self.send_aprs_slot();
        if self.mute != 0 {
            self.send_mute(); // APRS-15.2: C muted in APRS mode
        }
        self.c_settled();
        self.send_radio_settings();
        self.out.push(RadioCmd::BatterySave(crate::level(self.bsave)));
    }
}

/// A byte slice as a [`Source`] (tests, the simulator).
pub struct SliceSource<'a>(pub &'a [u8]);

impl Source for SliceSource<'_> {
    fn take(&mut self, out: &mut [u8]) -> bool {
        if self.0.len() < out.len() {
            return false;
        }
        let (a, b) = self.0.split_at(out.len());
        out.copy_from_slice(a);
        self.0 = b;
        true
    }
}

/// Counts what is saved (sizing a record before writing it).
pub struct Count(pub usize);

impl Sink for Count {
    fn put(&mut self, b: &[u8]) {
        self.0 += b.len();
    }
}

/// Settings and the slots' state from any bytes (ferrite-fuzzkit).
#[cfg(test)]
mod fuzz;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sample::Sample;

    struct Vec2(std::vec::Vec<u8>);
    impl Sink for Vec2 {
        fn put(&mut self, b: &[u8]) {
            self.0.extend_from_slice(b);
        }
    }

    /// The field-by-field `persist!` the settings' table replaced (ferrite#470), kept as the reference.
    mod old {
        use super::super::*;

        #[derive(Clone, Copy, Debug, PartialEq)]
        pub struct Old(pub Settings);
        impl core::ops::Deref for Old {
            type Target = Settings;
            fn deref(&self) -> &Settings {
                &self.0
            }
        }
        impl core::ops::DerefMut for Old {
            fn deref_mut(&mut self) -> &mut Settings {
                &mut self.0
            }
        }
        impl Old {
            pub const DEFAULT: Old = Old(Settings::DEFAULT);
        }
        settings_fields!(persist, Old);
    }

    fn saved(p: &dyn Persist) -> std::vec::Vec<u8> {
        let mut v = Vec2(std::vec::Vec::new());
        p.save(&mut v);
        v.0
    }

    /// ferrite#470: the settings saved and loaded by their table ([`SETTINGS`]) as by the field-by-field code it
    /// replaced: the same bytes saved, and the same settings loaded from every prefix of a record (an older,
    /// shorter one: what it lacks keeps its value), over the defaults and over settings that differ from them
    /// everywhere, from records of the defaults, of changed settings and of arbitrary bytes (bools as `!= 0`).
    #[test]
    fn the_table_saves_and_loads_as_the_fields_did() {
        let base = saved(&Settings::DEFAULT);
        // every byte changed, then whatever loading that makes of it: settings that differ from the defaults
        let bump: std::vec::Vec<u8> = base.iter().enumerate().map(|(i, b)| b.wrapping_add(1 + (i % 7) as u8)).collect();
        let mut changed = old::Old::DEFAULT;
        changed.load(&mut SliceSource(&bump));
        // arbitrary records: each flag of the flag byte set and clear among them
        let mut seed = 0x2545_F491u32;
        let mut noise = || -> std::vec::Vec<u8> {
            (0..base.len() + 8)
                .map(|_| {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    (seed >> 24) as u8
                })
                .collect()
        };
        let noise: std::vec::Vec<std::vec::Vec<u8>> = (0..8).map(|_| noise()).collect();
        let mut sample = crate::sample::settings();
        sample.set_callsign(b"ve3abc");
        for s in [Settings::DEFAULT, changed.0, sample] {
            assert_eq!(saved(&s), saved(&old::Old(s)), "save");
        }
        assert_ne!(changed.0, Settings::DEFAULT);
        for rec in [base.clone(), saved(&changed.0), bump].into_iter().chain(noise) {
            for start in [Settings::DEFAULT, changed.0] {
                for n in 0..=rec.len() {
                    let (mut a, mut b) = (start, old::Old(start));
                    a.load(&mut SliceSource(&rec[..n]));
                    b.load(&mut SliceSource(&rec[..n]));
                    assert!(a == b.0, "a record cut to {n} bytes loads differently");
                }
            }
        }
    }

    #[test]
    fn settings_round_trip_and_short_records_keep_defaults() {
        let mut a = crate::sample::settings();
        a.set_callsign(b"ve3abc");
        a.home_ch = Some(11);
        a.hf.bfo = -120;
        let mut v = Vec2(std::vec::Vec::new());
        a.save(&mut v);
        let mut b = Settings::DEFAULT;
        b.load(&mut SliceSource(&v.0));
        assert_eq!(a, b);
        // An older, shorter record: what it has loads, the rest stays default.
        let mut c = Settings::DEFAULT;
        c.load(&mut SliceSource(&v.0[..10]));
        assert_eq!(c.callsign, a.callsign);
        assert_eq!(c.hf, Settings::DEFAULT.hf);
    }

    /// The digital modes' settings (DMR's ID, colour code, timeslot and talkgroup, M17's destination) are saved at
    /// the record's end and load as saved; a record from v0.9.14, cut to its length, doesn't carry them: it loads
    /// whole, with the new fields at their defaults, whatever the record held.
    #[test]
    fn dmr_and_m17_settings_round_trip_and_an_old_record_reads_the_defaults() {
        let plain = crate::sample::settings();
        let a = Settings {
            dmr_id: 0x00AB_CDEF,
            dmr_cc: 12,
            dmr_ts: 2,
            dmr_tg: 0x00FF_FFFE,
            m17_dst: Text(*b"WIDE1\0\0\0\0\0"),
            dmr_to_kind: 2,
            dmr_to_idx: 7,
            ..plain
        };
        let (mut full, mut base) = (Vec2(std::vec::Vec::new()), Vec2(std::vec::Vec::new()));
        a.save(&mut full);
        plain.save(&mut base);
        assert_eq!(full.0.len(), base.0.len(), "a fixed width, whatever the values");
        assert_eq!(
            full.0.iter().zip(&base.0).position(|(x, y)| x != y),
            Some(full.0.len() - DIGI_TAIL_BYTES),
            "the digital modes' bytes start at the record's end"
        );
        let mut b = Settings::DEFAULT;
        b.load(&mut SliceSource(&full.0));
        assert_eq!(b, a, "saved and loaded");
        // v0.9.14's record, cut to its length: the settings it holds load whole, the new fields at their defaults.
        let mut c = Settings::DEFAULT;
        c.load(&mut SliceSource(&full.0[..full.0.len() - DIGI_TAIL_BYTES]));
        assert_eq!(c, plain, "an old record loads whole");
        assert_eq!(
            (c.dmr_id, c.dmr_cc, c.dmr_ts, c.dmr_tg, c.m17_dst.is_empty(), c.dmr_to_kind, c.dmr_to_idx),
            (0, 1, 1, 1, true, 0, 0xFF),
            "the new fields' defaults"
        );
        // A record cut inside the block loads each field whole or not at all (all a field's bytes are taken or
        // none): with M17's ten bytes gone, the four before it load as saved; one byte further in, the talkgroup's
        // last byte is gone too, so it keeps its default.
        let mut d = Settings::DEFAULT;
        d.load(&mut SliceSource(&full.0[..full.0.len() - DMR_TARGET_BYTES - 10]));
        assert_eq!((d.dmr_id, d.dmr_cc, d.dmr_ts, d.dmr_tg), (a.dmr_id, a.dmr_cc, a.dmr_ts, a.dmr_tg), "all four whole");
        assert!(d.m17_dst.is_empty(), "M17's destination: none of its ten bytes in the record");
        assert_eq!((d.dmr_to_kind, d.dmr_to_idx), (0, 0xFF), "the quick target after it: gone");
        let mut e = Settings::DEFAULT;
        e.load(&mut SliceSource(&full.0[..full.0.len() - DMR_TARGET_BYTES - 11]));
        assert_eq!(e.dmr_tg, Settings::DEFAULT.dmr_tg, "three of the talkgroup's four bytes: not loaded");
        assert_eq!((e.dmr_id, e.dmr_cc, e.dmr_ts), (a.dmr_id, a.dmr_cc, a.dmr_ts), "the fields before it, whole");
        // The quick target's own fields read back whole, and a record cut inside them keeps their defaults.
        let mut t = Settings::DEFAULT;
        t.load(&mut SliceSource(&full.0[..full.0.len() - 1]));
        assert_eq!(t.dmr_to_kind, a.dmr_to_kind, "kind whole");
        assert_eq!(t.dmr_to_idx, 0xFF, "the index cut one byte short: default");
        let mut u = Settings::DEFAULT;
        u.load(&mut SliceSource(&full.0[..full.0.len() - 2]));
        assert_eq!((u.dmr_to_kind, u.dmr_to_idx), (0, 0xFF), "both gone: defaults");
    }

    /// DMR's colour code and timeslot are checked at load (a damaged record's): past 15, and outside 1-2, they read
    /// the defaults; the ID and the talkgroup keep the 24 bits they are sent in.
    #[test]
    fn dmr_out_of_range_values_read_the_defaults() {
        for (cc, ts) in [(0u8, 1u8), (15, 2), (16, 1), (255, 2), (5, 0), (5, 3), (255, 255)] {
            let mut s = Settings { dmr_cc: cc, dmr_ts: ts, ..Settings::DEFAULT };
            s.sanitize();
            let (d, ok_ts) = (Settings::DEFAULT, (1..=2).contains(&ts));
            assert_eq!((s.dmr_cc, s.dmr_ts), (if cc > 15 { d.dmr_cc } else { cc }, if ok_ts { ts } else { d.dmr_ts }), "colour code {cc}, timeslot {ts}");
        }
        let mut s = Settings { dmr_id: 0xFFFF_FFFF, dmr_tg: 0x01FF_FFFF, ..Settings::DEFAULT };
        s.sanitize();
        assert_eq!((s.dmr_id, s.dmr_tg), (0x00FF_FFFF, 0x00FF_FFFF), "24 bits used");
    }

    /// The byte that held 0 9 9 3's Terminal colour (gone with the VT100 pages, decision 570) stays where it was: an
    /// older record with it on loads into the spare, changes nothing else, and saves back as read, the same length.
    #[test]
    fn old_terminal_colour_is_ignored() {
        let mut v = Vec2(std::vec::Vec::new());
        Settings::DEFAULT.save(&mut v);
        let mut on = Vec2(std::vec::Vec::new());
        Settings { spare_colour: 1, ..Settings::DEFAULT }.save(&mut on);
        assert_eq!(on.0.len(), v.0.len());
        let at: std::vec::Vec<usize> = (0..v.0.len()).filter(|&i| v.0[i] != on.0[i]).collect();
        assert_eq!(at.len(), 1, "one byte, where Terminal colour was");
        let mut b = Settings::DEFAULT;
        b.load(&mut SliceSource(&on.0));
        assert_eq!(Settings { spare_colour: 0, ..b }, Settings::DEFAULT);
        let mut x = Vec2(std::vec::Vec::new());
        b.save(&mut x);
        assert_eq!(x.0, on.0, "saved back as read");
    }

    /// KEY-14.5: the byte that held 0 9 1 2's Lock covers (decision 302) stays where it was, so the record keeps
    /// its length; a stored choice loads into the spare and changes nothing (the mode is chosen at each lock).
    #[test]
    fn old_lock_covers_is_ignored() {
        let mut v = Vec2(std::vec::Vec::new());
        Settings::DEFAULT.save(&mut v);
        let at = v.0.len() - AFTER_SPARE + 4; // mic gain, TX timeout, menu timeout, pause time, then it
        for stored in [1, 2] {
            let mut w = v.0.clone();
            w[at] = stored;
            let mut b = Settings::DEFAULT;
            b.load(&mut SliceSource(&w));
            assert_eq!(Settings { spare_lock: 0, ..b }, Settings::DEFAULT);
            let mut x = Vec2(std::vec::Vec::new());
            b.save(&mut x);
            assert_eq!(x.0, w, "saved back as read, the same length");
        }
    }

    /// Decision 112: the byte that held 0 9 7 4's MCU temperature offset (SBAR-21, withdrawn) stays where it was,
    /// so the record keeps its layout (settings added since come after it: 0 8 3's mic gain); an old offset still
    /// in it loads into the spare and changes nothing.
    #[test]
    fn old_mcu_temp_offset_is_ignored() {
        let mut v = Vec2(std::vec::Vec::new());
        Settings::DEFAULT.save(&mut v);
        let n = v.0.len() - AFTER_SPARE;
        assert_eq!(v.0[n - 1], 0, "the spare");
        v.0[n - 1] = (-5i8) as u8; // an offset of -5 saved by the firmware that had it
        let mut b = Settings::DEFAULT;
        b.load(&mut SliceSource(&v.0));
        assert_eq!(Settings { spare_temp: 0, ..b }, Settings::DEFAULT);
    }

    /// The bytes saved after the spare: 0 8 3's mic gain, 0 8 1's timeout, then the eight settings wired in
    /// decision 243 (menu timeout to scan return), 0 7 5 6's message volume, 0 9 9 3's MCU clock (PWR-26.5), 0 9
    /// 5's squelch (SQL-18.3), 0 5 9 6's APRS mute, 0 4 3's DTMF decode, 0 5 9 7's shared VHF (WATCH-17.3), 0 2
    /// 5's Local zone (CHAN-34), the satellite list's minimum elevation (SAT-22) and 0 5 9 8's decode log
    /// (APRS-56), a byte each; then 0 9 5's squelch again at the end (SQL-18.3, SQL-18.7: the old byte is ignored);
    /// then 0 5 3's Tracker and 0 5 8's KISS port (APRS-29.2, KISS-6.1), 0.9.6's mark (VOX-15.1), 0 4 2 5's speed
    /// (DEC-23), the ACARS frequency (ACARS-3) and the tool to reopen (BOOT-19); then 0 7 1 2's colour (DISP-18.2); then 0 7 3 4's airband
    /// display (VFO-18.3); then the e-mail's characters 21 to 40 (SETUP-11, ferrite#378); then 0 7 5 7's talk
    /// permit (TONE-21); then PTT B, Dim and the audio filters (KEY-7.7, DISP-15.8, SND-15); then the DMR and M17
    /// settings, last.
    const AFTER_SPARE: usize = 28 + EMAIL_MORE + PERMIT_BYTES + KEYS_DIM_AF_BYTES + DIGI_TAIL_BYTES;

    /// The bytes of the e-mail's rest at the record's end (SETUP-11, ferrite#378).
    const EMAIL_MORE: usize = 20;

    /// SETUP-11, ferrite#378: a record from before the e-mail's rest (it ends at 0 7 3 4's byte) loads the owner
    /// card's name, phone and e-mail unchanged, a 20-character e-mail too; a 40-character e-mail round-trips, its
    /// first 20 where the e-mail always was.
    #[test]
    fn setup_11_old_owner_card_loads_and_a_40_character_email_round_trips() {
        let mut a = Settings::DEFAULT;
        a.set_owner_line(0, b"Sam Fernandez Junior");
        a.set_owner_line(1, b"+1 604 555 0142");
        a.set_owner_line(2, b"va7fer@example.org12"); // 20: the most a 0.9.9 radio held
        let mut v = Vec2(std::vec::Vec::new());
        a.save(&mut v);
        let old = &v.0[..v.0.len() - DIGI_TAIL_BYTES - EMAIL_MORE - PERMIT_BYTES - KEYS_DIM_AF_BYTES]; // as the firmware before this saved it
        let mut b = Settings::DEFAULT;
        b.load(&mut SliceSource(old));
        assert_eq!(b, a, "the old record's card loads unchanged");
        for i in 0..3 {
            assert_eq!(b.owner_line(i), a.owner_line(i));
        }
        assert_eq!(b.owner_line(2).as_bytes(), b"va7fer@example.org12");

        let long = b"firstname.lastname@mail.example-club.org"; // 40
        assert_eq!(long.len(), 40);
        a.set_owner_line(2, long);
        let mut w = Vec2(std::vec::Vec::new());
        a.save(&mut w);
        assert_eq!(w.0.len(), v.0.len(), "the same length: the rest has its bytes either way");
        assert_eq!(w.0[..old.len()].iter().zip(old).filter(|(x, y)| x != y).count(), 20, "only the e-mail's first 20 changed in place");
        let mut c = Settings::DEFAULT;
        c.load(&mut SliceSource(&w.0));
        assert_eq!(c.owner_line(2).as_bytes(), long);
        assert_eq!(c.owner_line(0).as_bytes(), b"Sam Fernandez Junior");
        // the firmware before this reads the first 20 of it
        let mut d = Settings::DEFAULT;
        d.load(&mut SliceSource(&w.0[..old.len()]));
        assert_eq!(d.owner_line(2).as_bytes(), &long[..20]);
        // a shorter e-mail written over the long one leaves nothing of it behind
        c.set_owner_line(2, b"a@b.ca");
        assert_eq!((c.owner_line(2).as_bytes(), c.email_more), (&b"a@b.ca"[..], Text::EMPTY));
        c.set_owner_line(2, &[b'x'; 50]);
        assert_eq!(c.owner_line(2).len(), 40, "cut at 40");
        c.set_owner_line(0, &[b'x'; 30]);
        assert_eq!(c.owner_line(0).len(), 20, "the name stays 20");
    }

    /// APRS-29.2, KISS-6.1: 0 5 3's Tracker and 0 5 8's KISS port are saved; a record from before them (0.9.5) loads
    /// with Tracker off and the port Bluetooth, so no radio starts beaconing on its own after the update.
    #[test]
    fn tracker_and_kiss_port_round_trip() {
        let a = Settings { tracker: true, kiss_via: 1, ..Settings::DEFAULT };
        let mut v = Vec2(std::vec::Vec::new());
        a.save(&mut v);
        let mut b = Settings::DEFAULT;
        b.load(&mut SliceSource(&v.0));
        assert_eq!((b.tracker, b.kiss_via, b.aprs_select()), (true, 1, 1));
        let mut old = Settings::DEFAULT;
        old.load(&mut SliceSource(&v.0[..v.0.len() - DIGI_TAIL_BYTES - 8 - EMAIL_MORE - PERMIT_BYTES - KEYS_DIM_AF_BYTES])); // 0.9.5's: no Tracker, KISS port, 0.9.6 mark, 0 4 2 5, ACARS frequency, tool, colour, airband display, e-mail's rest or talk permit
        assert_eq!((old.tracker, old.kiss_via, old.aprs_select()), (false, 2, 0));
    }

    /// GPS-1.4: a radio keeps the setting it has. 0 6 1's byte is where the old on/off bool was, with Off and On
    /// its 0 and 1 and Auto 2: an old record set to Off reads Off, one set to On reads On, the record's length is
    /// unchanged, and a value out of range reads Auto.
    #[test]
    fn old_gps_on_off_is_kept() {
        use crate::settings::{GPS_AUTO, GPS_OFF, GPS_ON};
        let save = |gps: u8| {
            let mut v = Vec2(std::vec::Vec::new());
            Settings { gps, ..Settings::DEFAULT }.save(&mut v);
            v.0
        };
        let (off, on, auto) = (save(GPS_OFF), save(GPS_ON), save(GPS_AUTO));
        assert_eq!((on.len(), auto.len()), (off.len(), off.len()), "the record's length stays");
        let at = off.iter().zip(&on).position(|(a, b)| a != b).unwrap();
        assert_eq!((off[at], on[at], auto[at]), (false as u8, true as u8, 2), "as the old bool saved Off and On");
        for (rec, want) in [(&off, GPS_OFF), (&on, GPS_ON), (&auto, GPS_AUTO)] {
            let mut b = Settings::DEFAULT;
            b.load(&mut SliceSource(rec));
            assert_eq!(b.gps, want);
        }
        let mut b = Settings::DEFAULT;
        b.load(&mut SliceSource(&on[..at]));
        assert_eq!(b.gps, GPS_AUTO, "a record from before the byte: the default, Auto");
        let mut w = on.clone();
        w[at] = 7;
        b.load(&mut SliceSource(&w));
        b.sanitize();
        assert_eq!(b.gps, GPS_AUTO, "out of range: Auto");
    }

    /// A scan priority period past 0 1 3's choices (a damaged record) loads as the default (found by fuzzing).
    #[test]
    fn scan_priority_out_of_range_loads_as_the_default() {
        for (v, want) in [(5u8, 5u8), (6, Settings::DEFAULT.scan_prio), (195, Settings::DEFAULT.scan_prio)] {
            let mut b = Settings { scan_prio: v, ..Settings::DEFAULT };
            b.sanitize();
            assert_eq!(b.scan_prio, want, "{v}");
        }
    }

    /// VFO-18.3: 0 7 3 4's airband display is saved, and a record from before it (0.9.10's) loads the ICAO
    /// channel names, as before, with every other setting as saved.
    /// SCOPE-6 (decision 533): the waterfall is on for a new radio, but it has its own byte in the record, so a
    /// radio that saved it off still loads it off, and on stays on.
    #[test]
    fn scope_6_a_saved_waterfall_choice_survives_the_new_default() {
        const { assert!(Settings::DEFAULT.scope_wf, "on out of the box") };
        for saved in [false, true] {
            let mut v = Vec2(std::vec::Vec::new());
            Settings { scope_wf: saved, ..Settings::DEFAULT }.save(&mut v);
            let mut b = Settings::DEFAULT;
            b.load(&mut SliceSource(&v.0));
            assert_eq!(b.scope_wf, saved);
        }
    }

    #[test]
    fn vfo_18_3_the_airband_display_round_trips() {
        let mut v = Vec2(std::vec::Vec::new());
        Settings { air_freq: true, theme_color: 2, ..Settings::DEFAULT }.save(&mut v);
        let mut b = Settings::DEFAULT;
        b.load(&mut SliceSource(&v.0));
        assert!(b.air_freq, "saved and loaded");
        let mut old = Settings::DEFAULT;
        old.load(&mut SliceSource(&v.0[..v.0.len() - DIGI_TAIL_BYTES - 1 - EMAIL_MORE - PERMIT_BYTES - KEYS_DIM_AF_BYTES])); // before 0 7 3 4's byte
        assert!(!old.air_freq, "an older record shows the channel names");
        assert_eq!(old.theme_color, 2, "the settings before it load as saved");
    }

    /// DISP-18.2: 0 7 1 2's colour is saved, a record from before it loads Phosphor, and a damaged one loads as
    /// the default.
    #[test]
    fn disp_18_2_the_colour_round_trips() {
        let mut v = Vec2(std::vec::Vec::new());
        Settings { theme: ferrite_ui::theme::COLOR, theme_color: 5, ..Settings::DEFAULT }.save(&mut v);
        let mut b = Settings::DEFAULT;
        b.load(&mut SliceSource(&v.0));
        assert_eq!((b.theme, b.theme_color), (ferrite_ui::theme::COLOR, 5), "saved and loaded");
        let mut old = Settings { theme_color: 3, ..Settings::DEFAULT };
        old.load(&mut SliceSource(&v.0[..v.0.len() - DIGI_TAIL_BYTES - 2 - EMAIL_MORE - PERMIT_BYTES - KEYS_DIM_AF_BYTES])); // before 0 7 1 2's byte
        assert_eq!(old.theme_color, 3, "an older record leaves the colour as it was (Phosphor, the default, at power-on)");
        assert_eq!(old.theme, ferrite_ui::theme::COLOR, "the settings before it load as saved");
        let mut fresh = Settings::DEFAULT;
        fresh.load(&mut SliceSource(&v.0[..v.0.len() - DIGI_TAIL_BYTES - 2 - EMAIL_MORE - PERMIT_BYTES - KEYS_DIM_AF_BYTES]));
        assert_eq!(fresh.theme_color, 0, "from the defaults: Phosphor");
        let mut b = Settings { theme_color: crate::settings::COLORS.len() as u8, ..Settings::DEFAULT };
        b.sanitize();
        assert_eq!(b.theme_color, 0, "out of range: Phosphor");
    }

    /// VOX-15.1 (decision 436): a record from before 0.9.6 (no `mic_v2`, its last byte then; ACARS-3's byte is after it) with Mic gain at the old
    /// default 5 loads with the new default 8; another choice stays; a 0.9.6 record keeps a 5 chosen since.
    #[test]
    fn an_old_records_default_mic_gain_goes_to_9() {
        for (stored, want) in [(5, 8), (7, 7), (1, 1)] {
            let mut a = Settings::DEFAULT;
            a.mic_gain = stored;
            let mut v = Vec2(std::vec::Vec::new());
            a.save(&mut v);
            let mut b = Settings::DEFAULT;
            b.mic_v2 = false; // as the store's loader sets it
            b.load(&mut SliceSource(&v.0[..v.0.len() - DIGI_TAIL_BYTES - 6 - EMAIL_MORE - PERMIT_BYTES - KEYS_DIM_AF_BYTES])); // before `mic_v2`, 0 4 2 5's speed, the ACARS frequency, the resumed tool, the colour, the airband display, the e-mail's rest and the talk permit or talk permit
            b.mic_upgrade();
            assert_eq!((b.mic_gain, b.mic_v2), (want, true), "old record at {stored}");
        }
        let mut a = Settings::DEFAULT;
        a.mic_gain = 5;
        let mut v = Vec2(std::vec::Vec::new());
        a.save(&mut v);
        let mut b = Settings::DEFAULT;
        b.mic_v2 = false;
        b.load(&mut SliceSource(&v.0));
        b.mic_upgrade();
        assert_eq!(b.mic_gain, 5, "a 0.9.6 record's 5 is a choice");
    }

    /// VOX-15: a record from before 0 8 3 existed (it ends at the spare) loads with Mic gain at its default, 8.
    #[test]
    fn record_without_mic_gain_loads_the_default() {
        let mut a = Settings::DEFAULT;
        a.mic_gain = 8;
        let mut v = Vec2(std::vec::Vec::new());
        a.save(&mut v);
        let mut b = Settings::DEFAULT;
        b.load(&mut SliceSource(&v.0[..v.0.len() - AFTER_SPARE]));
        assert_eq!((b.mic_gain, b.tx_timeout_s()), (8, 120), "TX-30: an older record's timeout is the default");
        b.load(&mut SliceSource(&v.0));
        assert_eq!(b.mic_gain, 8);
    }

    /// The settings' length, the settings and the slots must fit the store's 1 KB record (ferrite-store
    /// `settings::MAX_PAYLOAD`).
    #[test]
    fn record_fits_the_store() {
        let leak = || -> &'static mut Settings { std::boxed::Box::leak(std::boxed::Box::new(Settings::DEFAULT)) };
        let alert = || std::boxed::Box::leak(std::boxed::Box::new(crate::screens::alert::AlertInfo::NONE));
        let a = App::new(leak(), alert());
        let mut c = Count(2);
        Settings::DEFAULT.save(&mut c);
        a.save_state(&mut c);
        assert!(c.0 <= 1024, "{} bytes", c.0);
    }

    /// The last Active, Watch and AprsSlot the Radio task gets from the power-on burst (None: lost).
    fn boot_cmds(a: &mut App) -> [Option<u8>; 3] {
        let mut got = [None; 3];
        while let Some(c) = a.pop_cmd() {
            match c {
                crate::RadioCmd::Active(x) => got[0] = Some(x),
                crate::RadioCmd::Watch(x) => got[1] = Some(x),
                crate::RadioCmd::AprsSlot(x) => got[2] = Some(x),
                _ => {}
            }
        }
        got
    }

    /// MODE-6.5: the same with APRS mode on and C muted (black, Nov 3, 2026: A stayed active underneath, its
    /// squelch held the watch hop on it and the speaker played it while the cards said C).
    #[test]
    fn app_state_round_trip_aprs_muted() {
        let store = Sample::new();
        let leak = |aprs| -> &'static mut Settings {
            let mut s = Settings::DEFAULT;
            s.aprs_mode = aprs;
            std::boxed::Box::leak(std::boxed::Box::new(s))
        };
        let alert = || std::boxed::Box::leak(std::boxed::Box::new(crate::screens::alert::AlertInfo::NONE));
        let mut a = App::new(leak(true), alert());
        a.set_watch(0);
        a.active = 2;
        a.mute = 0b100;
        let mut v = Vec2(std::vec::Vec::new());
        a.save_state(&mut v);
        let mut b = App::new(leak(true), alert());
        b.restore_state(&mut SliceSource(&v.0), &store);
        assert_eq!(b.active, 2);
        assert!(b.out.q.len() <= 24, "{} waiting: the queue (32) keeps room past the burst", b.out.q.len());
        assert_eq!(boot_cmds(&mut b)[0], Some(2), "MODE-6.5: the saved active slot reaches the Radio task");
    }

    /// MODE-6.5: the power-on burst, App::new and then the saved state, fits the UI's queue: the Radio task gets the
    /// saved active slot and watch set (until Oct 22, 2026 both were pushed out, and A stayed active underneath).
    #[test]
    fn app_state_round_trip() {
        let store = Sample::new();
        let leak = || -> &'static mut Settings { std::boxed::Box::leak(std::boxed::Box::new(Settings::DEFAULT)) };
        let alert = || std::boxed::Box::leak(std::boxed::Box::new(crate::screens::alert::AlertInfo::NONE));
        let mut a = App::new(leak(), alert());
        a.set_channel(1, 1, 1, &store);
        a.set_watch(2);
        a.slots[0].vfo = 14_652_000;
        a.active = 2;
        let mut v = Vec2(std::vec::Vec::new());
        a.save_state(&mut v);
        let mut b = App::new(leak(), alert());
        b.restore_state(&mut SliceSource(&v.0), &store);
        assert_eq!(b.active, 2);
        assert_eq!(b.watch, 2);
        assert_eq!(boot_cmds(&mut b), [Some(2), Some(0b111), Some(0)], "MODE-6.5: active, watch, APRS slot");
        assert_eq!(boot_cmds(&mut App::new(leak(), alert()))[0], Some(0), "first boot: App::new alone");

        assert_eq!(b.slots[0].vfo, 14_652_000);
        assert_eq!(b.slots[1].ch.map(|c| c.num), a.slots[1].ch.map(|c| c.num));
        assert!(!b.slots[1].vfo_mode);
        // A record of another format leaves everything as it was.
        let mut c = App::new(leak(), alert());
        v.0[0] = 99;
        c.restore_state(&mut SliceSource(&v.0), &store);
        assert_eq!(c.active, 0);
    }

    /// A slot's persisted settings keep a DMR or M17 mode (the mode byte) and its narrow clear.
    #[test]
    fn slot_cfg_digital_modes_round_trip() {
        for mode in [crate::slot::DMR, crate::slot::M17] {
            let c = SlotCfg { mode, narrow: false, ..crate::slot::DEFAULT_CFG };
            let bytes = saved(&c);
            let mut d = crate::slot::DEFAULT_CFG;
            d.load(&mut SliceSource(&bytes));
            assert_eq!((d.mode, d.narrow), (mode, false));
            assert_eq!(d, c);
        }
    }
}
