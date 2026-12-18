//! Visible effects of register writes while a scanline is being drawn.

use super::*;

#[test]
fn dmg_palette_write_follows_the_pixel_on_the_write_dot() {
    for (window, last_old_pixel) in [(false, 24), (true, 18)] {
        let mut ppu = Ppu::new(Model::Dmg);
        let mut irq = Interrupts::default();
        if window {
            ppu.lcdc |= LCDC_WIN_ENABLE;
            ppu.wx = 7;
        }
        ppu.bgp = 0;
        ppu.advance(Dots(116), &mut irq);
        ppu.write(0xff47, 0xff, &mut irq);
        ppu.advance(Dots(200), &mut irq);
        assert_eq!(ppu.frame[0][last_old_pixel], DMG_SHADES[0]);
        assert_eq!(ppu.frame[0][last_old_pixel + 1], DMG_SHADES[3]);
    }
}

#[test]
fn moving_wx_behind_output_misses_the_window_for_this_line() {
    for (wx, expected_start) in [(15, None), (39, Some(32))] {
        let mut ppu = Ppu::new(Model::Dmg);
        let mut irq = Interrupts::default();
        ppu.lcdc |= LCDC_WIN_ENABLE | LCDC_WIN_MAP;
        ppu.wx = 47;
        ppu.bgp = 0xe4;
        ppu.vram[0x1c00..0x1c20].fill(1);
        ppu.vram[16] = 0xff;
        ppu.advance(Dots(116), &mut irq);
        ppu.write(0xff4b, wx, &mut irq);
        ppu.advance(Dots(200), &mut irq);
        assert_eq!(
            ppu.frame[0].iter().position(|&p| p == DMG_SHADES[1]),
            expected_start
        );
        assert_eq!(ppu.window_line, u8::from(expected_start.is_some()));
        ppu.advance(Dots(456), &mut irq);
        if expected_start.is_none() {
            assert_eq!(ppu.frame[1][8], DMG_SHADES[1]);
        }
    }
}

#[test]
fn mid_line_scx_does_not_discard_more_background_pixels() {
    let mut ppu = Ppu::new(Model::Dmg);
    let mut irq = Interrupts::default();
    ppu.bgp = 0xe4;
    ppu.vram[0] = 0xf0;
    ppu.vram[2] = 0xf0;
    ppu.advance(Dots(116), &mut irq);
    ppu.write(0xff43, 4, &mut irq);
    ppu.advance(Dots(200), &mut irq);
    assert_eq!(ppu.frame[0][25], DMG_SHADES[1]);
    assert_eq!(ppu.frame[0][28], DMG_SHADES[0]);
    ppu.advance(Dots(456), &mut irq);
    assert_eq!(ppu.frame[1][0], DMG_SHADES[0]);
}

#[test]
fn dmg_scy_write_on_a_tile_push_preserves_the_map_entry_across_restore() {
    // Pinned Gambatte, line 10: column 14 is latched at dot 196. Moving
    // down one map row turns the next two tiles solid starting at 112 or 120.
    for (dot, first_solid) in [(192, 112), (196, 120), (200, 120)] {
        let mut ppu = Ppu::new(Model::Dmg);
        let mut irq = Interrupts::default();
        ppu.bgp = 0xe4;
        ppu.vram[0x184e..=0x184f].fill(1);
        ppu.vram[0x14] = 0xff;
        ppu.advance(Dots(456 * 10 + dot), &mut irq);
        ppu.write(0xff42, 8, &mut irq);
        let mut restored = Ppu::new(Model::Dmg);
        restored.load(&mut Reader::new(&snapshot(&ppu))).unwrap();
        for machine in [&mut ppu, &mut restored] {
            machine.advance(Dots(100), &mut irq);
            assert_eq!(
                machine.frame[10].iter().position(|&p| p == DMG_SHADES[1]),
                Some(first_solid),
                "dot {dot}"
            );
        }
    }
}

#[test]
fn cgb_scroll_y_cannot_redirect_a_map_read_already_in_progress() {
    // Double-speed SCY writes on line one, measured with a solid tile in
    // the second map row. Gambatte latches columns zero and one at 86/94.
    for (dot, first_solid) in [(84, 0), (86, 8), (92, 8), (94, 16)] {
        let mut ppu = Ppu::new(Model::Cgb);
        let mut irq = Interrupts::default();
        ppu.bg_palette.set_color(1, 0);
        ppu.vram[0x1820..0x1823].fill(1);
        ppu.vram[16..32].fill(0);
        ppu.vram[18] = 0xff;
        ppu.advance(Dots(456 + dot), &mut irq);
        ppu.write(0xff42, 8, &mut irq);
        ppu.advance(Dots(200), &mut irq);
        assert_eq!(
            ppu.frame[1].iter().position(|&p| p == cgb_to_rgb565(0)),
            Some(first_solid),
            "dot {dot}"
        );
    }
}

#[test]
fn mid_line_scx_map_reads_use_the_scrolled_position_of_the_next_tile() {
    for (model, initial_scroll, next_column) in
        [(Model::Dmg, 1, 4), (Model::Dmg, 2, 3), (Model::Cgb, 1, 3)]
    {
        let mut ppu = Ppu::new(model);
        ppu.bg_palette.set_color(1, 0); // CGB palette zero, shade one
        let mut irq = Interrupts::default();
        ppu.bgp = 0xe4;
        ppu.scx = initial_scroll;
        ppu.vram[0x1800 + next_column] = 1;
        ppu.vram[16] = 0xff;
        ppu.advance(Dots(112), &mut irq);
        ppu.write(0xff43, 0, &mut irq);
        ppu.advance(Dots(200), &mut irq);
        let start = 4 * TILE_PIXELS - usize::from(initial_scroll);
        let expected = if model.is_cgb() {
            cgb_to_rgb565(0)
        } else {
            DMG_SHADES[1]
        };
        assert_eq!(
            ppu.frame[0][start..start + TILE_PIXELS],
            [expected; TILE_PIXELS]
        );
    }
}

#[test]
fn scx_write_on_a_tile_push_does_not_redirect_the_next_map_address() {
    // Only column 3 is dark. A one-tile shift at dot 96
    // reaches x=16, but at dot 100 the address is already on the bus.
    for (write_dot, shade_at_16) in [(96, 1), (100, 0)] {
        let mut ppu = Ppu::new(Model::Dmg);
        let mut irq = Interrupts::default();
        ppu.bgp = 0xe4;
        ppu.vram[0x1803] = 1;
        ppu.vram[16] = 0xff;
        ppu.advance(Dots(write_dot), &mut irq);
        ppu.write(0xff43, 8, &mut irq);
        ppu.advance(Dots(200), &mut irq);
        assert_eq!(ppu.frame[0][16], DMG_SHADES[shade_at_16]);
        assert_eq!(ppu.frame[0][24], DMG_SHADES[0]);
    }
}

#[test]
fn mid_line_scx_changes_future_map_reads_not_the_latched_tile() {
    let mut ppu = Ppu::new(Model::Dmg);
    let mut irq = Interrupts::default();
    ppu.bgp = 0xe4;
    ppu.vram[0x1803] = 1;
    ppu.vram[0x1805] = 1;
    ppu.vram[16] = 0xff;
    // Column 3 has been read, but its pixels aren't on screen yet.
    ppu.advance(Dots(112), &mut irq);
    ppu.write(0xff43, 8, &mut irq);
    ppu.advance(Dots(200), &mut irq);
    assert_eq!(ppu.frame[0][24..40], [DMG_SHADES[1]; 16]);
}
