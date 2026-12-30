//! Visible effects of register writes while a scanline is being drawn.

use super::*;

#[test]
fn disabled_dmg_background_maps_color_zero_through_bgp() {
    for span in [1, 8, 456] {
        let mut ppu = Ppu::new(Model::Dmg);
        let mut irq = Interrupts::default();
        ppu.lcdc &= !LCDC_BG_ENABLE;
        ppu.bgp = 3;
        ppu.vram[..16].fill(0xff);
        for _ in 0..912 / span {
            ppu.advance(Dots(span), &mut irq);
        }
        for row in &ppu.frame[..2] {
            assert!(
                row.iter().all(|&pixel| pixel == DMG_SHADES[3]),
                "span {span}"
            );
        }
    }
}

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
fn disabling_the_dmg_window_returns_to_background_after_the_latched_tile() {
    // Gambatte: solid window over a blank background, WX=7 on line two.
    for (dot, end) in [(132, 48), (136, 48), (140, 56), (144, 56), (148, 64)] {
        let mut ppu = Ppu::new(Model::Dmg);
        let mut irq = Interrupts::default();
        ppu.lcdc |= LCDC_WIN_ENABLE | LCDC_WIN_MAP;
        ppu.wx = 7;
        ppu.bgp = 0xe4;
        ppu.vram[0x1c00..0x1c20].fill(1);
        ppu.vram[0x14] = 0xff;
        ppu.advance(Dots(2 * 456 + dot), &mut irq);
        ppu.write(0xff40, 0xd1, &mut irq);
        ppu.advance(Dots(200), &mut irq);
        assert_eq!(
            ppu.frame[2].iter().position(|&p| p == DMG_SHADES[0]),
            Some(end),
            "dot {dot}"
        );
        assert_eq!(ppu.window_line, 3);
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
fn dmg_initial_scx_change_respects_the_fine_scroll_comparison() {
    // M3Start compares at dot 83 + old fine scroll. Later writes
    // can still redirect the next tile but cannot move pixel zero.
    for (old, new, dot, first, second) in [
        (0, 2, 80, 5, 6),
        (0, 2, 84, 0, 7),
        (0, 2, 88, 0, 7),
        (1, 0, 84, 6, 7),
        (2, 0, 84, 0, 7),
        (3, 0, 88, 4, 5),
        (6, 0, 88, 0, 7),
    ] {
        let mut ppu = Ppu::new(Model::Dmg);
        let mut irq = Interrupts::default();
        ppu.scx = old;
        ppu.bgp = 0xe4;
        ppu.vram[4] = 0x81;
        ppu.advance(Dots(2 * 456 + dot), &mut irq);
        ppu.write(0xff43, new, &mut irq);
        let mut restored = Ppu::new(Model::Dmg);
        restored.load(&mut Reader::new(&snapshot(&ppu))).unwrap();
        restored.advance(Dots(200), &mut irq);
        let mut solid = restored.frame[2]
            .iter()
            .enumerate()
            .filter_map(|(i, &p)| (p == DMG_SHADES[1]).then_some(i));
        assert_eq!(
            (solid.next(), solid.next()),
            (Some(first), Some(second)),
            "{old}->{new} dot {dot}"
        );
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

fn dmg_sprite_line(xs: &[u8]) -> Ppu {
    let mut ppu = Ppu::new(Model::Dmg);
    ppu.lcdc |= LCDC_OBJ_ENABLE;
    ppu.bgp = 0xe4;
    ppu.vram[4..6].fill(0xff);
    for (entry, &x) in ppu.oam.as_chunks_mut::<4>().0.iter_mut().zip(xs) {
        entry.copy_from_slice(&[18, x, 1, 0]);
    }
    ppu
}

#[test]
fn dmg_sprite_wait_delays_palette_changes_once_per_tile() {
    // Gambatte: transparent sprites, BGP cleared at dot 224 on line 2.
    for (xs, end) in [
        (&[][..], 133),
        (&[72], 122),
        (&[72, 80], 111),
        (&[73, 80], 112),
        (&[72, 73], 116),
        (&[1, 5, 13], 111),
        (&[72, 72], 116),
    ] {
        let mut ppu = dmg_sprite_line(xs);
        let mut irq = Interrupts::default();
        ppu.advance(Dots(2 * 456 + 156), &mut irq);
        let mut restored = Ppu::new(Model::Dmg);
        restored.load(&mut Reader::new(&snapshot(&ppu))).unwrap();
        restored.advance(Dots(68), &mut irq);
        restored.write(0xff47, 0, &mut irq);
        restored.advance(Dots(100), &mut irq);
        assert_eq!(
            restored.frame[2].iter().position(|&p| p == DMG_SHADES[0]),
            Some(end),
            "{xs:?}"
        );
    }
}

#[test]
fn dmg_background_planes_finish_while_a_sprite_waits_for_the_bus() {
    for (dot, end) in [(228, 144), (232, 152), (236, 152), (240, 152), (244, 152)] {
        let mut ppu = dmg_sprite_line(&[144]);
        let mut irq = Interrupts::default();
        ppu.advance(Dots(2 * 456 + dot), &mut irq);
        ppu.write(0xff42, 1, &mut irq);
        ppu.advance(Dots(80), &mut irq);
        assert_eq!(
            ppu.frame[2].iter().position(|&p| p != DMG_SHADES[3]),
            Some(end),
            "dot {dot}"
        );
    }
}

#[test]
fn dmg_scroll_y_can_split_the_planes_after_sprite_stalls() {
    let mut ppu = dmg_sprite_line(&[72, 80]);
    let mut irq = Interrupts::default();
    ppu.advance(Dots(2 * 456 + 228), &mut irq);
    ppu.write(0xff42, 1, &mut irq);
    ppu.advance(Dots(100), &mut irq);
    assert_eq!(ppu.frame[2][119], DMG_SHADES[3]);
    assert_eq!(ppu.frame[2][120..128], [DMG_SHADES[1]; 8]);
    assert_eq!(ppu.frame[2][128], DMG_SHADES[0]);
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
    // A solid tile in the second map row first appears at x=8 for
    // writes at dot 84 (normal) or 86 (double speed) in Gambatte.
    for (lead, dot, first_solid) in [
        (4, 80, 0),
        (4, 84, 8),
        (2, 84, 0),
        (2, 86, 8),
        (2, 92, 8),
        (2, 94, 16),
    ] {
        let mut ppu = Ppu::new(Model::Cgb);
        let mut irq = Interrupts::default();
        ppu.irq_lead = lead;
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

#[test]
fn cgb_initial_scx_write_redirects_only_an_unread_map_address() {
    for (lead, dot, first_solid) in [(4, 80, 0), (4, 84, 8), (2, 82, 0), (2, 84, 0), (2, 86, 8)] {
        let mut ppu = Ppu::new(Model::Cgb);
        let mut irq = Interrupts::default();
        ppu.irq_lead = lead;
        ppu.bg_palette.set_color(1, 0);
        ppu.vram[0x1801..0x1803].fill(1);
        ppu.vram[18] = 0xff;
        ppu.advance(Dots(456 + dot), &mut irq);
        ppu.write(0xff43, 8, &mut irq);
        ppu.advance(Dots(200), &mut irq);
        assert_eq!(
            ppu.frame[1].iter().position(|&p| p == cgb_to_rgb565(0)),
            Some(first_solid),
            "lead {lead} dot {dot}"
        );
    }
}

#[test]
fn cgb_initial_scy_write_can_split_the_tile_planes() {
    // The old row is solid shade three and the new row is blank. A write
    // between plane reads keeps only the low plane across a restore.
    for (lead, dot, shade) in [
        (4, 80, 0),
        (4, 84, 1),
        (4, 88, 3),
        (2, 86, 0),
        (2, 88, 1),
        (2, 90, 3),
    ] {
        let mut ppu = Ppu::new(Model::Cgb);
        let mut irq = Interrupts::default();
        ppu.irq_lead = lead;
        for i in 0..4 {
            ppu.bg_palette.set_color(i, i as u16);
        }
        ppu.vram[2..4].fill(0xff);
        ppu.advance(Dots(456 + dot), &mut irq);
        ppu.write(0xff42, 1, &mut irq);
        let mut restored = Ppu::new(Model::Cgb);
        restored.load(&mut Reader::new(&snapshot(&ppu))).unwrap();
        restored.advance(Dots(200), &mut irq);
        assert_eq!(
            restored.frame[1][0],
            cgb_to_rgb565(shade),
            "lead {lead} dot {dot}"
        );
    }
}

#[test]
fn cgb_initial_scx_locks_fine_scroll_before_the_next_column() {
    // At double speed M3Start finishes the three-dot discard at dot 88.
    // The next map lookup uses (SCX + 8 - 3) / 8, not SCX / 8 + 1.
    for (dot, first_blank) in [(84, 8), (88, 13)] {
        let mut ppu = Ppu::new(Model::Cgb);
        let mut irq = Interrupts::default();
        ppu.irq_lead = DOUBLE_IRQ_LEAD_DOTS;
        ppu.scx = 3;
        ppu.bg_palette.set_color(1, 0);
        ppu.vram[0x1800] = 1;
        ppu.vram[0x1802] = 1;
        ppu.vram[18] = 0xff;
        ppu.advance(Dots(456 + dot), &mut irq);
        ppu.write(0xff43, 16, &mut irq);
        let mut restored = Ppu::new(Model::Cgb);
        restored.load(&mut Reader::new(&snapshot(&ppu))).unwrap();
        restored.advance(Dots(200), &mut irq);
        // Compare a fresh restore against the dot pipeline from the write.
        for _ in 0..200 {
            ppu.tick(&mut irq);
        }
        assert!(snapshot(&ppu) == snapshot(&restored));
        assert_eq!(
            restored.frame[1]
                .iter()
                .position(|&p| p != cgb_to_rgb565(0)),
            Some(first_blank)
        );
    }
}

#[test]
fn cgb_initial_scy_map_read_precedes_left_edge_sprite_fetch() {
    let mut ppu = Ppu::new(Model::Cgb);
    let mut irq = Interrupts::default();
    ppu.lcdc |= LCDC_OBJ_ENABLE;
    ppu.oam[..4].copy_from_slice(&[16, 8, 0, 0]);
    ppu.bg_palette.set_color(1, 0);
    ppu.vram[0x1820..0x1823].fill(1);
    ppu.vram[18] = 0xff;
    ppu.advance(Dots(456 + 84), &mut irq);
    ppu.write(0xff42, 8, &mut irq);
    ppu.advance(Dots(200), &mut irq);
    assert_eq!(
        ppu.frame[1].iter().position(|&p| p == cgb_to_rgb565(0)),
        Some(8)
    );
}

#[test]
fn cgb_scy_can_split_later_tile_planes() {
    // Column 13: map, low and high latch at 186/188/190 dots at normal
    // speed and 189/191/193 at double speed, before FIFO output.
    for (lead, dot, shade) in [
        (4, 184, 0),
        (4, 188, 1),
        (4, 192, 3),
        (2, 190, 0),
        (2, 192, 1),
        (2, 194, 3),
    ] {
        let mut ppu = Ppu::new(Model::Cgb);
        let mut irq = Interrupts::default();
        ppu.irq_lead = lead;
        for i in 0..4 {
            ppu.bg_palette.set_color(i, i as u16);
        }
        ppu.vram[2..4].fill(0xff);
        ppu.advance(Dots(456 + dot), &mut irq);
        ppu.write(0xff42, 1, &mut irq);
        let mut restored = Ppu::new(Model::Cgb);
        restored.load(&mut Reader::new(&snapshot(&ppu))).unwrap();
        restored.advance(Dots(200), &mut irq);
        for _ in 0..200 {
            ppu.tick(&mut irq);
        }
        assert!(snapshot(&ppu) == snapshot(&restored));
        let row = &ppu.frame[1];
        assert_eq!(row[96..104], [cgb_to_rgb565(3); 8]);
        assert_eq!(
            row[104..112],
            [cgb_to_rgb565(shade); 8],
            "lead {lead} dot {dot}"
        );
        assert_eq!(row[112..120], [cgb_to_rgb565(0); 8]);
    }
}

#[test]
fn cgb_palette_access_has_its_own_gate_but_the_index_keeps_counting() {
    for (lead, scx, last_open, first_open) in [
        (4, 0, 76, 256),
        (4, 4, 76, 260),
        (2, 0, 80, 254),
        (2, 1, 80, 256),
    ] {
        for index in [0xff68, 0xff6a] {
            let data = index + 1;
            let mut ppu = Ppu::new(Model::Cgb);
            let mut irq = Interrupts::default();
            ppu.irq_lead = lead;
            ppu.scx = scx;
            ppu.advance(Dots(456 + last_open), &mut irq);
            ppu.write(index, 0x3f, &mut irq);
            ppu.write(data, 0x12, &mut irq);
            assert_eq!(ppu.read(data), 0x12);
            ppu.advance(Dots(u32::from(lead)), &mut irq);
            assert_eq!(ppu.read(data), 0xff);
            ppu.write(index, 0xbf, &mut irq);
            ppu.write(data, 0x34, &mut irq);
            assert_eq!(ppu.read(index), 0xc0);
            ppu.advance(Dots(first_open - last_open - 2 * u32::from(lead)), &mut irq);
            ppu.write(index, 0x3f, &mut irq);
            ppu.write(data, 0x56, &mut irq);
            ppu.advance(Dots(u32::from(lead)), &mut irq);
            assert_eq!(ppu.read(data), 0x12);
            ppu.write(data, 0x78, &mut irq);
            assert_eq!(ppu.read(data), 0x78);
        }
    }
}

#[test]
fn cgb_wx_comparison_leads_output_and_survives_a_snapshot() {
    // A stripe at the start of each window tile. Sweep WX across the last
    // match seen before a write on dot 164 (Gambatte LCD::wxChange).
    // A KEY1 switch without an LCD restart moves the first map read.
    for (lead, double_speed, last) in [(4, false, 82), (2, true, 79), (4, true, 81), (2, false, 80)]
    {
        for (old, new, start) in [
            (last, 71, Some(last - 7)),
            (last, 0, Some(last - 7)),
            (last + 1, 71, None),
            (167, last, None),
            (167, last + 1, Some(last - 6)),
        ] {
            let mut ppu = Ppu::new(Model::Cgb);
            let mut irq = Interrupts::default();
            ppu.irq_lead = lead;
            ppu.set_cpu_speed(double_speed);
            ppu.lcdc |= LCDC_WIN_ENABLE | LCDC_WIN_MAP;
            ppu.wy = 1;
            ppu.wx = old;
            ppu.bg_palette.set_color(1, 0);
            ppu.vram[0x1c00..0x1c20].fill(1);
            ppu.vram[16] = 0x80;
            ppu.advance(Dots(456 + 164), &mut irq);
            ppu.write(0xff4b, new, &mut irq);
            let mut restored = Ppu::new(Model::Cgb);
            restored.load(&mut Reader::new(&snapshot(&ppu))).unwrap();
            assert_eq!(restored.read(0xff4b), new);
            restored.advance(Dots(292), &mut irq);
            assert_eq!(
                restored.frame[1].iter().position(|&p| p == 0),
                start.map(usize::from)
            );
            assert_eq!(restored.window_line, u8::from(start.is_some()));
        }
    }
}

#[test]
fn enabling_dmg_objects_keeps_scanned_sprites_ahead_of_the_beam() {
    for dot in [56, 132] {
        let mut ppu = Ppu::new(Model::Dmg);
        let mut irq = Interrupts::default();
        ppu.oam[..8].copy_from_slice(&[18, 16, 1, 0, 18, 72, 1, 0]);
        ppu.obp[0] = 0xe4;
        ppu.vram[16] = 0xff;
        ppu.advance(Dots(2 * 456 + dot), &mut irq);
        ppu.write(0xff40, ppu.lcdc | LCDC_OBJ_ENABLE, &mut irq);
        ppu.advance(Dots(260), &mut irq);
        assert_eq!(ppu.frame[2][64], ppu.dmg_palette[1][1]);
        assert_eq!(
            ppu.frame[2][8],
            if dot < 80 {
                ppu.dmg_palette[1][1]
            } else {
                DMG_SHADES[0]
            }
        );
    }
}

#[test]
fn early_scroll_write_that_misses_both_comparisons_refetches_the_map() {
    for (model, lead) in [(Model::Dmg, 4), (Model::Cgb, 2)] {
        let mut ppu = Ppu::new(model);
        let mut irq = Interrupts::default();
        ppu.irq_lead = lead;
        ppu.scx = 6;
        ppu.bgp = 0xe4;
        ppu.bg_palette.set_color(1, 0);
        ppu.vram[0x1801] = 1;
        ppu.vram[20] = 0xff;
        ppu.advance(Dots(2 * 456 + 88), &mut irq);
        ppu.write(0xff43, 8, &mut irq);
        ppu.advance(Dots(200), &mut irq);
        assert_eq!(
            ppu.frame[2][0],
            if model.is_cgb() { 0 } else { DMG_SHADES[1] }
        );
    }
}

#[test]
fn lcdc_map_change_keeps_a_sampled_map_address() {
    for (model, dot, first) in [(Model::Dmg, 100, 24), (Model::Cgb, 188, 112)] {
        let mut ppu = Ppu::new(model);
        let mut irq = Interrupts::default();
        ppu.bgp = 0xe4;
        ppu.bg_palette.set_color(1, 0);
        ppu.vram[0x1c00..0x1c20].fill(1);
        ppu.vram[20] = 0xff;
        ppu.advance(Dots(2 * 456 + dot), &mut irq);
        ppu.write(0xff40, ppu.lcdc | LCDC_BG_MAP, &mut irq);
        ppu.advance(Dots(200), &mut irq);
        assert_eq!(
            ppu.frame[2].iter().position(|&p| p != ppu.frame[2][0]),
            Some(first)
        );
    }
}

#[test]
fn dmg_wx_166_leaves_the_last_background_pixel_visible() {
    let mut ppu = Ppu::new(Model::Dmg);
    let mut irq = Interrupts::default();
    ppu.lcdc |= LCDC_WIN_ENABLE | LCDC_WIN_MAP;
    ppu.wx = 166;
    ppu.bgp = 0xe4;
    ppu.vram[0x1c00] = 1;
    ppu.vram[16] = 0xff;
    ppu.advance(Dots(300), &mut irq);
    assert_eq!(ppu.frame[0][159], DMG_SHADES[0]);
}

#[test]
fn cgb_scroll_compares_against_the_map_after_sprite_stalls() {
    for (fine, dot, first) in [(6, 230, 106), (3, 252, 109), (3, 276, 125)] {
        let mut ppu = Ppu::new(Model::Cgb);
        let mut irq = Interrupts::default();
        ppu.irq_lead = DOUBLE_IRQ_LEAD_DOTS;
        ppu.scx = fine;
        ppu.bg_palette.set_color(1, 0);
        for (i, entry) in ppu.oam[..32].as_chunks_mut::<4>().0.iter_mut().enumerate() {
            entry.copy_from_slice(&[18, 56 + 8 * i as u8, 0, 0]);
        }
        ppu.vram[0x1800..0x1820].fill(1);
        ppu.vram[20] = 0xff;
        ppu.vram[0x1800 + (first + usize::from(fine)) / 8] = 0;
        ppu.advance(Dots(2 * 456 + dot), &mut irq);
        ppu.write(0xff43, fine - 1, &mut irq);
        ppu.advance(Dots(220), &mut irq);
        assert_eq!(ppu.frame[2][first], 0, "fine {fine} dot {dot}");
        assert_ne!(ppu.frame[2][first + 8], 0);
    }
}

#[test]
fn dmg_scroll_y_one_dot_after_a_sprite_delayed_map_read() {
    let mut ppu = dmg_sprite_line(&[8, 16]);
    let mut irq = Interrupts::default();
    ppu.vram[0x1802] = 1;
    ppu.vram[20] = 0xff;
    ppu.advance(Dots(2 * 456 + 112), &mut irq);
    ppu.write(0xff42, 8, &mut irq);
    ppu.advance(Dots(200), &mut irq);
    assert_eq!(ppu.frame[2][16], DMG_SHADES[1]);
}

#[test]
fn dmg_wx_166_restart_survives_vblank_and_a_wx_write() {
    let mut ppu = Ppu::new(Model::Dmg);
    let mut irq = Interrupts::default();
    ppu.lcdc |= LCDC_WIN_ENABLE | LCDC_WIN_MAP;
    ppu.wx = 166;
    ppu.wy = 143;
    ppu.bgp = 0xe4;
    ppu.vram[0x1c01] = 1;
    ppu.vram[16] = 0xff;
    ppu.advance(Dots(145 * 456), &mut irq);
    ppu.write(0xff4b, 7, &mut irq);
    ppu.write(0xff4a, 0, &mut irq);
    let mut restored = Ppu::new(Model::Dmg);
    restored.load(&mut Reader::new(&snapshot(&ppu))).unwrap();
    restored.advance(Dots(10 * 456), &mut irq);
    assert_eq!(restored.frame[0][0], DMG_SHADES[1]);
    assert_eq!(restored.frame[0][8], DMG_SHADES[0]);
}

#[test]
fn cgb_oam_write_closes_on_the_last_cycle_before_a_scan() {
    for lead in [NORMAL_IRQ_LEAD_DOTS, DOUBLE_IRQ_LEAD_DOTS] {
        let mut ppu = Ppu::new(Model::Cgb);
        let mut irq = Interrupts::default();
        ppu.irq_lead = lead;
        ppu.advance(Dots(143 * 456 - 2 * u32::from(lead)), &mut irq);
        ppu.write_oam(0xfe06, 1);
        ppu.advance(Dots(u32::from(lead)), &mut irq);
        ppu.write_oam(0xfe06, 2);
        assert_eq!(ppu.oam[6], 1);
        ppu.advance(Dots(456), &mut irq);
        ppu.write_oam(0xfe06, 3);
        assert_eq!(ppu.oam[6], 3);
    }
}

#[test]
fn dma_can_hide_cgb_object_data_during_the_tile_wait() {
    let mut ppu = Ppu::new(Model::Cgb);
    let mut irq = Interrupts::default();
    ppu.irq_lead = DOUBLE_IRQ_LEAD_DOTS;
    ppu.lcdc |= LCDC_OBJ_ENABLE;
    ppu.scx = 2;
    ppu.oam[..4].copy_from_slice(&[18, 94, 1, 0]);
    ppu.vram[16] = 0xff;
    ppu.obj_palette.set_color(1, 0);
    ppu.advance(Dots(2 * 456 + 186), &mut irq);
    ppu.advance_during_oam_dma(Dots(120), &mut irq);
    assert_eq!(ppu.frame[2][89], cgb_to_rgb565(CGB_WHITE));
}

#[test]
fn disabling_a_clipped_cgb_window_preserves_its_fetched_tile() {
    let mut ppu = Ppu::new(Model::Cgb);
    let mut irq = Interrupts::default();
    ppu.lcdc |= LCDC_WIN_ENABLE | LCDC_WIN_MAP;
    ppu.wx = 0;
    ppu.bg_palette.set_color(1, 0);
    ppu.vram[0x1c00..0x1c20].fill(1);
    ppu.vram[16..32].fill(0xff);
    ppu.bg_palette.set_color(3, 0);
    ppu.advance(Dots(7 * 456 + 128), &mut irq);
    ppu.write(0xff40, 0x91, &mut irq);
    ppu.advance(Dots(200), &mut irq);
    assert_eq!(ppu.frame[7].iter().position(|&p| p != 0), Some(41));
}

#[test]
fn same_x_cgb_sprites_share_the_wait_and_resume_after_a_snapshot() {
    let mut ppu = Ppu::new(Model::Cgb);
    let mut irq = Interrupts::default();
    ppu.lcdc |= LCDC_OBJ_ENABLE;
    ppu.oam[..8].copy_from_slice(&[18, 72, 1, 0, 18, 72, 2, 0]);
    ppu.vram[32] = 0xff;
    ppu.obj_palette.set_color(1, 0);
    ppu.advance(Dots(2 * 456 + 157), &mut irq);
    let mut restored = Ppu::new(Model::Cgb);
    restored.load(&mut Reader::new(&snapshot(&ppu))).unwrap();
    // One five-dot wait and two six-dot fetches.
    restored.advance(Dots(17), &mut irq);
    assert_eq!(restored.frame[2][64], 0);
    for _ in 0..17 {
        ppu.tick(&mut irq);
    }
    assert!(snapshot(&ppu) == snapshot(&restored));
}

#[test]
fn cgb_scroll_y_at_a_sprite_delayed_map_read() {
    // Two aligned objects delay Tile::f0 by eleven dots apiece. The
    // object at raw X=32 waits for that read, not the other way around.
    for (lead, map_dot) in [(NORMAL_IRQ_LEAD_DOTS, 136), (DOUBLE_IRQ_LEAD_DOTS, 139)] {
        for (dot, expected) in [(map_dot - 1, cgb_to_rgb565(CGB_WHITE)), (map_dot, 0)] {
            let mut ppu = Ppu::new(Model::Cgb);
            let mut irq = Interrupts::default();
            ppu.irq_lead = lead;
            ppu.lcdc |= LCDC_OBJ_ENABLE;
            ppu.oam[..12].copy_from_slice(&[18, 16, 0, 0, 18, 24, 0, 0, 18, 32, 0, 0]);
            ppu.bg_palette.set_color(1, 0);
            ppu.vram[0x1804] = 1;
            ppu.vram[20] = 0xff;
            ppu.advance(Dots(2 * 456 + dot), &mut irq);
            ppu.write(0xff42, 8, &mut irq);
            let mut restored = Ppu::new(Model::Cgb);
            restored.load(&mut Reader::new(&snapshot(&ppu))).unwrap();
            restored.advance(Dots(200), &mut irq);
            for _ in 0..200 {
                ppu.tick(&mut irq);
            }
            assert!(snapshot(&ppu) == snapshot(&restored));
            assert_eq!(ppu.frame[2][32], expected, "dot {dot}");
        }
    }
}

#[test]
fn dmg_wx_comparison_leads_output_by_two_columns_and_survives_a_snapshot() {
    // Column 73 is next to be drawn: WX 80 and 81 have already matched.
    for (old, new, start) in [
        (81, 71, Some(74)),
        (82, 71, None),
        (167, 81, None),
        (167, 82, Some(75)),
    ] {
        let mut ppu = window_ppu(1);
        let mut irq = Interrupts::default();
        ppu.wx = old;
        ppu.advance(Dots(456 + 164), &mut irq);
        ppu.write(0xff4b, new, &mut irq);
        let mut restored = Ppu::new(Model::Dmg);
        restored.load(&mut Reader::new(&snapshot(&ppu))).unwrap();
        restored.advance(Dots(292), &mut irq);
        assert_eq!(window_start(&restored, 1), start, "{old}->{new}");
    }
}

/// A solid window at the left edge over a blank background.
fn window_ppu(wy: u8) -> Ppu {
    let mut ppu = Ppu::new(Model::Dmg);
    ppu.lcdc |= LCDC_WIN_ENABLE | LCDC_WIN_MAP;
    ppu.wx = 7;
    ppu.wy = wy;
    ppu.bgp = 0xe4;
    ppu.vram[0x1c00..0x2000].fill(1);
    ppu.vram[16..32].fill(0xff);
    ppu
}

fn window_start(ppu: &Ppu, line: usize) -> Option<usize> {
    ppu.frame[line].iter().position(|&p| p == DMG_SHADES[3])
}

#[test]
fn wy_match_must_last_until_the_line_end_to_open_the_window_below() {
    // Gambatte compares WY with this line at dot 450 and with the next
    // at 454. A match only in the middle of line one is forgotten.
    for (wy, dot, below) in [
        (1, 200, None),
        (1, 449, None),
        (1, 452, Some(0)),
        (2, 452, None),
        (2, 455, Some(0)),
    ] {
        let mut ppu = window_ppu(100);
        let mut irq = Interrupts::default();
        ppu.advance(Dots(456 + 100), &mut irq);
        ppu.write(0xff4a, wy, &mut irq);
        ppu.advance(Dots(dot - 100), &mut irq);
        ppu.write(0xff4a, 100, &mut irq);
        ppu.advance(Dots(2 * 456 - dot), &mut irq);
        assert_eq!(window_start(&ppu, 2), below, "WY={wy} until dot {dot}");
    }
}

#[test]
fn initial_scx_behind_the_comparator_repeats_the_first_fetch() {
    // M3Start has compared zero and one by dot 84. A new target of zero is
    // met eight dots later, delaying HBlank; a target of two is not.
    for (new, mode_zero_dot) in [(0, 257), (2, 251)] {
        let mut ppu = Ppu::new(Model::Dmg);
        let mut irq = Interrupts::default();
        ppu.scx = 3;
        ppu.advance(Dots(456 + 84), &mut irq);
        ppu.write(0xff43, new, &mut irq);
        let mut restored = Ppu::new(Model::Dmg);
        restored.load(&mut Reader::new(&snapshot(&ppu))).unwrap();
        for machine in [&mut ppu, &mut restored] {
            machine.advance(Dots(mode_zero_dot - 84 - 1), &mut irq);
            assert_eq!(machine.read(0xff41) & 3, 3, "SCX={new}");
            machine.advance(Dots(1), &mut irq);
            assert_eq!(machine.read(0xff41) & 3, 0, "SCX={new}");
        }
        assert_eq!(snapshot(&ppu), snapshot(&restored));
    }
}

#[test]
fn a_window_at_the_left_edge_realigns_the_first_sprite_waits() {
    // Gambatte: with SCX=2, WX=7 and objects at X=0 and 8, screen column
    // zero is drawn on dot 120. Hiding objects there keeps only that pixel.
    let mut ppu = window_ppu(0);
    let mut irq = Interrupts::default();
    ppu.lcdc |= LCDC_OBJ_ENABLE;
    ppu.scx = 2;
    ppu.obp = [0xaa; 2];
    ppu.oam[4..8].copy_from_slice(&[17, 0, 1, 0]);
    ppu.oam[8..12].copy_from_slice(&[17, 8, 1, 0]);
    ppu.advance(Dots(456 + 120), &mut irq);
    ppu.write(0xff40, ppu.lcdc & !LCDC_OBJ_ENABLE, &mut irq);
    ppu.advance(Dots(336), &mut irq);
    let objects = ppu.frame[1].iter().filter(|&&p| p == DMG_SHADES[2]);
    assert_eq!(objects.count(), 1);
}

#[test]
fn the_first_object_is_read_before_the_line_starts() {
    // DMA can finish on dot zero. Entry zero was hidden; entry one was not.
    for (entry, visible) in [(0, false), (1, true)] {
        for step in [1, 456] {
            let mut ppu = dmg_sprite_line(&[]);
            let mut irq = Interrupts::default();
            ppu.bgp = 0;
            ppu.vram[16..32].fill(0xff);
            ppu.advance(Dots(2 * 456), &mut irq);
            for (i, byte) in [18, 8, 1, 0].into_iter().enumerate() {
                ppu.write_oam_byte(entry * 4 + i, byte);
            }
            ppu.obp = [0xff; 2];
            for _ in 0..456 / step {
                ppu.advance(Dots(step), &mut irq);
            }
            let drawn = ppu.frame[2].contains(&DMG_SHADES[3]);
            assert_eq!(drawn, visible, "entry {entry} step {step}");
        }
    }
}

#[test]
fn dmg_stat_write_requests_only_once_hblank_has_begun() {
    // The write is sampled at the start of its cycle, four dots before the
    // matching read would be.
    for (dot, request) in [(245, 0), (246, STAT)] {
        let mut ppu = Ppu::new(Model::Dmg);
        let mut irq = Interrupts::default();
        ppu.advance(Dots(456 + dot), &mut irq);
        irq.flagged = 0;
        ppu.write(0xff41, STAT_OAM_INT, &mut irq);
        assert_eq!(irq.flagged & STAT, request, "dot {dot}");
    }
}

#[test]
fn initial_scx_write_tolerates_an_inconsistent_restored_deadline() {
    // Snapshots are untrusted: a valid layout can carry any in-line deadline.
    for hblank_dot in [0, 455] {
        for start_wraps in [0, 7] {
            let mut ppu = Ppu::new(Model::Dmg);
            let mut irq = Interrupts::default();
            ppu.scx = 7;
            ppu.advance(Dots(456 + 84), &mut irq);
            ppu.hblank_dot = hblank_dot;
            ppu.start_wraps = start_wraps;
            let mut restored = Ppu::new(Model::Dmg);
            restored.load(&mut Reader::new(&snapshot(&ppu))).unwrap();
            restored.write(0xff43, 0, &mut irq);
            assert!(restored.hblank_dot < DOTS_PER_LINE);
            restored.advance(Dots(4 * 456), &mut irq);
        }
    }
}

/// Save and reload, so that anything a raster write leaves pending must be
/// part of the state.
fn restored(ppu: &Ppu) -> Ppu {
    let mut restored = Ppu::new(ppu.model);
    restored.load(&mut Reader::new(&snapshot(ppu))).unwrap();
    restored
}

fn cgb_ppu() -> Ppu {
    let mut ppu = Ppu::new(Model::Cgb);
    for color in 1..4 {
        ppu.bg_palette.set_color(color, 0);
        ppu.obj_palette.set_color(color, 0x001f);
    }
    ppu
}

/// Which of `lines` show row 3 of the window, its only solid one.
fn lines_showing_window_row_three(ppu: &Ppu, x: usize) -> Vec<usize> {
    let blank = ppu.frame[0][x];
    (1..12).filter(|&y| ppu.frame[y][x] != blank).collect()
}

fn mark_window_row_three(ppu: &mut Ppu) {
    ppu.lcdc |= LCDC_WIN_ENABLE | LCDC_WIN_MAP;
    ppu.bgp = 0xe4;
    ppu.vram[0x1c00..0x1c20].fill(1);
    ppu.vram[16 + 6] = 0xff;
}

#[test]
fn cgb_scx_write_redirects_the_next_tile_until_its_map_read() {
    for (dot, expected) in [
        (92, Some(16)),
        (96, Some(16)),
        (100, Some(24)),
        (104, Some(24)),
        (108, Some(32)),
        (112, Some(32)),
    ] {
        let mut ppu = cgb_ppu();
        let mut irq = Interrupts::default();
        // Dark tiles in odd map columns; the scroll moves them one tile left.
        for column in (1..32).step_by(2) {
            ppu.vram[0x1800 + column] = 1;
        }
        ppu.vram[16..32].fill(0xff);
        ppu.advance(Dots(456 + dot), &mut irq);
        ppu.write(0xff43, 8, &mut irq);
        let mut ppu = restored(&ppu);
        ppu.advance(Dots(300), &mut irq);
        let row = &ppu.frame[1];
        // Two neighbouring tiles look alike only where the scroll changed.
        let seam = (8..WIDTH).step_by(8).find(|&x| row[x] == row[x - 8]);
        assert_eq!(seam, expected, "dot {dot}");
    }
}

#[test]
fn cgb_tile_select_applies_to_unread_window_tile_data() {
    for (dot, expected) in [
        (92, Some(0)),
        (96, Some(8)),
        (100, Some(8)),
        (104, Some(16)),
        (108, Some(16)),
        (112, Some(24)),
    ] {
        let mut ppu = cgb_ppu();
        let mut irq = Interrupts::default();
        ppu.lcdc |= LCDC_WIN_ENABLE | LCDC_BG_UNSIGNED;
        ppu.wx = 7;
        ppu.vram[0x1000..0x1010].fill(0xff);
        ppu.advance(Dots(456 + dot), &mut irq);
        let lcdc = ppu.lcdc & !LCDC_BG_UNSIGNED;
        ppu.write(0xff40, lcdc, &mut irq);
        let mut ppu = restored(&ppu);
        ppu.advance(Dots(300), &mut irq);
        let row = &ppu.frame[1];
        assert_eq!(
            row.iter().position(|&p| p == cgb_to_rgb565(0)),
            expected,
            "dot {dot}"
        );
    }
}

#[test]
fn cgb_object_enable_applies_behind_the_pixels_already_drawn() {
    for (lead, dot, expected) in [
        (4, 100, 0),
        (4, 104, 4),
        (4, 108, 8),
        (4, 120, 9),
        (4, 124, 13),
        (4, 128, 16),
    ] {
        let mut ppu = cgb_ppu();
        let mut irq = Interrupts::default();
        ppu.irq_lead = lead;
        ppu.lcdc |= LCDC_OBJ_ENABLE;
        ppu.vram[..16].fill(0);
        ppu.vram[16..32].fill(0xff);
        for (entry, x) in ppu
            .oam
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip([8, 16, 24, 32])
        {
            entry.copy_from_slice(&[16, x, 1, 0]);
        }
        ppu.advance(Dots(456 + dot), &mut irq);
        let lcdc = ppu.lcdc & !LCDC_OBJ_ENABLE;
        ppu.write(0xff40, lcdc, &mut irq);
        let mut ppu = restored(&ppu);
        ppu.advance(Dots(300), &mut irq);
        let row = &ppu.frame[1];
        let shown = row
            .iter()
            .take_while(|&&p| p == cgb_to_rgb565(0x001f))
            .count();
        assert_eq!(shown, expected, "lead {lead} dot {dot}");
    }
}

#[test]
fn a_cgb_window_hidden_just_after_its_match_still_uses_up_a_row() {
    // WX=67 matches on line 2 before our output reaches it.
    for (dot, expected) in [(144, 4), (148, 4), (152, 3)] {
        let mut ppu = cgb_ppu();
        let mut irq = Interrupts::default();
        mark_window_row_three(&mut ppu);
        ppu.wx = 67;
        let shown = ppu.lcdc;
        ppu.advance(Dots(2 * 456 + dot), &mut irq);
        ppu.write(0xff40, shown & !LCDC_WIN_ENABLE, &mut irq);
        let mut ppu = restored(&ppu);
        ppu.advance(Dots(456 - dot), &mut irq);
        ppu.write(0xff40, shown, &mut irq);
        ppu.advance(Dots(12 * 456), &mut irq);
        assert_eq!(
            lines_showing_window_row_three(&ppu, 70),
            [expected],
            "dot {dot}"
        );
    }
}

#[test]
fn dmg_wx_166_remembers_its_match_without_the_window_enabled() {
    // The window is hidden during lines 2 and 3, then shown again at `show`.
    for (show, expected) in [(420, 3), (456, 3), (516, 3), (656, 4), (876, 4)] {
        let mut ppu = Ppu::new(Model::Dmg);
        let mut irq = Interrupts::default();
        mark_window_row_three(&mut ppu);
        ppu.wx = 166;
        let shown = ppu.lcdc;
        ppu.advance(Dots(2 * 456 + 40), &mut irq);
        ppu.write(0xff40, shown & !LCDC_WIN_ENABLE, &mut irq);
        ppu.advance(Dots(show - 40), &mut irq);
        let mut ppu = restored(&ppu);
        ppu.write(0xff40, shown, &mut irq);
        let mut ppu = restored(&ppu);
        ppu.advance(Dots(8 * 456), &mut irq);
        assert_eq!(
            lines_showing_window_row_three(&ppu, 4),
            [expected],
            "shown at {show}"
        );
    }
}

#[test]
fn moving_wx_under_a_drawn_cgb_window_does_not_move_its_later_fetches() {
    for start in [0, 7, 20] {
        for moved in [3, 100, 255] {
            for dot in (124..200).step_by(4) {
                let draw = |wx: Option<u8>| {
                    let mut ppu = cgb_ppu();
                    let mut irq = Interrupts::default();
                    ppu.lcdc |= LCDC_WIN_ENABLE | LCDC_BG_UNSIGNED;
                    ppu.wx = start;
                    ppu.vram[0x1000..0x1010].fill(0xff);
                    ppu.advance(Dots(456 + 120), &mut irq);
                    if let Some(wx) = wx {
                        ppu.write(0xff4b, wx, &mut irq);
                    }
                    let mut ppu = restored(&ppu);
                    ppu.advance(Dots(dot - 120), &mut irq);
                    let lcdc = ppu.lcdc & !LCDC_BG_UNSIGNED;
                    ppu.write(0xff40, lcdc, &mut irq);
                    ppu.advance(Dots(300), &mut irq);
                    ppu.frame[1]
                };
                assert!(
                    draw(Some(moved)) == draw(None),
                    "from {start} to {moved}, dot {dot}"
                );
            }
        }
    }
}

#[test]
fn a_state_with_an_impossible_wx_under_a_drawn_window_does_not_overflow() {
    for wx in [167, 200, 254, 255] {
        for dot in (120..200).step_by(4) {
            let mut ppu = cgb_ppu();
            let mut irq = Interrupts::default();
            ppu.lcdc |= LCDC_WIN_ENABLE | LCDC_BG_UNSIGNED;
            ppu.wx = 7;
            ppu.advance(Dots(456 + dot), &mut irq);
            assert!(ppu.window_active);
            // No register write can leave this, but a crafted state can.
            ppu.wx = wx;
            let mut ppu = restored(&ppu);
            let lcdc = ppu.lcdc & !LCDC_BG_UNSIGNED;
            ppu.write(0xff40, lcdc, &mut irq);
            ppu.advance(Dots(456), &mut irq);
            assert_eq!(ppu.line, 2);
        }
    }
}
