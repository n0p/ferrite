# udmr

DMR Tier II layer 2 for microcontrollers: the bits and frames between the 4FSK modem and a call. Framing only — no
modem, no vocoder, no transmission timing. `no_std`, no allocation, every buffer a fixed array.

```text
one outbound slot (288 bits, 30 ms)   CACH 24 | burst 264 (27,5 ms)
burst                                 payload 108 | centre 48 | payload 108
data burst                            info 98 | slot type 10 | sync 48 | slot type 10 | info 98
voice burst, embedded signalling      vocoder 108 | EMB 8 | embedded 32 | EMB 8 | vocoder 108
```

| module | what it holds | sizes |
| --- | --- | --- |
| `sync` | the 48-bit sync patterns (BS/MS voice and data, RC, reserved) and a detector with a bit-error tolerance, either polarity | 48 bits |
| `cach` | access type, TDMA channel, LCSS, 17 payload bits, Hamming (7,4) TACT, interleaved as figure B.9 | 24 bits |
| `slot` | colour code, data type, Golay (20,8) parity | 20 bits |
| `emb` | colour code, privacy, LCSS, quadratic residue (16,7,6) parity | 16 bits |
| `bptc` | BPTC(196,96): 9 × 11 matrix, Hamming (15,11) rows, Hamming (13,9) columns, ×181 interleaver | 96 → 196 bits |
| `rs` | Reed-Solomon (12,9) over GF(2^8), primitive polynomial 0x11D, one symbol corrected | 9 + 3 octets |
| `crc` | CRC-CCITT (0x1021, initial 0, final inversion) and CRC-8 (0x07) | 16 / 8 bits |
| `hamming`, `blocks` | the small codes above, from the standard's generator matrices | |
| `burst` | voice and data bursts assembled and taken apart (voice with sync or EMB, data with sync or EMB + Reverse Channel), and the CACH + burst outbound slot | 264 / 288 bits |
| `lc` | voice Link Control: Group/Unit Voice Channel User and Terminator with LC (RS(12,9), masks 0x96/0x99), embedded LC BPTC(128,72) with 5-bit checksum, and a six-burst voice superframe from 18 AMBE frames | 96 / 128 bits |
| `rc` | Reverse Channel PDU: 11 bits, Hamming (16,11,4) and a copy, as a data burst's centre carries them | 32 bits |
| `csbk` | unit-to-unit (P2P) request and answer, base-station broadcast activation, preamble, NACK; CRC-CCITT, mask 0xA5A5, colour code checked in the Slot Type | 96 bits |
| `shortdata` | UDT header, data blocks, message CRC, ISO 7-bit and ISO 8859-1 text | 96 bits/block, 34 octets of data |

## Where the numbers come from

Every constant carries the table it comes from and the standard's URL in the comment above it:

- ETSI TS 102 361-1, *DMR Air Interface (AI) protocol* — sync (table 9.2), burst layouts (§4.2.2, §6.1 to §6.3, annex
  E), CACH (table 9.5, figure B.9), FEC matrices (tables B.11 to B.18, B.21), short data (tables 9.17D, 9.17E, 9.51).
- ETSI TS 102 361-2, *DMR voice and generic services and facilities* — CSBK opcodes (table B.2) and their PDUs
  (tables 7.5a to 7.7).

`tests/spec.rs` pins the implementation to the standard's own numbers: the six sync words and their complement
relations, the generator matrices (by their minimum distance and their single-symbol rows), the RS generator polynomial
as (x + α)(x + α²)(x + α³), the CACH bit order, and the idle message of §D.2, whose 96 information bits and all 196
encoded bits the standard prints. `tests/units.rs` round-trips every field and injects errors up to each code's design
distance; `tests/frames.rs` takes a slot off a bit stream by its sync and reads a CSBK and a text message back.

## What is not here yet

- Transmission timing (TDMA slots and frames) and the modem: a burst is bits, `u4fsk` is the radio.
- The variable-length BPTC of the Short LC in the CACH (§B.2.3): the 17 CACH payload bits are carried opaquely, so
  a Short LC cannot be built yet (the embedded-signalling BPTC(128,72) and the voice LC header/terminator are in
  [`lc`](src/lc.rs); an embedded Reverse Channel field in a voice burst's centre is not built).
- Rate ¾ trellis and rate 1 payload coding (BPTC(196,96) is what every payload here uses).
- Direct-mode sync patterns: the table has none, so a direct-mode burst is matched with the mobile station's patterns.
- Text: the 16-bit Unicode UDT format and the exact pad-nibble rules, both `TODO(source)` on TS 102 361-3, which was
  not readable when this was written. The crate assumes whole pad octets counted as two nibbles each and refuses the
  Unicode format rather than guessing.
