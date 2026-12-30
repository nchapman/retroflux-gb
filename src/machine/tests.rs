//! Exercise presentation boundaries with instruction sequences rather than
//! changing the device clocks directly. The CPU can overrun a deadline by
//! one instruction, so the next step and a restored step must agree too.

use super::*;

// Two delay loops, then disable and immediately re-enable the LCD. The
// short off interval reschedules presentation without a full blank frame.
const QUICK_TOGGLE: &[u8] = &[
    6, 0, 5, 0x20, 0xfd, 6, 0, 5, 0x20, 0xfd, 0xaf, 0xe0, 0x40, 0x3e, 0x91, 0xe0, 0x40, 0, 0x18,
    0xfd,
];

fn guest(model: Model, code: &[u8]) -> GameBoy {
    let mut image = vec![0; 32768];
    image[0x100..0x100 + code.len()].copy_from_slice(code);
    image[0x14d] = 0xe7;
    GameBoy::new(&image, ModelPreference::Force(model)).unwrap()
}

#[test]
fn serial_reads_and_overwrites_mid_transfer_without_a_peer() {
    let start = [
        0, 0, 0, 0, 0xf3, // match the probe's JP and DI timing
        0x3e, 0x3c, 0xe0, 1, // SB = $3c
        0x3e, 0x81, 0xe0, 2, // start internal clock
        6, 0x90, 5, 0x20, 0xfd, // wait four bits
    ];
    let overwrite = [
        0xaf, 0xe0, 1, // replace SB without restarting SC
        6, 0xff, 5, 0x20, 0xfd, // wait past completion
    ];
    let observe = [0xf0, 1, 0xea, 0, 0xc0, 0x18, 0xfe]; // copy SB to WRAM and loop
    for model in [Model::Dmg, Model::Cgb] {
        for (extra, expected) in [(&[][..], 0xcf), (&overwrite[..], 0x0f)] {
            let mut gb = guest(model, &[&start[..], extra, &observe].concat());
            gb.run_cycles(7000);
            assert_eq!(gb.peek(0xc000), expected);
        }
    }
}

#[cfg(feature = "stats")]
#[test]
fn measuring_work_preserves_playback_and_counts_only_the_requested_frames() {
    let mut measured = guest(Model::Dmg, &[0x76]); // HALT with LCD enabled
    // Reach steady state before measuring one complete scan.
    measured.advance_frame(Buttons::EMPTY);
    measured.frame_audio();
    let mut ordinary = measured.clone();
    ordinary.advance_frame(Buttons::EMPTY);
    ordinary.frame_audio();

    let work = measured.measure_frames(1, Buttons::EMPTY);
    assert_eq!(work.elapsed_dots, DOTS_PER_FRAME as u64);
    assert_eq!(work.bus.halted_dots, work.elapsed_dots);
    assert_eq!(work.instructions, 0);
    assert!(work.bus.deadlines > 0);
    assert_eq!(work.bus.early_barriers, 0);
    // Retiring a blit can leave the previous prediction due, but nothing
    // invalidated the window between these two presentations.
    assert_eq!(work.bus.closed_windows, 0);
    assert!(work.audio.flushes > 0 && work.audio.spans >= work.audio.flushes);
    assert!(work.lcd.fast_tiles > 0);
    assert!(work.lcd.detailed_dots >= work.lcd.detailed_pixels);
    assert_eq!(
        work.lcd.batched_pixels() + work.lcd.detailed_pixels,
        (WIDTH * HEIGHT) as u64
    );
    assert_eq!(
        measured.measure_frames(0, Buttons::EMPTY),
        Default::default()
    );

    let mut expected = vec![0; GameBoy::SAVE_STATE_BYTES];
    let mut actual = expected.clone();
    ordinary.save_state(&mut expected).unwrap();
    measured.save_state(&mut actual).unwrap();
    assert!(actual == expected);
}

#[cfg(feature = "stats")]
#[test]
fn measuring_work_observes_sprite_fetches_and_audio_transitions() {
    const LCDC: u16 = 0xff40;
    const FIRST_SPRITE: u16 = 0xfe00;
    const NR12: u16 = 0xff12;
    const NR14: u16 = 0xff14;
    let mut gb = guest(Model::Dmg, &[0x76]);
    gb.bus.write(LCDC, 0);
    gb.bus.write(FIRST_SPRITE, 16); // top of screen
    gb.bus.write(FIRST_SPRITE + 1, 8); // left edge
    gb.bus.write(LCDC, 0x93); // LCD, background and sprites enabled
    gb.bus.write(NR12, 0xf0); // start pulse 1 at full volume
    gb.bus.write(NR14, 0x80); // trigger
    let work = gb.measure_frames(2, Buttons::EMPTY);
    assert!(work.lcd.pixels_after_sprite_start > 0);
    assert!(work.lcd.pixels_after_sprite_start < work.lcd.detailed_pixels);
    assert!(work.audio.mix_changes > 0);
    assert!(work.audio.mix_changes < work.audio.spans);
}

#[cfg(feature = "stats")]
#[test]
fn measuring_work_distinguishes_early_lcd_reads_from_deadlines() {
    // LDH A,(LY); JR back. ROM fetches need no barriers.
    let mut gb = guest(Model::Dmg, &[0xf0, 0x44, 0x18, 0xfc]);
    let work = gb.measure_frames(1, Buttons::EMPTY);
    assert!(work.bus.deadlines > 0);
    assert!(work.bus.early_lcd_reads > 0);
    assert_eq!(work.bus.early_barriers, work.bus.early_lcd_reads);
    assert!(work.bus.synchronizations >= work.bus.early_barriers + work.bus.deadlines);
}

// Running to a distant horizon must agree with observing every instruction
// and every halted M-cycle, including the entirety of a partially drawn line.
#[test]
fn execution_horizon_does_not_change_hardware_state() {
    for model in [Model::Dmg, Model::Cgb] {
        for program in [
            &[0x76][..],               // sleep through presentation deadlines
            &[0xaf, 0xe0, 0x40, 0x76], // LCD off, no possible interrupt
            &[
                0x3e, 1, 0xe0, 0x4d, 0x10, 0, // CGB double speed
                0x3e, 12, 0xea, 0xff, 0xff, // enable timer and serial
                0x3e, 0x83, 0xe0, 2, // internal transfer
                0x3e, 5, 0xe0, 7, // fast TIMA
                0xaf, 0xe0, 0x0f, 0x76, 0x18, 0xfa, // clear IF, HALT, repeat
            ],
            &[
                0x3e, 0x80, 0xe0, 0x55, // arm HBlank DMA on CGB
                0x3e, 0x80, 0xe0, 0x46, // VRAM -> OAM; keep ROM fetches uncontended
                0xf0, 0x44, 0xe0, 0x43, 0x18, 0xfa, // LY -> SCX during scanout
            ],
            QUICK_TOGGLE,
        ] {
            let mut batched = guest(model, program);
            let mut observed = batched.clone();
            let mut expected = vec![0; GameBoy::SAVE_STATE_BYTES];
            let mut actual = expected.clone();
            for budget in [1, 27, 126, 509, 4123, 8291, 70001, 142931] {
                let target = observed.dots() + budget;
                while observed.dots() < target {
                    observed.run_cycles(1);
                }
                batched.run_cycles(budget as u32);
                observed.save_state(&mut expected).unwrap();
                batched.save_state(&mut actual).unwrap();
                assert_eq!(
                    actual.iter().zip(&expected).position(|(a, b)| a != b),
                    None,
                    "first different byte: {model:?} {program:02x?} at {target}"
                );
                batched.restore_state(&actual).unwrap();
            }
        }
    }
}

#[test]
fn enabling_an_already_flagged_timer_does_not_lose_a_second_request() {
    let mut image = vec![0; 32768];
    image[0x50..0x52].copy_from_slice(&[0x04, 0xd9]); // INC B; RETI
    image[0x14d] = 0xe7;
    let code = [
        0xf3, 0x21, 0, 0, 0x2b, // DI; LD HL,0; DEC HL
        0x3e, 4, 0xe0, 0x0f, // flag timer while masked
        0x3e, 0xff, 0xe0, 5, // TIMA = $ff
        0x3e, 5, 0xfb, 0xe0, 7, // EI; start 16-tick clock
        0xea, 0xff, 0xff, // enable timer while the next request falls due
        0x78, 0xea, 0, 0xc0, 0x18, 0xfe, // record interrupt count
    ];
    image[0x100..0x100 + code.len()].copy_from_slice(&code);
    let mut gb = GameBoy::new(&image, ModelPreference::Auto).unwrap();
    gb.run_cycles(400);
    assert_eq!(gb.peek_raw(0xc000), 2);
}

#[test]
fn unarmed_stop_waits_for_an_interrupt_or_the_oracle_timeout() {
    for model in [Model::Dmg, Model::Cgb] {
        let mut gb = guest(model, &[0x10, 0, 0x00, 0x18, 0xfe]);
        gb.run_cycles(70_224);
        assert!(gb.cpu().halted);
        let mut state = vec![0; GameBoy::SAVE_STATE_BYTES];
        gb.save_state(&mut state).unwrap();
        gb.restore_state(&state).unwrap();
        // Gambatte fetches the instruction after STOP at T=0x20008.
        gb.run_cycles(0x20008 - gb.dots() as u32);
        assert_eq!(gb.cpu().pc, 0x102);
        gb.run_cycles(4);
        assert_eq!(gb.cpu().pc, 0x103);
    }
}

#[test]
fn speed_switch_survives_presentation_and_restore_but_not_reset() {
    // Let the first LCD-off event pass before switching. The next blit is
    // 35,112 dots after the switch, before the 65,536-dot timeout.
    // The first resumed instruction increments B.
    let code = [
        0xaf, 0xe0, 0x40, 6, 0, 5, 0x20, 0xfd, 0x3e, 1, 0xe0, 0x4d, 0x10, 0, 0x04, 0x18, 0xfe,
    ];
    let mut gb = guest(Model::Cgb, &code);
    gb.advance_frame(Buttons::EMPTY);
    assert_eq!(gb.dots(), 44 + 4100 + 35112);
    assert!(gb.cpu().halted);
    assert_eq!(gb.cpu().pc, 0x10e);
    gb.frame_audio();
    let mut bytes = vec![0; GameBoy::SAVE_STATE_BYTES];
    gb.save_state(&mut bytes).unwrap();
    let mut resumed = guest(Model::Cgb, &code);
    resumed.restore_state(&bytes).unwrap();
    resumed.run_cycles(65536 - 35112);
    assert!(!resumed.cpu().halted);
    assert_eq!(resumed.cpu().pc, 0x10e);
    resumed.run_cycles(2);
    assert_eq!(resumed.cpu().pc, 0x10f);
    resumed.restore_state(&bytes).unwrap();
    resumed.advance_frame(Buttons::EMPTY);
    gb.advance_frame(Buttons::EMPTY);
    assert_eq!(gb.cpu(), resumed.cpu());
    assert_eq!(gb.frame_audio(), resumed.frame_audio());
    gb.restore_state(&bytes).unwrap();
    gb.reset_machine();
    assert!(!gb.cpu().halted);
    assert_eq!(gb.peek_raw(0xff4d), 0x7e);
    gb.run_cycles(4);
    assert_eq!(gb.cpu().pc, 0x101);
}

#[test]
fn stop_countdown_must_fit_the_longest_wait_and_a_sleeping_cpu() {
    let mut gb = guest(Model::Cgb, &[0x3e, 1, 0xe0, 0x4d, 0x10, 0]);
    let mut bytes = vec![0; GameBoy::SAVE_STATE_BYTES];
    for (dots, invalid) in [(0, 1u16), (28, 0x8003)] {
        gb.run_cycles(dots);
        gb.save_state(&mut bytes).unwrap();
        let before = bytes.clone();
        bytes[state::HEADER_BYTES - 2..state::HEADER_BYTES].copy_from_slice(&invalid.to_le_bytes());
        assert_eq!(gb.restore_state(&bytes), Err(StateError::Corrupt));
        gb.save_state(&mut bytes).unwrap();
        assert_eq!(bytes, before);
    }
}

#[test]
fn version_eight_restores_overlapping_dma_during_timer_reload() {
    let mut gb = guest(Model::Cgb, &[0x76]);
    gb.bus.write(0xc000, 0x5a);
    gb.bus.write(0xff51, 0xc0);
    gb.bus.write(0xff55, 0x80); // copy WRAM to VRAM at the first HBlank
    gb.run_cycles(4508 - gb.dots() as u32);
    assert!(gb.cpu().halted);
    // Drive the bus directly while the CPU sleeps. Line zero begins at
    // 4400; both transfers are armed during drawing, before mode 0.
    gb.bus.write(0xff46, 0xc0);
    // Reset DIV at dot 4516. The CGB timer clock now overflows at 4528,
    // four dots before the old DIV-relative implementation.
    gb.bus.idle();
    gb.bus.write(0xff04, 0);
    gb.bus.write(0xff05, 0xff);
    gb.bus.write(0xff07, 5);
    assert_eq!(gb.dots(), 4528);
    assert_eq!(gb.peek(0xff05), 0);
    assert_eq!(gb.peek(0xff0f) & 4, 0);

    let mut bytes = vec![0; GameBoy::SAVE_STATE_BYTES];
    gb.save_state(&mut bytes).unwrap();
    let mut current = guest(Model::Cgb, &[0x76]);
    current.restore_state(&bytes).unwrap();
    current.run_cycles(4);
    assert_eq!(current.peek(0xff0f) & 4, 4);

    // Reconstitute the old v8 image at 4532: interrupt not yet requested,
    // counter=16, TIMA=TMA=0, TAC=5, edge low, four ticks to reload.
    // The historical digest from 840d258 guards the fixture.
    current.save_state(&mut bytes).unwrap();
    let timer = state::HEADER_BYTES + Cpu::STATE_BYTES + crate::interrupt::Interrupts::STATE_BYTES;
    bytes[timer - 1] &= !crate::interrupt::TIMER;
    bytes[timer..timer + crate::timer::Timer::STATE_BYTES]
        .copy_from_slice(&[16, 0, 0, 0, 5, 0, 4, 0, 0, 0]);
    assert_eq!(
        blake3::hash(&bytes).to_hex().as_str(),
        "2c0aeff7e2742fe48ad6b217d6e97518af0d5ad3b01780d0be533d93c79ca21b"
    );
    let mut resumed = guest(Model::Cgb, &[0x76]);
    resumed.restore_state(&bytes).unwrap();
    resumed.run_cycles(112);
    assert_eq!(resumed.dots(), 4644);
    assert_eq!(resumed.peek(0xff0f) & 4, 4);
    assert_eq!(resumed.peek(0xff55), 0);
    resumed.run_cycles(4);
    assert_eq!(resumed.dots(), 4648 + 32 + 4);
    assert_eq!(resumed.peek(0xff55), 0xff);
    assert_eq!(resumed.peek_raw(0x8000), 0x5a);
    // Reach the historical replay horizon despite the earlier HBlank block.
    resumed.run_cycles(8);
    resumed.save_state(&mut bytes).unwrap();
    // Check the advanced source and destination, then reconstruct the old
    // replay image, which cleared both registers on completion.
    let hdma = timer
        + crate::timer::Timer::STATE_BYTES
        + crate::serial::Serial::STATE_BYTES
        + crate::joypad::Joypad::STATE_BYTES
        + crate::ppu::Ppu::STATE_BYTES
        + crate::cartridge::Cartridge::STATE_BYTES
        + crate::dma::OamDma::STATE_BYTES;
    assert_eq!(&bytes[hdma..hdma + 4], &[0x10, 0xc0, 0x10, 0]);
    bytes[hdma..hdma + 4].fill(0);
    // The earlier DMA also changes the drained fetcher's low/high tile
    // latches. Check both bytes before reconstructing the old v8 digest.
    let tile = 63070;
    assert_eq!(&bytes[tile..tile + 2], &[0x5a, 0xff]);
    bytes[tile..tile + 2].fill(0);
    // The OAM copy now picks up the bytes of the VRAM copy it overlaps.
    let oam = 16513;
    assert_eq!(bytes[oam..oam + 6], [0; 6]);
    bytes[oam..oam + 6].fill(0xff);
    assert_eq!(
        blake3::hash(&bytes).to_hex().as_str(),
        "57090ae8328ae62fe353c1790a8352913c5514e611a0a0acff16fe3df89181da"
    );
}

// The same loop on DMG and CGB stops at different first mode-1
// events. Values are the next-fetch ticks from the pinned adapter.
#[test]
fn frame_deadlines_follow_lcd_events_and_carry_instruction_overshoot() {
    for (model, program, expected) in [
        (Model::Dmg, &[0x18, 0xfe][..], [65724, 135948, 206172]),
        (Model::Cgb, &[0x18, 0xfe], [70068, 140292, 210516]),
        (
            Model::Dmg,
            &[0xaf, 0xe0, 0x40, 0x18, 0xfe],
            [72064, 142288, 212512],
        ),
        (
            Model::Dmg,
            &[
                0xaf, 0xe0, 0x40, 6, 0, 5, 0x20, 0xfd, 0x3e, 0x91, 0xe0, 0x40, 0, 0x18, 0xfd,
            ],
            [69800, 140024, 210248],
        ),
    ] {
        let mut gb = guest(model, program);
        for tick in expected {
            gb.advance_frame(Buttons::EMPTY);
            assert_eq!(gb.dots(), tick, "{model:?} {program:?}");
        }
    }
}

#[test]
fn vblank_dispatch_pushes_the_return_address_before_presenting() {
    // Enable only VBlank, clear IF, then wait in JR or HALT. Pinned
    // Gambatte runs the push in step 1 and fetches the vector in step 2.
    for (model, wait, next, return_pc) in [
        (Model::Dmg, 0x18, 65744, 0x0d),
        (Model::Dmg, 0x76, 65744, 0x0e),
        (Model::Cgb, 0x18, 70088, 0x0d),
        (Model::Cgb, 0x76, 70084, 0x0e),
    ] {
        let mut gb = guest(
            model,
            &[
                0x31, 0, 0xd0, 0xaf, 0xe0, 0x0f, 0x3e, 1, 0xea, 0xff, 0xff, 0xfb, 0, wait, 0xfe,
            ],
        );
        gb.advance_frame(Buttons::EMPTY);
        assert_eq!(gb.dots(), next, "{model:?} {wait:02x}");
        assert_eq!(gb.cpu().pc, 0x40);
        assert_eq!(gb.peek(0xcffe), return_pc);
        assert_eq!(gb.peek(0xcfff), 1);
        assert_eq!(gb.peek(0xff0f) & 1, 0);
    }
}

#[test]
fn line_144_coincidence_dispatch_finishes_before_the_audio_batch() {
    // As in acid2, STAT selects LYC alone, IME is set and the CPU sleeps.
    // The dispatch crosses the next 128-dot sample boundary on a later
    // step, so compare the exact next-fetch ticks, not just batch lengths.
    for (model, next) in [(Model::Dmg, 65744), (Model::Cgb, 70084)] {
        let mut gb = guest(
            model,
            &[
                0x31, 0, 0xd0, 0x3e, 144, 0xe0, 0x45, 0x3e, 64, 0xe0, 0x41, 0xaf, 0xe0, 0x0f, 0x3e,
                2, 0xea, 0xff, 0xff, 0xfb, 0, 0x76, 0x18, 0xfe,
            ],
        );
        gb.advance_frame(Buttons::EMPTY);
        assert_eq!(gb.dots(), next, "{model:?}");
        assert_eq!(gb.cpu().pc, 0x48);
        assert_eq!(gb.peek(0xcffe), 0x16);
    }
}

#[test]
fn mode_one_stat_alone_wakes_halt_before_presenting() {
    // Enable only STAT mode 1, not VBlank. The pinned adapter pushes
    // $0112 in step 1 and fetches $0048 in step 2.
    for (model, next) in [(Model::Dmg, 65744), (Model::Cgb, 70084)] {
        let mut gb = guest(
            model,
            &[
                0x31, 0, 0xd0, 0x3e, 0x10, 0xe0, 0x41, 0xaf, 0xe0, 0x0f, 0x3e, 2, 0xea, 0xff, 0xff,
                0xfb, 0, 0x76, 0x18, 0xfe,
            ],
        );
        gb.advance_frame(Buttons::EMPTY);
        assert_eq!(gb.dots(), next, "{model:?}");
        assert_eq!(gb.cpu().pc, 0x48);
        assert_eq!(gb.peek(0xcffe), 0x12);
        assert_eq!(gb.peek(0xcfff), 1);
        assert_eq!(gb.peek(0xff0f) & 3, 1, "only VBlank is still pending");
    }
}

#[test]
fn cgb_speed_change_replaces_the_pending_off_or_skipped_scan_event() {
    // Switch at T=44 or 64, then loop in eight base dots. The pinned
    // next fetches are at CPU ticks 210716 and 131328 respectively.
    for (prefix, first) in [
        (&[0xaf, 0xe0, 0x40][..], 105380),
        (&[0xaf, 0xe0, 0x40, 0x3e, 0x91, 0xe0, 0x40], 65696),
    ] {
        let mut code = prefix.to_vec();
        code.extend([0x3e, 1, 0xe0, 0x4d, 0x10, 0, 0, 0x18, 0xfd]);
        let mut gb = guest(Model::Cgb, &code);
        for n in 0..3 {
            gb.advance_frame(Buttons::EMPTY);
            assert_eq!(gb.dots(), first + n * DOTS_PER_FRAME as u64, "{prefix:?}");
        }
    }
}

#[test]
fn restore_while_lcd_is_off_preserves_the_blank_event() {
    // The LCD stays off past its first event, then comes back before the
    // second. Gambatte presents a blank frame before showing the tile map.
    let mut gb = guest(
        Model::Dmg,
        &[
            0xaf, 0xe0, 0x40, 6, 0, 5, 0x20, 0xfd, 0x3e, 0x91, 0xe0, 0x40, 0, 0x18, 0xfd,
        ],
    );
    gb.run_cycles(3000);
    let mut snapshot = vec![0; GameBoy::SAVE_STATE_BYTES];
    gb.save_state(&mut snapshot).unwrap();
    for _ in 0..2 {
        gb.advance_frame(Buttons::EMPTY);
        assert_eq!(gb.dots(), 69800);
        assert_eq!(gb.frame()[64][32], crate::DMG_SHADES[0]);
        gb.advance_frame(Buttons::EMPTY);
        assert_eq!(gb.dots(), 140024);
        assert_eq!(gb.frame()[64][32], crate::DMG_SHADES[3]);
        gb.restore_state(&snapshot).unwrap();
    }
}

#[test]
fn perpetual_lcd_toggling_cannot_stall_a_frontend_step() {
    let mut gb = guest(
        Model::Dmg,
        &[0xaf, 0xe0, 0x40, 0x3e, 0x91, 0xe0, 0x40, 0x18, 0xf7],
    );
    let prefix = gb.advance_frame(Buttons::EMPTY);
    assert!((MAX_STEP_DOTS..MAX_STEP_DOTS + 16).contains(&gb.dots()));
    assert_eq!(
        prefix.len() + gb.frame_audio().len(),
        (gb.dots() as usize).div_ceil(128)
    );
}

#[test]
fn corrupt_presentation_deadlines_and_carry_are_rejected_atomically() {
    let mut gb = guest(Model::Dmg, &[0x18, 0xfe]);
    let mut state = vec![0; GameBoy::SAVE_STATE_BYTES];
    gb.save_state(&mut state).unwrap();
    let lead = state.len() - i64::SIZE;
    let next = lead - bool::SIZE - u64::SIZE;
    for (offset, bad) in [
        (next, 0u64.to_le_bytes()),
        (next, u64::MAX.to_le_bytes()),
        (lead, i64::MAX.to_le_bytes()),
        (lead, i64::MIN.to_le_bytes()),
    ] {
        let mut corrupt = state.clone();
        corrupt[offset..offset + bad.len()].copy_from_slice(&bad);
        assert_eq!(gb.restore_state(&corrupt), Err(StateError::Corrupt));
        gb.save_state(&mut corrupt).unwrap();
        assert!(state == corrupt);
    }
}

#[test]
fn duplicate_step_survives_restore_and_consumes_no_cycles_or_audio() {
    let mut gb = guest(Model::Dmg, QUICK_TOGGLE);
    gb.advance_frame(Buttons::EMPTY);
    assert_eq!(gb.dots(), 144124);
    assert_eq!(gb.frame_audio().len(), 144124_usize.div_ceil(128));
    let mut image = vec![0; GameBoy::SAVE_STATE_BYTES];
    gb.save_state(&mut image).unwrap();
    for _ in 0..2 {
        gb.advance_frame(Buttons::EMPTY);
        assert_eq!(gb.dots(), 144124);
        assert!(gb.frame_audio().is_empty());
        gb.advance_frame(Buttons::EMPTY);
        assert_eq!(gb.dots(), 214348);
        gb.restore_state(&image).unwrap();
    }
    let before = gb.dots();
    gb.reset_machine();
    gb.advance_frame(Buttons::EMPTY);
    assert_eq!(gb.dots(), before + 144124);
}

#[test]
fn frame_presentation_is_not_delayed_by_active_oam_dma() {
    // Wait until ~100 dots before the first presentation deadline, start one
    // OAM DMA transfer (640 dots), and spin in ROM while it runs.
    let mut probe = guest(Model::Dmg, &[0x18, 0xfe]);
    probe.advance_frame(Buttons::EMPTY);
    let iterations = ((probe.dots() - 100) / 28) as u16;
    let [lo, hi] = iterations.to_le_bytes();
    // ld bc, iterations; dec bc; ld a, b; or c; jr nz, -5;
    // ld a, $c0; ldh ($46), a; jr -2
    let code = [
        0x01, lo, hi, 0x0b, 0x78, 0xb1, 0x20, 0xfb, 0x3e, 0xc0, 0xe0, 0x46, 0x18, 0xfe,
    ];
    let mut batched = guest(Model::Dmg, &code);
    let mut stepped = guest(Model::Dmg, &code);

    batched.advance_frame(Buttons::EMPTY);
    let limit = stepped.dots() + MAX_STEP_DOTS;
    while !stepped.run_one(limit) && stepped.dots() < limit {}
    assert_eq!(batched.dots(), stepped.dots());
}

#[test]
fn a_second_timer_request_during_general_dma_survives_interrupt_entry() {
    for blocks in [2, 4] {
        let mut gb = guest(Model::Cgb, &[0xe0, 0x55]); // LDH (HDMA5), A
        gb.cpu.a = blocks - 1;
        gb.cpu.ime = true;
        gb.bus.interrupts_mut().enabled = crate::interrupt::TIMER;
        // With a 16-tick period and TMA=$FC, reload at ticks 68 and 132.
        gb.bus.write(0xff05, 0xfc);
        gb.bus.write(0xff06, 0xfc);
        gb.bus.write(0xff07, 5);
        gb.run_one(u64::MAX);
        assert_eq!(gb.cpu.pc, 0x50);
        assert_eq!(gb.dots(), 12 + 12 + u64::from(blocks) * 32 + 4 + 20);
        assert_eq!(gb.peek(0xff0f) & crate::interrupt::TIMER != 0, blocks == 4);
    }
}

#[test]
fn a_timer_request_in_the_cgb_wake_cycle_cannot_displace_serial() {
    let mut gb = guest(Model::Cgb, &[0x76]);
    gb.cpu.ime = true;
    gb.bus.write(0xff05, 0xff);
    gb.bus.write(0xff07, 5);
    gb.run_one(u64::MAX);
    assert!(gb.cpu.halted);
    gb.bus.interrupts_mut().enabled = 0x0c;
    gb.bus.interrupts_mut().flagged = 0x08;
    // HALT samples serial at tick 16. TIMA reloads in the wake cycle.
    gb.run_one(u64::MAX);
    assert_eq!(gb.dots(), 40);
    assert_eq!(gb.cpu.pc, 0x58);
    assert_eq!(gb.peek(0xff0f) & 0x0c, 0x04);
}

#[test]
fn enabling_interrupts_keeps_a_timer_reload_in_the_dispatch_cycle() {
    for code in [&[0xd9][..], &[0xfb, 0xcd, 0, 1]] {
        let mut gb = guest(Model::Cgb, code);
        // Set up an already pending timer request and another one on
        // the last M-cycle of RETI or the CALL following EI.
        gb.bus.write(0xff05, 0xfe);
        gb.bus.write(0xff07, 5);
        gb.bus.interrupts_mut().enabled = crate::interrupt::TIMER;
        gb.bus.interrupts_mut().flagged = crate::interrupt::TIMER;
        if code[0] == 0xd9 {
            gb.bus.pass_dots(12);
        } else {
            gb.run_one(u64::MAX);
        }
        gb.run_one(u64::MAX);
        assert_eq!(gb.dots(), 56);
        assert_eq!(gb.cpu.pc, 0x50);
        assert_ne!(gb.peek(0xff0f) & crate::interrupt::TIMER, 0);
    }
}

#[test]
fn reti_after_ei_preserves_a_second_request_during_the_pop() {
    let mut gb = guest(Model::Dmg, &[0xfb, 0xd9]);
    gb.cpu.sp = 0xd000;
    gb.bus.write(0xff40, 0);
    gb.bus.write(0xff41, 8);
    gb.bus.write(0xffff, 2);
    gb.bus.write(0xff40, 0x91);
    // Enter RETI with an older HBlank pending. The next one arrives
    // at dot 246 of line 1, during the second stack read.
    gb.bus.pass_dots(456 + 232);
    gb.run_one(u64::MAX);
    gb.run_one(u64::MAX);
    assert_eq!(gb.cpu.pc, 0x48);
    assert_eq!(gb.bus.interrupts().pending(), 2);
}

#[test]
fn a_reload_during_the_reti_pop_still_merges_with_an_older_request() {
    let mut gb = guest(Model::Cgb, &[0xd9]);
    gb.bus.write(0xff05, 0xfe);
    gb.bus.write(0xff07, 5);
    gb.bus.interrupts_mut().enabled = crate::interrupt::TIMER;
    gb.bus.interrupts_mut().flagged = crate::interrupt::TIMER;
    gb.bus.pass_dots(16);
    gb.run_one(u64::MAX);
    assert_eq!(gb.cpu.pc, 0x50);
    assert_eq!(gb.peek(0xff0f) & crate::interrupt::TIMER, 0);
}

#[test]
fn reti_dispatches_pending_requests_before_the_last_idle_cycle() {
    // LYC=1 requests STAT at dot 452. Gambatte vectors to the pending
    // timer if that edge lands in RETI's idle cycle, but to STAT if it
    // has already arrived when the return address has been popped.
    for (delay, vector, pending) in [(436, 0x50, 2), (440, 0x48, 4)] {
        let mut gb = guest(Model::Dmg, &[0xd9]);
        gb.cpu.sp = 0xd000;
        gb.bus.write(0xff40, 0);
        gb.bus.write(0xff45, 1);
        gb.bus.write(0xff41, 0x40);
        gb.bus.write(0xffff, 6);
        gb.bus.write(0xff0f, 4);
        gb.bus.write(0xff40, 0x91);
        for _ in 0..delay / 4 {
            gb.bus.idle();
        }
        gb.run_cycles(1);
        assert_eq!(gb.cpu.pc, vector);
        assert_eq!(gb.bus.interrupts().pending(), pending);
    }
}

#[test]
fn dmg_hblank_before_the_reload_dot_beats_the_timer() {
    // LCD starts at tick 128. The pending timer is visible at tick 376.
    // Gambatte fetches the STAT vector for HBlank at 374 or 375, and
    // the timer vector at 376 or later, all at the same instruction end.
    for (scroll, vector) in [(0, 0x48), (1, 0x48), (2, 0x50), (3, 0x50)] {
        let mut gb = guest(
            Model::Dmg,
            &[
                0xf3, 0xaf, 0xe0, 0x40, // DI, LCD off
                0x3e, scroll, 0xe0, 0x43, 0x3e, 8, 0xe0, 0x41, // SCX, HBlank interrupt
                0x3e, 6, 0xea, 0xff, 0xff, 0xaf, 0xe0, 0x0f, // IE=STAT|timer, IF=0
                0x3e, 0x91, 0, 0, 0xe0, 0x40, // two NOPs, enable LCD
                0x3e, 0xf3, 0xe0, 5, 0x3e, 5, 0xe0, 7, // TIMA=243, TAC=5
                0xfb, 0, 0x18, 0xfd, // EI, loop
            ],
        );
        gb.run_cycles(400);
        assert_eq!(gb.cpu.pc, vector, "SCX={scroll}");
    }
}

#[test]
fn timer_reload_and_line_compare_in_one_instruction_follow_event_order() {
    // The LCD enable write lands at tick 124 or 128. LYC=1 then
    // requests STAT at 580 or 584; TIMA reload is visible at 584.
    // Gambatte's bus trace fetches the vectors at 608 and 612.
    for (padding, end, vector, pending) in [(2, 608, 0x48, 4), (3, 612, 0x50, 2)] {
        let mut code = vec![
            0xf3, 0xaf, 0xe0, 0x40, // DI, LCD off
            0x3e, 1, 0xe0, 0x45, 0x3e, 0x40, 0xe0, 0x41, // LYC=1, coincidence interrupt
            0x3e, 6, 0xea, 0xff, 0xff, 0xaf, 0xe0, 0x0f, // IE=STAT|timer, IF=0
            0x3e, 0x91,
        ];
        code.extend(vec![0; padding]);
        code.extend([
            0xe0, 0x40, 0x3e, 0xe6, 0xe0, 5, // enable LCD, TIMA=230
            0x3e, 5, 0xe0, 7, 0xfb, 0, 0x18, 0xfd, // TAC=5, EI, loop
        ]);
        let mut gb = guest(Model::Dmg, &code);
        gb.run_cycles(end);
        assert_eq!(gb.cpu.pc, vector);
        assert_eq!(gb.bus.interrupts().pending(), pending);
    }
}

#[test]
fn cgb_halt_with_a_pending_request_charges_the_wake_cycle() {
    for ime in [false, true] {
        let mut gb = guest(Model::Cgb, &[0x76, 0x04]); // HALT; INC B
        gb.bus.write(0xffff, 1);
        gb.bus.write(0xff0f, 1);
        gb.cpu.ime = ime;
        let start = gb.dots();
        gb.run_cycles(1);
        assert_eq!(gb.dots() - start, if ime { 28 } else { 8 });
        assert!(!gb.cpu.halted);
        assert!(!gb.cpu.halt_bug);
        if ime {
            assert_eq!(gb.cpu().pc, 0x40);
        } else {
            gb.run_cycles(4);
            assert_eq!(gb.cpu().pc, 0x102);
        }
    }
}

#[test]
fn model_restarts_reset_banking_but_keep_ram_and_clock() {
    let mut image = vec![0; 4 * 0x4000];
    image[0x143] = 0x80;
    image[0x147..=0x149].copy_from_slice(&[0x10, 1, 2]); // MBC3, four ROM banks, 8 KiB RAM
    image[0x14d] = image[0x134..=0x14c]
        .iter()
        .fold(0u8, |sum, byte| sum.wrapping_sub(*byte).wrapping_sub(1));
    image[0x4000] = 1;
    image[0x8000] = 2;
    let mut gb = GameBoy::new(&image, ModelPreference::Auto).unwrap();
    for preference in [ModelPreference::Gba, ModelPreference::Force(Model::Dmg)] {
        gb.bus.write(0x2000, 2);
        gb.bus.write(0, 0x0a);
        gb.bus.write(0x4000, 0);
        gb.bus.write(0xa000, 0xa5);
        gb.bus.write(0x4000, 8);
        gb.bus.write(0xa000, 59);
        let clock = gb.bus.cartridge.clock_bytes().unwrap();
        assert_eq!(gb.peek(0x4000), 2);
        gb.select_model(preference);
        assert_eq!(gb.peek(0x4000), 1);
        assert_eq!(gb.peek(0xa000), 0xff);
        assert_eq!(gb.bus.cartridge.clock_bytes().unwrap(), clock);
        gb.bus.write(0, 0x0a);
        assert_eq!(gb.peek(0xa000), 0xa5);
    }
}
