//! Compare batched execution with the detailed dot pipeline.

use super::*;

#[test]
fn batches_match_dot_snapshots_including_partial_scans_and_multiple_frames() {
    for model in [Model::Dmg, Model::Cgb] {
        let mut reference = Ppu::new(model);
        reference.lcdc |= LCDC_OBJ_ENABLE | LCDC_WIN_ENABLE;
        reference.scx = 7;
        reference.wx = 2;
        reference.stat = 0x78;
        reference.vram[..16].fill(0x55);
        for (i, x) in [167, 168, 175, 176, 0, 8, 12, 32, 34, 90, 99]
            .into_iter()
            .enumerate()
        {
            reference.oam[i * 4..i * 4 + 2].copy_from_slice(&[16, x]);
        }
        let mut batched = reference.clone();
        let mut elapsed = 0;
        for end in [
            0, 3, 4, 9, 18, 79, 80, 81, 250, 340, 401, 451, 452, 456, 533, 65_663, 65_664, 69_770,
            70_224, 211_001,
        ] {
            let mut expected = Interrupts::default();
            let mut actual = Interrupts::default();
            for _ in elapsed..end {
                reference.tick(&mut expected);
            }
            batched.advance(Dots(end - elapsed), &mut actual);
            assert_eq!(actual, expected, "{model:?} dot {end}");
            assert!(
                snapshot(&batched) == snapshot(&reference),
                "{model:?} dot {end}"
            );
            assert!(batched.frame() == reference.frame());
            assert_eq!(batched.take_hdma_request(), reference.take_hdma_request());
            elapsed = end;
        }
    }
}

#[test]
fn mid_tile_observations_match_the_dot_pipeline() {
    for model in [Model::Dmg, Model::Cgb] {
        for (scroll, window, sprite) in [(0, 255, 0), (5, 103, 0), (251, 57, 139), (7, 0, 0)] {
            let mut reference = Ppu::new(model);
            reference.scx = scroll;
            reference.lcdc |= LCDC_WIN_ENABLE | LCDC_OBJ_ENABLE;
            reference.wx = window;
            if sprite != 0 {
                reference.oam[..4].copy_from_slice(&[16, sprite, 0x41, 0]);
            }
            for (i, byte) in reference.vram.iter_mut().enumerate() {
                *byte = (i as u8).wrapping_mul(73).wrapping_add((i >> 8) as u8);
            }
            for i in 0..PALETTE_ENTRIES / 2 {
                reference.bg_palette.set_color(i, (2 * i) as u16 * 433);
            }
            let mut actual = reference.clone();
            let mut partitioned = reference.clone();
            let mut partitioned_irq = Interrupts::default();
            let mut horizons = [1, 7, 8, 9, 31, 131].into_iter().cycle();
            let mut expected_irq = Interrupts::default();
            let mut irq = Interrupts::default();
            for span in [93, 8, 43, 7, 67, 37, 201, 252] {
                for _ in 0..span {
                    reference.tick(&mut expected_irq);
                }
                actual.advance(Dots(span), &mut irq);
                // Split the same bus interval at both PPU deadlines and
                // unrelated horizons on either side of a tile boundary.
                let mut remaining = span;
                while remaining != 0 {
                    let chunk = remaining
                        .min(partitioned.dots_to_event())
                        .min(horizons.next().unwrap());
                    assert_ne!(chunk, 0);
                    partitioned.advance(Dots(chunk), &mut partitioned_irq);
                    remaining -= chunk;
                }
                assert_eq!(expected_irq, partitioned_irq);
                assert!(snapshot(&partitioned) == snapshot(&reference));
                assert!(partitioned.frame() == reference.frame());
                assert!(
                    snapshot(&reference) == snapshot(&actual),
                    "{model:?} SCX={scroll} WX={window} dot={}",
                    actual.dot
                );
                assert!(reference.frame() == actual.frame());
                assert_eq!(expected_irq, irq);
                // Subsequent reads must use the new map row, without
                // refetching pixels already latched before the write.
                reference.scy = reference.scy.wrapping_add(3);
                actual.scy = reference.scy;
                partitioned.scy = reference.scy;
            }
        }
    }
}

#[test]
fn tile_runs_between_objects_match_each_dot_through_the_last_pixel() {
    for model in [Model::Dmg, Model::Cgb] {
        for scroll in 0..8 {
            let mut reference = Ppu::new(model);
            reference.scx = scroll;
            reference.lcdc |= LCDC_OBJ_ENABLE | LCDC_WIN_ENABLE;
            reference.wx = 86;
            reference.bgp = 0x1b;
            for (i, x) in [143, 8, 9, 48, 48, 167].into_iter().enumerate() {
                reference.oam[i * 4..][..4].copy_from_slice(&[16, x, i as u8, 0]);
            }
            for (i, byte) in reference.vram.iter_mut().enumerate() {
                *byte = (i as u8).wrapping_mul(37);
            }
            let mut actual = reference.clone();
            let mut irq = Interrupts::default();
            let mut expected = Interrupts::default();
            for span in [112, 31, 72, 33, 64, 48] {
                for _ in 0..span {
                    reference.tick(&mut expected);
                }
                actual.advance(Dots(span), &mut irq);
                assert!(
                    snapshot(&actual) == snapshot(&reference),
                    "{model:?} scroll {scroll} dot {}",
                    actual.dot
                );
                assert_eq!(irq, expected);
                assert!(actual.frame() == reference.frame());
            }
        }
    }
}

#[test]
fn cpu_vram_reads_and_writes_follow_the_visible_drawing_interval() {
    // Gambatte LCD::vramAccessible, sampled one M-cycle either side of
    // each edge. The first line skips mode 2 but has the same VRAM gate.
    for (model, cycle) in [(Model::Dmg, 4), (Model::Cgb, 4), (Model::Cgb, 2)] {
        for scroll in 0..8 {
            let mut ppu = Ppu::new(model);
            let mut irq = Interrupts::default();
            ppu.write_lcdc(0, &mut irq, cycle);
            ppu.scx = scroll;
            ppu.write_lcdc(0x91, &mut irq, cycle);
            let open = if cycle == 2 {
                252 + u16::from(scroll).next_multiple_of(2)
            } else if scroll < 4 {
                252
            } else {
                256
            };
            let mut previous = 0;
            for line in 0..2 {
                for (dot, allowed) in [
                    (80 - cycle, true),
                    (80, false),
                    (open - cycle, false),
                    (open, true),
                ] {
                    let now = line * DOTS_PER_LINE + dot;
                    ppu.advance(Dots(u32::from(now - previous)), &mut irq);
                    previous = now;
                    ppu.vram[0] = 0;
                    assert_eq!(
                        ppu.read_vram(0x8000, cycle == 2),
                        if allowed { 0 } else { 0xff },
                        "read {model:?} cycle {cycle} scroll {scroll} at {now}"
                    );
                    ppu.write_vram(0x8000, 1, cycle == 2);
                    assert_eq!(
                        ppu.vram[0],
                        u8::from(allowed),
                        "write {model:?} cycle {cycle} scroll {scroll} at {now}"
                    );
                }
            }
        }
    }
}

#[test]
fn dmg_stat_and_memory_access_have_distinct_edges_after_lcd_enable() {
    // Mooneye lcdon_timing-GS and lcdon_write_timing-GS, in dots
    // from the LCDC write. Only OAM distinguishes reads and writes
    // here: pinned Gambatte still allows both VRAM accesses at dot 532.
    let mut ppu = Ppu::new(Model::Dmg);
    let mut irq = Interrupts::default();
    ppu.write(0xff40, 0, &mut irq);
    ppu.write(0xff40, 0x91, &mut irq);
    let mut previous_dot = 0;
    for (dot, stat, oam_read, oam_write, vram_read, vram_write) in [
        (76, 0x84, true, true, true, true),
        (80, 0x87, false, false, false, false),
        (248, 0x87, false, false, false, false),
        (252, 0x84, true, true, true, true),
        (448, 0x84, true, true, true, true),
        (452, 0x80, false, true, true, true),
        (456, 0x82, false, false, true, true),
        (528, 0x82, false, false, true, true),
        (532, 0x82, false, true, true, true),
        (536, 0x83, false, false, false, false),
        (704, 0x83, false, false, false, false),
        (708, 0x80, true, true, true, true),
    ] {
        ppu.advance(Dots(dot - previous_dot), &mut irq);
        previous_dot = dot;
        assert_eq!(ppu.read(0xff41), stat, "STAT at {dot}");
        ppu.oam[0] = 0;
        ppu.vram[0] = 0;
        assert_eq!(ppu.read_oam(0xfe00) == 0, oam_read, "OAM read at {dot}");
        assert_eq!(
            ppu.read_vram(0x8000, false) == 0,
            vram_read,
            "VRAM read at {dot}"
        );
        ppu.write_oam(0xfe00, 1);
        ppu.write_vram(0x8000, 1, false);
        assert_eq!(ppu.oam[0] == 1, oam_write, "OAM write at {dot}");
        assert_eq!(ppu.vram[0] == 1, vram_write, "VRAM write at {dot}");
    }
}

#[test]
fn dmg_vblank_ends_with_one_cycle_of_mode_zero_before_oam() {
    let mut ppu = Ppu::new(Model::Dmg);
    let mut irq = Interrupts::default();
    ppu.advance(Dots(153 * 456 + 4), &mut irq);
    assert_eq!(ppu.read(0xff41), 0x81);
    ppu.advance(Dots(4), &mut irq);
    assert_eq!(ppu.read(0xff41), 0x85);
    ppu.advance(Dots(444), &mut irq);
    assert_eq!(ppu.read(0xff41), 0x84);
    ppu.advance(Dots(4), &mut irq);
    assert_eq!(ppu.read(0xff41), 0x86);
}

#[test]
fn dmg_stat_polling_groups_fine_scroll_by_machine_cycle() {
    check_normal_stat_polling(Model::Dmg);
}

#[test]
fn normal_speed_cgb_stat_polling_groups_fine_scroll_by_machine_cycle() {
    check_normal_stat_polling(Model::Cgb);
}

#[test]
fn cgb_hidden_sprites_still_delay_stat_hblank() {
    for enabled in [0, LCDC_OBJ_ENABLE] {
        for (count, first_blank) in [(0, 252), (1, 260), (2, 272), (4, 296)] {
            let mut ppu = Ppu::new(Model::Cgb);
            let mut irq = Interrupts::default();
            ppu.write(0xff40, 0, &mut irq);
            for i in 0..count {
                ppu.write_oam(0xfe00 + i * 4, 17);
                ppu.write_oam(0xfe01 + i * 4, 8 + i as u8 * 16);
            }
            ppu.write(0xff40, 0x91 | enabled, &mut irq);
            ppu.advance(Dots(456 + first_blank - 4), &mut irq);
            assert_eq!(ppu.read(0xff41) & 3, 3, "count={count}, enabled={enabled}");
            ppu.advance(Dots(4), &mut irq);
            assert_eq!(ppu.read(0xff41) & 3, 0, "count={count}, enabled={enabled}");
        }
    }
}

#[test]
fn cgb_window_and_sprite_delays_combine_before_stat_sampling() {
    let mut ppu = Ppu::new(Model::Cgb);
    let mut irq = Interrupts::default();
    ppu.write(0xff40, 0, &mut irq);
    ppu.write(0xff4a, 0, &mut irq);
    ppu.write(0xff4b, 7, &mut irq);
    for (i, x) in [112, 120, 124, 132, 143, 151].into_iter().enumerate() {
        ppu.write_oam(0xfe00 + i as u16 * 4, 17);
        ppu.write_oam(0xfe01 + i as u16 * 4, x);
    }
    ppu.write(0xff40, 0xb1, &mut irq);
    ppu.advance(Dots(456 + 300), &mut irq);
    assert_eq!(ppu.read(0xff41) & 3, 3);
    ppu.advance(Dots(4), &mut irq);
    assert_eq!(ppu.read(0xff41) & 3, 0);
}

fn check_normal_stat_polling(model: Model) {
    // Independent STAT reads on the second line after enabling the LCD:
    // at dot 252 only SCX 0..=3 are in HBlank (Gambatte bus traces).
    for scroll in 0..8 {
        let mut ppu = Ppu::new(model);
        let mut irq = Interrupts::default();
        ppu.write(0xff40, 0, &mut irq);
        ppu.write(0xff43, scroll, &mut irq);
        ppu.write(0xff40, 0x91, &mut irq);
        ppu.advance(Dots(456 + 248), &mut irq);
        assert_eq!(ppu.read(0xff41) & 3, 3);
        ppu.advance(Dots(4), &mut irq);
        assert_eq!(
            ppu.read(0xff41) & 3,
            if scroll < 4 { 0 } else { 3 },
            "SCX={scroll}"
        );
        ppu.advance(Dots(4), &mut irq);
        assert_eq!(ppu.read(0xff41) & 3, 0);
    }
}

#[test]
fn dmg_hblank_interrupt_at_instruction_boundaries() {
    // Gambatte trace: run NOPs with IME set, measure the first STAT vector
    // fetch after LCD enable, excluding the 20 dots of interrupt entry.
    for (scroll, request) in [248, 248, 248, 252, 252, 252, 252, 256]
        .into_iter()
        .enumerate()
    {
        let mut ppu = Ppu::new(Model::Dmg);
        let mut irq = Interrupts::default();
        ppu.write(0xff40, 0, &mut irq);
        ppu.write(0xff41, STAT_HBLANK_INT, &mut irq);
        ppu.write(0xff43, scroll as u8, &mut irq);
        ppu.write(0xff40, 0x91, &mut irq);
        irq.flagged = 0;
        ppu.advance(Dots(request - 4), &mut irq);
        assert_eq!(irq.flagged & STAT, 0, "SCX={scroll}");
        ppu.advance(Dots(4), &mut irq);
        assert_eq!(irq.flagged & STAT, STAT, "SCX={scroll}");
    }
}

#[test]
fn dmg_hblank_request_and_status_follow_fine_scroll_in_dots() {
    for fine_scroll in 0..8 {
        let mut ppu = Ppu::new(Model::Dmg);
        ppu.stat = STAT_HBLANK_INT;
        ppu.scx = fine_scroll;
        let mut irq = Interrupts::default();
        ppu.advance(Dots(245 + u32::from(fine_scroll)), &mut irq);
        assert_eq!(irq.flagged & STAT, 0);
        ppu.advance(Dots(1), &mut irq);
        assert_eq!(irq.flagged & STAT, STAT);
        ppu.advance(Dots(2), &mut irq);
        assert_eq!(ppu.read(0xff41) & 3, 3);
        ppu.advance(Dots(1), &mut irq);
        assert_eq!(ppu.read(0xff41) & 3, 0);
    }
}

#[test]
fn lyc_write_between_request_and_mode_change_cannot_repeat_stat() {
    for (source, request_dot) in [(STAT_HBLANK_INT, 246), (STAT_OAM_INT, 448)] {
        let mut ppu = Ppu::new(Model::Dmg);
        ppu.stat = source;
        let mut irq = Interrupts::default();
        ppu.advance(Dots(request_dot), &mut irq);
        assert_eq!(irq.flagged & STAT, STAT);
        irq.flagged = 0;
        ppu.write(0xff45, 10, &mut irq);
        ppu.advance(Dots(8), &mut irq);
        assert_eq!(irq.flagged & STAT, 0, "second edge after dot {request_dot}");
    }
}

#[test]
fn a_window_on_the_last_pixel_does_not_delay_dmg_hblank() {
    let mut ppu = Ppu::new(Model::Dmg);
    ppu.stat = STAT_HBLANK_INT;
    ppu.lcdc |= LCDC_WIN_ENABLE;
    ppu.wx = 166;
    let mut irq = Interrupts::default();
    ppu.advance(Dots(245), &mut irq);
    assert_eq!(irq.flagged & STAT, 0);
    ppu.tick(&mut irq);
    assert_eq!(irq.flagged & STAT, STAT);
    irq.flagged = 0;
    ppu.advance(Dots(2), &mut irq);
    assert_eq!(ppu.read(0xff41) & 3, 3);
    ppu.tick(&mut irq);
    assert_eq!(ppu.read(0xff41) & 3, 0);
    ppu.advance(Dots(100), &mut irq);
    assert_eq!(irq.flagged & STAT, 0, "one request per line");
}

#[test]
fn deadlines_distinguish_draw_start_hblank_stat_and_hdma() {
    for (model, lead) in [(Model::Dmg, 4), (Model::Cgb, 4), (Model::Cgb, 2)] {
        let mut ppu = Ppu::new(model);
        ppu.irq_lead = lead;
        ppu.stat = STAT_HBLANK_INT;
        let mut irq = Interrupts::default();
        // The renderer can drain the final queued pixels after STAT.
        let irq_dot = if lead == 4 { 246 } else { 250 };
        let mut deadlines = vec![81, irq_dot];
        if model.is_cgb() {
            deadlines.push(irq_dot + 1);
        }
        deadlines.extend([252, 253, 456 - lead, 456]);
        for deadline in deadlines {
            let span = ppu.dots_to_event();
            assert_eq!(span, u32::from(deadline - ppu.dot));
            irq.flagged = 0;
            ppu.advance(Dots(span), &mut irq);
            assert_eq!(irq.flagged & STAT != 0, deadline == irq_dot);
            assert_eq!(
                ppu.take_hdma_request(),
                deadline == if model.is_cgb() { irq_dot + 1 } else { 253 }
            );
        }
        assert_eq!((ppu.line, ppu.dot), (1, 0));
    }
}

#[test]
fn event_bounds_never_skip_an_interrupt_or_hdma_edge() {
    for (model, lead) in [(Model::Dmg, 4), (Model::Cgb, 4), (Model::Cgb, 2)] {
        for stat in [
            STAT_LYC_INT,
            STAT_OAM_INT,
            STAT_HBLANK_INT | STAT_VBLANK_INT,
        ] {
            let mut reference = Ppu::new(model);
            let mut irq = Interrupts::default();
            reference.write_lcdc(0, &mut irq, lead);
            reference.write(0xFF41, stat, &mut irq);
            assert_eq!(reference.dots_to_event(), u32::MAX);
            let parked = snapshot(&reference);
            reference.advance(Dots(u32::MAX), &mut irq);
            assert!(snapshot(&reference) == parked);
            reference.write_lcdc(0xb3, &mut irq, lead);
            assert!(reference.dots_to_event() > 1);
            reference.oam[..4].copy_from_slice(&[17, 8, 0, 0]);
            let mut batched = reference.clone();
            let mut deadline = 0;
            let mut previous = 0;
            for dot in 1..=70_224u32 {
                // Check every prediction made since the previous observed edge.
                let bound = reference.dots_to_event();
                assert!(bound > 0);
                deadline = deadline.max(dot - 1 + bound);
                irq.flagged = 0;
                reference.tick(&mut irq);
                let hdma = reference.take_hdma_request();
                assert_eq!(irq.flagged & VBLANK != 0, dot == 65_664 - u32::from(lead));
                if stat == STAT_LYC_INT {
                    assert_eq!(
                        irq.flagged & STAT != 0,
                        dot == 153 * 456 + 8 - u32::from(lead)
                    );
                }
                if hdma || irq.flagged != 0 {
                    assert!(
                        deadline <= dot,
                        "{model:?} {stat:#x}: {deadline} past {dot}"
                    );
                    let mut actual = Interrupts::default();
                    batched.advance(Dots(dot - previous - 1), &mut actual);
                    assert_eq!(actual.flagged, 0);
                    assert!(!batched.take_hdma_request());
                    batched.advance(Dots(1), &mut actual);
                    assert_eq!(actual, irq);
                    assert_eq!(batched.take_hdma_request(), hdma);
                    previous = dot;
                }
            }
        }
    }
}

#[test]
fn interrupt_bounds_never_skip_an_interrupt() {
    for (model, lead) in [(Model::Dmg, 4), (Model::Cgb, 4), (Model::Cgb, 2)] {
        for (stat, lyc) in [
            (0, 0),
            (STAT_VBLANK_INT, 0),
            (STAT_LYC_INT, 0),
            (STAT_LYC_INT, 1),
            (STAT_LYC_INT, 72),
            (STAT_LYC_INT, 144),
            (STAT_LYC_INT, 153),
            (STAT_LYC_INT, 200),
            (STAT_LYC_INT | STAT_VBLANK_INT, 144),
            (STAT_OAM_INT, 0),
            (STAT_HBLANK_INT, 0),
        ] {
            let mut reference = Ppu::new(model);
            let mut irq = Interrupts::default();
            reference.write_lcdc(0, &mut irq, lead);
            reference.write(0xFF45, lyc, &mut irq);
            reference.write(0xFF41, stat, &mut irq);
            assert_eq!(reference.dots_to_interrupt(), u32::MAX);
            reference.write_lcdc(0xb3, &mut irq, lead);
            let mut batched = reference.clone();
            let mut deadline = 0;
            let mut previous = 0;
            for dot in 1..=70_224u32 {
                let bound = reference.dots_to_interrupt();
                assert!(bound > 0);
                deadline = deadline.max(dot - 1 + bound);
                irq.flagged = 0;
                reference.tick(&mut irq);
                if irq.flagged != 0 {
                    assert!(
                        deadline <= dot,
                        "{model:?} stat={stat:#x} lyc={lyc}: {deadline} past {dot}"
                    );
                    let mut actual = Interrupts::default();
                    batched.advance(Dots(dot - previous - 1), &mut actual);
                    assert_eq!(actual.flagged, 0);
                    batched.advance(Dots(1), &mut actual);
                    assert_eq!(actual, irq);
                    previous = dot;
                }
            }
        }
    }
}

#[test]
fn full_dmg_lines_match_dot_pipeline_for_scroll_window_and_sprites() {
    for (bg_enable, obj_8x16, scx, wx, stat) in [
        (true, false, 0, 255, 0),
        (true, false, 5, 57, STAT_LYC_INT),
        (true, true, 7, 2, STAT_OAM_INT),
        (false, false, 3, 7, 0),
    ] {
        let mut reference = Ppu::new(Model::Dmg);
        let mut irq = Interrupts::default();
        let mut lcdc = 0x80 | LCDC_OBJ_ENABLE | LCDC_WIN_ENABLE;
        if bg_enable {
            lcdc |= LCDC_BG_ENABLE;
        }
        if obj_8x16 {
            lcdc |= LCDC_OBJ_8X16;
        }
        reference.write_lcdc(lcdc, &mut irq, 4);
        reference.write(0xFF41, stat, &mut irq);
        reference.write(0xFF42, 3, &mut irq); // SCY
        reference.write(0xFF43, scx, &mut irq);
        reference.write(0xFF45, 2, &mut irq); // LYC
        reference.write(0xFF47, 0xE4, &mut irq); // BGP
        reference.write(0xFF48, 0xD2, &mut irq); // OBP0
        reference.write(0xFF49, 0x6C, &mut irq); // OBP1
        reference.write(0xFF4A, 1, &mut irq); // WY
        reference.write(0xFF4B, wx, &mut irq);
        for (i, byte) in reference.vram.iter_mut().enumerate() {
            *byte = (i as u8).wrapping_mul(37).wrapping_add((i >> 7) as u8);
        }
        // Overlapping sprites at x=24 (higher priority behind BG, lower priority in front),
        // clipped left edge (x=4), flipped right edge (x=164), and off-screen (x=0, 168).
        let sprites: [[u8; 4]; 6] = [
            [16, 24, 1, 0x80],  // behind BG, OBP0, OAM 0
            [16, 24, 2, 0x10],  // in front, OBP1, OAM 1 (must stay hidden behind OAM 0)
            [16, 4, 3, 0x20],   // X-flipped, clipped left
            [16, 164, 4, 0x60], // X+Y-flipped, clipped right
            [16, 0, 5, 0x00],   // off-screen left
            [16, 168, 6, 0x00], // off-screen right
        ];
        for (i, entry) in sprites.iter().enumerate() {
            reference.oam[i * 4..i * 4 + 4].copy_from_slice(entry);
        }
        let mut batched = reference.clone();
        // Advance 4 full visible lines (4 * 456 dots) so full-line DMG path runs.
        let span = 4 * u32::from(DOTS_PER_LINE);
        let mut expected_irq = Interrupts::default();
        for _ in 0..span {
            reference.tick(&mut expected_irq);
        }
        let mut actual_irq = Interrupts::default();
        batched.advance(Dots(span), &mut actual_irq);
        assert_eq!(actual_irq, expected_irq);
        assert_eq!(batched.frame(), reference.frame());
        assert_eq!(batched.dmg_pixels, reference.dmg_pixels);
        assert_eq!(batched.line, reference.line);
        assert_eq!(batched.dot, reference.dot);
        assert_eq!(batched.ly, reference.ly);
        assert_eq!(batched.window_line, reference.window_line);
        assert_eq!(batched.window_triggered, reference.window_triggered);
        assert_eq!(batched.lyc_match, reference.lyc_match);
        assert_eq!(batched.stat_events, reference.stat_events);
    }
}

#[test]
fn cgb_drawing_no_sprites_snapshot_matches_dot_pipeline() {
    for scx in 0..16u8 {
        let mut reference = Ppu::new(Model::Cgb);
        let mut irq = Interrupts::default();
        reference.write(0xFF40, 0x91, &mut irq);
        reference.write(0xFF41, STAT_HBLANK_INT, &mut irq);
        reference.write(0xFF43, scx, &mut irq);
        for (i, byte) in reference.vram.iter_mut().enumerate() {
            *byte = (i.wrapping_mul(37) ^ (i >> 4)) as u8;
        }
        // Advance past the first brief-HBlank line to a regular visible line.
        for _ in 0..DOTS_PER_LINE {
            reference.tick(&mut irq);
        }
        let mut batched = reference.clone();
        let mut expected_irq = Interrupts::default();
        let mut actual_irq = Interrupts::default();
        let hblank = OAM_SCAN_DOTS + DRAW_DOTS + u16::from(scx & 7).next_multiple_of(4);
        for target in [hblank - 1, hblank, hblank + 1] {
            let step = u32::from(target - batched.dot);
            for _ in 0..step {
                reference.tick(&mut expected_irq);
            }
            batched.advance(Dots(step), &mut actual_irq);
            assert_eq!(actual_irq, expected_irq, "scx={scx} target={target}");
            let actual = snapshot(&batched);
            let expected = snapshot(&reference);
            assert_eq!(
                actual.iter().zip(&expected).position(|(a, b)| a != b),
                None,
                "scx={scx} target={target} dot={}/{} px={}/{} tiles={}/{} col={}/{} disc={}/{} fetcher={:?}/{:?}",
                batched.dot,
                reference.dot,
                batched.pixel_x,
                reference.pixel_x,
                batched.tiles_pushed,
                reference.tiles_pushed,
                batched.fetch_column,
                reference.fetch_column,
                batched.discarded,
                reference.discarded,
                batched.fetcher,
                reference.fetcher,
            );
        }
    }
}

#[test]
fn cgb_sprite_fetch_and_mid_tile_batches_match_dot_snapshots() {
    for scx in 0u8..8 {
        let mut base = Ppu::new(Model::Cgb);
        let mut irq = Interrupts::default();
        base.write(0xFF40, 0x93, &mut irq); // BG + OBJ enabled
        base.write(0xFF43, scx, &mut irq);
        for col in 0..32usize {
            base.vram[0x1800 + col] = (col as u8).wrapping_mul(3).wrapping_add(1);
            base.vram[0x2000 + 0x1800 + col] = (col as u8) & 0x6F;
        }
        for tile in 0..128usize {
            for row in 0..8usize {
                let offset = tile * 16 + row * 2;
                base.vram[offset] = (tile as u8).wrapping_mul(7).wrapping_add(row as u8);
                base.vram[offset + 1] = (tile as u8).wrapping_mul(13) ^ 0x5A;
                base.vram[0x2000 + offset] = (tile as u8).wrapping_mul(5);
                base.vram[0x2000 + offset + 1] = (tile as u8) ^ 0xA5;
            }
        }
        // Closely spaced and overlapping sprites on line 0.
        for (i, x) in [20u8, 26, 35, 80, 120].into_iter().enumerate() {
            base.oam[i * 4] = 16;
            base.oam[i * 4 + 1] = x;
            base.oam[i * 4 + 2] = (i as u8) + 2;
            base.oam[i * 4 + 3] = (i as u8) & 0x07 | if i % 2 == 1 { 0x88 } else { 0 };
        }
        for target in [82u32, 85, 86, 95, 110, 125, 140, 160, 200, 260, 300] {
            let mut batched = base.clone();
            let mut reference = base.clone();
            let mut b_irq = Interrupts::default();
            let mut r_irq = Interrupts::default();
            batched.advance(Dots(target), &mut b_irq);
            for _ in 0..target {
                reference.tick(&mut r_irq);
            }
            assert_eq!(b_irq, r_irq, "scx={scx} target={target}");
            let actual = snapshot(&batched);
            let expected = snapshot(&reference);
            assert_eq!(
                actual.iter().zip(&expected).position(|(a, b)| a != b),
                None,
                "scx={scx} target={target} dot={}/{} px={}/{} fetcher={:?}/{:?}",
                batched.dot,
                reference.dot,
                batched.pixel_x,
                reference.pixel_x,
                batched.fetcher,
                reference.fetcher,
            );
        }
    }
}

#[test]
fn stat_and_ly_unchanged_guards_match_dot_reads() {
    for (model, double_speed) in [(Model::Dmg, false), (Model::Cgb, false), (Model::Cgb, true)] {
        let mut ppu = Ppu::new(model);
        let mut irq = Interrupts::default();
        ppu.write(0xFF40, 0x91, &mut irq);
        ppu.write(0xFF43, 5, &mut irq);
        ppu.write(0xFF45, 72, &mut irq);
        // Check across representative dots on visible, VBlank, and line 153.
        let mut dot_count = 0u32;
        while dot_count < u32::from(DOTS_PER_LINE) * u32::from(LINE_COUNT) {
            for elapsed in [2u32, 4, 12, 40] {
                let stat_ok = ppu.stat_unchanged_for(elapsed);
                let ly_ok = ppu.ly_unchanged_for(elapsed);
                if stat_ok || ly_ok {
                    let stat_before = ppu.read_stat(double_speed);
                    let ly_before = ppu.read_ly(double_speed);
                    let mut probe = ppu.clone();
                    let mut probe_irq = irq.clone();
                    for _ in 0..elapsed {
                        probe.tick(&mut probe_irq);
                    }
                    if stat_ok {
                        assert_eq!(
                            probe.read_stat(double_speed),
                            stat_before,
                            "{model:?} ds={double_speed} line={} dot={} elapsed={elapsed}",
                            ppu.line,
                            ppu.dot
                        );
                    }
                    if ly_ok {
                        assert_eq!(
                            probe.read_ly(double_speed),
                            ly_before,
                            "{model:?} ds={double_speed} line={} dot={} elapsed={elapsed}",
                            ppu.line,
                            ppu.dot
                        );
                    }
                }
            }
            let step = if ppu.line == 0 || ppu.line == 72 || ppu.line >= 143 {
                1
            } else {
                17
            };
            for _ in 0..step {
                ppu.tick(&mut irq);
            }
            dot_count += step;
        }
    }
}

// OAM entries covering clipping, overlap, the ten-sprite limit and fetch alignment.
const HBLANK_SPRITE_SETS: &[&[[u8; 4]]] = &[
    &[],
    &[[16, 0, 1, 0x01]],
    &[[16, 167, 1, 0x01]],
    &[[16, 24, 1, 0x89], [16, 20, 2, 0x02]],
    &[
        [16, 8, 1, 0x01],
        [16, 16, 2, 0x02],
        [16, 24, 3, 0x03],
        [16, 32, 4, 0x04],
        [16, 160, 5, 0x05],
    ],
    &[
        [16, 8, 1, 0x01],
        [16, 8, 2, 0x02],
        [16, 8, 3, 0x03],
        [16, 8, 4, 0x04],
        [16, 8, 5, 0x05],
        [16, 8, 6, 0x06],
        [16, 8, 7, 0x07],
        [16, 8, 8, 0x08],
        [16, 8, 9, 0x09],
        [16, 8, 10, 0x0A],
    ],
    &[
        [16, 16, 1, 0x01],
        [16, 16, 2, 0x02],
        [16, 152, 3, 0x03],
        [16, 160, 4, 0x04],
        [16, 167, 5, 0x05],
    ],
    &[
        [16, 1, 1, 0x01],
        [16, 9, 2, 0x02],
        [16, 17, 3, 0x03],
        [16, 25, 4, 0x04],
        [16, 33, 5, 0x05],
        [16, 41, 6, 0x06],
        [16, 49, 7, 0x07],
        [16, 57, 8, 0x08],
    ],
];

#[test]
fn cgb_hblank_irq_fast_path_matches_dot_pipeline_for_sprites_and_scroll() {
    for scx in 0..8u8 {
        for sprites in HBLANK_SPRITE_SETS {
            let mut reference = Ppu::new(Model::Cgb);
            let mut irq = Interrupts::default();
            reference.write(0xFF40, 0x93, &mut irq); // LCD + BG + OBJ, no window
            reference.write(0xFF41, STAT_HBLANK_INT, &mut irq);
            reference.write(0xFF43, scx, &mut irq);
            for i in 0..PALETTE_ENTRIES / 2 {
                reference
                    .bg_palette
                    .set_color(i, ((i as u16) * 1023) & 0x7FFF);
                reference
                    .obj_palette
                    .set_color(i, ((i as u16) * 733 + 17) & 0x7FFF);
            }
            for (i, byte) in reference.vram.iter_mut().enumerate() {
                *byte = (i as u8).wrapping_mul(37).wrapping_add((i >> 7) as u8);
            }
            for (i, entry) in sprites.iter().enumerate() {
                reference.oam[i * 4..i * 4 + 4].copy_from_slice(entry);
            }
            // Start from line 1 dot 0 so we are past the initial brief_hblank line.
            for _ in 0..DOTS_PER_LINE {
                reference.tick(&mut irq);
            }
            let mut batched = reference.clone();
            let mut expected_irq = Interrupts::default();
            let mut actual_irq = Interrupts::default();
            let mut remaining = u32::from(DOTS_PER_LINE);
            while remaining > 0 {
                let step = batched.dots_to_interrupt().min(remaining).max(1);
                for _ in 0..step {
                    reference.tick(&mut expected_irq);
                }
                batched.advance(Dots(step), &mut actual_irq);
                assert_eq!(
                    actual_irq,
                    expected_irq,
                    "scx={scx} sprites={}",
                    sprites.len()
                );
                assert_eq!(
                    batched.mode,
                    reference.mode,
                    "scx={scx} sprites={}",
                    sprites.len()
                );
                assert_eq!(
                    batched.pixel_x,
                    reference.pixel_x,
                    "scx={scx} sprites={}",
                    sprites.len()
                );
                assert_eq!(
                    batched.hblank_dot,
                    reference.hblank_dot,
                    "scx={scx} sprites={}",
                    sprites.len()
                );
                assert_eq!(
                    batched.stat_events,
                    reference.stat_events,
                    "scx={scx} sprites={}",
                    sprites.len()
                );
                assert_eq!(
                    batched.hdma_request,
                    reference.hdma_request,
                    "scx={scx} sprites={}",
                    sprites.len()
                );
                assert_eq!(
                    batched.frame(),
                    reference.frame(),
                    "scx={scx} sprites={}",
                    sprites.len()
                );
                remaining -= step;
            }
        }
    }
}

#[test]
fn cgb_partial_scanlines_resume_with_the_dot_pipeline_state() {
    for scx in [0, 1, 5, 7, 255] {
        for sprites in HBLANK_SPRITE_SETS {
            let mut base = Ppu::new(Model::Cgb);
            base.irq_lead = DOUBLE_IRQ_LEAD_DOTS;
            base.stat = STAT_HBLANK_INT;
            base.lcdc = 0x93;
            base.scx = scx;
            for (i, entry) in sprites.iter().enumerate() {
                base.oam[i * 4..i * 4 + 4].copy_from_slice(entry);
            }
            for i in 0..32 {
                base.bg_palette.set_color(i, i as u16 * 937);
                base.obj_palette.set_color(i, i as u16 * 483 + 17);
            }
            for (i, byte) in base.vram.iter_mut().enumerate() {
                *byte = i.wrapping_mul(37).wrapping_add(i >> 7) as u8;
            }
            let mut irq = Interrupts::default();
            for _ in 0..DOTS_PER_LINE {
                base.tick(&mut irq);
            }
            for stop in [166, 199, 227, 249, 250, 251, 252, 257, 275, 360] {
                let mut actual = base.clone();
                let mut reference = base.clone();
                let mut expected = Interrupts::default();
                let mut got = Interrupts::default();
                for _ in 0..stop {
                    reference.tick(&mut expected);
                }
                actual.advance(Dots(stop), &mut got);
                assert_eq!(got, expected);
                assert_eq!(
                    snapshot(&actual)
                        .iter()
                        .zip(snapshot(&reference))
                        .position(|(a, b)| *a != b),
                    None,
                    "scx={scx} sprites={sprites:?} dot={stop}"
                );
            }
        }
    }
}

#[test]
fn cgb_repeated_background_tracks_cpu_dma_palette_and_restore_changes() {
    let mut ppu = Ppu::new(Model::Cgb);
    ppu.lcdc = LCDC_LCD_ENABLE | LCDC_BG_ENABLE | LCDC_BG_UNSIGNED;
    ppu.bg_palette.set_color(0, 0);
    ppu.bg_palette.set_color(1, 31);
    ppu.bg_palette.set_color(2, 992);
    let saved = snapshot(&ppu);
    let mut irq = Interrupts::default();
    let frame = Dots(u32::from(DOTS_PER_LINE) * u32::from(LINE_COUNT));
    ppu.advance(frame, &mut irq);
    ppu.advance(frame, &mut irq);
    assert_eq!(ppu.frame()[1][0], cgb_to_rgb565(0));
    ppu.write_vram(0x8002, 0x80, true);
    ppu.advance(frame, &mut irq);
    assert_eq!(ppu.frame()[1][0], cgb_to_rgb565(31));
    ppu.bg_palette.set_color(1, 123);
    ppu.advance(frame, &mut irq);
    assert_eq!(ppu.frame()[1][0], cgb_to_rgb565(123));
    ppu.dma_write_vram(0x8003, 0x40, 0);
    ppu.advance(frame, &mut irq);
    assert_eq!(ppu.frame()[1][1], cgb_to_rgb565(992));
    ppu.scx = 1;
    ppu.advance(frame, &mut irq);
    assert_eq!(ppu.frame()[1][0], cgb_to_rgb565(992));
    ppu.scx = 0;
    ppu.bg_palette.set_color(1, 31);
    ppu.advance(frame, &mut irq);
    assert_eq!(ppu.frame()[1][1], cgb_to_rgb565(992));
    ppu.load(&mut crate::state::Reader::new(&saved)).unwrap();
    ppu.advance(frame, &mut irq);
    assert_eq!(ppu.frame()[1][0], cgb_to_rgb565(0));
}

#[test]
fn next_cgb_hblank_prediction_respects_sprite_waits_and_window_restart() {
    for wx in [0, 7, 37, 166] {
        for sprites in HBLANK_SPRITE_SETS {
            let mut ppu = Ppu::new(Model::Cgb);
            ppu.irq_lead = DOUBLE_IRQ_LEAD_DOTS;
            ppu.stat = STAT_HBLANK_INT;
            ppu.scx = 5;
            ppu.lcdc = 0x93;
            ppu.wx = wx;
            ppu.wy = 2;
            for (i, entry) in sprites.iter().enumerate() {
                ppu.oam[i * 4..i * 4 + 4].copy_from_slice(entry);
            }
            let mut irq = Interrupts::default();
            ppu.advance(Dots(u32::from(DOTS_PER_LINE) + 400), &mut irq);
            for window in [false, true] {
                let mut reference = ppu.clone();
                if window {
                    reference.lcdc |= LCDC_WIN_ENABLE;
                }
                let mut actual = reference.clone();
                let mut expected = Interrupts::default();
                let mut got = Interrupts::default();
                let bound = actual.dots_to_interrupt();
                for _ in 1..bound {
                    reference.tick(&mut expected);
                    assert_eq!(expected, Interrupts::default());
                }
                reference.tick(&mut expected);
                actual.advance(Dots(bound), &mut got);
                assert_eq!(got, expected);
                assert_eq!(snapshot(&actual), snapshot(&reference));
            }
        }
    }
}

#[test]
fn hblank_deadline_does_not_underflow_past_hblank_dot() {
    let mut ppu = Ppu::new(Model::Cgb);
    let mut irq = Interrupts::default();
    ppu.write(0xFF40, 0x91, &mut irq);
    ppu.write(0xFF41, STAT_HBLANK_INT, &mut irq);
    ppu.mode = Mode::Drawing;
    ppu.hblank_dot = 250;
    ppu.dot = 400;
    // This line's request is past, so only the next one counts.
    assert_eq!(ppu.dots_to_interrupt(), 456 - 400 + 246);
}

#[test]
fn full_line_skips_latch_lyc_for_the_landing_line() {
    for (start_line, skip_lines, lyc) in [(0u8, 4u32, 4u8), (VISIBLE_LINES, 2, VISIBLE_LINES + 2)] {
        let mut reference = Ppu::new(Model::Dmg);
        let mut irq = Interrupts::default();
        reference.write_lcdc(0x91, &mut irq, 4);
        // Move past brief_hblank to dot 0 of start_line.
        let preamble = if start_line == 0 {
            u32::from(LINE_COUNT) * u32::from(DOTS_PER_LINE)
        } else {
            u32::from(start_line) * u32::from(DOTS_PER_LINE)
        };
        for _ in 0..preamble {
            reference.tick(&mut irq);
        }
        assert_eq!((reference.line, reference.dot), (start_line, 0));
        reference.write(0xFF45, lyc, &mut irq);
        let mut batched = reference.clone();

        let span = skip_lines * u32::from(DOTS_PER_LINE);
        let mut expected_irq = Interrupts::default();
        for _ in 0..span {
            reference.tick(&mut expected_irq);
        }
        let mut actual_irq = Interrupts::default();
        batched.advance(Dots(span), &mut actual_irq);
        assert_eq!(actual_irq, expected_irq);
        assert_eq!(batched.read(0xFF41), reference.read(0xFF41));
        assert_eq!(batched.lyc_match, reference.lyc_match);
        assert_eq!(batched.stat_events, reference.stat_events);
    }
}

#[test]
fn cgb_oam_mask_and_obj_line_cache_match_dot_pipeline_across_updates_and_restore() {
    let mut reference = Ppu::new(Model::Cgb);
    reference.lcdc = LCDC_LCD_ENABLE | LCDC_BG_ENABLE | LCDC_BG_UNSIGNED | LCDC_OBJ_ENABLE;
    reference.stat = STAT_HBLANK_INT;
    reference.scx = 3;
    for pal in 0..8 {
        for shade in 0..4 {
            let bg = ((pal * 3 + shade * 5) & 0x1F) as u16
                | ((((pal * 2 + shade * 7) & 0x1F) as u16) << 5)
                | ((((pal + shade * 3) & 0x1F) as u16) << 10);
            let obj = ((31 - pal * 2 - shade * 3) & 0x1F) as u16
                | ((((pal * 4 + shade * 2) & 0x1F) as u16) << 5)
                | ((((31 - shade * 7) & 0x1F) as u16) << 10);
            reference.bg_palette.set_color(pal * 4 + shade, bg);
            reference.obj_palette.set_color(pal * 4 + shade, obj);
        }
    }
    for i in 0..0x2000 {
        reference.vram[i] = (i as u8).wrapping_mul(29).wrapping_add(11);
        reference.vram[0x2000 + i] = (i as u8).wrapping_mul(17) & 0xEF;
    }
    // Include y=1 (8x16 wraps onto line 0), overlapping sprites with
    // reversed OAM priority, and an off-screen right sprite (x=200 > 176).
    let sprites: [[u8; 4]; 5] = [
        [1, 32, 2, 0x01],   // y=1: invisible in 8x8, hits line 0 in 8x16
        [16, 40, 3, 0x82],  // behind BG, OAM 1
        [16, 36, 4, 0x03],  // overlaps OAM 1, OAM 2
        [16, 96, 5, 0x04],  // separated so batch_cgb_tiles runs between sprites
        [16, 200, 6, 0x00], // off-screen right (> 176)
    ];
    for (i, entry) in sprites.iter().enumerate() {
        for (j, &b) in entry.iter().enumerate() {
            reference.write_oam_byte(i * 4 + j, b);
        }
    }

    for obj_8x16 in [false, true] {
        let mut ref_ppu = reference.clone();
        if obj_8x16 {
            ref_ppu.lcdc |= LCDC_OBJ_8X16;
        }
        let mut batched = ref_ppu.clone();
        let mut ref_irq = Interrupts::default();
        let mut bat_irq = Interrupts::default();

        // Advance mid-line into Drawing (past first two sprites), then
        // snapshot-restore into a fresh Ppu so `cgb_obj_synced` starts at 0.
        let mid = 148u32;
        for _ in 0..mid {
            ref_ppu.tick(&mut ref_irq);
        }
        batched.advance(Dots(mid), &mut bat_irq);
        assert_eq!(bat_irq, ref_irq);
        assert_eq!(snapshot(&batched), snapshot(&ref_ppu));

        let saved = snapshot(&batched);
        let mut restored = Ppu::new(Model::Cgb);
        let mut reader = crate::state::Reader::new(&saved);
        restored.load(&mut reader).unwrap();

        // Advance through HBlank rollover (451..456) and line 1's dot 0..4,
        // then mutate an OAM Y byte and finish line 1.
        let span1 = u32::from(DOTS_PER_LINE) - mid + 12;
        for _ in 0..span1 {
            ref_ppu.tick(&mut ref_irq);
        }
        restored.advance(Dots(span1), &mut bat_irq);
        assert_eq!(bat_irq, ref_irq);
        assert_eq!(snapshot(&restored), snapshot(&ref_ppu));

        // Mutate OAM Y byte of sprite 1 so the OAM bitmask must rebuild.
        ref_ppu.write_oam_byte(4, 17);
        restored.write_oam_byte(4, 17);

        let span2 = u32::from(DOTS_PER_LINE);
        for _ in 0..span2 {
            ref_ppu.tick(&mut ref_irq);
        }
        restored.advance(Dots(span2), &mut bat_irq);
        assert_eq!(bat_irq, ref_irq);
        assert_eq!(snapshot(&restored), snapshot(&ref_ppu));
        assert_eq!(restored.frame(), ref_ppu.frame());
    }
}

#[test]
fn full_cgb_lines_match_dot_pipeline_for_scroll_window_and_sprites() {
    for (bg_priority_master, obj_8x16, scx, wx, stat) in [
        (true, false, 0, 255, 0),
        (true, false, 5, 57, STAT_LYC_INT),
        (true, true, 7, 2, STAT_OAM_INT),
        (false, false, 3, 7, 0),
    ] {
        let mut reference = Ppu::new(Model::Cgb);
        let mut irq = Interrupts::default();
        let mut lcdc = 0x80 | LCDC_OBJ_ENABLE | LCDC_WIN_ENABLE;
        if bg_priority_master {
            lcdc |= LCDC_BG_ENABLE;
        }
        if obj_8x16 {
            lcdc |= LCDC_OBJ_8X16;
        }
        reference.write_lcdc(lcdc, &mut irq, 4);
        reference.write(0xFF41, stat, &mut irq);
        reference.write(0xFF42, 3, &mut irq); // SCY
        reference.write(0xFF43, scx, &mut irq);
        reference.write(0xFF45, 2, &mut irq); // LYC
        reference.write(0xFF4A, 1, &mut irq); // WY
        reference.write(0xFF4B, wx, &mut irq);
        for i in 0..PALETTE_ENTRIES / 2 {
            reference
                .bg_palette
                .set_color(i, ((i as u16) * 1023) & 0x7FFF);
            reference
                .obj_palette
                .set_color(i, ((i as u16) * 733 + 17) & 0x7FFF);
        }
        for (i, byte) in reference.vram.iter_mut().enumerate() {
            *byte = (i as u8).wrapping_mul(37).wrapping_add((i >> 7) as u8);
        }
        // OAM 0 is at x=24 (right of OAM 1 at x=20), so on CGB OAM 0 must win
        // over OAM 1 in the overlap despite larger X. Also test bank 1, flips,
        // BG priority, clipped edges, and off-screen sprites.
        let sprites: [[u8; 4]; 6] = [
            [16, 24, 1, 0x89],  // behind BG, VRAM bank 1, palette 1, OAM 0
            [16, 20, 2, 0x02],  // in front, VRAM bank 0, palette 2, OAM 1
            [16, 4, 3, 0x2B],   // X-flipped, bank 1, palette 3, clipped left
            [16, 164, 4, 0x64], // X+Y-flipped, palette 4, clipped right
            [16, 0, 5, 0x00],   // off-screen left
            [16, 168, 6, 0x00], // off-screen right
        ];
        for (i, entry) in sprites.iter().enumerate() {
            reference.oam[i * 4..i * 4 + 4].copy_from_slice(entry);
        }
        let mut batched = reference.clone();
        let span = 4 * u32::from(DOTS_PER_LINE);
        let mut expected_irq = Interrupts::default();
        for _ in 0..span {
            reference.tick(&mut expected_irq);
        }
        let mut actual_irq = Interrupts::default();
        batched.advance(Dots(span), &mut actual_irq);
        assert_eq!(actual_irq, expected_irq);
        assert_eq!(batched.frame(), reference.frame());
        assert_eq!(batched.line, reference.line);
        assert_eq!(batched.dot, reference.dot);
        assert_eq!(batched.ly, reference.ly);
        assert_eq!(batched.window_line, reference.window_line);
        assert_eq!(batched.window_triggered, reference.window_triggered);
        assert_eq!(batched.lyc_match, reference.lyc_match);
        assert_eq!(batched.stat_events, reference.stat_events);
    }
}

#[test]
fn dmg_stat_combines_sprite_wait_and_scroll_before_sampling() {
    // Second-line STAT reads in Gambatte. At X=12, SCX=2 the sprite
    // costs six dots. With two discarded pixels that spans two M-cycles.
    for (x, scroll, first_blank) in [(12, 0, 256), (12, 2, 260), (8, 6, 264), (9, 7, 268)] {
        let mut ppu = Ppu::new(Model::Dmg);
        let mut irq = Interrupts::default();
        ppu.write(0xff40, 0, &mut irq);
        ppu.write_oam(0xfe00, 17);
        ppu.write_oam(0xfe01, x);
        ppu.write(0xff43, scroll, &mut irq);
        ppu.write(0xff40, 0x93, &mut irq);
        ppu.advance(Dots(456 + first_blank - 4), &mut irq);
        assert_eq!(ppu.read(0xff41) & 3, 3, "X={x} SCX={scroll}");
        ppu.advance(Dots(4), &mut irq);
        assert_eq!(ppu.read(0xff41) & 3, 0, "X={x} SCX={scroll}");
    }
}

#[test]
fn a_clipped_sprite_does_not_charge_the_window_clip_twice() {
    let mut ppu = Ppu::new(Model::Dmg);
    let mut irq = Interrupts::default();
    ppu.write_lcdc(0, &mut irq, 4);
    ppu.write_oam_byte(0, 16);
    ppu.write_oam_byte(1, 4);
    ppu.write(0xff4b, 0, &mut irq);
    ppu.write_lcdc(0xe7, &mut irq, 4);
    ppu.advance(Dots(2 * 456 + 260), &mut irq);
    assert_eq!(ppu.read_stat(false) & 3, 3);
    ppu.advance(Dots(4), &mut irq);
    assert_eq!(ppu.read_stat(false) & 3, 0);
}

#[test]
fn window_restart_realigns_dmg_sprite_fetch_waits() {
    let mut ppu = Ppu::new(Model::Dmg);
    ppu.lcdc |= LCDC_OBJ_ENABLE | LCDC_WIN_ENABLE;
    ppu.scx = 1;
    ppu.wx = 80;
    ppu.wy = 1;
    for (entry, x) in ppu
        .oam
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip([88, 96, 104, 112, 128, 136, 144, 152, 160])
    {
        entry[..2].copy_from_slice(&[17, x]);
    }
    let mut irq = Interrupts::default();
    // All nine objects start seven dots into a window tile, so none
    // waits for a background fetch despite SCX=1.
    ppu.advance(Dots(456 + 316), &mut irq);
    assert_eq!(ppu.read_stat(false) & 3, 0);
}

#[test]
fn double_speed_stat_reads_current_coincidence_during_the_irq_lead() {
    for lyc in [0, 1] {
        let mut ppu = Ppu::new(Model::Cgb);
        let mut irq = Interrupts::default();
        ppu.write_lcdc(0, &mut irq, 2);
        ppu.write(0xff45, lyc, &mut irq);
        ppu.write_lcdc(0x91, &mut irq, 2);
        ppu.advance(Dots(454), &mut irq);
        assert_eq!(ppu.read_stat(true) & 4 != 0, lyc == 0);
        ppu.advance(Dots(2), &mut irq);
        assert_eq!(ppu.read_stat(true) & 4 != 0, lyc == 1);
    }
}

#[test]
fn double_speed_stat_keeps_the_last_sprite_wait_dots_after_the_irq() {
    let mut ppu = Ppu::new(Model::Cgb);
    let mut irq = Interrupts::default();
    ppu.write_lcdc(0, &mut irq, 2);
    ppu.scx = 28;
    for (entry, x) in ppu.oam.as_chunks_mut::<4>().0.iter_mut().zip([78, 86, 94]) {
        entry[..2].copy_from_slice(&[17, x]);
    }
    ppu.write_lcdc(0x87, &mut irq, 2);
    ppu.advance(Dots(456 + 282), &mut irq);
    assert!(!ppu.stat_unchanged_for(2));
    assert_eq!(ppu.read_stat(true) & 3, 3);
    ppu.advance(Dots(2), &mut irq);
    assert_eq!(ppu.read_stat(true) & 3, 0);
}

#[test]
fn cgb_mode_zero_request_precedes_the_readable_mode() {
    // First interruptible NOP boundary on line one, relative to the
    // completed LCDC write. Gambatte traces, SCX 0..7 at each speed.
    for (lead, edges) in [
        (4, [248, 248, 248, 252, 252, 252, 252, 256]),
        (2, [250, 252, 252, 254, 254, 256, 256, 258]),
    ] {
        for (scx, edge) in edges.into_iter().enumerate() {
            let mut ppu = Ppu::new(Model::Cgb);
            let mut irq = Interrupts::default();
            ppu.write_lcdc(0, &mut irq, lead);
            ppu.write(0xff43, scx as u8, &mut irq);
            ppu.write(0xff41, STAT_HBLANK_INT, &mut irq);
            ppu.write_lcdc(0x91, &mut irq, lead);
            ppu.advance(Dots(456), &mut irq);
            irq.flagged = 0;
            assert!(ppu.dots_to_interrupt() <= edge);
            ppu.advance(Dots(edge - u32::from(lead)), &mut irq);
            assert_eq!(irq.flagged & STAT, 0);
            ppu.advance(Dots(lead.into()), &mut irq);
            assert_eq!(irq.flagged & STAT, STAT);
        }
    }
}

#[track_caller]
fn compare_dot_span(actual: &mut Ppu, reference: &mut Ppu, dots: u16) {
    let mut expected = Interrupts::default();
    let mut got = Interrupts::default();
    for _ in 0..dots {
        reference.tick(&mut expected);
    }
    actual.advance(Dots(u32::from(dots)), &mut got);
    assert_eq!(got, expected);
    assert_eq!(
        snapshot(actual)
            .iter()
            .zip(snapshot(reference))
            .position(|(a, b)| *a != b),
        None,
        "{:?} line {} dot {} after {dots} dots",
        actual.model,
        actual.line,
        actual.dot
    );
    assert!(actual.frame() == reference.frame());
}

#[test]
fn vblank_line_skip_preserves_the_wy_latch_until_frame_wrap() {
    for model in [Model::Dmg, Model::Cgb] {
        let mut reference = Ppu::new(model);
        reference.lcdc |= LCDC_WIN_ENABLE;
        reference.wy = VISIBLE_LINES - 1;
        reference.advance(
            Dots(u32::from(DOTS_PER_LINE) * u32::from(VISIBLE_LINES)),
            &mut Interrupts::default(),
        );
        let mut actual = reference.clone();
        compare_dot_span(&mut actual, &mut reference, DOTS_PER_LINE);
        assert!(actual.window_triggered);
        compare_dot_span(
            &mut actual,
            &mut reference,
            DOTS_PER_LINE * u16::from(LINE_COUNT - VISIBLE_LINES - 1),
        );
        assert!(!actual.window_triggered);
    }
}

#[test]
fn cgb_prefix_crosses_the_final_object_only_after_its_stall() {
    // At SCX=3, X=72 costs eight dots. Prefix rendering starts at
    // dot 166 but cannot include this object until column 64 leaves
    // the FIFO at dot 168. Hidden objects still cost the same fetch.
    for visible in [false, true] {
        let mut base = Ppu::new(Model::Cgb);
        base.irq_lead = DOUBLE_IRQ_LEAD_DOTS;
        base.stat = STAT_HBLANK_INT;
        base.scx = 3;
        if visible {
            base.lcdc |= LCDC_OBJ_ENABLE;
        }
        base.oam[..4].copy_from_slice(&[16, 72, 1, 0]);
        base.obj_palette.set_color(1, 0x1f);
        base.vram[16] = 0xff;
        for stop in 165..=169 {
            let mut reference = base.clone();
            let mut actual = base.clone();
            compare_dot_span(&mut actual, &mut reference, stop);
            let saved = snapshot(&actual);
            actual = Ppu::new(Model::Cgb);
            actual.load(&mut Reader::new(&saved)).unwrap();
            for ppu in [&mut actual, &mut reference] {
                // Reveal any remaining pixels, rebuilding the object cache.
                ppu.write(0xff40, 0x93, &mut Interrupts::default());
            }
            for end in [170, 260, 261, 262, 263, 264] {
                let span = end - reference.dot;
                compare_dot_span(&mut actual, &mut reference, span);
            }
            assert_eq!(actual.frame[0][71], cgb_to_rgb565(0x1f));
        }
    }
}

#[test]
fn dmg_whole_line_respects_the_deferred_last_window_match() {
    for wx in [LAST_WX - 1, LAST_WX, LAST_WX + 1] {
        let mut reference = Ppu::new(Model::Dmg);
        reference.lcdc |= LCDC_WIN_ENABLE | LCDC_WIN_MAP;
        reference.scx = 3;
        reference.wx = wx;
        reference.vram[0x1c00..0x1c20].fill(1);
        reference.vram[16..32].fill(0xff);
        let mut actual = reference.clone();
        // Move WX off screen after a complete line. Only a match at
        // WX=166 must carry into drawing on the next line.
        for line in 0..2 {
            let mut got = Interrupts::default();
            let mut expected = Interrupts::default();
            actual.advance(Dots(u32::from(DOTS_PER_LINE)), &mut got);
            for _ in 0..DOTS_PER_LINE {
                reference.tick(&mut expected);
            }
            assert_eq!(got, expected);
            assert_eq!(
                actual.frame[line], reference.frame[line],
                "wx={wx} line={line}"
            );
            assert_eq!(actual.window_line, reference.window_line);
            assert_eq!(actual.window_active, reference.window_active);
            assert_eq!(actual.take_hdma_request(), reference.take_hdma_request());
            actual.write(0xff4b, 255, &mut got);
            reference.write(0xff4b, 255, &mut expected);
        }
    }
}
