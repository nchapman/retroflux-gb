use super::*;
use crate::cartridge::Cartridge;
use crate::dma::LENGTH;

mod timing;

fn bus(model: Model) -> Bus {
    let mut rom = vec![0u8; 32 * 1024];
    rom[0x143] = model as u8 * 0xC0;
    rom[0x14D] = rom[0x134..=0x14C]
        .iter()
        .fold(0u8, |acc, byte| acc.wrapping_sub(*byte).wrapping_sub(1));
    Bus::new(Cartridge::parse(&rom).unwrap(), model)
}

#[test]
fn key0_locks_on_the_first_valid_write_until_reset() {
    for model in [Model::Cgb, Model::Dmg] {
        for (first, second) in [(0x04, 0x80), (0x80, 0x04)] {
            let mut bus = bus(model);
            assert_eq!(bus.read(0xFF4C), 0xFF);
            for invalid in [0, 0x84, 0xC0, 0xFF] {
                bus.write(0xFF4C, invalid);
                assert_eq!(bus.read(0xFF4C), 0xFF);
            }
            bus.write(0xFF4C, first);
            assert_eq!(bus.read(0xFF4C), first);
            bus.write(0xFF4C, second);
            assert_eq!(bus.read(0xFF4C), first);
            bus.reset();
            assert_eq!(bus.read(0xFF4C), 0xFF);
        }
    }
}

#[test]
fn snapshots_preserve_key0_and_the_full_wram_bank_independently() {
    let mut state = vec![0; Bus::STATE_BYTES];
    for key0 in [0xFF, 0x04, 0x80] {
        let mut cgb = bus(Model::Cgb);
        cgb.write(0xFF70, 7);
        cgb.write(0xFF4C, key0);
        cgb.save(&mut Writer::new(&mut state));
        cgb.reset();
        cgb.write(0xFF4C, 0x80);
        cgb.load(&mut Reader::new(&state)).unwrap();
        assert_eq!(cgb.read(0xFF70), 0xFF);
        assert_eq!(cgb.read(0xFF4C), key0);
        cgb.write(0xFF4C, 0x04);
        assert_eq!(cgb.read(0xFF4C), if key0 == 0x80 { 0x80 } else { 0x04 });
    }
}

#[test]
fn unused_cgb_registers_keep_only_their_writable_bits() {
    for model in [Model::Cgb, Model::Dmg] {
        let mut bus = bus(model);
        for n in 0..6 {
            bus.write(0xFF72 + n, 0x30 + n as u8);
        }
        for n in 0..6 {
            let expected = if model.is_cgb() {
                [0x30, 0x31, 0x32, 0xBF, 0, 0][usize::from(n)]
            } else {
                0xFF
            };
            assert_eq!(bus.read(0xFF72 + n), expected, "{model:?} register {n}");
        }
    }
}

#[test]
fn snapshots_resume_after_generated_io_writes_on_both_models() {
    let mut image = vec![0; Bus::STATE_BYTES];
    let mut actual = image.clone();
    for model in [Model::Dmg, Model::Cgb] {
        let mut original = bus(model);
        let mut restored = bus(model);
        // Walk every IO register in a permuted order with reproducible
        // values and delays. Raw accesses aren't masked during OAM DMA.
        let mut seed = 0xD07_5EED_u32;
        for i in 0..512 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let address = 0xFF00 + (i * 53 % 128);
            original.poke_raw(address, (seed >> 24) as u8);
            original.save(&mut Writer::new(&mut image));
            restored
                .load(&mut Reader::new(&image))
                .unwrap_or_else(|err| panic!("{model:?} step {i}, {address:#06x}: {err}"));
            let dots = 4 * (1 + (seed >> 8) % 256);
            for machine in [&mut original, &mut restored] {
                machine.pass_dots(dots);
                machine.take_blit();
            }
            assert_eq!(original.peek_raw(address), restored.peek_raw(address));
            original.save(&mut Writer::new(&mut image));
            restored.save(&mut Writer::new(&mut actual));
            assert!(image == actual, "{model:?} step {i}, {address:#06x}");
        }
    }
}

#[test]
fn all_device_snapshots_use_exactly_their_declared_size() {
    let bus = bus(Model::Cgb);
    let mut bytes = vec![0; Bus::STATE_BYTES];
    macro_rules! check {
        ($field:ident, $device:ty) => {{
            let mut writer = Writer::new(&mut bytes);
            bus.$field.save(&mut writer);
            assert_eq!(
                writer.position(),
                <$device>::STATE_BYTES,
                stringify!($field)
            );
        }};
    }
    check!(interrupts, Interrupts);
    check!(timer, Timer);
    check!(serial, Serial);
    check!(joypad, Joypad);
    check!(ppu, Ppu);
    check!(cartridge, Cartridge);
    check!(dma, OamDma);
    check!(hdma, Hdma);
    check!(apu, Apu);
}

#[test]
fn reset_clears_ie_even_with_vblank_requested() {
    for model in [Model::Dmg, Model::Cgb] {
        let mut bus = bus(model);
        bus.poke_raw(0xffff, 0xff);
        bus.reset();
        assert_eq!(bus.peek_raw(0xffff), 0);
        assert_eq!(bus.peek_raw(0xff0f), 0xe1);
        assert_eq!(bus.interrupts().pending(), 0);
    }
}

#[test]
fn dmg_oam_tail_shares_the_read_window_of_the_sprite_table() {
    let mut dmg = bus(Model::Dmg);
    dmg.write(0xff40, 0);
    dmg.write(0xfe00, 0);
    dmg.write(0xff40, 0x91);
    for _ in 0..228 {
        dmg.pass_dots(4);
        assert_eq!(dmg.peek(0xfea0), dmg.peek(0xfe00));
    }
}

#[test]
fn cgb_oam_tail_is_writable_and_survives_restore_but_not_reset() {
    let mut dmg = bus(Model::Dmg);
    dmg.write(0xfea0, 0x34);
    assert_eq!(dmg.read(0xfea0), 0);

    let mut cgb = bus(Model::Cgb);
    let read = |bus: &Bus| (0xfea0..=0xfeff).map(|a| bus.peek(a)).collect::<Vec<_>>();
    let initial = read(&cgb);
    for (i, chunk) in initial.chunks(8).enumerate() {
        assert_eq!(
            chunk,
            &[
                [8, 1, 0xef, 0xde, 6, 0x4a, 0xcd, 0xbd],
                [0, 0x90, 0xf7, 0x7f, 0xc0, 0xb1, 0xbc, 0xfb],
                [0x24, 0x13, 0xfd, 0x3a, 0x10, 0x10, 0xad, 0x45],
            ][i / 4]
        );
    }
    cgb.write(0xfea0, 0x34);
    cgb.write(0xfeff, 0x56);
    let mut state = vec![0; Bus::STATE_BYTES];
    cgb.save(&mut Writer::new(&mut state));
    cgb.reset();
    assert_eq!(read(&cgb), initial);
    cgb.load(&mut Reader::new(&state)).unwrap();
    assert_eq!(cgb.read(0xfea0), 0x34);
    assert_eq!(cgb.read(0xfeff), 0x56);
    cgb.write(0xff46, 0xc0);
    cgb.pass_dots(16);
    assert_eq!(cgb.peek(0xfea0), 0xff);
    cgb.poke_at(0xfea0, 0, cgb.dots());
    assert_eq!(cgb.peek_raw(0xfea0), 0x34);
}

#[test]
fn video_oam_and_high_ram_match_gambatte_after_load_and_reset() {
    // BLAKE3 of the visible VRAM banks, OAM and $FF80-$FFFE in order,
    // from setInitialVram and setInitial{Dmg,Cgb}Ioamhram in initstate.cpp.
    for (model, expected) in [
        (
            Model::Dmg,
            "b91e7f0500a6d7f479671ac0bea3e0bf261f9357fa659e44dac3df6b72f123d0",
        ),
        (
            Model::Cgb,
            "2b235ee0bb25109a4d49bc45dfbe94452a4aa57d59b3a569784bbfa6d8501224",
        ),
    ] {
        let mut bus = bus(model);
        let size = if model.is_cgb() { 0x4000 } else { 0x2000 };
        for _ in 0..2 {
            let mut digest = blake3::Hasher::new();
            digest
                .update(&bus.ppu.vram[..size])
                .update(&bus.ppu.oam)
                .update(&bus.hram);
            assert_eq!(digest.finalize().to_string(), expected, "{model:?}");
            bus.ppu.vram.fill(0x55);
            bus.ppu.oam.fill(0x55);
            bus.hram.fill(0x55);
            bus.reset();
        }
    }
}

#[test]
fn startup_wave_ram_matches_the_pinned_cpu_bus_trace() {
    for (model, expected) in [
        (
            Model::Dmg,
            [
                0x71, 0x72, 0xd5, 0x91, 0x58, 0xbb, 0x2a, 0xfa, 0xcf, 0x3c, 0x54, 0x75, 0x48, 0xcf,
                0x8f, 0xd9,
            ],
        ),
        (
            Model::Cgb,
            [
                0, 255, 0, 255, 0, 255, 0, 255, 0, 255, 0, 255, 0, 255, 0, 255,
            ],
        ),
    ] {
        let bus = bus(model);
        assert_eq!(
            std::array::from_fn(|i| bus.peek_raw(0xff30 + i as u16)),
            expected
        );
    }
}

#[test]
fn cgb_startup_registers_match_the_pinned_cpu_bus_trace() {
    let mut bus = bus(Model::Cgb);
    let addresses = [
        0xff46, 0xff47, 0xff48, 0xff49, 0xff68, 0xff69, 0xff6a, 0xff6b, 0xff70, 0xff75, 0xff80,
    ];
    for _ in 0..2 {
        assert_eq!(
            addresses.map(|a| bus.peek_raw(a)),
            [0, 0xfc, 0, 0, 0xc0, 0xff, 0xc1, 0, 0xf8, 0x8f, 0xce]
        );
        bus.poke_raw(0xff68, 2);
        assert_eq!(bus.peek_raw(0xff69), 0xff);
        bus.poke_raw(0xff6a, 2);
        assert_eq!(bus.peek_raw(0xff6b), 0xf2);
        bus.poke_raw(0xff6a, 3);
        assert_eq!(bus.peek_raw(0xff6b), 0xab);
        bus.poke_raw(0xff70, 3);
        bus.poke_raw(0xff75, 0x40);
        bus.reset();
    }
}

#[test]
fn post_boot_work_ram_matches_gambatte_in_every_bank() {
    // BLAKE3 over the physical bytes returned by the pinned initstate.cpp
    // setInitialDmgWram (8 KiB) and setInitialCgbWram (32 KiB).
    for (model, expected) in [
        (
            Model::Dmg,
            "6d0c893654ca1eb9686f0607dcec263dee13ce894f36a7e3310d731e358cc96d",
        ),
        (
            Model::Cgb,
            "5deda261bea25ff71cbf38f27916bf45e905e0e7f337c0b01e7670150dac2c04",
        ),
    ] {
        let mut bus = bus(model);
        let digest = |bus: &Bus| blake3::hash(bus.work_ram(model)).to_string();
        assert_eq!(digest(&bus), expected, "{model:?} load");
        bus.wram.fill(0x5a);
        bus.reset();
        assert_eq!(digest(&bus), expected, "{model:?} reset");
    }
}

#[test]
fn wram_echoes_the_low_bank_and_banks_the_upper_one() {
    let mut bus = bus(Model::Cgb);
    bus.poke_raw(0xC100, 0x11);
    bus.poke_raw(0xD100, 0x22);
    bus.poke_raw(0xE100, 0x33);
    bus.poke_raw(0xF100, 0x44);
    assert_eq!(bus.peek_raw(0xC100), 0x33, "echo overwrites bank 0");
    assert_eq!(bus.peek_raw(0xD100), 0x44, "echo at +0x2000 hits bank 1");
    bus.poke_raw(0xFF70, 2);
    assert_eq!(bus.peek_raw(0xD100), 0, "bank 2 is fresh");
    bus.poke_raw(0xD100, 0x55);
    bus.poke_raw(0xFF70, 1);
    assert_eq!(bus.peek_raw(0xD100), 0x44);
    bus.poke_raw(0xFF70, 0);
    assert_eq!(bus.peek_raw(0xD100), 0x44, "bank 0 selects bank 1");
}

fn setup_vram_copy(bus: &mut Bus) {
    // The source and destination are both aligned down to 16 bytes.
    for n in 0..32 {
        bus.poke_raw(0xC120 + n, n as u8 + 1);
    }
    bus.poke_raw(0xFF51, 0xC1);
    bus.poke_raw(0xFF52, 0x2F);
    bus.poke_raw(0xFF53, 0xE3);
    bus.poke_raw(0xFF54, 0x4F);
}

#[test]
fn general_dma_wraps_vram_but_stops_at_the_end_of_the_destination_counter() {
    for high in [0x1F, 0x9F, 0xDF, 0xFF] {
        let mut bus = bus(Model::Cgb);
        bus.poke_raw(0xFF40, 0);
        bus.poke_raw(0x8000, 0);
        bus.poke_raw(0xC110, 0x57);
        bus.poke_raw(0xFF51, 0xC1);
        bus.poke_raw(0xFF53, high);
        bus.poke_raw(0xFF54, 0xF0);
        let start = bus.dots();
        bus.poke_raw(0xFF55, 1);
        let truncated = high == 0xFF;
        assert_eq!(bus.peek_raw(0x8000), if truncated { 0 } else { 0x57 });
        assert_eq!(bus.dots() - start, if truncated { 36 } else { 68 });
        assert_eq!(bus.peek_raw(0xFF55), 0xFF);
    }
}

#[test]
fn vram_dma_counter_overflow_reports_uncopied_blocks_with_the_lcd_on() {
    for control in [2, 0x82] {
        let mut bus = bus(Model::Cgb);
        bus.poke_raw(0xFF53, 0xFF);
        bus.poke_raw(0xFF54, 0xF0);
        bus.poke_raw(0xFF55, control);
        bus.pass_dots(5000);
        assert_eq!(bus.peek_raw(0xFF55), 0x81);
    }
}

#[test]
fn general_dma_skips_only_bytes_blocked_by_drawing() {
    // Gambatte readback after LCD restart, with SCX=0 or 7. HDMA5 finishes
    // five M-cycles after LCDC, then each byte arrives two dots apart.
    for (double, start, scx, blocked) in [
        (false, 20, 0, 27..112),
        (false, 20, 7, 27..115),
        (true, 10, 0, 33..119),
        (true, 10, 7, 33..123),
    ] {
        let mut bus = bus(Model::Cgb);
        bus.double_speed = double;
        bus.poke_raw(0xff40, 0);
        bus.poke_raw(0xff4f, 1);
        bus.poke_raw(0xff51, 0xc0);
        for i in 0..256 {
            bus.poke_raw(0xc000 + i, 0x5a);
            bus.poke_raw(0x8000 + i, 0);
        }
        bus.poke_raw(0xff43, scx);
        bus.poke_raw(0xff40, 0x91);
        bus.pass_dots(start);
        bus.poke_raw(0xff55, 14);
        bus.poke_raw(0xff40, 0);
        for i in 0..240 {
            let expected = if blocked.contains(&i) { 0 } else { 0x5a };
            assert_eq!(
                bus.peek_raw(0x8000 + i),
                expected,
                "double={double}, byte {i}"
            );
        }
    }
}

#[test]
fn general_dma_targets_the_selected_vram_bank_and_finishes_at_cpu_speed() {
    for double_speed in [false, true] {
        let mut bus = bus(Model::Cgb);
        bus.double_speed = double_speed;
        bus.poke_raw(0xFF4F, 1);
        setup_vram_copy(&mut bus);
        let start = bus.dots();
        bus.poke_raw(0xFF55, 1);
        assert_eq!(bus.dots() - start, if double_speed { 66 } else { 68 });
        assert_eq!(bus.peek_raw(0xFF55), 0xFF);
        for n in 0..32 {
            assert_eq!(bus.peek_raw(0x8340 + n), n as u8 + 1);
        }
        bus.poke_raw(0xFF4F, 0);
        assert_eq!(bus.peek_raw(0x8340), 0);
    }
}

#[test]
fn lcdc_deadline_uses_write_start_even_when_hdma_stalls_the_cycle() {
    let mut bus = bus(Model::Cgb);
    setup_vram_copy(&mut bus);
    bus.poke_raw(0xff55, 0x80);
    bus.pass_dots(10 * 456 - 160 + 244);
    let write_start = bus.dots();
    bus.write(0xff40, 0);
    assert_eq!(bus.dots() - write_start, 4 + 32 + 4);
    // Re-enable just past the four-line off event, not four lines
    // after the DMA finished. The next scan must be blank.
    bus.pass_dots(4 * 456 - 40);
    assert!(!bus.take_blit());
    bus.write(0xff40, 0x91);
    bus.pass_dots(144 * 456 - 4);
    assert!(bus.take_blit());
}

#[test]
fn hblank_dma_armed_during_hblank_uses_this_line_until_the_last_cycle() {
    for double_speed in [false, true] {
        for immediate in [true, false] {
            let mut bus = bus(Model::Cgb);
            bus.double_speed = double_speed;
            setup_vram_copy(&mut bus);
            let cycle = bus.m_cycle_dots().0;
            // HDMA5 lands either two M-cycles or one before line 1.
            let left = if immediate { 2 * cycle } else { cycle };
            bus.pass_dots(11 * 456 - 160 - left - cycle);
            let start = bus.dots();
            bus.write(0xFF55, 0x81);
            let stall = if immediate { 32 + cycle } else { 0 };
            assert_eq!(bus.dots() - start, u64::from(cycle + stall));
            assert_eq!(bus.peek_raw(0xFF55), u8::from(!immediate));
            bus.pass_dots(400);
            assert_eq!(bus.peek_raw(0xFF55), if immediate { 0xFF } else { 0 });
        }
    }
}

#[test]
fn hblank_dma_copies_one_block_per_visible_line_and_can_be_cancelled() {
    for cancel in [false, true] {
        let mut bus = bus(Model::Cgb);
        setup_vram_copy(&mut bus);
        bus.poke_raw(0xFF55, 0x81);
        assert_eq!(bus.peek_raw(0xFF55), 1);
        // CGB starts in VBlank at line 144, dot 160. Reach line 0 HBlank.
        bus.pass_dots(10 * 456 - 160 + 300);
        assert_eq!(bus.peek_raw(0xFF55), 0);
        assert_eq!(bus.peek_raw(0x834F), 16);
        assert_eq!(bus.peek_raw(0x8350), 0);
        if cancel {
            bus.poke_raw(0xFF55, 0);
        }
        bus.pass_dots(456);
        assert_eq!(bus.peek_raw(0x8350), if cancel { 0 } else { 17 });
        assert_eq!(bus.peek_raw(0xFF55), if cancel { 0x80 } else { 0xFF });
    }
}

#[test]
fn vram_dma_does_not_wait_for_hblank_with_the_lcd_off() {
    for disable_before in [false, true] {
        let mut bus = bus(Model::Cgb);
        setup_vram_copy(&mut bus);
        if disable_before {
            bus.poke_raw(0xFF40, 0);
        }
        bus.poke_raw(0xFF55, 0x80);
        if !disable_before {
            bus.poke_raw(0xFF40, 0);
        }
        assert_eq!(bus.peek_raw(0x8340), 1);
        assert_eq!(bus.peek_raw(0xFF55), 0xFF);
    }
}

#[test]
fn oam_dma_hides_partial_objects_from_the_lcd_scan() {
    let mut bus = bus(Model::Dmg);
    bus.poke_raw(0xff40, 0);
    bus.poke_raw(0xff47, 0);
    bus.poke_raw(0xff48, 0xff);
    for i in 0..160 {
        bus.poke_raw(0xc000 + i, 0);
        bus.poke_raw(0xfe00 + i, 0);
    }
    bus.poke_raw(0xc000, 16);
    bus.poke_raw(0xc001, 8);
    bus.poke_raw(0xc002, 1);
    for i in 0..16 {
        bus.poke_raw(0x8010 + i, 0xff);
    }
    bus.poke_raw(0xff40, 0x93);
    bus.poke_raw(0xff46, 0xc0);
    bus.pass_dots(3 * 456);
    let frame = bus.ppu.frame();
    assert_eq!(frame[1][0], frame[1][8], "scan during DMA");
    assert_ne!(frame[2][0], frame[2][8], "scan after DMA");
}

#[test]
fn oam_dma_uses_model_specific_sources_above_wram() {
    for (model, page, expected) in [
        (Model::Dmg, 0xFF, 0),
        (Model::Dmg, 0xFE, 0xFF),
        (Model::Dmg, 0xFD, 0x51),
        (Model::Dmg, 0xE0, 0x51),
        (Model::Cgb, 0xDF, 0x51),
        (Model::Cgb, 0xE0, 0xFF),
        (Model::Cgb, 0xFF, 0xFF),
    ] {
        let mut bus = bus(model);
        bus.poke_raw(0xFF40, 0);
        for address in [0xC080, 0xDD80, 0xDF80, 0xFE80, 0xFF80] {
            bus.poke_raw(address, 0x51);
        }
        bus.poke_raw(0xFF46, page);
        bus.pass_dots(4 * (u32::from(LENGTH) + 2));
        assert_eq!(bus.peek(0xFE80), expected, "{model:?} page {page:02X}");
    }
}

#[test]
fn oam_dma_high_pages_contend_the_cartridge_bus() {
    for model in [Model::Cgb, Model::Dmg] {
        let mut bus = bus(model);
        bus.poke_raw(0xC000, 0x51);
        bus.poke_raw(0xFF46, 0xFE);
        bus.pass_dots(8);
        assert_eq!(bus.peek(0x0150), 0xFF);
        assert_eq!(bus.peek(0xC000), if model.is_cgb() { 0x51 } else { 0xFF });
    }
}

#[test]
fn dma_contends_its_source_and_hides_oam_but_leaves_the_rest_alone() {
    let mut bus = bus(Model::Dmg);
    bus.poke_raw(0xFF40, 0x00); // LCD off, so only the DMA hides OAM
    bus.hram[0x10] = 0x42;
    bus.poke_raw(0xC000, 0x5A);
    bus.poke_raw(0x8000, 0x33);
    bus.poke_raw(0xFF46, 0xC0);
    assert_eq!(
        bus.peek(0xC000),
        0x5A,
        "the write cycle itself is unaffected"
    );
    bus.idle();
    assert_eq!(bus.peek(0xC000), 0x5A, "the next cycle too");
    bus.idle();
    assert_eq!(
        bus.peek(0x0150),
        0x5A,
        "ROM is contended: the byte being copied"
    );
    assert_eq!(bus.peek(0xC000), 0x5A, "the source itself likewise");
    assert_eq!(bus.peek(0x8000), 0x33, "VRAM is free");
    assert_eq!(bus.peek(0xFF90), 0x42, "HRAM is free");
    assert_eq!(bus.peek(0xFF46), 0xC0, "the DMA register reads back");
    assert_eq!(
        bus.ppu.oam[0], 0x5A,
        "one byte per M-cycle from the source page"
    );
    bus.idle();
    assert_eq!(
        bus.peek(0xFE00),
        0xFF,
        "OAM reads as $FF until the copy ends"
    );
    bus.poke_at(0xFE00, 0x77, bus.dots());
    assert_eq!(
        bus.ppu.oam[0], 0x5A,
        "OAM writes are dropped during the copy"
    );
    for _ in 0..LENGTH - 2 {
        bus.idle();
    }
    assert_eq!(
        bus.peek(0xFE00),
        0xFF,
        "still hidden for the cycle after the last byte"
    );
    bus.idle();
    assert_eq!(bus.peek(0xFE00), 0x5A, "then OAM is back");
    assert_eq!(bus.ppu.oam[0x9F], 0x00);
}

#[test]
fn acid2_first_ly_reads_match_the_post_boot_bus_traces() {
    // diff-trace timestamps mark the start of the CPU read M-cycle.
    for (model, ticks, ly) in [
        (Model::Dmg, 468, 0),
        (Model::Dmg, 1876, 3),
        (Model::Cgb, 148, 144),
    ] {
        let mut bus = bus(model);
        bus.pass_dots(ticks);
        assert_eq!(bus.read(0xFF44), ly, "{model:?}");
    }
}

#[test]
fn ly_read_lead_is_four_cpu_ticks_and_line_153_depends_on_speed() {
    for double_speed in [true, false] {
        let mut bus = bus(Model::Cgb);
        bus.double_speed = double_speed;
        // Boot starts at line 144 dot 160 on the bus timeline. With
        // KEY1 switched without an LCD restart, Gambatte returns 153
        // at double-speed read ticks 7804, 7808 and 7812, then 0 at
        // 7816 (STOP at tick 64, with an interrupt already pending).
        bus.pass_dots(8 * 456 + 448 - 160);
        assert_eq!(bus.peek_raw(0xFF44), 152);
        if double_speed {
            assert_eq!(bus.read(0xFF44), 152);
        }
        assert_eq!(bus.read(0xFF44), 153);
        if double_speed {
            assert_eq!(bus.read(0xFF44), 153);
            assert_eq!(bus.read(0xFF44), 153);
        }
        assert_eq!(bus.read(0xFF44), 0);
    }
}

#[test]
fn ppu_registers_are_reachable_through_the_bus() {
    let mut bus = bus(Model::Dmg);
    assert_eq!(bus.peek_raw(0xFF40), 0x91, "LCDC after boot");
    bus.poke_raw(0xFF40, 0x80);
    assert_eq!(bus.peek_raw(0xFF40), 0x80);
    assert_eq!(bus.peek_raw(0xFF47), 0xFC, "BGP after boot");
    // At the first access the DMG has 60 dots of VBlank left.
    for _ in 0..(4 + 60 + 456 + 8) / 4 {
        bus.idle();
    }
    bus.synchronize();
    assert_eq!(bus.peek_raw(0xFF44), 1, "LY advanced one line");
    assert_eq!(
        bus.peek_raw(0xFF41) & 0x03,
        2,
        "mode 2 at the start of a line"
    );
    bus.poke_raw(0xFF4B, 123);
    assert_eq!(bus.peek_raw(0xFF4B), 123);
}

#[test]
fn the_rtc_advances_with_emulated_time_once_access_is_enabled() {
    let mut rom = vec![0u8; 32 * 1024];
    rom[0x143] = 0x00;
    rom[0x147] = 0x10; // MBC3 with RAM, battery and clock
    rom[0x149] = 0x03; // 32 KiB of RAM
    rom[0x14D] = rom[0x134..=0x14C]
        .iter()
        .fold(0u8, |acc, &byte| acc.wrapping_sub(byte).wrapping_sub(1));
    let mut bus = Bus::new(Cartridge::parse(&rom).unwrap(), Model::Dmg);
    bus.poke_raw(0x0000, 0x0A); // enable RAM and clock access
    bus.poke_raw(0x4000, 0x08); // seconds register
    for _ in 0..crate::DOTS_PER_SECOND / 4 {
        bus.idle();
    }
    bus.synchronize();
    // The mapped registers are the latched copy of the live ones.
    bus.poke_raw(0x6000, 0x00);
    bus.poke_raw(0x6000, 0x01);
    assert_eq!(bus.peek_raw(0xA000), 1, "one emulated second");
    bus.poke_raw(0x0000, 0x00);
    assert_eq!(bus.peek_raw(0xA000), 0xFF, "closed gate reads $FF");
}

#[test]
fn interrupt_registers_mask_their_upper_bits() {
    let mut bus = bus(Model::Dmg);
    bus.poke_raw(0xFFFF, 0xFF);
    bus.poke_raw(0xFF0F, 0x00);
    // IF's unused bits read as 1; IE's read back as written (Mooneye
    // unused_hwio).
    assert_eq!(bus.peek_raw(0xFFFF), 0xFF);
    bus.poke_raw(0xFFFF, 0x00);
    assert_eq!(bus.peek_raw(0xFFFF), 0x00);
    assert_eq!(bus.peek_raw(0xFF0F), 0xE0);
}

#[test]
fn serial_samples_sb_before_the_bit_edge_in_the_access_cycle() {
    // Align SC just before a half-bit boundary. Only every second edge shifts.
    for (model, control, start, half_bit) in [
        (Model::Dmg, 0x81, 48, 256),
        (Model::Cgb, 0x81, 92, 256),
        (Model::Cgb, 0x83, 4, 8),
    ] {
        let mut bus = bus(model);
        bus.pass_dots(start);
        bus.write(0xff02, control);
        bus.pass_dots(half_bit - 4);
        assert_eq!(bus.read(0xff01), 0);
        assert_eq!(bus.peek_raw(0xff01), 1);
        bus.pass_dots(2 * half_bit - 4);
        bus.write(0xff01, 0x40);
        assert_eq!(bus.peek_raw(0xff01), 0x81);
    }
}

#[test]
fn cgb_serial_completion_aligns_the_write_start_to_a_half_bit() {
    // Gambatte schedules from cycleCounter at SC write, not its end.
    for (control, period) in [(0x81, 512), (0x83, 16)] {
        for start in [0, 4, 8, 92, 96, 100, 256] {
            let mut bus = bus(Model::Cgb);
            bus.pass_dots(start);
            bus.write(0xff02, control);
            let end = start + 8 * period - (0x102a0 + start) % (period / 2);
            bus.pass_dots(end - start - 8);
            assert_eq!(bus.peek_raw(0xff0f) & 8, 0);
            bus.idle();
            assert_eq!(bus.peek_raw(0xff0f) & 8, 8);
        }
    }
}

#[test]
fn cgb_oam_dma_hides_objects_from_the_lcd_scan_until_the_copy_ends() {
    let mut bus = bus(Model::Cgb);
    bus.double_speed = true;
    bus.poke_raw(0xff40, 0);
    // A solid black object at x=0 spanning both scans.
    for i in 0..16 {
        bus.poke_raw(0x8010 + i, 0xff);
    }
    bus.poke_raw(0xff6a, 0x86);
    bus.poke_raw(0xff6b, 0);
    bus.poke_raw(0xff6b, 0);
    for (i, byte) in [17, 8, 1, 0].into_iter().enumerate() {
        bus.poke_raw(0xc000 + i as u16, byte);
    }
    bus.poke_raw(0xff40, 0x93);
    bus.pass_dots(300);
    bus.poke_raw(0xff46, 0xc0);
    bus.pass_dots(1000);
    assert_eq!(bus.ppu.frame()[1][0], crate::ppu::cgb_to_rgb565(0x7fff));
    assert_eq!(bus.ppu.frame()[2][0], 0);
}

#[test]
fn arming_hdma_in_hblank_keeps_the_next_block_on_the_cpu_deadline() {
    let mut bus = bus(Model::Cgb);
    bus.double_speed = true;
    setup_vram_copy(&mut bus);
    bus.poke_raw(0xff40, 0);
    bus.poke_raw(0xff40, 0x91);
    bus.pass_dots(266);
    bus.begin_instruction();
    bus.write(0xff55, 0x81);
    bus.finish_instruction();
    assert_eq!(bus.peek_raw(0xff55), 0);
    // No device access forces synchronization between the two blocks.
    // From dot 302 the next HDMA edge is 405 dots away.
    let start = bus.dots();
    for _ in 0..203 {
        bus.begin_instruction();
        bus.idle();
        bus.finish_instruction();
    }
    assert_eq!(bus.dots() - start, 406 + 34);
    assert_eq!(bus.peek_raw(0xff55), 0xff);
}

#[test]
fn completed_vram_dma_keeps_the_advanced_addresses_for_the_next_request() {
    let mut bus = bus(Model::Cgb);
    bus.poke_raw(0xff40, 0);
    bus.poke_raw(0xc0f0, 0x12);
    bus.poke_raw(0xc120, 0x34);
    bus.poke_raw(0xff51, 0xc0);
    bus.poke_raw(0xff52, 0xf0);
    bus.poke_raw(0xff53, 0x98);
    bus.poke_raw(0xff54, 0x00);
    bus.poke_raw(0xff55, 0);
    bus.poke_raw(0xff52, 0x20);
    bus.poke_raw(0xff54, 0x40);
    bus.poke_raw(0xff55, 0);
    assert_eq!(bus.peek_raw(0x9800), 0x12);
    assert_eq!(bus.peek_raw(0x9840), 0x34);
}

#[test]
fn reading_if_before_a_cgb_mode_zero_request_samples_the_start_of_the_cycle() {
    let mut bus = bus(Model::Cgb);
    bus.poke_raw(0xff40, 0);
    bus.poke_raw(0xff41, 8);
    bus.poke_raw(0xff40, 0x91);
    bus.pass_dots(456 + 244);
    bus.poke_raw(0xff0f, 0);
    assert_eq!(bus.read(0xff0f) & 2, 0);
    assert_eq!(bus.read(0xff0f) & 2, 2);
}

#[test]
fn cgb_rp_and_opri_keep_only_their_writable_bits_across_restore() {
    let mut dmg = bus(Model::Dmg);
    dmg.write(0xff56, 0);
    assert_eq!(dmg.read(0xff56), 0xff);
    dmg.write(0xff6c, 0);
    assert_eq!(dmg.read(0xff6c), 0xff);

    let mut original = bus(Model::Cgb);
    assert_eq!(original.read(0xff56), 0x3e);
    assert_eq!(original.read(0xff6c), 0xfe);
    let mut image = vec![0; Bus::STATE_BYTES];
    let mut restored = bus(Model::Cgb);
    for (bank, value) in [0x3e, 1, 0x40, 0x41, 0x80, 0x81, 0xc0, 0xff]
        .into_iter()
        .enumerate()
    {
        original.write(0xff70, bank as u8);
        original.write(0xff56, value);
        original.write(0xff6c, !value);
        original.synchronize();
        original.save(&mut Writer::new(&mut image));
        restored.load(&mut Reader::new(&image)).unwrap();
        assert_eq!(restored.read(0xff70), 0xf8 | bank as u8);
        assert_eq!(restored.read(0xff56), value | 0x3e);
        assert_eq!(restored.read(0xff6c), !value | 0xfe);
    }
    restored.reset();
    assert_eq!(restored.read(0xff56), 0x3e);
    assert_eq!(restored.read(0xff6c), 0xfe);
}
