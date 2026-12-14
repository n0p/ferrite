# um17

**M17 below the modem: callsigns, the error-correcting codes and the three frame types, in `no_std` Rust with no
allocation.**

M17 is the open VHF/UHF digital voice and data protocol (4800 symbols/s of 4FSK, 9600 bit/s, 40 ms frames). This
crate is the protocol layer only: an LSF says what a transmission is, stream frames carry a link that keeps going,
packet frames carry a message, and Golay(24,12) and a rate 1/2, K=5 convolutional code with puncturing protect both.
Bits in, bits out: the 4FSK modem is [u4fsk](../u4fsk), and the voice codec (Codec 2) is not here at all. It is
`no_std`, allocates nothing, and uses integers only.

Part of [udigimodes](../../README.md), digital-mode libraries for microcontrollers. Written for
[Ferrite](../../README.md), free firmware for the Radtel RT-950 Pro handheld.

Status: **prototype, 0.1**. Checked against the vectors the M17 specification prints (callsigns, CRC, the interleaver
table, the Golay generating matrix, the randomizer sequence) and against itself in both directions, clean and with
noise. Not yet on a radio, and not yet against another implementation on the air.

## At a glance

| | |
| --- | --- |
| `Lsf` | 32 B (DST, SRC, TYPE, META and CRC) |
| `StreamFrame` | 20 B, `PacketFrame` 27 B, `Lich` 6 B |
| `Viterbi` (soft decoder state) | 568 B |
| `packet::Assembler` (a whole packet) | 840 B |
| Decoding one payload | 1.0 to 1.3 KB of stack |
| Golay decoder tables | 1 KB of flash |

## Using it

```rust
use um17::address;
use um17::{Lsf, Meta, Type, stream::{Lich, StreamFrame}, packet::{PacketFrame, Splitter, Assembler}};

// A link set-up frame: where to, from whom, what it is, and 14 bytes of metadata.
let mut lsf = Lsf::new();
lsf.dst = address::encode("M17-M17 C")?;      // a reflector module
lsf.src = address::encode("AB1CD")?;
lsf.kind = Type::stream(um17::lsf::DATA_TYPE_VOICE, Meta::Text);
lsf.meta = um17::sms::meta_block(0, 1, "Hola, 73!")?;   // a short message beside the voice

// Transmit: 368 payload bits for the modulator, sync burst first (see `um17::sync`).
let mut payload = [0u8; um17::PAYLOAD_BYTES];
lsf.encode(&mut payload);

// Receive: the demodulator's soft bits (sign is the bit, magnitude the confidence), the frame back.
let back = Lsf::decode(&soft_bits).expect("a frame that checks");
```

Stream frames repeat 40 bits of that LSF each (the LICH, Golay protected, so a late listener can rebuild it from one
superframe of six), count themselves in a 16-bit frame number whose top bit ends the stream, and carry 128 bits:

```rust
let lich = Lich::of(&lsf.to_bytes(), 0).unwrap();
let frame = StreamFrame { number: 0, end: false, payload: codec2_frame };
frame.encode(&lich, &mut payload);
let (frame, lich) = StreamFrame::decode(&soft_bits).expect("a frame");
```

Packet mode takes one message of up to 823 bytes in 1 to 33 frames; splitting, reassembly and the CRC are here:

```rust
let frames = Splitter::new(&packet_data).unwrap();   // data type specifier and payload
for frame in frames { frame.encode(&mut payload); transmit(payload); }

let mut asm = Assembler::new();
for frame in received {                               // PacketFrame::decode of each payload
    if let Some(Ok(n)) = asm.push(&frame) {
        handle(asm.data());                           // n bytes, CRC checked
    }
}
```

A short message is a packet with data type specifier 0x05 (`sms::packet`) or up to four blocks of thirteen bytes in
the META field (`sms::meta_block`, `sms::Sms` to put them back together).

## How it works

The transmitter, per frame type:

1. **Contents** as fields, most significant bit first: LSF 240 bits, stream 144, packet 206.
2. **Convolutional code**: four zero flush bits, then rate 1/2, K=5, with generators `1 + D^3 + D^4` and
   `1 + D + D^2 + D^4`, the two bits read alternately.
3. **Puncturing**: P1 keeps 368 of the LSF's 488 coded bits, P2 keeps 272 of a stream frame's 296, P3 keeps 368 of
   a packet frame's 420.
4. **LICH** (stream only): 40 bits of LSF and a 3-bit counter, four Golay(24,12) codewords, 96 bits, put in front of
   the 272.
5. **Interleaving**: bit `x` becomes bit `(45x + 92x^2) mod 368`, which spreads a burst of errors and separates the
   bits of each Golay codeword.
6. **Randomizing**: every one of the 368 bits is XORed with the specification's 46-byte sequence (Appendix B), which
   is exactly one payload long and starts again at every frame. It happens here, after the interleaver, because that
   is where the physical layer does it (§1.4.4); no frame type escapes it, the LSF included (§2.7). A long run of
   equal payload bits would otherwise go out as a long run of one symbol, with nothing for a receiver's timing loop
   and all of the energy at one frequency.

The receiver undoes each step: derandomize, deinterleave, Golay for the LICH (three errors per codeword, hard
decisions), depuncture with erasures where bits were dropped, and a soft-decision Viterbi decoder (16 states, 244
survivors, one path metric per state). The LSF's CRC and the packet's CRC are the last word: a frame that arrives
wrong is dropped, not handed over.

Callsigns: up to nine characters of a 40-symbol alphabet (space, A-Z, 0-9, `-`, `/`, `.`) in the 48-bit DST and SRC
fields, read last character first; `@ALL` is the broadcast address, `#` and up to eight characters a hash address.

## Testing

```sh
cargo test -p um17
```

- Callsigns: the specification's worked vectors, the padding rules, all 62,400 texts of up to three characters, and
  40,000 random addresses in the standard and hash ranges.
- Golay: the generating matrix of the specification, all 4096 codewords, and every error of one, two and three bits
  in every codeword (9.5 million decodes); four errors are reported, not guessed at.
- Code: known output vectors for the encoder, every block length from 1 to 64 bits, all three puncturing schemes
  bit for bit, and the interleaver against the specification's table.
- Randomizer: the specification's sequence (its first and last bytes, and an all-zero payload coming out as the
  sequence itself), the round trip over every length, a run of 368 equal bits turned into 176 ones with a longest run
  of 9, and the placement: a payload with the randomizer undone is the interleaver's output bit for bit, and the
  Type 4 bits without it decode as nothing.
- Frames: fields where they belong, round trips through the air, one error always corrected and a handful usually,
  and every wrong frame either dropped or exact. Packets: splitting and reassembly from 1 to 823 bytes, a lost frame
  (the counter says so, or the CRC does), and a bit wrong.
- Messages: both forms, four blocks out of order, a character split across two blocks.

## Licence

[PolyForm Noncommercial 1.0.0](../../LICENSE.md).
