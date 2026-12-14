#![allow(clippy::needless_range_loop)] // bit positions are indexes, not elements
//! Short messages: the packet form (protocol 0x05 and a terminated string) and the META form (a control byte and
//! one block of thirteen bytes per LSF).

mod common;

use um17::lsf::{Meta, META_BYTES};
use um17::packet::{Assembler, Splitter};
use um17::sms::{self, Sms};

#[test]
fn a_message_in_a_packet() {
    let mut buf = [0u8; 64];
    let n = sms::packet("Hello, M17!", &mut buf).expect("fits");
    assert_eq!(n, 11 + 2);
    assert_eq!(buf[0], sms::PROTOCOL);
    assert_eq!(&buf[1..n - 1], b"Hello, M17!");
    assert_eq!(buf[n - 1], 0);
    assert_eq!(sms::text(&buf[..n]), Some("Hello, M17!"));
    // A packet frame pads its last chunk with zeros, so the terminator is not the end of the buffer.
    let mut padded = [0u8; 25];
    padded[..n].copy_from_slice(&buf[..n]);
    assert_eq!(sms::text(&padded), Some("Hello, M17!"));
    // The protocol byte is what makes it a message.
    let mut other = buf;
    other[0] = 0x01;
    assert_eq!(sms::text(&other[..n]), None);
    // Without its terminator it is not one either.
    assert_eq!(sms::text(&buf[..n - 1]), None);
}

#[test]
fn a_message_has_a_length_limit() {
    let text = "a".repeat(sms::MAX_PACKET);
    let mut buf = vec![0u8; sms::MAX_PACKET + 2];
    assert_eq!(sms::packet(&text, &mut buf), Some(sms::MAX_PACKET + 2));
    assert_eq!(sms::text(&buf), Some(text.as_str()));
    // One byte more does not fit in a packet.
    let text = "a".repeat(sms::MAX_PACKET + 1);
    let mut buf = vec![0u8; sms::MAX_PACKET + 3];
    assert_eq!(sms::packet(&text, &mut buf), None);
    // A buffer that is too small is refused rather than cut short.
    let mut small = [0u8; 4];
    assert_eq!(sms::packet("abc", &mut small), None);
    assert!(sms::packet("ab", &mut small).is_some());
}

#[test]
fn a_message_goes_through_a_packet_mode_transmission() {
    // The whole way: text to packet data, packet data to frames, frames back to text.
    let mut data = [0u8; 32];
    let n = sms::packet("Hola, 73!", &mut data).expect("fits");
    let frames: Vec<_> = Splitter::new(&data[..n]).unwrap().collect();
    let mut asm = Assembler::new();
    let mut done = None;
    for f in &frames {
        let mut payload = [0u8; um17::PAYLOAD_BYTES];
        f.encode(&mut payload);
        let got = um17::packet::PacketFrame::decode(&common::soft(&payload)).expect("decodes");
        if let Some(r) = asm.push(&got) {
            done = Some(r);
        }
    }
    assert_eq!(done, Some(Ok(n)));
    assert_eq!(sms::text(asm.data()), Some("Hola, 73!"));
}

#[test]
fn blocks_of_a_message() {
    assert_eq!(sms::blocks(""), None);
    assert_eq!(sms::blocks("x"), Some(1));
    assert_eq!(sms::blocks(&"x".repeat(13)), Some(1));
    assert_eq!(sms::blocks(&"x".repeat(14)), Some(2));
    assert_eq!(sms::blocks(&"x".repeat(39)), Some(3));
    assert_eq!(sms::blocks(&"x".repeat(52)), Some(4));
    assert_eq!(sms::blocks(&"x".repeat(53)), None);
}

#[test]
fn the_control_byte_names_the_blocks() {
    // Top nibble: one bit per block the message uses. Bottom nibble: one bit for the block this is.
    assert_eq!(sms::meta_block(0, 1, "hi").unwrap()[0], 0x11);
    assert_eq!(sms::meta_block(0, 2, &"x".repeat(14)).unwrap()[0], 0x31);
    assert_eq!(sms::meta_block(1, 2, &"x".repeat(14)).unwrap()[0], 0x32);
    assert_eq!(sms::meta_block(2, 3, &"x".repeat(30)).unwrap()[0], 0x74);
    assert_eq!(sms::meta_block(3, 4, &"x".repeat(40)).unwrap()[0], 0xF8);
    // A single block is the packet mode case: 0x11 is the only control byte there.
    assert_eq!(sms::meta_block(0, 1, "hello").unwrap()[0], 0x11);
    // Thirteen bytes of text after the control byte, the rest padded with spaces.
    let b = sms::meta_block(0, 2, "abcdefghijklmn").unwrap();
    assert_eq!(&b[1..14], b"abcdefghijklm");
    let b = sms::meta_block(1, 2, "abcdefghijklmn").unwrap();
    assert_eq!(&b[1..3], b"n ");
    assert_eq!(&b[3..], &[b' '; 11]);
    let b = sms::meta_block(0, 1, "hello").unwrap();
    assert_eq!(&b[1..6], b"hello");
    assert_eq!(&b[6..], &[b' '; 8]);
    assert_eq!(b.len(), META_BYTES);
    // Out of range: no block past the end, no empty message, no over-long one.
    assert_eq!(sms::meta_block(2, 2, "hi"), None);
    assert_eq!(sms::meta_block(0, 1, ""), None);
    assert_eq!(sms::meta_block(0, 4, ""), None);
    assert_eq!(sms::meta_block(0, 5, "hi"), None);
    assert_eq!(sms::meta_block(0, 4, &"x".repeat(53)), None);
}

#[test]
fn a_message_over_the_meta_field() {
    // One block, as a stream's LSF carries it.
    let mut lsf = um17::Lsf::new();
    lsf.meta = sms::meta_block(0, 1, "Hola, 73!").unwrap();
    lsf.kind = um17::Type::stream(um17::lsf::DATA_TYPE_VOICE, Meta::Text);
    let mut msg = Sms::new();
    assert_eq!(msg.push(&lsf.meta), Some("Hola, 73!"));
    // The same LSF after a trip through the air.
    let mut payload = [0u8; um17::PAYLOAD_BYTES];
    lsf.encode(&mut payload);
    let back = um17::Lsf::decode(&common::soft(&payload)).expect("decodes");
    let mut msg = Sms::new();
    assert_eq!(msg.push(&back.meta), Some("Hola, 73!"));
}

#[test]
fn a_long_message_arrives_a_block_at_a_time() {
    let text = "M17 SMS: the quick brown fox jumps over the lazy dog";
    assert_eq!(text.len(), 52);
    let n = sms::blocks(text).unwrap();
    assert_eq!(n, 4);
    let mut msg = Sms::new();
    for block in 0..n {
        let meta = sms::meta_block(block, n, text).unwrap();
        let got = msg.push(&meta);
        if block + 1 < n {
            assert_eq!(got, None, "block {block}");
        } else {
            assert_eq!(got, Some(text));
        }
    }
    // Blocks that arrive out of order are put where they belong.
    let mut msg = Sms::new();
    let blocks: Vec<[u8; META_BYTES]> = (0..n).map(|b| sms::meta_block(b, n, text).unwrap()).collect();
    assert_eq!(msg.push(&blocks[2]), None);
    assert_eq!(msg.push(&blocks[0]), None);
    assert_eq!(msg.push(&blocks[3]), None);
    assert_eq!(msg.push(&blocks[1]), Some(text));
    // A block repeated does no harm.
    let mut msg = Sms::new();
    let one = sms::meta_block(0, 1, "again").unwrap();
    assert_eq!(msg.push(&one), Some("again"));
    assert_eq!(msg.push(&one), Some("again"));
    // No text at all: a zero control byte.
    let mut msg = Sms::new();
    assert_eq!(msg.push(&[0u8; META_BYTES]), None);
    // A control byte with two block bits set is not a block.
    let mut odd = sms::meta_block(0, 4, text).unwrap();
    odd[0] = 0x33;
    assert_eq!(msg.push(&odd), None);
}

#[test]
fn padding_is_not_part_of_the_message() {
    // The last block is padded with spaces, and the receiver drops them.
    let text = "short";
    let meta = sms::meta_block(0, 1, text).unwrap();
    let mut msg = Sms::new();
    assert_eq!(msg.push(&meta), Some("short"));
    // The control byte of a full message says so, and the text is read whole.
    let meta = sms::meta_block(0, 1, "thirteen char").unwrap();
    let mut msg = Sms::new();
    assert_eq!(msg.push(&meta), Some("thirteen char"));
}

#[test]
fn a_message_can_split_a_character() {
    // Thirteen bytes a block: a two-byte character on a boundary is put back together by the receiver.
    let text = format!("{}é{}", "x".repeat(12), "y".repeat(8));
    assert_eq!(text.len(), 22);
    let n = sms::blocks(&text).unwrap();
    assert_eq!(n, 2);
    let mut msg = Sms::new();
    assert_eq!(msg.push(&sms::meta_block(0, n, &text).unwrap()), None);
    assert_eq!(msg.push(&sms::meta_block(1, n, &text).unwrap()), Some(text.as_str()));
}

#[test]
fn an_invalid_string_is_refused() {
    // The META field is UTF-8; bytes that are not a character are not a message.
    let mut meta = sms::meta_block(0, 1, "abc").unwrap();
    meta[1] = 0xFF;
    let mut msg = Sms::new();
    assert_eq!(msg.push(&meta), None);
    // A packet whose text is not UTF-8 is refused too.
    let payload = [sms::PROTOCOL, 0xC3, 0x28, 0];
    assert_eq!(sms::text(&payload), None);
}
