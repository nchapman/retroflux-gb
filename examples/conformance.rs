//! Write an original post-boot DMG test cartridge, without a boot ROM or game assets.

use std::env;
use std::fs::File;
use std::io::{self, Write};

fn main() -> io::Result<()> {
    let mut args = env::args_os().skip(1);
    let (Some(path), None) = (args.next(), args.next()) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "usage: conformance PATH.gb",
        ));
    };
    File::create_new(path)?.write_all(&cartridge())
}

fn cartridge() -> Vec<u8> {
    let mut rom = vec![0u8; 32768];
    rom[0x100..0x103].copy_from_slice(&[0xc3, 0x50, 0x01]); // JP $0150, past the header
    rom[0x134..0x13f].copy_from_slice(b"RETROFLUXGB");
    rom[0x147] = 0x03; // MBC1 + RAM + battery
    rom[0x149] = 0x02; // 8 KiB RAM
    rom[0x14d] = rom[0x134..=0x14c]
        .iter()
        .fold(0u8, |acc, byte| acc.wrapping_sub(*byte).wrapping_sub(1));

    // Like tests/headless.rs's working_rom, scroll the background using a
    // guest counter. Here the counter itself lives in battery-backed RAM.
    let mut code = vec![
        0x3e, 0x0a, 0xea, 0x00, 0x00, // enable MBC1 RAM
        0xaf, 0xe0, 0x40, // LCD off for tile writes
        0x21, 0x00, 0x80, // HL = tile 0
    ];
    for row in 0..8 {
        // Diagonal stripes: LD A,pattern; LD (HL+),A for both bitplanes.
        code.extend([0x3e, 0x0fu8.rotate_left(row), 0x22, 0x22]);
    }
    for (register, value) in [
        (0x47, 0xe4), // background palette
        (0x40, 0x91), // LCD and background on
        (0x26, 0x80), // APU on
        (0x24, 0x77), // full terminal volume
        (0x25, 0x11), // pulse 1 to both terminals
        (0x11, 0x80), // 50% duty
        (0x12, 0x50), // constant volume
        (0x13, 0x00),
        (0x14, 0x87), // trigger 512 Hz, no length limit
    ] {
        code.extend([0x3e, value, 0xe0, register]); // LD A,value; LDH (register),A
    }
    code.extend([
        0x21, 0x00, 0xa0, // HL = first save byte
        0xf0, 0x44, 0xfe, 144, 0x20, 0xfa, // wait for LY == 144 (VBlank)
        0x34, 0x7e, 0xe0, 0x43, // INC (HL); LD A,(HL); LDH (SCX),A
        0xf0, 0x44, 0xfe, 144, 0x28, 0xfa, // wait for LY != 144
        0x18, 0xee, // repeat next VBlank
    ]);
    rom[0x150..0x150 + code.len()].copy_from_slice(&code);
    rom
}

#[test]
fn snapshots_reject_bad_magic_and_keep_newer_battery_data() {
    use retroflux_gb::GameBoy;
    use retroflux_sdk::{Content, Load};
    use retroflux_test_host::conformance::{Checks, Frame};

    let rom = cartridge();
    let frames = [Frame::default(); 20];
    let load = Load::content(Content::Bytes(&rom));
    let checks = Checks::<GameBoy>::new(load, &frames).with_state();
    checks.rejects_corruption(5, |bytes| bytes[0] ^= 1).unwrap();
    checks.restore_with_newer_persistence(5, 15).unwrap();
}

#[test]
fn default_session_scrolls_plays_audio_and_updates_battery_ram() {
    use retroflux_gb::GameBoy;
    use retroflux_sdk::Content;
    use retroflux_test_host::TestHost;

    let mut host = TestHost::<GameBoy>::load(Content::Bytes(&cartridge())).unwrap();
    let initial = host.save_ram().unwrap();
    assert_eq!(initial.len(), 8192);
    host.run_frames(59).unwrap();
    let frame = host.video.last_frame().unwrap().data.to_vec();
    let samples = host.audio.samples().len();
    let counter = host.save_ram().unwrap()[0];
    host.run_frames(1).unwrap();
    assert!(host.video.last_frame().unwrap().data != frame);
    assert!(
        host.audio.samples()[samples..]
            .iter()
            .any(|s| s.left != 0 && s.right != 0)
    );
    let saved = host.save_ram().unwrap();
    assert_ne!(saved[0], initial[0]);
    assert_eq!(saved[0], counter.wrapping_add(1));
}
