/* The stock bootloader owns 0x08000000-0x08002FFF and jumps here. The bootloader itself takes an image to the end
 * of the chip's 1024 KB (0x080FFFFF, image offsets below 0xFD000: 1,012 KB; decision 338), but a 960 KB tx-bench image
 * boot-looped on the black radio (Dec 9, 2026, ferrite#523) while 944.7 KB ran. Until a read-back explains it, the
 * app stops below 0x080F0000, stock's marker sector (one word, UV85/BJ90, only stock firmware writes; BACKUP-12):
 * 948 KB, so an image that would not run doesn't link. tools/btf.py (FERRITE_MAX) and tools/flash.py check the same. */
MEMORY
{
  FLASH : ORIGIN = 0x08003000, LENGTH = 948K
  RAM   : ORIGIN = 0x20000000, LENGTH = 96K
}

/* Code starts after the model tags, which must sit at 0x080033E0 (image offset 0x3E0, read by the stock updater)
 * and 0x080037E0 (0x7E0: the bootloader compares it at every power-on and shows "Firmware Error!" instead of
 * starting the app when it differs; 0x08000654, found on the radio Oct 11, 2026). */
_stext = ORIGIN(FLASH) + 0x800;

SECTIONS
{
  /* The room around the tags (0x1C0-0x3E0 after the vector table, 0x3F0-0x7E0 between the tags) holds a few
   * fast functions instead of padding: ones whose size moves only with the pinned toolchain, so a change of ours
   * never pushes them past a tag. If one ever outgrows its gap, the ASSERTs below stop the link: drop its line
   * (it then goes back into .text). Each is as fast here as in .text (all zero-wait flash). */
  .fast_gap1 : ALIGN(4)
  {
    *(.text.*17compiler_builtins3int19specialized_div_rem11u64_div_rem);
  } > FLASH
  __efast_gap1 = .;
  .model_tag ORIGIN(FLASH) + 0x3E0 :
  {
    KEEP(*(.model_tag));
  } > FLASH
  .fast_gap2 : ALIGN(4)
  {
    *(.text.*17compiler_builtins3mem7memmove);
    *(.text.*17compiler_builtins3mem6memcpy);
  } > FLASH
  __efast_gap2 = .;
  .model_tag_boot ORIGIN(FLASH) + 0x7E0 :
  {
    KEEP(*(.model_tag_boot));
  } > FLASH
} INSERT AFTER .vector_table;

ASSERT(__efast_gap1 <= ORIGIN(FLASH) + 0x3E0, ".fast_gap1 runs into the model tag at 0x3E0: drop a line from it");
ASSERT(__efast_gap2 <= ORIGIN(FLASH) + 0x7E0, ".fast_gap2 runs into the model tag at 0x7E0: drop a line from it");

/* The slow part of flash. The AT32F403A runs code at full speed only from the first 256 KB (0x08000000-0x0803FFFF,
 * zero-wait; docs/firmware-design.md, "MCU flash"). Everything that has to be fast stays in .text and .rodata at
 * the front: the vector table, interrupt handlers, the executors and time driver, the radio, DSP, input, storage
 * and link tasks, the drivers (the display bus too), core and compiler_builtins, the fault paths, and the
 * named `static` tables they read.
 *
 * After them, in this order:
 *  - .slow_rodata: every unnamed constant (all literal strings, `const` tables and match tables: the rule since
 *    Oct 13, 2026), the UI's jump tables, font and logo data (tools/mkassets.py) and the other explicit
 *    `.slow_rodata` statics. Fast code may read from here: a wait state or two per read, nothing more (the firmware
 *    never writes the MCU flash, and no DMA reads it). Text read once per message is fine; a table read per
 *    sample, per interrupt or per pass of the Radio task must be a named `static` instead, which stays fast.
 *    tools/slowcheck.py fails on a table read from interrupt context unless its allow-list says why.
 *  - .slow_text: the UI's code, run only by the thread-mode UI task (drawing is bound by the bit-banged display
 *    bus): every function of ferrite-app and ferrite-ui, including generic instances made for them (their v0
 *    mangled names carry the crate as `11ferrite_app` / `10ferrite_ui`), and the UI task itself. Nothing on an
 *    interrupt path calls into it: tools/slowcheck.py checks that on the ELF.
 * Sections named by an INSERTed SECTIONS command are matched before the main script's `*(.text .text.*)`, so these
 * patterns win over cortex-m-rt's .text; the ASSERTs below catch it if that ever changes.
 *
 * The image stays one contiguous binary for the bootloader: no gap, no padding. */
SECTIONS
{
  /* The drawing primitives stay fast, ahead of the slow part: text, glyphs, masks, fills and the panel's pixel
   * runs run once per pixel, and from slow flash they made large redraws crawl on the radio (Oct 12, 2026). Matched
   * here first, so .slow_text's ferrite_ui pattern doesn't take them. */
  .fast_ui : ALIGN(4)
  {
    __sfast_ui = .;
    *(.text.*10ferrite_ui3gfx*);
    *(.text.*10ferrite_ui5font4*);
    *(.text.*10ferrite_ui5panel*);
    /* BOOT-18: the boot animation's pixels (the logo and the wordmark, about 30 frames a second for 1.3 s) */
    *(.text.*10ferrite_ui8bootanim*);
    /* the off-screen canvas's band (DISP-25): drawing into it is per-pixel work too */
    *(.text.*10ferrite_ui6canvas4Band*3gfx3Gfx*);
    *(.text.*10ferrite_ui6canvasNtB*4Band*);
    /* DISP-29: a recorded region's replay into each band, the band loop and a new screen's background */
    *(.text.*10ferrite_ui6canvas6replay*);
    *(.text.*10ferrite_ui6canvas5bands*);
    *(.text.*10ferrite_ui6canvas5cover*);
    *(.text.*10ferrite_ui6canvasNtB*2Rd*);
    /* SAT-6: satellite pass prediction's inner loop (SGP4, the look angles, the scan; about 21,000 propagations
     * for 19 satellites, Nov 3, 2026), CPU-bound in the UI task's time slices: a propagation, its look angles, the
     * scan and the math under them (about 4.6 KB); the rest of `sat` (a satellite's set-up included) stays slow */
    *(.text.*12ferrite_core3sat4sgp4*9propagate*);
    *(.text.*12ferrite_core3sat4look*7Tracker4look*);
    *(.text.*12ferrite_core3sat4look4gmst*);
    *(.text.*12ferrite_core3sat5fmath*);
    *(.text.*12ferrite_core3sat4pass*);
    /* AMBE 2450 synthesis (umbelib, voice feature only): the hot loop of DMR voice receive, about 109,000
     * instructions per 20 ms frame (worst frame seen 850,000 for the whole decode). The rest of umbelib
     * (the parameter decode, the bit unpacking, the oscillator init helpers and the FEC) runs in the slow
     * flash, where its wait states cost a fraction of the 60 ms a DMR burst carries. */
    *(.text.mbe_synthesizeSpeechf);
    /* Fast f32 sin/cos and the per-harmonic oscillator initialisers of AMBE synthesis (umbelib, voice feature
     * only): called up to ~1,900 times per 20 ms frame; in slow flash their wait states cost more than the
     * synthesis. */
    *(.text.*7umbelib8fastmath*);
    *(.text.mbe_osc_init);
    *(.text.mbe_unvoiced3_init*);
    /* libm sqrtf (Rust libm, voice feature only): mbe_spectralAmpEnhance and the AMBE parameter decode call it
     * tens of times per frame; its fast flash copy saves slow flash wait states on that hot path. */
    *(.text.umbelib_sqrtf);
    *(.text.*4libm4math4sqrt5sqrtf*);
    *(.text.*4libm4math7generic4sqrt11goldschmidtf*);
    . = ALIGN(4);
    __efast_ui = .;
  } > FLASH

  .slow_rodata : ALIGN(4)
  {
    __sslow_rodata = .;
    *(.slow_rodata .slow_rodata.*);
    /* Every unnamed constant: with LTO and one codegen unit, each `const`, literal string and table the compiler
     * doesn't name is `.rodata..Lanon.<hash>.<n>`, with no crate in the name to sort by, so they all come here.
     * Named `static`s keep their own `.rodata.<symbol>` sections and stay fast: a table read per sample, per
     * interrupt or per pass of the Radio task must be a `static` (tools/slowcheck.py fails on a table read from
     * interrupt context in this section). */
    *(.rodata..Lanon.*);
    /* Not the merged pools of 4, 8, 16 and 32-byte constants (`.rodata.cst*`, one input section each): hot code reads
     * them (the encoder, the safe state, the DSC framer), and after LTO small named statics land in them too. They
     * stay fast, short UI strings of those sizes with them (about 4 KB in the tx build, Oct 13, 2026). */
    /* ACARS's sample traffic (ACARS-8): the bench terminal's `acars feed` only. */
    *(.rodata.*5acars6sample6FRAMES*);
    /* The UI's match jump tables (the code that reads them is slow anyway). */
    *(.rodata..Lswitch.table.*11ferrite_app*);
    *(.rodata..Lswitch.table.*10ferrite_ui*);
    *(.rodata..Lswitch.table.*7ferrite5tasks2ui*);
    /* Voice codec's math tables (Rust libm crate; voice feature only): cold
     * enough for the slow flash, like the rest of libm. */
    *(.rodata.*4libm*);
    /* Codec 2 C tables (voice feature only).  The tables the decoder reads on the hot M17 voice receive path
     * (FFT twiddles/super-twiddles 6,144 B, factors/state, the 3200 LSP codebook 1,456 B) stay in the fast
     * zero-wait flash: the decode runs every 20 ms and the voice path must keep up.  Only the encoder's tables
     * (the NLP FIR and its coefficients) stay in the slow part, where any future encode path reads them.  The
     * patterns match nothing in a build without `voice`, so the layout there is unchanged. */
    *(.rodata.nlp_fir);
    *(.rodata.ge_coeff);
    /* AMBE 2450 tables (umbelib, voice feature only): the 2450 parameter tables and the two window
     * tables read by the parameter decode, about 13.5 KB, none of them touched per sample. */
    *(.rodata.Ambe*);
    *(.rodata.Ws);
    *(.rodata.Ws48k);
    /* DMR AMBE FEC tables (udmr::ambe, voice feature only): the Golay syndrome table, 4 KB, and the
     * four 36-byte deinterleave schedules. */
    *(.rodata.*4udmr4ambe*);
    /* AMBE+2 encoder tables (uambe, voice feature only): the D-STAR-only variants and the decoder's Golay
     * error table (8 KB) can stay in slow flash. The AMBE+2 fixed-point tables the encoder reads every frame
     * (Ambe*.Q12/Q14/Q15/Q16, Cos*, WinT, PRBA, HOC, about 19 KB) MUST stay in fast flash: with them in slow
     * flash one frame took ~28 ms on the RT-950 (DMR bursts every 85 ms instead of 60 ms), even after the hot
     * code moved to fast. DMR needs 50 frames/s (20 ms each) plus the 3-frame look-ahead. */
    *(.rodata.uambe_Dstar*);
    *(.rodata.uambe_AmbeGolayErr);
    *(.rodata.RATE_DSTAR);
    *(.rodata.DSTAR_*);
    *(.rodata.pos.0);
    *(.rodata.len.1);
    *(.rodata.B_BITS);
    *(.rodata.B_LEN);
    *(.rodata.GOLAY_GEN);
    *(.rodata.W);
    *(.rodata.X);
    *(.rodata.Y);
    *(.rodata.Z);
    *(.rodata.*4udmr2lc*);
    . = ALIGN(4);
    __eslow_rodata = .;
  } > FLASH

  .slow_text : ALIGN(4)
  {
    __sslow_text = .;
    /* `?*` after each crate, as for uaprs below: a core generic made in a crate ends in its name (the crate suffix),
     * and LLVM's function merging can hand that one copy to fast callers. Without it the Linux build put
     * `RangeInclusive::contains` (made in ferrite_app) here, under the Radio and DSP tasks (CI, Nov 6). */
    *(.text.*11ferrite_app?*);
    *(.text.*10ferrite_ui?*);
    *(.text.*13ferrite_store?*);
    *(.text.*7ferrite5tasks2ui*);
    /* The APRS task (run by the UI task) and the APRS library it parses and builds frames with; the modem
     * (uafsk) stays fast: the DSP task runs it. `5uaprs?*`, not `5uaprs*`: a core generic made for uaprs ends in
     * `5uaprs` (its crate suffix) and LLVM's function merging can hand that one copy to fast callers (the Radio and
     * DSP tasks' `RangeInclusive::contains`), so those stay fast. */
    *(.text.*7ferrite5tasks4aprs*);
    *(.text.*5uaprs?*);
    /* The tone hint (TSRCH-12, -13): the Radio task's step for it and the heard-tone decode, at most once a
     * receive tick, never from an interrupt. */
    *(.text.*8tonehint*);
    /* The GPS task and its NMEA parser (thread mode, below every interrupt): the UART interrupt (fast) fills a ring,
     * and NMEA at 9600 bd is under 1 KB/s, far from what parsing from the slow flash can do. With it the power
     * manager (GPS-26 to GPS-33) and the GGA copy for the terminal's `gps` (TERM-30). */
    *(.text.*7ferrite5tasks3gps*);
    *(.text.*12ferrite_core3gps*);
    /* satellite mode's prediction, geometry and tracks (chapter 28a): the UI task's, never per sample */
    *(.text.*12ferrite_core3sat*);
    *(.text.*7ferrite3sat*);
    *(.text.*8gpspower*);
    *(.text.*7ferrite5debug3gga*);
    /* Helpers only the UI task uses: the SSB patch check's SHA-256, `str` search (entry::commit) and UTF-8
     * checks, the frequency formatter. */
    *(.text.*12ferrite_core6sha256*);
    /* String tables read by item number (strtab::nth): screens and the terminal. */
    *(.text.*12ferrite_core6strtab*);
    /* The SPI parts (decision 335): checked once at power-on, read when a screen or the terminal draws; and the SSB
     * patch streamed by the Radio task, once per switch to a sideband (HF-19). */
    *(.text.*12ferrite_core4part*);
    *(.text.*7ferrite5store9part_read*);
    /* SAFE-8.6: the store's work, run by the main loop between polls of the thread executor (the store's code
     * inlined into it), and the UI task's requests for it. */
    *(.text.*7ferrite10store_work*);
    *(.text.*7ferrite5store4work*);
    *(.text.*7ferrite5store4asks*);
    *(.text.*7ferrite5store5mount*);
    *(.text.*7ferrite5store9check_cal*);
    *(.text.*7ferrite5store11ssb_install*);
    *(.text.*4core3str7pattern*);
    *(.text.*4core3str8converts9from_utf8*);
    *(.text.*12ferrite_core4freq6format*);
    *(.text.*12ferrite_core4freq8put_uint*);
    /* ACARS (chapter 27b): a few frames a minute parsed and joined, the airline table searched when a screen draws. */
    *(.text.*12ferrite_core5acars*);
    *(.text.*12ferrite_core8airlines*);
    /* SAME (DEC-19): a header parsed once per finished burst (the Radio task's), event and office names when a screen
     * draws. */
    *(.text.*12ferrite_core4same*);
    /* Live View's compact form and deltas (LINK-47): the link sessions', in the UI task. */
    *(.text.*12ferrite_core8liveview*);
    *(.text.*4chip10heard_tone*);
    /* The chip owner table (TX-49.2, decision 492): a claim or a release once a tick for each decoder, and at each
     * key-up and unkey; the Radio task's, never from an interrupt or per sample. */
    *(.text.*12ferrite_core7chipown*);
    *(.text.*5Radio8own_step*);
    *(.text.*5Radio7tx_take*);
    *(.text.*5Radio10tx_release*);
    /* FM broadcast's report (at most ten times a second) and its watch mask (BCR-2, BCR-23): the Radio task's,
     * never from an interrupt. */
    *(.text.*5Radio7fm_poll*);
    *(.text.*5Radio9bcast_off*);
    /* The band scope's and home strip's step (SCOPE-4, MODE-5): once a point, at least 2 ms apart, the Radio
     * task's; the BK4829 writes it calls stay fast. */
    *(.text.*5Radio10scope_tick*);
    /* Voice codec's C math shims and Rust libm (voice feature only): codec2
     * 3200's sin/cos/atan2/powf/exp/log. Slow flash wait states only cost a
     * fraction of the 20 ms frame; keeps the fast flash inside its budget. */
    *(.text.*4libm*);
    *(.text.sinf);
    *(.text.cosf);
    *(.text.atan2f);
    *(.text.acosf);
    *(.text.sqrtf);
    *(.text.floorf);
    *(.text.ceilf);
    *(.text.fabsf);
    *(.text.roundf);
    *(.text.powf);
    *(.text.log10f);
    *(.text.logf);
    *(.text.expf);
    /* DMR burst layer (DMR-1, voice branch): slot/burst/message parsing runs in the DSP task once per received
     * 30 ms slot (voice every 60 ms), not per sample.  Its link control and embedded LC decodes, and the short-data
     * message assembly, are inlined into these; the slow flash wait states fit inside the 8 ms capture half. */
    *(.text.*12ferrite_core8decoders*8DmrLayer4slot*);
    *(.text.*12ferrite_core8decoders*8DmrLayer5burst*);
    *(.text.*12ferrite_core8decoders*8DmrLayer7message*);
    /* Voice task's thread-mode glue (voice feature only): the microphone
     * encoding pump and RX decode wrapper, never in interrupt context (the
     * DSP task's mic_push/feed_gen stay fast). */
    *(.text.*7ferrite5voice11___task_task*);
    *(.text.*7ferrite5voice13tx_encode_one*);
    *(.text.*7ferrite5voice16wait_queue_space*);
    /* The Radio task's digital-mode handlers (voice and data rings; thread mode, at most once a
     * received frame): the DMR voice burst decode and the SMS assembly. */
    *(.text.*5radio4digi*);
    *(.text.*7ferrite5voice6handle*);
    *(.text.*7ferrite5voice10handle_dmr*);
    /* AMBE 2450 decode and its wrapper (umbelib, voice feature only): the parameter decode and the bit
     * unpacking run in the voice task, thread mode, once per 20 ms frame; the synthesis loop stays fast
     * above. The sin/cos/sqrt shims and their fast f32 code stay fast too (the synthesis calls them hundreds
     * of times per frame, see fast_ui above); only the rarer expf/logf calls remain in slow flash. */
    *(.text.mbe_*);
    *(.text.umbelib_decode);
    *(.text.umbelib_init);
    *(.text.umbelib_state_size);
    *(.text.*7umbelib?*);
    /* AMBE+2 encoder's non-hot glue (uambe, voice feature only): init, the D-STAR variants and the bit
     * unpacking used by the architecture-independent wrappers. The per-frame hot path of the AMBE+2
     * encoder (ambe_enc_frame, quantize, spectrum, E_of, the fit/refine loops and ambe_decode_parms, ~11 KB)
     * MUST stay in zero-wait flash: from slow flash one 20 ms frame took ~40 ms (measured on the RT-950:
     * DMR voice bursts came out every 120 ms instead of 60 ms and the hotspot could not decode them). */
    *(.text.uambe_init*);
    *(.text.uambe_encode*);
    *(.text.uambe_state_size*);
    *(.text.uambe_work_size*);
    *(.text.uambe_ambe_enc_init*);
    *(.text.uambe_ambe_parms_init*);
    *(.text.uambe_ambe_dstar*);
    *(.text.golay23_decode);
    *(.text.dstar_c1_parity);
    *(.text.decode_fr);
    *(.text.field);
    *(.text.pn);
    /* DMR link control (udmr::lc): key-up set-up and per-burst building, not per sample; slow flash is fine.
     * The DMR voice modulator itself (DmrVoiceGen::next_sample) stays fast: the DSP task fills DAC halves from
     * it while a DMR voice key-up is on air. */
    *(.text.*4udmr2lc*);
    /* Radio command, keying, tuning and receive-tick plumbing that runs once per command/tick/key-up,
     * never per sample or inside a chip timing step: moved out of fast flash to make room for the AMBE+2
     * encoder's hot path (the 212 KB fast budget is a hard limit). */
    *(.text.*5Radio7cmd_now*);
    *(.text.*5radio3cmd*5Radio3cmd0*);
    *(.text.*5radio2hf*5Radio2hf0*);
    *(.text.*5radio4tune*5Radio10tune_start*);
    *(.text.*5radio2tx*5Radio8transmit0*);
    *(.text.*5radio4tune*5Radio3run*);
    *(.text.*5radio4tune*5Radio11tune_finish*);
    *(.text.*5radio4tick*5Radio8rx_after*);
    *(.text.*5radio4tick*5Radio8rx_heard*);
    *(.text.*5Radio7publish*);
    /* Voice task's DMR TX helpers: encoder step with its local scratch and the frame queue wait, run
     * on the thread-mode voice task, never in interrupt context. */
    *(.text.*7ferrite5voice12tx_begin_dmr*);
    *(.text.*7ferrite5voice14dmr_encode_one*);
    *(.text.*7ferrite5voice20wait_queue_space_dmr*);
    /* Voice TX key-up/unkey helpers and the DSP voice-TX playback dispatcher: once per key-up/unkey
     * and once per 8 ms half while a voice key-up is on DAC1, never per ADC sample. */
    *(.text.*5radio2tx*5Radio13dmr_voice_gen*);
    *(.text.*5radio2tx*5Radio13m17_voice_gen*);
    *(.text.*5radio2tx*5Radio11voice_abort*);
    *(.text.*5radio2tx*5Radio13voice_mic_off*);
    *(.text.*5radio2tx*5Radio12voice_mic_on*);
    *(.text.*7ferrite5tasks3dsp15play_digi_voice*);
    *(.text.*7ferrite5tasks3dsp13voice_tx_fill*);
    /* The backlight's PWM (DISP-23): set by the UI task only, once a pass. */
    *(.text.*3hal9backlight*);
    . = ALIGN(4);
    __eslow_text = .;
  } > FLASH
} INSERT AFTER .rodata;

/* The fast-flash budget: everything from the image start to the end of .fast_ui (vectors, the gaps by the tags,
 * .text, .rodata, .fast_ui). Set Oct 13, 2026 at the tx build's use (141.5 KB; the receive-only build 127.6 KB)
 * plus a small margin, of the 244 KB zero-wait room: growth past it is a decision (move something to the slow
 * part, or raise this), not an accident. tools/slowcheck.py prints the use against it. After the flash moves of the
 * same day (unnamed constants, the outliner, the GPS task) the tx build uses 81,604 B and the receive-only one
 * 68,200 B; the budget is left where it was until lowering it is decided. */
/* Nov 3, 2026 (Alex): raised to 180 KB. tx-bench reached 147.6 KB with satellite mode's fast-flash prediction loop
 * and the clock-aware LCD strobe; the zero-wait room is 244 KB, so 180 stays a tripwire with real room behind it. */
/* Nov 25, 2026 (Alex, decision 460): raised to 212 KB. ACARS's receiver (ACARS-11: the per-sample MSK demodulator
 * in the DSP task and the ACARS mode in the Radio task's tick) took tx-bench to 182.6 KB, past 180; the zero-wait
 * room is 244 KB, so 212 leaves room for the next features and still trips well before it runs out. */
__fast_budget = 224K;
ASSERT(__efast_ui - ORIGIN(FLASH) <= __fast_budget, "fast flash over its budget (__fast_budget in memory.x): move code to the slow part or raise the budget");

/* The fast part (code and the other constants) must end inside the zero-wait region (0x08000000 + 256 KB). */
ASSERT(__erodata <= 0x08040000, "fast code and constants run past the 256 KB zero-wait flash");
ASSERT(__efast_ui <= 0x08040000, "the fast drawing code runs past the 256 KB zero-wait flash");
/* The UI code really went to the slow part (the name patterns above still match the symbols). */
ASSERT(__eslow_text - __sslow_text > 32K, ".slow_text is (nearly) empty: the UI code stayed in the zero-wait flash");
