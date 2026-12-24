# Digital modes: M17 and DMR on the RT-950 Pro

Status as of 24 Dec 2026, branch `voice-priv`. This is an experimental private
branch; DMR stays disabled in the shipping test build.

## Build and DMR policy

- Test build: `tools/mkbtf.sh txvoice` -> `cargo fw --features tx,voice,m17-only`.
- **DMR must remain disabled** (`m17-only` removes DMR from menus, `SLOT_MODE_IDS`
  and `mode_decoder()`). DMR needs both TDMA slots, while Ferrite uses both
  BK4829 chips for the two slots/dual watch; enabling DMR causes slot conflicts
  and hangs (`restart after=fault pc=0x801530e` in
  `u4fsk::demod::Demodulator::matched` with DMR traffic). DMR code, voice
  codecs and bench results remain in the tree but are not built into `txvoice`.

## M17 receive (working)

- BK4829 route 4 (mixer output ahead of the demodulator, `REG_47=0x6442`),
  LO 8 kHz below the slot frequency (`M17_LOW_IF=800`), PA2 ADC at 48 kHz.
- `IfDemod` (`crates/ferrite-core/src/ifrx.rs`): DC blocker before the NCO,
  6-phase 8 kHz NCO, 25-tap complex FIR at 48 kHz (6.5 kHz cutoff), 2:1
  decimation, 15-tap complex FIR at 24 kHz (4.4 kHz cutoff), phase
  discriminator at 24 kHz.
- The earlier replay failures were caused by the envelope of the recorded
  `cap21` file: normalising it to constant envelope
  (`0.5*exp(j*angle(cap21))`) at 439.800 MHz/gain 60 decoded on the radio —
  frames 4 -> 14 -> 209, `EA5IDN -> @ALL`, confidence 25–34.
- B210 sensitivity sweep: M17 decodes at gains 60, 50, 40, 30, 20, 10 and 0;
  NFM on the same signal opens squelch at gain 30 but fails at 10/0, so the
  measured M17 threshold is at least ~20 dB below NFM.
- The FM baseband is muted from the speaker while the digital decoder owns the
  chip (`tick.rs`, `audio_chip != decode_chip`); decoded PCM still opens the
  audio path through `voice::route_hw`.
- Register readback in route 4: `REG_30=0xBFF1`, `REG_37=0x9F1F`,
  `REG_38=0x11C0`/`0x14E0`, `REG_39=0x029F`, `REG_3D=0x0000`,
  `REG_43=0x3028`, `REG_47=0x6442`, `REG_48=0xB2B2`, `REG_73=0x4692`,
  `REG_7E=0x303E`, `REG_28=0x0B40`, `REG_2B=0x0000`.

## M17 transmit

- 4FSK 4800 Bd, RRC alpha 0.5, deviation +/-2400/+-800 Hz, TX scale
  `462/1024` for `M17Voice` (DMR keeps 640/1024) in `voice_tx_fill`
  (`firmware/src/tasks/dsp.rs`).
- Validated against MMDVM_HS_Dual_Hat v1.6.3: `EA5IDN -> ALL`, BER 7.4–8.0 %,
  RSSI ~-47 dBm (VFO compensated for the radio crystal offset).
- TX eye (`reports/eye/m17_tx_eye.png`, from `cap21`): EVM 21.05 % overall
  (best window 2.59 %), MER 13.54 dB, levels -2583/-784/+899/+2375 Hz, outer
  deviation 2490 Hz, vertical openings 33.2/27.9/13.1 %, 22,944 symbols.
  An earlier `cap20` diagram looked better only because it was 1.39x out of
  spec (+-3326 Hz); the absolute error (~400 Hz std) did not change.
- Wide-spectrum capture (`reports/eye/m17_tx_wide.png`, 4 MS/s, B210 gain 20):
  99 % occupied bandwidth +-3.9 kHz around the carrier, in-band -18.4 dBc at
  +-5 kHz, -48.1 dBc at +-10 kHz, -64.9 dBc at +-20 kHz; discrete spurs at
  ~+-30 kHz (-45 dBc) and ~+-65 kHz (-49 dBc); floor -70 to -92 dBc from
  100 kHz to 2 MHz. The modulation itself is not wideband noisy; the
  30/65 kHz spurs are still unresolved (PLL/DC-DC/PA or DAC images).

## Voice TX microphone limitation (hardware)

The RT-950 Pro shares the microphone line and audio network, and the switch
that injects DAC1 into the BK4829 microphone input (PC12 high; PB8 high from
the data key-up) isolates the microphone from the BK4829. Ferrite's
experimental voice TX therefore cannot capture the microphone while
transmitting:

- `voice_mic_on` configures the idle BK4829 microphone codec
  (`REG_30=0x0306`, full mic gain, `REG_47` normal) and samples PA2/ADC1, while
  the keyed BK4829 receives DAC1 4FSK with PC12 high and PB8 high.
- With the mic isolated, PA2 captures noise; the M17 parrot consequently echoes
  noise while RF/parrot link decoding itself works (hotspot log shows
  `EA5IDN -> PARROT`, BER 2–4 %, RSSI -47 dBm, then `EA5IDN -> ALL`).
- The clean OpenRTX route (PC12 low, mic on the idle BK4829, 4FSK generated in
  the keyed BK4829's tone generator) was tested with `synthfsk` (TERM-45); it
  did not modulate on this radio and each SPI write takes ~270 us.
- A simulation model of the tone-generator route (7-bit gain, calibrated four
  levels, unipolar offset, no RRC, sequential 270 us SPI writes vs 208 us
  symbol) gives EVM 143.6 %, MER -3.1 dB, SER 74.3 %, closed eye, and
  sidebands at 10/20/30/65 kHz of -37.5/-49.7/-53.9/-71.5 dBc versus
  -60/-99/-109/-121 dBc for ideal RRC (`reports/eye/m17_tonegen_sim.png` and
  `.txt`). It is not viable for M17 at 4800 Bd.
- Conclusion: **no real-time microphone voice TX without a hardware mod**
  separating the mic line from DAC1 injection (or an independent mic path).
  M17/DMR data/control and M17 RX remain valid; voice TX is blocked on hardware.
  The split workaround for the duplex hotspot (`RX 430.39830 MHz`,
  `TX 439.79830 MHz` at the time of writing) is only a frequency-compensation
  workaround; the radio crystal drift (~1 ppm, hundreds of Hz) is not stored in
  Ferrite because `User trims` (`CAL-17`/`TRIMS`) is reserved but not editable
  yet (`MENU 0 9 9 2` is read-only factory calibration).

## DMR (implemented, disabled in `txvoice`)

- `digimodes/udmr`: 4FSK, sync, colour code, timeslot, CSBK/SMS, AMBE+2 FEC
  and superframe A–F.
- Voice behind `voice`: `umbelib` AMBE+2 decode (ISC) and `uambe` encode
  (va3bpf/dmr-vocoder, BSD non-commercial; private branch).
- DMR TX bench set-up: 576-symbol preamble, 2-tap predistortion
  `y=8(x-p*x[n-1])`, scale 640/1024, bypass `REG_7E<5:3>=000` +
  `REG_4B<5>=1`, `REG_40=0x05F9`, `REG_43=0x5A20`; eye 4–10 % openings,
  MER 15.7–15.8 dB, BER ~4–7 % on the hotspot.
- RX voice tested with `RxEq`, `umbelib` and a single BSS arena; superframe A–F
  test passes. Kept out of the test build per the slot conflict above.

## Key files

- `crates/ferrite-core/src/ifrx.rs`, `decoders.rs`, `audio.rs`, `digitx.rs`,
  `voice.rs`, `msg.rs`; `crates/ferrite-core/tests/m17_dmr_rx.rs`.
- `firmware/src/tasks/dsp.rs`, `firmware/src/tasks/radio/{tick.rs,tune.rs,tx.rs}`,
  `firmware/src/voice.rs`, `firmware/src/hal/audio.rs`.
- `crates/ferrite-radio/src/chip.rs`, `drivers/bk4829/src/lib.rs`.
- `digimodes/{u4fsk,um17,udmr,umbelib,uambe,ucodec2}`.
- `tools/mkbtf.sh`, `tools/flash.py`, `tools/ferrite_link.py`.

## Verification

- Workspace tests and `cargo test -p ferrite-core --features voice` passed in
  the voice phase (159 blocks and 604 tests respectively in the last full run).
- `tools/mkbtf.sh txvoice` builds and links with `tx,voice,m17-only`;
  `memory.x` has `__fast_budget = 224K` in this experimental branch.
- Radio flashed and tested with M17 RX/TX and hotspot v1.6.3; DMR excluded.
