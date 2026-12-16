use retroflux_gb::{
    DMG_SHADES, DOTS_PER_FRAME, GameBoy, MODEL_OPTION, ModelPreference, PALETTE_OPTION as PALETTE,
};
use retroflux_sdk::{Content, Emulator};
use retroflux_test_host::TestHost;

// Draw the same 0,1,2,3 stripe through BGP, OBP0 and OBP1 on line zero.
fn stripes() -> Vec<u8> {
    let mut rom = vec![0; 32768];
    rom[0x14d] = 0xe7;
    rom[0x100..0x103].copy_from_slice(&[0xc3, 0x50, 1]);
    let mut pc = 0x150;
    for (addr, value) in [
        (0xff40u16, 0),
        (0x8000, 0x55),
        (0x8001, 0x33),
        (0xfe00, 16),
        (0xfe01, 16),
        (0xfe02, 0),
        (0xfe03, 0),
        (0xfe04, 16),
        (0xfe05, 24),
        (0xfe06, 0),
        (0xfe07, 0x10),
        (0xff47, 0xe4),
        (0xff48, 0xe4),
        (0xff49, 0xe4),
        (0xff40, 0x93),
    ] {
        let [lo, hi] = addr.to_le_bytes();
        rom[pc..pc + 5].copy_from_slice(&[0x3e, value, 0xea, lo, hi]);
        pc += 5;
    }
    rom[pc..pc + 2].copy_from_slice(&[0x18, 0xfe]);
    rom
}

#[test]
fn only_the_original_hardware_presets_and_specials_are_offered() {
    assert_eq!(PALETTE, "retroflux_gb_palette");
    let option = GameBoy::OPTIONS.iter().find(|o| o.key == PALETTE).unwrap();
    assert_eq!(option.default, "GB - DMG");
    assert_eq!(option.values.len(), 51);
    for (prefix, count) in [
        ("GB - ", 3),
        ("GBC - ", 12),
        ("SGB - ", 32),
        ("Special ", 4),
    ] {
        assert_eq!(
            option
                .values
                .iter()
                .filter(|v| v.starts_with(prefix))
                .count(),
            count
        );
    }
    let mut gb = GameBoy::new(&stripes(), ModelPreference::Auto).unwrap();
    for name in option.values {
        gb.set_option(PALETTE, name).unwrap();
    }
    gb.set_option(PALETTE, "Special 4 (TI-83 Legacy)").unwrap();
    assert!(gb.set_option(PALETTE, "TWB64 - Pack 1").is_err());
    assert_eq!(gb.frame()[0][0], 0x9d10, "still on TI-83 Legacy");
}

#[test]
fn a_live_palette_change_recolors_background_and_both_sprite_palettes_without_reset() {
    let mut gb = GameBoy::new(&stripes(), ModelPreference::Auto).unwrap();
    gb.run_cycles(2 * DOTS_PER_FRAME as u32);
    for x in [0, 8, 16] {
        assert_eq!(gb.frame()[0][x..x + 4], DMG_SHADES);
    }
    let mut snapshot = vec![0; GameBoy::SAVE_STATE_BYTES];
    gb.save_state(&mut snapshot).unwrap();
    // Gambatte GBC - Blue with correction disabled. Sprite shade zero is transparent.
    gb.set_option(PALETTE, "GBC - Blue").unwrap();
    let line = gb.frame()[0];
    assert_eq!(line[0..4], [0xffdf, 0x651f, 0x001f, 0]);
    assert_eq!(line[8..12], [0xffdf, 0xfc10, 0x91c7, 0]);
    assert_eq!(line[16..20], [0xffdf, 0x7fc6, 0x0400, 0]);
    let mut after = vec![0; snapshot.len()];
    gb.save_state(&mut after).unwrap();
    assert!(snapshot == after, "palette selection is presentation only");
    gb.reset();
    assert_eq!(gb.frame()[0], [0xffdf; retroflux_gb::WIDTH]);
    gb.restore_state(&snapshot).unwrap();
    assert_eq!(gb.frame()[0], line);
    gb.reset();
    gb.run_cycles(2 * DOTS_PER_FRAME as u32);
    assert_eq!(gb.frame()[0], line);
}

#[test]
fn sdk_applies_the_palette_only_in_dmg_mode_and_remembers_it_across_model_changes() {
    let mut host = TestHost::<GameBoy>::load(Content::Bytes(&stripes())).unwrap();
    host.session().set_option(MODEL_OPTION, "CGB").unwrap();
    host.run_frames(3).unwrap();
    let original = host.video.last_frame().unwrap().data.to_vec();
    host.session().set_option(PALETTE, "GB - Pocket").unwrap();
    host.run_frames(1).unwrap();
    assert!(host.video.last_frame().unwrap().data == original);
    host.session().set_option(MODEL_OPTION, "DMG").unwrap();
    host.run_frames(3).unwrap();
    let frame = host.video.last_frame().unwrap();
    assert_eq!(
        frame.data[..8],
        [0x93, 0xa5, 0x8f, 0x84, 0x09, 0x53, 0x84, 0x29]
    );
}
