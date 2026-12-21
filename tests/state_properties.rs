//! Bounded public-API checks using a generated, battery-free guest.

use retroflux_gb::{
    Buttons, GameBoy, HeaderError, MODEL_OPTION, Model, ModelPreference, StateError,
};
use retroflux_sdk::{Content, Emulator};
use retroflux_test_host::TestHost;

fn cartridge(ram_code: u8) -> Vec<u8> {
    let mut rom = vec![0; 32768];
    let program = [
        0x21, 0, 0xc0, // HL = WRAM
        0xf0, 0, 0x86, 0x77, // loop: accumulate P1 in (HL)
        0xe0, 0x43, // scroll X
        0xea, 0, 0x80, // try to update tile data during scanout
        0x18, 0xf5, // JR loop
    ];
    rom[0x100..0x100 + program.len()].copy_from_slice(&program);
    rom[0x143] = 0x80;
    rom[0x149] = ram_code;
    rom[0x14d] = rom[0x134..=0x14c]
        .iter()
        .fold(0u8, |sum, byte| sum.wrapping_sub(*byte).wrapping_sub(1));
    rom
}

fn snapshot(gb: &GameBoy) -> Vec<u8> {
    let mut image = vec![0xa5; GameBoy::SAVE_STATE_BYTES];
    gb.save_state(&mut image).unwrap();
    image
}

#[test]
fn changing_input_and_irregular_partitions_survive_repeated_restore() {
    let rom = cartridge(0);
    for model in [Model::Dmg, Model::Cgb] {
        let new = || GameBoy::new(&rom, ModelPreference::Force(model)).unwrap();
        let mut uninterrupted = new();
        let mut split = new();
        for step in 0..32u8 {
            let buttons = Buttons {
                actions: step & 15,
                directions: step.rotate_left(2) & 15,
            };
            uninterrupted.set_buttons(buttons);
            split.set_buttons(buttons);
            let budget = 1 + u32::from(step) * 4093 % 9377;
            uninterrupted.run_cycles(budget);
            // Budgets are minima. Charge instruction overshoot against the
            // next slice, rather than adding up independent requested times.
            let start = split.dots();
            for part in 1..=7 {
                let target = start + u64::from(budget * part / 7);
                if split.dots() < target {
                    split.run_cycles((target - split.dots()) as u32);
                }
            }
            assert_eq!(split.dots(), uninterrupted.dots(), "{model:?} step {step}");
            let checkpoint = snapshot(&split);
            assert!(
                checkpoint == snapshot(&uninterrupted),
                "{model:?} step {step}"
            );
            split = new();
            split.restore_state(&checkpoint).unwrap();
            assert!(snapshot(&split) == checkpoint, "{model:?} step {step}");
        }
    }
}

#[test]
fn v8_sdk_checkpoint_round_trips_through_the_native_api() {
    let rom = cartridge(0);
    let mut host = TestHost::<GameBoy>::load(Content::Bytes(&rom)).unwrap();
    host.run_frames(3).unwrap();
    let bytes = host.capture_state().unwrap();
    assert_eq!(&bytes[..6], b"RFGB\x08\0");
    assert_eq!(&bytes[6..38], blake3::hash(&rom).as_bytes());
    assert_eq!(
        blake3::hash(&bytes).to_hex().as_str(),
        "73a01f95d47e9d209c83f5ae40e5867800f23ce8d69485eddbbf6e1109ffb193"
    );
    let mut native = GameBoy::new(&rom, ModelPreference::Force(Model::Cgb)).unwrap();
    native.restore_state(&bytes).unwrap();
    let encoded = snapshot(&native);
    assert!(encoded == bytes);
    let mut replay = TestHost::<GameBoy>::load(Content::Bytes(&rom)).unwrap();
    replay.restore_state(&encoded).unwrap();
    host.run_frames(2).unwrap();
    replay.run_frames(2).unwrap();
    assert!(host.capture_state().unwrap() == replay.capture_state().unwrap());
}

#[test]
fn rejected_foreign_timeline_cannot_change_subsequent_execution() {
    let rom = cartridge(0);
    let mut live = GameBoy::new(&rom, ModelPreference::Auto).unwrap();
    live.run_cycles(1337);
    let mut control = live.clone();
    let before = snapshot(&live);
    let mut donor = live.clone();
    donor.run_cycles(71234);
    let mut invalid = snapshot(&donor);
    // A mismatched tag, not a historical v7 fixture.
    invalid[4..6].copy_from_slice(&7u16.to_le_bytes());
    assert_eq!(
        live.restore_state(&invalid),
        Err(StateError::UnsupportedVersion(7))
    );
    assert!(snapshot(&live) == before);
    invalid[4..6].copy_from_slice(&8u16.to_le_bytes());
    // The v8 blit.blank boolean immediately precedes the final i64 frame
    // lead. Failure here is after decoding CPU, memory, audio and dot time.
    let blank = invalid.len() - 9;
    for value in [2, 0x80, 0xff] {
        invalid[blank] = value;
        assert_eq!(live.restore_state(&invalid), Err(StateError::Corrupt));
        assert!(snapshot(&live) == before);
    }
    live.run_cycles(70567);
    control.run_cycles(70567);
    assert!(snapshot(&live) == snapshot(&control));
}

#[test]
fn gba_startup_signature_is_only_for_color_games_and_survives_reset() {
    let mut gb = GameBoy::new(&cartridge(0), ModelPreference::Auto).unwrap();
    assert_eq!(gb.cpu().bc, 0x0013);
    gb.set_option(MODEL_OPTION, "GBA").unwrap();
    assert_eq!(gb.model(), Model::Cgb);
    assert_eq!(gb.cpu().bc, 0x0113);
    gb.run_cycles(2000);
    let elapsed = gb.dots();
    gb.set_option(MODEL_OPTION, "GBA").unwrap();
    assert_eq!(gb.dots(), elapsed);
    gb.reset();
    assert_eq!(gb.cpu().bc, 0x0113);
    gb.set_option(MODEL_OPTION, "Auto").unwrap();
    assert_eq!(gb.cpu().bc, 0x0013);
    let mut dmg = cartridge(0);
    dmg[0x143] = 0;
    dmg[0x14d] = dmg[0x14d].wrapping_add(0x80);
    let mut gb = GameBoy::new(&dmg, ModelPreference::Auto).unwrap();
    gb.set_option(MODEL_OPTION, "GBA").unwrap();
    assert_eq!(gb.model(), Model::Dmg);
    assert_eq!(gb.cpu().bc, 0x0013);
}

#[test]
fn invalid_ram_codes_and_model_options_are_not_silently_defaulted() {
    for code in 6..=u8::MAX {
        assert_eq!(
            GameBoy::new(&cartridge(code), ModelPreference::Auto).err(),
            Some(HeaderError::UnsupportedRamSize(code))
        );
    }
    let mut gb = GameBoy::new(&cartridge(0), ModelPreference::Force(Model::Dmg)).unwrap();
    gb.run_cycles(2345);
    let before = snapshot(&gb);
    for value in ["", "auto", "CGB ", "DMG\0"] {
        assert!(gb.set_option(MODEL_OPTION, value).is_err());
        assert!(snapshot(&gb) == before);
    }
}

#[test]
fn raw_button_bits_outside_the_rows_cannot_clear_p1_control_bits() {
    let mut gb = GameBoy::new(&cartridge(0), ModelPreference::Auto).unwrap();
    gb.set_buttons(Buttons {
        actions: 0xf1,
        directions: 0xf4,
    });
    assert_eq!(gb.peek(0xff00), 0xca);
    gb.restore_state(&snapshot(&gb)).unwrap();
    assert_eq!(gb.peek(0xff00), 0xca);
}

#[test]
fn snapshots_match_the_resolved_model_not_the_option_or_reset_signature() {
    for flag in [0, 0x80, 0xc0] {
        let mut rom = cartridge(0);
        rom[0x143] = flag;
        rom[0x14d] = rom[0x14d].wrapping_add(0x80).wrapping_sub(flag);
        let configured = |option| {
            let mut gb = GameBoy::load(Content::Bytes(&rom)).unwrap();
            gb.set_option(MODEL_OPTION, option).unwrap();
            gb
        };
        let options = ["Auto", "DMG", "CGB", "GBA"];
        for source in options {
            let mut donor = configured(source);
            donor.run_cycles(1337);
            let image = snapshot(&donor);
            for target in options {
                let mut live = configured(target);
                let startup = live.cpu();
                live.run_cycles(333);
                let before = snapshot(&live);
                if live.model() == donor.model() {
                    live.restore_state(&image).unwrap();
                    assert!(snapshot(&live) == image);
                    live.reset();
                    assert_eq!(live.cpu(), startup);
                } else {
                    assert_eq!(live.restore_state(&image), Err(StateError::DifferentModel));
                    assert!(snapshot(&live) == before);
                }
            }
        }
    }
}
