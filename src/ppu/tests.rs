use super::*;

fn snapshot(ppu: &Ppu) -> Vec<u8> {
    let mut bytes = vec![0; Ppu::STATE_BYTES];
    let mut writer = Writer::new(&mut bytes);
    ppu.save(&mut writer);
    assert_eq!(writer.position(), Ppu::STATE_BYTES);
    bytes
}

mod cgb;
mod raster;
mod stat;
mod timing;

#[test]
fn double_speed_lcd_enable_retains_its_interrupt_phase_on_restore() {
    let mut ppu = Ppu::new(Model::Cgb);
    let mut interrupts = Interrupts::default();
    ppu.write_lcdc(0, &mut interrupts, 2);
    ppu.write_lcdc(0x91, &mut interrupts, 2);
    let mut restored = Ppu::new(Model::Cgb);
    restored.load(&mut Reader::new(&snapshot(&ppu))).unwrap();
    for _ in 0..u32::from(VISIBLE_LINES) * u32::from(DOTS_PER_LINE) - 3 {
        restored.tick(&mut interrupts);
    }
    assert_eq!(interrupts.flagged & VBLANK, 0);
    restored.tick(&mut interrupts);
    assert_eq!(interrupts.flagged & VBLANK, VBLANK);
}

#[test]
fn mid_line_snapshot_matches_wire_size_and_resumes() {
    for model in [Model::Dmg, Model::Cgb] {
        let mut ppu = Ppu::new(model);
        ppu.scx = 0xff;
        ppu.vram[0] = 0xaa;
        for _ in 0..106 {
            ppu.tick(&mut Interrupts::default());
        }
        let bytes = snapshot(&ppu);
        assert_eq!(bytes.len(), 63_440);
        let mut restored = Ppu::new(model);
        let mut reader = Reader::new(&bytes);
        restored.load(&mut reader).unwrap();
        assert_eq!(reader.position(), bytes.len());
        for _ in 106..DOTS_PER_LINE {
            ppu.tick(&mut Interrupts::default());
            restored.tick(&mut Interrupts::default());
        }
        assert_eq!(snapshot(&ppu), snapshot(&restored));
    }
}

#[test]
fn v8_frame_words_cross_scanlines_without_padding() {
    // VRAM, OAM and model precede the first little-endian pixel word.
    let boundary = 0x4000 + 0xa0 + 1 + WIDTH * 2;
    let mut cgb = Ppu::new(Model::Cgb);
    cgb.frame[0][WIDTH - 1] = 0x1234;
    cgb.frame[1][0] = 0xabcd;
    let bytes = snapshot(&cgb);
    assert_eq!(
        &bytes[boundary - 2..boundary + 2],
        &[0x34, 0x12, 0xcd, 0xab]
    );

    let mut dmg = Ppu::new(Model::Dmg);
    let indices = dmg.dmg_pixels.as_mut().unwrap();
    indices[0][WIDTH - 1] = 11;
    indices[1][0] = 3;
    let mut bytes = snapshot(&dmg);
    assert_eq!(&bytes[boundary - 2..boundary + 2], &[11, 0, 3, 0]);
    // Reject a nonzero high byte instead of truncating to a valid index.
    bytes[boundary + 1] = 1;
    assert_eq!(dmg.load(&mut Reader::new(&bytes)), Err(StateError::Corrupt));
}

#[test]
fn rejects_wrong_model_and_invalid_render_state() {
    let ppu = Ppu::new(Model::Dmg);
    let bytes = snapshot(&ppu);
    assert_eq!(
        Ppu::new(Model::Cgb).load(&mut Reader::new(&bytes)),
        Err(StateError::DifferentModel)
    );
    let corruptions: &[fn(&mut Ppu)] = &[
        |p| p.dmg_pixels.as_mut().unwrap()[0][0] = 12,
        |p| p.vram_bank = 1,
        |p| p.vram_bank = 2,
        |p| p.line = LINE_COUNT,
        |p| p.ly = LINE_COUNT,
        |p| p.dot = DOTS_PER_LINE,
        |p| p.irq_lead = 0,
        |p| p.irq_lead = 2,
        |p| p.hblank_dot = u16::MAX,
        |p| p.window_line = VISIBLE_LINES + 1,
        |p| p.sprite_count = MAX_SPRITES + 1,
        |p| p.next_sprite = 1,
        |p| p.sprites[0].index = 40,
        |p| p.sprites[0].row = 16,
        |p| p.fetch_column = 32,
        |p| p.tiles_pushed = LINE_TILES + 1,
        |p| p.pixel_x = WIDTH as u8 + 1,
        |p| {
            p.pixel_x = WIDTH as u8;
            p.bg_fifo.push(render::BgPixel::default());
        },
        |p| p.discarded = 8,
        |p| p.fetch_delay = p.draw_start_delay() + 1,
        |p| {
            p.bg_fifo.push(render::BgPixel {
                shade: 4,
                ..Default::default()
            })
        },
        |p| {
            p.obj_fifo.push(SpritePixel {
                shade: 4,
                ..Default::default()
            })
        },
        |p| {
            p.obj_fifo.push(SpritePixel {
                palette: 2,
                ..Default::default()
            })
        },
        |p| p.sprite_fetcher.start(Sprite::default(), true),
    ];
    for (i, corrupt) in corruptions.iter().enumerate() {
        let mut invalid = ppu.clone();
        corrupt(&mut invalid);
        assert_eq!(
            Ppu::new(Model::Dmg).load(&mut Reader::new(&snapshot(&invalid))),
            Err(StateError::Corrupt),
            "case {i}"
        );
    }
}

#[test]
fn clipped_dmg_windows_do_not_extend_stat_drawing() {
    // Pinned Gambatte, polling FF41 in four-dot steps on line 1. WX 0..=7
    // all enter mode 0 at the same sample as the unclipped window.
    for wx in 0..=8 {
        for (scx, first_hblank) in [256, 256, 260, 260, 260, 260, 264, 264]
            .into_iter()
            .enumerate()
        {
            let mut ppu = Ppu::new(Model::Dmg);
            ppu.lcdc |= LCDC_WIN_ENABLE | LCDC_WIN_MAP;
            ppu.wx = wx;
            ppu.scx = scx as u8;
            let mut irq = Interrupts::default();
            ppu.advance(Dots(u32::from(DOTS_PER_LINE) + first_hblank - 4), &mut irq);
            assert_eq!(ppu.read(0xff41) & 3, 3, "wx={wx} scx={scx}");
            ppu.advance(Dots(4), &mut irq);
            assert_eq!(ppu.read(0xff41) & 3, 0, "wx={wx} scx={scx}");
        }
    }
}

#[test]
fn a_window_line_is_complete_before_hblank_palette_writes() {
    for wx in [0, 1, 6, 7, 10, 87, 166] {
        let mut ppu = Ppu::new(Model::Dmg);
        ppu.lcdc |= LCDC_WIN_ENABLE | LCDC_WIN_MAP;
        ppu.wx = wx;
        ppu.bgp = 0xe4;
        ppu.vram[0] = 0xff;
        let mut interrupts = Interrupts::default();
        for _ in 0..DOTS_PER_LINE {
            ppu.tick(&mut interrupts);
            if ppu.mode == Mode::Hblank {
                ppu.write(0xff47, 0, &mut interrupts);
                break;
            }
        }
        // DMG rejects a window start at WX=166.
        let window_dots = if wx == 166 { 0 } else { 6 };
        assert_eq!(ppu.dot, 253 + window_dots, "wx={wx}");
        while ppu.line == 0 {
            ppu.tick(&mut interrupts);
        }
        assert_eq!(ppu.frame[0][WIDTH - 1], DMG_SHADES[1], "wx={wx}");
    }
}

#[test]
fn window_starts_at_wx_minus_seven_independent_of_fine_scroll() {
    for wx in (1..=14).chain([87, 166, 167]) {
        for scx in 0..8 {
            let mut ppu = Ppu::new(Model::Dmg);
            ppu.lcdc |= LCDC_WIN_ENABLE | LCDC_WIN_MAP;
            ppu.wx = wx;
            ppu.scx = scx;
            ppu.bgp = 0xe4;
            ppu.vram[0] = 0xff; // background shade 1
            ppu.vram[0x1c00..0x1c20].fill(1);
            ppu.vram[16] = 0x80; // window shade 3 then seven shade 2
            ppu.vram[17] = 0xff;
            for _ in 0..DOTS_PER_LINE {
                ppu.tick(&mut Interrupts::default());
            }
            let start = usize::from(wx);
            for (x, &pixel) in ppu.frame[0].iter().enumerate() {
                let shade = if x + 7 < start || wx == 166 {
                    1
                } else if (x + 7 - start).is_multiple_of(8) {
                    3
                } else {
                    2
                };
                assert_eq!(pixel, DMG_SHADES[shade], "wx={wx} scx={scx} x={x}");
            }
        }
    }
}

#[test]
fn raw_rgb565_matches_gambattes_internal_dmg_and_uncorrected_cgb() {
    assert_eq!(DMG_SHADES, [0x5C00, 0x3380, 0x0284, 0x0201]);
    assert_eq!(cgb_to_rgb565(0x7FFF), 0xFFDF);
}

#[test]
fn palette_byte_addresses_select_the_same_colors_as_the_pixel_mixer() {
    let mut ppu = Ppu::new(Model::Cgb);
    let mut interrupts = Interrupts::default();
    ppu.write(0xFF68, 0x80, &mut interrupts);
    for color in 0..32u16 {
        for byte in (color * 0x101).to_le_bytes() {
            ppu.write(0xFF69, byte, &mut interrupts);
        }
    }
    // On CGB, LCDC.0 controls priority, not visibility of the background.
    ppu.lcdc &= !LCDC_BG_ENABLE;
    for i in 0..32u8 {
        let pixel = render::BgPixel {
            palette: i / 4,
            shade: i % 4,
            priority: false,
        };
        assert_eq!(
            ppu.cgb_color(pixel, None),
            cgb_to_rgb565(u16::from(i) * 0x101)
        );
    }
}

#[test]
fn window_resumes_after_being_hidden_and_restarts_each_frame() {
    let mut ppu = Ppu::new(Model::Dmg);
    let mut interrupts = Interrupts::default();
    ppu.lcdc |= LCDC_WIN_ENABLE | LCDC_WIN_MAP;
    ppu.wx = 7;
    ppu.bgp = 0xE4;
    ppu.vram[0x1C00] = 1;
    ppu.vram[16] = 0xFF;
    ppu.vram[19] = 0xFF;
    for line in 0..=LINE_COUNT {
        if line == 1 {
            ppu.lcdc &= !LCDC_WIN_ENABLE;
        } else if line == 2 {
            ppu.lcdc |= LCDC_WIN_ENABLE;
        }
        for _ in 0..DOTS_PER_LINE {
            ppu.tick(&mut interrupts);
        }
    }
    assert_eq!(ppu.frame[0][0], DMG_SHADES[1]);
    assert_eq!(ppu.frame[1][0], DMG_SHADES[0]);
    assert_eq!(ppu.frame[2][0], DMG_SHADES[2]);
}

#[test]
fn stat_read_combines_mode_lyc_and_control_bits() {
    let mut ppu = Ppu::new(Model::Dmg);
    ppu.stat = 0x78;
    ppu.line = 0x05;
    ppu.ly = 0x05;
    ppu.lyc = 0x05;
    ppu.mode = Mode::Drawing;
    assert_eq!(ppu.read(0xFF41), 0x80 | 0x78 | 0x04 | 0x03);
    ppu.write(0xFF40, 0x00, &mut Interrupts::default());
    assert_eq!(ppu.read(0xFF41) & 0x03, 0, "mode reads 0 with the LCD off");
    assert_eq!(
        ppu.read(0xFF41) & 0x04,
        0x04,
        "the LYC flag is frozen, not recomputed"
    );
}

#[test]
fn vblank_request_leads_the_mode_register_by_the_lcdc_write_cycle() {
    let mut ppu = Ppu::new(Model::Dmg);
    let mut interrupts = Interrupts::default();
    // Walk to one dot before the line-144 request.
    for _ in 0..144 * DOTS_PER_LINE as u32 - 4 - 1 {
        ppu.tick(&mut interrupts);
    }
    assert_eq!(interrupts.flagged & VBLANK, 0);
    ppu.tick(&mut interrupts);
    assert_eq!(interrupts.flagged & VBLANK, VBLANK, "at the line boundary");
    assert_eq!(ppu.read(0xFF44), 144);
    assert_eq!(ppu.read(0xff41) & 3, 0);
    interrupts.flagged = 0;
    for _ in 0..4 {
        ppu.tick(&mut interrupts);
    }
    assert_eq!(ppu.read(0xff41) & 3, 1);
    assert_eq!(interrupts.flagged & VBLANK, 0);
    for _ in 0..LY_UPDATE_DOT {
        ppu.tick(&mut interrupts);
    }
    assert_eq!(ppu.read(0xFF44), 144);
}

#[test]
fn cgb_mode_interrupts_are_requested_at_their_transitions() {
    let mut ppu = Ppu::new(Model::Cgb);
    ppu.stat = 0x28; // HBlank and OAM interrupts
    let mut interrupts = Interrupts::default();
    for _ in 0..DOTS_PER_LINE {
        ppu.tick(&mut interrupts);
    }
    // Line 1 begins after exactly one line of dots: OAM interrupt.
    assert_eq!(ppu.read(0xFF44), 1);
    assert_eq!(ppu.read(0xFF41) & 0x03, 2);
    assert_eq!(
        interrupts.flagged & STAT,
        STAT,
        "OAM interrupt at the line start"
    );

    interrupts.flagged = 0;
    for _ in 0..OAM_SCAN_DOTS {
        ppu.tick(&mut interrupts);
    }
    assert_eq!(
        ppu.read(0xFF41) & 0x03,
        3,
        "STAT reads mode 3 at dot 80, before the renderer begins drawing"
    );
    assert!(ppu.oam_blocked());
    ppu.tick(&mut interrupts);
    assert_eq!(ppu.read(0xFF41) & 0x03, 3, "mode 3 from dot 81");
    assert!(ppu.vram_blocked(false));
    assert_eq!(interrupts.flagged & STAT, 0);

    for _ in 0..DRAW_DOTS - 1 {
        ppu.tick(&mut interrupts);
    }
    assert_eq!(
        interrupts.flagged & STAT,
        STAT,
        "HBlank interrupt requested by dot 252"
    );
    assert_eq!(ppu.read(0xFF41) & 0x03, 0, "STAT already reports HBlank");
    assert_eq!(ppu.mode, Mode::Drawing);
    assert!(!ppu.vram_blocked(false));
    ppu.tick(&mut interrupts);
    assert_eq!(ppu.read(0xFF41) & 0x03, 0, "mode 0 from dot 253");
    assert!(!ppu.vram_blocked(false));
    assert!(!ppu.oam_blocked());
}

#[test]
fn cgb_fine_scroll_delays_the_request_without_rounding() {
    let mut ppu = Ppu::new(Model::Cgb);
    ppu.scx = 5;
    ppu.stat = STAT_HBLANK_INT;
    let mut irq = Interrupts::default();
    ppu.advance(Dots(250), &mut irq);
    assert_eq!(irq.flagged & STAT, 0);
    ppu.tick(&mut irq);
    assert_eq!(irq.flagged & STAT, STAT);
    assert_eq!(ppu.read(0xff41) & 3, 3);
    ppu.advance(Dots(5), &mut irq);
    assert_eq!(ppu.read(0xff41) & 3, 0);
}

#[test]
fn sprite_stalls_delay_the_hblank_request_and_the_vram_gate() {
    // Mooneye intr_2_mode0_timing_sprites: X is the raw OAM coordinate.
    for model in [Model::Dmg, Model::Cgb] {
        // Both request STAT in dots. The CGB renderer still rounds stalls.
        for (xs, stall, rounded) in [
            (&[0][..], 11, 8),
            (&[166], 6, 4),
            (&[167], 6, 4),
            (&[168], 0, 0),
            (&[12, 8], 17, 16), // The leftmost sprite in a tile need not come first.
            (&[0; 10], 65, 64),
            (&[72, 64, 56, 48, 40, 32, 24, 16, 8, 0], 110, 108),
        ] {
            let mut ppu = Ppu::new(model);
            ppu.lcdc |= LCDC_OBJ_ENABLE;
            ppu.stat = STAT_HBLANK_INT;
            // Entry zero is read before the first dot of the line.
            let entries = ppu.oam.as_chunks_mut::<4>().0.iter_mut().skip(1);
            for (entry, &x) in entries.zip(xs) {
                entry[0] = 16;
                entry[1] = x;
            }
            let mut interrupts = Interrupts::default();
            // X=167 stalls the last pixel but not the request at X=166.
            let irq_dot = 246 + if xs == [167] { 0 } else { stall };
            let renderer_end = 253 + if model.is_cgb() { rounded } else { stall };
            for _ in 0..irq_dot - 1 {
                ppu.tick(&mut interrupts);
            }
            assert_eq!(interrupts.flagged & STAT, 0, "{model:?} {xs:?}");
            ppu.tick(&mut interrupts);
            assert_eq!(interrupts.flagged & STAT, STAT, "{model:?} {xs:?}");
            for dot in irq_dot..renderer_end {
                assert_eq!(ppu.vram_blocked(false), dot < 249 + stall);
                assert_eq!(ppu.mode, Mode::Drawing);
                ppu.tick(&mut interrupts);
            }
            assert!(!ppu.vram_blocked(false));
            assert_eq!(ppu.mode, Mode::Hblank);
        }
    }
}

#[test]
fn enabling_the_lcd_skips_oam_scan_but_draws_line_zero() {
    let mut ppu = Ppu::new(Model::Dmg);
    let mut interrupts = Interrupts::default();
    ppu.write(0xFF40, 0x80, &mut Interrupts::default());
    ppu.write(0xFF40, 0x00, &mut interrupts);
    ppu.stat = 0x20;
    interrupts.flagged = 0;
    ppu.write(0xFF40, 0x80, &mut interrupts);
    assert_eq!(ppu.read(0xFF41) & 0x03, 0, "mode 0 first");
    for dot in 1..=DOTS_PER_LINE {
        ppu.tick(&mut interrupts);
        match dot {
            76 => assert_eq!(ppu.read(0xFF41) & 3, 0),
            80 => assert_eq!(ppu.read(0xFF41) & 3, 3),
            252 => assert_eq!(ppu.read(0xFF41) & 3, 0),
            // Blargg oam_bug/1-lcd_sync reads LY one M-cycle apart.
            448 => assert_eq!(ppu.read(0xFF44), 0),
            452 => assert_eq!(ppu.read(0xFF44), 1),
            _ => {}
        }
        assert_eq!(interrupts.flagged & STAT != 0, dot >= 448, "dot {dot}");
    }
    assert_eq!(interrupts.flagged & STAT, STAT);
    assert_eq!(ppu.line, 1);
    assert_eq!(ppu.read(0xFF41) & 0x03, 2);
}

#[test]
fn stat_interrupts_are_counted_per_frame_by_source() {
    // The OAM source never fires at the start of VBlank.
    for (stat, expected) in [
        (STAT_OAM_INT, 144),
        (STAT_HBLANK_INT, 144),
        (STAT_VBLANK_INT, 1),
    ] {
        let mut ppu = Ppu::new(Model::Dmg);
        ppu.stat = stat;
        let mut interrupts = Interrupts::default();
        let frame = DOTS_PER_LINE as u32 * LINE_COUNT as u32;
        // Stop one dot short of line 0 so the counted frame opens with it.
        for _ in 0..frame - 1 {
            ppu.tick(&mut interrupts);
        }
        interrupts.flagged = 0;
        let mut requests = 0;
        for _ in 0..frame {
            ppu.tick(&mut interrupts);
            if interrupts.flagged & STAT != 0 {
                requests += 1;
                interrupts.flagged &= !STAT;
            }
        }
        assert_eq!(
            requests, expected,
            "one request per edge for source {stat:#04x}"
        );
    }
}

#[test]
fn coincidence_blocks_the_next_oam_interrupt_but_not_the_one_after() {
    for model in [Model::Dmg, Model::Cgb] {
        let mut ppu = Ppu::new(model);
        let mut interrupts = Interrupts::default();
        ppu.write(0xff45, 1, &mut interrupts);
        ppu.write(0xff41, STAT_OAM_INT | STAT_LYC_INT, &mut interrupts);
        for _ in 0..DOTS_PER_LINE + 200 {
            ppu.tick(&mut interrupts);
        }
        assert_eq!(interrupts.flagged & STAT, STAT);
        interrupts.flagged = 0;
        for _ in 0..DOTS_PER_LINE {
            ppu.tick(&mut interrupts);
        }
        assert_eq!(interrupts.flagged & STAT, 0, "{model:?}: blocked line 2");
        for _ in 0..DOTS_PER_LINE {
            ppu.tick(&mut interrupts);
        }
        assert_eq!(interrupts.flagged & STAT, STAT, "{model:?}: line 3");
    }
}

#[test]
fn line_153_coincidence_changes_to_zero_before_the_frame_wraps() {
    for lead in [2, 4] {
        let mut ppu = Ppu::new(Model::Cgb);
        let mut interrupts = Interrupts::default();
        ppu.irq_lead = lead;
        ppu.line = 152;
        ppu.dot = DOTS_PER_LINE - lead - 1;
        ppu.mode = Mode::Vblank;
        ppu.lyc = 153;
        ppu.stat = STAT_LYC_INT;
        ppu.tick(&mut interrupts);
        assert_eq!(interrupts.flagged & STAT, STAT);
        interrupts.flagged = 0;
        ppu.lyc = 0;
        for _ in 0..7 {
            ppu.tick(&mut interrupts);
        }
        assert_eq!(interrupts.flagged & STAT, 0);
        ppu.tick(&mut interrupts);
        assert_eq!(interrupts.flagged & STAT, STAT);
        interrupts.flagged = 0;
        for _ in 0..DOTS_PER_LINE {
            ppu.tick(&mut interrupts);
        }
        assert_eq!(interrupts.flagged & STAT, 0, "no second edge on line 0");
    }
}

#[test]
fn a_stat_line_that_stays_high_blocks_further_interrupts() {
    // All sources on during VBlank: the line stays high, so the line-0 OAM
    // interrupt that would otherwise follow is blocked.
    let mut ppu = Ppu::new(Model::Dmg);
    ppu.stat = STAT_VBLANK_INT | STAT_OAM_INT;
    let mut interrupts = Interrupts::default();
    for _ in 0..DOTS_PER_LINE as u32 * VISIBLE_LINES as u32 - 4 - 1 {
        ppu.tick(&mut interrupts);
    }
    interrupts.flagged = 0;
    ppu.tick(&mut interrupts);
    assert_eq!(
        interrupts.flagged & STAT,
        STAT,
        "one request as line 144 begins"
    );
    interrupts.flagged = 0;
    for _ in 0..DOTS_PER_LINE as u32 * 10 + 4 {
        ppu.tick(&mut interrupts);
    }
    assert_eq!(ppu.line, 0);
    assert_eq!(interrupts.flagged & STAT, 0, "no new edge at line 0");
}

#[test]
fn dmg_stat_write_during_oam_scan_only_pulses_for_coincidence() {
    for source in [STAT_HBLANK_INT, STAT_OAM_INT] {
        let mut ppu = Ppu::new(Model::Dmg);
        let mut irq = Interrupts::default();
        ppu.stat = STAT_HBLANK_INT;
        ppu.advance(Dots(456 + 52), &mut irq);
        irq.flagged = 0;
        ppu.write(0xff41, source, &mut irq);
        assert_eq!(irq.flagged & STAT, 0);

        // The write must still arm the next ordinary mode interrupt.
        let request_dot = if source == STAT_HBLANK_INT { 246 } else { 448 };
        ppu.advance(Dots(request_dot - 53), &mut irq);
        assert_eq!(irq.flagged & STAT, 0);
        ppu.tick(&mut irq);
        assert_eq!(irq.flagged & STAT, STAT);
    }

    let mut ppu = Ppu::new(Model::Dmg);
    let mut irq = Interrupts::default();
    ppu.write(0xff45, 1, &mut irq);
    ppu.advance(Dots(456 + 52), &mut irq);
    ppu.write(0xff41, STAT_LYC_INT, &mut irq);
    assert_eq!(irq.flagged & STAT, STAT);
    irq.flagged = 0;
    ppu.write(0xff41, STAT_LYC_INT, &mut irq);
    assert_eq!(irq.flagged & STAT, 0);
}

#[test]
fn dmg_rewriting_hblank_enable_in_the_oam_lead_does_not_repeat_stat() {
    let mut ppu = Ppu::new(Model::Dmg);
    ppu.stat = STAT_HBLANK_INT;
    let mut irq = Interrupts::default();
    ppu.advance(Dots(452), &mut irq);
    assert_eq!(irq.flagged & STAT, STAT);
    irq.flagged = 0;
    ppu.write(0xff41, STAT_HBLANK_INT, &mut irq);
    assert_eq!(irq.flagged & STAT, 0);
}

#[test]
fn a_stat_write_during_vblank_raises_the_line_once() {
    let mut ppu = Ppu::new(Model::Dmg);
    let mut interrupts = Interrupts::default();
    for _ in 0..DOTS_PER_LINE as u32 * 146 {
        ppu.tick(&mut interrupts);
    }
    ppu.write(0xFF41, 0x10, &mut interrupts);
    assert_eq!(
        interrupts.flagged & STAT,
        STAT,
        "enabling the VBlank source in VBlank"
    );
    interrupts.flagged = 0;
    ppu.write(0xFF41, 0x78, &mut interrupts);
    assert_eq!(interrupts.flagged & STAT, 0, "the line was already high");
}

#[test]
fn sprites_are_fetched_left_to_right_but_cgb_priority_uses_oam_order() {
    for model in [Model::Dmg, Model::Cgb] {
        let mut ppu = Ppu::new(model);
        ppu.lcdc |= LCDC_OBJ_ENABLE;
        ppu.obp[0] = 0xE4;
        ppu.obj_palette.set_color(1, 0x56B5);
        ppu.obj_palette.set_color(2, 0x2D6B);
        // Rightmost first. The third overlaps the second on its left.
        ppu.oam[..12].copy_from_slice(&[16, 120, 1, 0, 16, 24, 1, 0, 16, 20, 2, 0]);
        ppu.vram[16] = 0xFF;
        ppu.vram[33] = 0xFF;
        for _ in 0..DOTS_PER_LINE {
            ppu.tick(&mut Interrupts::default());
        }
        let colors = if model.is_cgb() {
            [cgb_to_rgb565(0x56B5), cgb_to_rgb565(0x2D6B)]
        } else {
            [DMG_SHADES[1], DMG_SHADES[2]]
        };
        assert_eq!(ppu.frame[0][12], colors[1]);
        assert_eq!(ppu.frame[0][16], colors[usize::from(!model.is_cgb())]);
        assert_eq!(ppu.frame[0][20], colors[0]);
    }
}

#[test]
fn a_sprite_is_drawn_only_on_the_lines_it_covers() {
    let mut ppu = Ppu::new(Model::Dmg);
    ppu.write(0xFF40, 0x93, &mut Interrupts::default());
    ppu.oam[0..4].copy_from_slice(&[21, 24, 1, 0]); // lines 5-12, x = 16
    ppu.vram[0x10..0x20].fill(0xFF); // tile 1: colour 3 everywhere
    let mut interrupts = Interrupts::default();
    for _ in 0..DOTS_PER_LINE as u32 * 14 {
        ppu.tick(&mut interrupts);
    }
    for line in 0..14 {
        let drawn = ppu.frame[line][16..24].iter().all(|&c| c == DMG_SHADES[3]);
        assert_eq!(drawn, (5..=12).contains(&line), "line {line}");
        assert!(
            ppu.frame[line][..16].iter().all(|&c| c == DMG_SHADES[0]),
            "background is untouched on line {line}"
        );
    }
}

#[test]
fn the_window_stays_open_from_wy_to_the_end_of_the_frame() {
    let mut ppu = Ppu::new(Model::Dmg);
    ppu.write(0xFF40, 0xF1, &mut Interrupts::default()); // window on, map at $9C00
    ppu.write(0xFF4A, 3, &mut Interrupts::default()); // WY = 3
    ppu.write(0xFF4B, 7, &mut Interrupts::default()); // WX = 7: column 0
    ppu.vram[0x10..0x20].fill(0xFF); // tile 1: colour 3 everywhere
    ppu.vram[0x1C00..0x2000].fill(1); // the whole window map is tile 1
    let mut interrupts = Interrupts::default();
    for _ in 0..DOTS_PER_LINE as u32 * VISIBLE_LINES as u32 {
        ppu.tick(&mut interrupts);
    }
    for line in 0..VISIBLE_LINES as usize {
        let expected = if line >= 3 {
            DMG_SHADES[3]
        } else {
            DMG_SHADES[0]
        };
        assert_eq!(ppu.frame[line][0], expected, "line {line}");
        assert_eq!(ppu.frame[line][159], expected, "line {line}, last column");
    }
}

#[test]
fn turning_the_lcd_off_clears_the_frame_and_parks_ly() {
    let mut ppu = Ppu::new(Model::Dmg);
    let mut interrupts = Interrupts::default();
    ppu.frame[10][10] = 0x1234;
    ppu.line = 50;
    ppu.ly = 50;
    ppu.lyc_match = true;
    ppu.write(0xFF40, 0x11, &mut interrupts);
    assert_eq!(ppu.read(0xFF44), 0);
    assert_eq!(ppu.frame[10][10], DMG_SHADES[0]);
    assert_eq!(ppu.read(0xFF41) & 0x03, 0);
}

#[test]
fn lcd_restart_cancels_the_interrupted_object_fetch() {
    for model in [Model::Dmg, Model::Cgb] {
        let mut ppu = Ppu::new(model);
        let mut irq = Interrupts::default();
        ppu.lcdc |= LCDC_OBJ_ENABLE;
        ppu.oam[4..8].copy_from_slice(&[16, 8, 0, 0]);
        ppu.advance(Dots(94), &mut irq);
        assert!(ppu.sprite_fetcher.busy());
        ppu.write(0xff40, 0, &mut irq);
        ppu.write(0xff40, 0x93, &mut irq);
        // The first scan after enable skips OAM entirely.
        ppu.advance(Dots(120), &mut irq);
        assert_eq!(ppu.sprite_count, 0);
        assert!(ppu.obj_fifo.is_empty(), "{model:?}");
    }
}

#[test]
fn reject_an_object_fetch_without_space_for_its_tile() {
    let mut ppu = Ppu::new(Model::Cgb);
    ppu.lcdc |= LCDC_OBJ_ENABLE;
    for entry in &mut ppu.oam.as_chunks_mut::<4>().0[1..=MAX_SPRITES] {
        *entry = [16, 8, 0, 0];
    }
    // The tenth object can be pending with nine complete tiles, but not
    // with a partial tile or a full queue (which would index sprite 10).
    ppu.advance(Dots(152), &mut Interrupts::default());
    assert_eq!(ppu.next_sprite, MAX_SPRITES);
    assert!(ppu.sprite_fetcher.busy());
    let mut restored = Ppu::new(Model::Cgb);
    restored.load(&mut Reader::new(&snapshot(&ppu))).unwrap();
    restored.advance(Dots(20), &mut Interrupts::default());
    assert_eq!(restored.obj_fifo.len(), MAX_SPRITES * TILE_PIXELS);
    for _ in 0..TILE_PIXELS {
        ppu.obj_fifo.push(SpritePixel::default());
        assert_eq!(
            restored.load(&mut Reader::new(&snapshot(&ppu))),
            Err(StateError::Corrupt)
        );
    }
}
