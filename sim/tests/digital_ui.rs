//! Chapter 28b's digital voice UI through real keys in the simulator: the Digital voice submenu, editable DMR
//! settings and M17 destination, persistence across a power cycle, and the quick menu's DMR target picker.

mod common;

use common::Radio;
use ferrite_app::dmr::DmrContact;
use ferrite_core::keys::Key;
use ferrite_sim::simcore::Event;
use ferrite_ui::text::Buf;

fn contact(kind: u8, id: u32, name: &[u8]) -> DmrContact {
    let mut n = Buf::<16>::new();
    n.set(name);
    DmrContact { kind, id, name: n }
}

/// MENU 0 3 9 is Digital voice with M17 at 1 and DMR at 2 (no tenth Tools item); both cards open, and BACK
/// returns through the submenu. DMR settings and M17's destination are edited with real keys, the hints name
/// what OK types, and both survive a power cycle from the store's flash.
#[test]
fn digital_voice_menu_edit_and_persist() {
    let mut r = Radio::new();
    r.run("menu 0 3; wait 200ms");
    r.expect_text("Digital voice").expect_text("M17, DMR").expect_no_text("10 DMR");
    r.run("type 9; wait 200ms");
    r.expect_text("M17").expect_text("DMR");
    // M17 card -> options -> Destination: text entry opens empty (no stale buffer), types digits, saves.
    r.run("type 1; wait 200ms");
    r.expect_screen("M17");
    r.run("hold OK; wait 200ms");
    r.expect_screen("Options").expect_text("Destination");
    r.run("press 3; wait 200ms");
    r.expect_screen("Text entry");
    r.type_("##12345");
    r.press(Key::Menu);
    r.wait(200);
    r.expect_screen("M17");
    assert_eq!(r.sim.app().settings().m17_dst.as_bytes(), b"12345");
    // BACK from the card returns to Digital voice, then Tools.
    r.press(Key::Exit);
    r.wait(100);
    r.expect_screen("Settings group").expect_text("M17");

    // DMR card -> options -> DMR settings: DMR ID and talkgroup type; colour code and timeslot step.
    r.run("type 2; wait 200ms");
    r.expect_screen("DMR");
    r.run("hold OK; wait 200ms; press 3; wait 200ms");
    r.expect_screen("DMR settings").expect_text("OK Type").expect_text("OK types the DMR ID");
    r.press(Key::Menu);
    r.wait(200);
    r.expect_screen("Text entry");
    r.type_("1234567");
    r.press(Key::Menu);
    r.wait(200);
    r.expect_screen("DMR settings").expect_text("1234567");
    assert_eq!(r.sim.app().settings().dmr_id, 1_234_567);
    // Colour code: right arrow picks the cell, the knob changes it, the hints say Knob Change.
    r.press(Key::Right);
    r.wait(100);
    r.expect_text("Knob Change").expect_text("0-15: the colour code");
    r.knob(1);
    r.wait(200);
    assert_eq!(r.sim.app().settings().dmr_cc, 2);
    // Talkgroup: down to its cell, OK types it (the old value is there to delete), hint OK Type.
    r.press(Key::Down);
    r.wait(100);
    r.expect_text("OK types the talkgroup").expect_text("OK Type");
    r.press(Key::Menu);
    r.wait(200);
    r.expect_screen("Text entry").expect_text("1");
    r.press(Key::Exit);
    r.wait(100);
    r.type_("4242");
    r.press(Key::Menu);
    r.wait(200);
    r.expect_screen("DMR settings").expect_text("4242");
    assert_eq!(r.sim.app().settings().dmr_tg, 4242);

    // The settings autosave 2 s after a change: a power cycle brings all of them back.
    r.wait(2500);
    r.event(Event::PowerSwitch);
    r.wait(4000);
    r.event(Event::PowerSwitch);
    r.wait(4000);
    r.expect_screen("Home");
    let s = r.sim.app().settings();
    assert_eq!((s.dmr_id, s.dmr_cc, s.dmr_tg), (1_234_567, 2, 4242));
    assert_eq!(s.m17_dst.as_bytes(), b"12345");
}

/// The quick menu on a digital VFO/channel (hold \*) and on the DMR card: the target picker lists DMR_CONTACT
/// entries and Type ID, the pick shows in the quick menu and the DMR card, and a typed ID replaces it.
#[test]
fn dmr_quick_menu_target_journey() {
    let mut r = Radio::new();
    assert!(r.sim.store().dmr_contact_set(3, &contact(1, 9, b"Local")));
    assert!(r.sim.store().dmr_contact_set(5, &contact(0, 1_234_567, b"Alice")));
    // A digital VFO: the hint bar offers * Quick and hold * opens the DMR quick menu.
    r.home();
    r.sim.term_feed(b"\r:slot A dmr\r");
    r.wait(300);
    r.expect_screen("Home").expect_text("* Quick");
    r.run("hold STAR; wait 200ms");
    r.expect_screen("Options").expect_text("DMR quick").expect_text("Target").expect_text("Defaults");

    // Target -> picker (Local at DMR_CONTACT index 3, Alice at 5, Type ID last) -> OK picks Local.
    r.run("press 1; wait 200ms");
    r.expect_screen("DMR contacts").expect_text("Local").expect_text("Alice").expect_text("Type ID...");
    r.press(Key::Menu);
    r.wait(200);
    r.expect_screen("Options").expect_text("Local");
    r.press(Key::Exit);
    r.wait(200);
    r.expect_screen("Home");

    // The DMR card shows the chosen talkgroup in its Talkgroup row and at its foot.
    r.run("menu 0 3; wait 200ms; type 9; wait 200ms; type 2; wait 200ms");
    r.expect_screen("DMR").expect_text("Local").expect_text("Target: Local");

    // The quick menu on the card: Type ID (row 2) opens an empty text entry; 4242 becomes the target.
    r.run("hold STAR; wait 200ms");
    r.expect_screen("Options").expect_text("DMR quick");
    r.run("press 2; wait 100ms; press OK; wait 200ms");
    r.expect_screen("Text entry");
    r.type_("4242");
    r.press(Key::Menu);
    r.wait(200);
    r.expect_screen("DMR").expect_text("ID 4242").expect_text("Target: ID 4242");
    let s = r.sim.app().settings();
    assert_eq!((s.dmr_to_kind, s.dmr_tg, s.dmr_to_idx), (3u8, 4242, 0xFF));

    // Write a message from the quick menu: the compose page names the chosen target.
    r.run("hold STAR; wait 200ms");
    r.expect_screen("Options");
    r.run("press 4; wait 100ms; press OK; wait 200ms");
    r.expect_screen("Write message").expect_text("ID 4242");
}

/// The M17 quick menu from its card: Destination, Messages, Write a message; Destination shows the current value.
#[test]
fn m17_quick_menu_journey() {
    let mut r = Radio::new();
    r.run("menu 0 3; wait 200ms; type 9; wait 200ms; type 1; wait 200ms");
    r.expect_screen("M17").expect_text("* Quick");
    r.run("hold STAR; wait 200ms");
    r.expect_screen("Options").expect_text("M17 quick").expect_text("Destination").expect_text("None");
    r.run("press 1; wait 200ms");
    r.expect_screen("Text entry");
    r.type_("##7654321");
    r.press(Key::Menu);
    r.wait(200);
    r.expect_screen("M17");
    assert_eq!(r.sim.app().settings().m17_dst.as_bytes(), b"7654321");
    r.run("hold STAR; wait 200ms");
    r.expect_screen("Options").expect_text("7654321");
}
