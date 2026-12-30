use retroflux_gb::{
    COLORIZATION_OPTION as COLORIZATION, DMG_SHADES, DOTS_PER_FRAME, GameBoy, MODEL_OPTION,
    ModelPreference, PALETTE_OPTION as PALETTE,
};
use retroflux_sdk::{Content, Emulator, Load};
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

fn titled_stripes(title: &[u8]) -> Vec<u8> {
    let mut rom = stripes();
    rom[0x134..=0x143][..title.len()].copy_from_slice(title);
    rom[0x14d] = rom[0x134..=0x14c]
        .iter()
        .fold(0u8, |sum, &byte| sum.wrapping_sub(byte).wrapping_sub(1));
    rom
}

#[test]
fn switching_title_modes_recolors_sprites_and_preserves_the_manual_choice() {
    assert_eq!(COLORIZATION, "retroflux_gb_colorization");
    let option = GameBoy::OPTIONS
        .iter()
        .find(|o| o.key == COLORIZATION)
        .unwrap();
    assert_eq!(option.default, "Disabled");
    assert_eq!(option.values, ["Disabled", "Auto", "GBC", "SGB", "Manual"]);
    let mut gb = GameBoy::new(&titled_stripes(b"ZELDA\0ignored"), ModelPreference::Auto).unwrap();
    gb.run_cycles(2 * DOTS_PER_FRAME as u32);
    assert_eq!(gb.frame()[0][..4], DMG_SHADES);
    gb.set_option(COLORIZATION, "GBC").unwrap();
    // GBC p511, not the SGB 1E mapping or the manual GBC - Red preset.
    let line = gb.frame()[0];
    assert_eq!(line[..4], [0xffdf, 0xfc10, 0x91c7, 0]);
    assert_eq!(line[9..12], [0x07c0, 0x3400, 0x0240]);
    assert_eq!(line[17..20], [0x651f, 0x001f, 0]);
    gb.set_option(PALETTE, "GB - Pocket").unwrap();
    assert!(gb.set_option(COLORIZATION, "Custom").is_err());
    assert_eq!(gb.frame()[0], line);
    gb.set_option(COLORIZATION, "Auto").unwrap();
    assert_eq!(gb.frame()[0][..4], [0xf695, 0x7dcf, 0x6c48, 0x59c4]);
    gb.set_option(COLORIZATION, "Manual").unwrap();
    assert_eq!(gb.frame()[0][..4], [0xa593, 0x848f, 0x5309, 0x2984]);
}

#[test]
fn auto_uses_gambatte_priority_and_matches_exact_header_bytes() {
    for (title, expected) in [
        (&b"TETRIS"[..], 0xffc0),      // GBC Orange instead of SGB 3A
        (b"POKEMON RED", 0xfc10),      // GBC only
        (b"CONTRA ALIEN WAR", 0xdc4a), // SGB only
        (b"SUPER BOMBLISS  ", 0xfcc0), // trailing spaces count
        (b"SUPER BOMBLISS", 0x848f),
        (b"Tetris", 0x848f),
        (b"", 0x848f),
    ] {
        let mut gb = GameBoy::new(&titled_stripes(title), ModelPreference::Auto).unwrap();
        gb.set_option(COLORIZATION, "Auto").unwrap();
        gb.set_option(PALETTE, "GB - Pocket").unwrap();
        gb.run_cycles(2 * DOTS_PER_FRAME as u32);
        assert_eq!(gb.frame()[0][1], expected, "{title:?}");
    }
}

#[test]
fn forced_modes_use_their_own_defaults_and_do_not_recolor_cgb() {
    let mut gb = GameBoy::new(&titled_stripes(b"UNKNOWN"), ModelPreference::Auto).unwrap();
    gb.run_cycles(2 * DOTS_PER_FRAME as u32);
    gb.set_option(COLORIZATION, "GBC").unwrap();
    assert_eq!(gb.frame()[0][..4], [0xffdf, 0x7fc6, 0x0318, 0]);
    gb.set_option(COLORIZATION, "SGB").unwrap();
    assert_eq!(gb.frame()[0][..4], [0xf718, 0xd489, 0xa144, 0x30ca]);

    let mut gb = GameBoy::new(&titled_stripes(b"TETRIS"), ModelPreference::Auto).unwrap();
    gb.set_option(COLORIZATION, "SGB").unwrap();
    gb.run_cycles(2 * DOTS_PER_FRAME as u32);
    assert_eq!(gb.frame()[0][..4], [0xf652, 0x75d7, 0xf305, 0x324c]);
    gb.set_option(MODEL_OPTION, "CGB").unwrap();
    gb.run_cycles(2 * DOTS_PER_FRAME as u32);
    let original = gb.frame()[0];
    gb.set_option(COLORIZATION, "GBC").unwrap();
    assert_eq!(gb.frame()[0], original);
    gb.set_option(MODEL_OPTION, "DMG").unwrap();
    gb.run_cycles(2 * DOTS_PER_FRAME as u32);
    assert_eq!(gb.frame()[0][..4], [0xffdf, 0xffc0, 0xf800, 0]);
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
    gb.set_option(COLORIZATION, "Manual").unwrap();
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
    gb.set_option(COLORIZATION, "Manual").unwrap();
    gb.set_option(PALETTE, "GBC - Blue").unwrap();
    let line = gb.frame()[0];
    assert_eq!(line[0..4], [0xffdf, 0x651f, 0x001f, 0]);
    assert_eq!(line[8..12], [0xffdf, 0xfc10, 0x91c7, 0]);
    assert_eq!(line[16..20], [0xffdf, 0x7fc6, 0x0400, 0]);
    let mut after = vec![0; snapshot.len()];
    gb.save_state(&mut after).unwrap();
    assert!(snapshot == after, "palette selection is presentation only");
    gb.reset().unwrap();
    assert_eq!(gb.frame()[0], [0xffdf; retroflux_gb::WIDTH]);
    gb.restore_state(&snapshot).unwrap();
    assert_eq!(gb.frame()[0], line);
    gb.reset().unwrap();
    gb.run_cycles(2 * DOTS_PER_FRAME as u32);
    assert_eq!(gb.frame()[0], line);
}

#[test]
fn disabled_dmg_colorization_matches_grayscale_without_gbc_only_correction() {
    use retroflux_gb::COLOR_CORRECTION_OPTION;
    let options = [
        (COLORIZATION, "Manual"),
        (COLOR_CORRECTION_OPTION, "Disabled"),
        (PALETTE, "GBC - Grayscale"),
    ];
    let mut host =
        TestHost::<GameBoy>::load(Load::content(Content::Bytes(&stripes())).options(&options))
            .unwrap();
    host.run_frames(3).unwrap();
    let gray = host.video.last_frame().unwrap().data.to_vec();
    host.session_mut()
        .set_option(COLOR_CORRECTION_OPTION, "GBC only")
        .unwrap();
    host.run_frames(1).unwrap();
    assert!(host.video.last_frame().unwrap().data != gray);
    host.session_mut()
        .set_option(COLORIZATION, "Disabled")
        .unwrap();
    host.run_frames(1).unwrap();
    assert!(host.video.last_frame().unwrap().data == gray);
}

#[test]
fn sdk_display_options_follow_the_active_palette_without_changing_machine_state() {
    use retroflux_gb::{BLENDING_OPTION, COLOR_CORRECTION_OPTION, DARK_FILTER_OPTION};
    let options = [
        (COLORIZATION, "Manual"),
        (COLOR_CORRECTION_OPTION, "Disabled"),
    ];
    let mut host =
        TestHost::<GameBoy>::load(Load::content(Content::Bytes(&stripes())).options(&options))
            .unwrap();
    host.run_frames(3).unwrap();
    let raw = host.video.last_frame().unwrap().data.to_vec();
    let checkpoint = host.capture_state().unwrap();
    host.session_mut()
        .set_option(COLOR_CORRECTION_OPTION, "GBC only")
        .unwrap();
    assert!(host.capture_state().unwrap() == checkpoint);
    host.run_frames(1).unwrap();
    assert!(host.video.last_frame().unwrap().data == raw);
    host.session_mut()
        .set_option(PALETTE, "GBC - Blue")
        .unwrap();
    host.run_frames(1).unwrap();
    let corrected = host.video.last_frame().unwrap().data.to_vec();
    host.session_mut()
        .set_option(COLOR_CORRECTION_OPTION, "Disabled")
        .unwrap();
    host.run_frames(1).unwrap();
    assert!(host.video.last_frame().unwrap().data != corrected);
    host.session_mut().set_option(PALETTE, "GB - DMG").unwrap();
    host.session_mut()
        .set_option(DARK_FILTER_OPTION, "25")
        .unwrap();
    host.run_frames(1).unwrap();
    assert!(host.video.last_frame().unwrap().data != raw);
    host.session_mut()
        .set_option(DARK_FILTER_OPTION, "0")
        .unwrap();
    host.session_mut()
        .set_option(BLENDING_OPTION, "Simple")
        .unwrap();
    host.restore_state(&checkpoint).unwrap();
    host.run_frames(1).unwrap();
    let first = host.video.last_frame().unwrap().data.to_vec();
    assert!(first != raw);
    host.run_frames(1).unwrap();
    assert!(host.video.last_frame().unwrap().data == raw);
    host.restore_state(&checkpoint).unwrap();
    host.run_frames(1).unwrap();
    assert!(host.video.last_frame().unwrap().data == first);
}

#[test]
fn sdk_applies_the_palette_only_in_dmg_mode_and_remembers_it_across_model_changes() {
    let options = [(COLORIZATION, "Manual"), (MODEL_OPTION, "CGB")];
    let mut host =
        TestHost::<GameBoy>::load(Load::content(Content::Bytes(&stripes())).options(&options))
            .unwrap();
    host.run_frames(3).unwrap();
    let original = host.video.last_frame().unwrap().data.to_vec();
    host.session_mut()
        .set_option(PALETTE, "GB - Pocket")
        .unwrap();
    host.run_frames(1).unwrap();
    assert!(host.video.last_frame().unwrap().data == original);
    host.session_mut().set_option(MODEL_OPTION, "DMG").unwrap();
    host.run_frames(3).unwrap();
    let frame = host.video.last_frame().unwrap();
    assert_eq!(
        frame.data[..8],
        [0x93, 0xa5, 0x8f, 0x84, 0x09, 0x53, 0x84, 0x29]
    );
}

#[test]
fn the_default_picture_is_gray_on_dmg_and_corrected_on_cgb() {
    use retroflux_gb::COLOR_CORRECTION_OPTION as CORRECTION;
    let rom = stripes();
    let load = Load::content(Content::Bytes(&rom));
    let last_frame = |options: &[(&str, &str)]| {
        let mut host = TestHost::<GameBoy>::load(load.options(options)).unwrap();
        host.run_frames(3).unwrap();
        host.video.last_frame().unwrap().data.to_vec()
    };
    assert_eq!(
        last_frame(&[])[..8],
        [0xdf, 0xff, 0x14, 0xa5, 0x8a, 0x52, 0, 0]
    );

    let cgb = (MODEL_OPTION, "CGB");
    let default = last_frame(&[cgb]);
    assert!(default == last_frame(&[cgb, (CORRECTION, "Always")]));
    assert!(default != last_frame(&[cgb, (CORRECTION, "Disabled")]));
}
