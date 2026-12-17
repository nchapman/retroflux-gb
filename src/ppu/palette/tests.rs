use super::*;

#[test]
fn preset_channels_round_to_five_bits_before_rgb565_packing() {
    // The first and last rounding boundaries are 4/5 and 250/251.
    // Green occupies the high five bits of its six-bit field.
    let red = [0x040000, 0x050000, 0xfa0000, 0xfb0000];
    let green = [0x000400, 0x000500, 0x00fa00, 0x00fb00];
    let blue = [0x000004, 0x000005, 0x0000fa, 0x0000fb];
    assert_eq!(
        split(red, green, blue),
        [
            [0, 0x0800, 0xf000, 0xf800],
            [0, 0x0040, 0x0780, 0x07c0],
            [0, 0x0001, 0x001e, 0x001f],
        ]
    );
    assert_eq!(
        uniform([0, 0x7f7f7f, 0x808080, 0xffffff]),
        [[0, 0x7bcf, 0x8410, 0xffdf]; 3]
    );
}

#[test]
fn auto_prefers_only_selected_gbc_palettes_when_both_tables_match() {
    for (title, expected) in [
        ("BALLOON KID", Colorization::Gbc),
        ("ALLEY WAY", Colorization::Gbc),
        ("YAKUMAN", Colorization::Gbc),
        ("SOLARSTRIKER", Colorization::Gbc),
        ("X", Colorization::Gbc),
        ("KIRBY DREAM LAND", Colorization::Sgb),
        ("TETRIS2", Colorization::Sgb),
    ] {
        let resolve = |mode: Colorization| mode.resolve(title.as_bytes(), DEFAULT);
        assert_ne!(
            resolve(Colorization::Gbc),
            Colorization::Gbc.resolve(b"", DEFAULT),
            "{title}"
        );
        assert_ne!(
            resolve(Colorization::Gbc),
            resolve(Colorization::Sgb),
            "{title}"
        );
        assert_eq!(resolve(Colorization::Auto), resolve(expected), "{title}");
    }
}

#[test]
fn titles_can_share_a_gbc_palette_but_select_different_sgb_presets() {
    let tennis = b"TENNIS";
    let top = b"TOPRANKTENNIS";
    let gbc = |title| Colorization::Gbc.resolve(title, DEFAULT);
    assert_ne!(gbc(tennis), gbc(b""));
    assert_eq!(gbc(tennis), gbc(top));
    assert_eq!(
        Colorization::Auto.resolve(tennis, DEFAULT),
        find("SGB - 3G").unwrap()
    );
    assert_eq!(
        Colorization::Auto.resolve(top, DEFAULT),
        find("SGB - 4B").unwrap()
    );
}
