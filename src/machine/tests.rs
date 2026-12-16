use super::*;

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
    gb.advance_frame(Buttons::EMPTY);
    assert!((MAX_STEP_DOTS..MAX_STEP_DOTS + 16).contains(&gb.dots()));
    assert_eq!(gb.frame_audio().len(), (gb.dots() as usize).div_ceil(128));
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
