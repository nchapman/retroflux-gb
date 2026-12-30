//! Public API and SDK integration using generated cartridges. Drive the
//! guest through the host when testing presentation or persistent storage;
//! raw cycle budgets do not perform those host operations.

use retroflux_gb::{DMG_SHADES, DOTS_PER_FRAME, GameBoy, Model, ModelPreference, StateError};
use retroflux_sdk::{Content, Load, Step};
use retroflux_test_host::TestHost;

type Host = TestHost<GameBoy>;

/// A 32 KiB ROM-only cartridge with a valid header, filled with `fill`.
fn rom(fill: u8) -> Vec<u8> {
    let mut rom = vec![fill; 32768];
    fix_header_checksum(&mut rom);
    rom
}

fn fix_header_checksum(rom: &mut [u8]) {
    rom[0x14D] = rom[0x134..=0x14C]
        .iter()
        .fold(0u8, |acc, byte| acc.wrapping_sub(*byte).wrapping_sub(1));
}

fn load() -> Host {
    Host::load(Content::Bytes(&rom(0))).unwrap()
}

#[test]
fn long_lcd_restart_loop_reaches_the_first_blit_before_repaying_duplicates() {
    let mut image = rom(0);
    let code = [
        0x01, 0x88, 0x13, // LD BC,5000
        0xaf, 0xe0, 0x40, 0x3e, 0x91, 0xe0, 0x40, // LCD off then on
        0x0b, 0x78, 0xb1, 0x20, 0xf4, // DEC BC; LD A,B; OR C; JR NZ
        0x3e, 0x51, 0xea, 0, 0xc0, 0x18, 0xfe,
    ];
    image[0x100..0x100 + code.len()].copy_from_slice(&code);
    let mut host = Host::load(Content::Bytes(&image)).unwrap();
    host.run_frames(1).unwrap();
    // Pinned Gambatte: the entire loop and first picture belong to one step.
    assert_eq!(host.audio.samples().len(), 3562);
    assert_eq!(host.session().system_ram()[0], 0x51);
    let state = host.capture_state().unwrap();
    host.restore_state(&state).unwrap();
    host.run_frames(5).unwrap();
    assert_eq!(host.audio.samples().len(), 3562);
    host.run_frames(1).unwrap();
    assert!(host.audio.samples().len() > 3562);
}

#[test]
fn repeated_video_retries_only_the_unconfirmed_motor_at_the_last_strength() {
    use retroflux_sdk::{AvInfo, NativeSession, RumbleMotor, host::AvSink};
    use retroflux_test_host::{AudioCount, VideoCount};

    #[derive(Default)]
    struct Motors(Vec<(RumbleMotor, u16)>);
    impl AvSink for Motors {
        fn configure(&mut self, _: AvInfo) -> bool {
            true
        }
        fn supports_rumble(&self) -> bool {
            true
        }
        fn set_rumble(&mut self, _: u32, motor: RumbleMotor, strength: u16) -> bool {
            self.0.push((motor, strength));
            motor == RumbleMotor::Weak
        }
    }
    let mut image = rom(0);
    image[0x147] = 0x1c;
    fix_header_checksum(&mut image);
    let program = [
        0x3e, 8, 0xea, 0, 0x40, // start the MBC5 motor
        0x01, 0x88, 0x13, // force duplicates with the LCD restart loop
        0xaf, 0xe0, 0x40, 0x3e, 0x91, 0xe0, 0x40, 0x0b, 0x78, 0xb1, 0x20, 0xf4, 0x18, 0xfe,
    ];
    image[0x100..0x100 + program.len()].copy_from_slice(&program);
    let mut host = TestHost::from_session(
        NativeSession::<GameBoy>::load(Content::Bytes(&image)).unwrap(),
        VideoCount::default(),
        AudioCount::default(),
        Motors::default(),
    );
    host.run_frames(2).unwrap();
    assert_eq!(
        host.av.0,
        [
            (RumbleMotor::Weak, u16::MAX),
            (RumbleMotor::Strong, u16::MAX),
            (RumbleMotor::Strong, u16::MAX),
        ]
    );
}

#[test]
fn memory_views_show_all_physical_banks_without_mirrors() {
    for cgb in [false, true] {
        let mut image = rom(0);
        image[0x143] = if cgb { 0xc0 } else { 0 };
        fix_header_checksum(&mut image);
        let mut code = vec![0xaf, 0xe0, 0x40]; // disable LCD for VRAM writes
        let mut store = |address: u16, value| {
            let [lo, hi] = address.to_le_bytes();
            code.extend([0x3e, value, 0xea, lo, hi]);
        };
        let banks = if cgb { 8 } else { 2 };
        store(0xe123, 0xa0); // echo of $C123
        for bank in 1..banks {
            store(0xff70, bank);
            store(0xd456, 0xa0 + bank);
        }
        store(0xff70, 3);
        store(0xf789, 0xbb); // echo of $D789 in the currently selected bank
        store(0x8001, 0x55);
        if cgb {
            store(0xff4f, 1);
            store(0x8001, 0xaa);
        }
        code.push(0x76); // HALT
        image[0x100..0x103].copy_from_slice(&[0xc3, 0x50, 0x01]);
        image[0x150..0x150 + code.len()].copy_from_slice(&code);

        let mut host = Host::load(Content::Bytes(&image)).unwrap();
        let initial = host.capture_state().unwrap();
        let size = usize::from(banks) * 4096;
        assert_eq!(host.session().system_ram().len(), size);
        assert_eq!(
            host.session().video_ram().len(),
            if cgb { 16384 } else { 8192 }
        );
        let initial_ram = host.session().system_ram().to_vec();
        let initial_vram = host.session().video_ram().to_vec();
        host.run_frames(1).unwrap();
        let state = host.capture_state().unwrap();
        let ram = host.session().system_ram().to_vec();
        let vram = host.session().video_ram().to_vec();
        assert_eq!(ram[0x123], 0xa0);
        for bank in 1..banks {
            assert_eq!(ram[usize::from(bank) * 4096 + 0x456], 0xa0 + bank);
        }
        assert_eq!(ram[if cgb { 0x3789 } else { 0x1789 }], 0xbb);
        assert_eq!(vram[1], 0x55);
        if cgb {
            assert_eq!(vram[0x2001], 0xaa);
        }
        assert!(
            host.capture_state().unwrap() == state,
            "queries must not mutate state"
        );
        host.reset().unwrap();
        assert!(host.session().system_ram() == initial_ram);
        assert!(host.session().video_ram() == initial_vram);
        host.restore_state(&state).unwrap();
        assert!(host.session().video_ram() == vram);
        assert!(host.session().system_ram() == ram);
        host.restore_state(&initial).unwrap();
        assert!(host.session().system_ram() == initial_ram);
        assert!(host.session().video_ram() == initial_vram);
    }
}

#[test]
fn memory_layout_uses_startup_options_and_stays_fixed_during_live_changes() {
    use retroflux_gb::MODEL_OPTION;
    let image = rom(0);
    let load = Load::content(Content::Bytes(&image)).options(&[(MODEL_OPTION, "CGB")]);
    let mut host = Host::load(load).unwrap();
    let session = host.session_mut();
    assert_eq!(session.video_ram().len(), 16384);
    session.set_option(MODEL_OPTION, "DMG").unwrap();
    assert_eq!(session.system_ram().len(), 32768);
    assert_eq!(session.video_ram().len(), 16384);
    session.reset().unwrap();
    assert_eq!(session.system_ram().len(), 32768);

    let dmg_state = host.capture_state().unwrap();
    host.restore_state(&dmg_state).unwrap();
    assert_eq!(host.session().system_ram().len(), 32768);
    assert_eq!(host.session().video_ram().len(), 16384);
}

#[test]
fn rejects_content_without_a_complete_bank() {
    assert!(Host::load(Content::None).is_err());
    for size in [0, 0x147, 0x3FFF] {
        assert!(Host::load(Content::Bytes(&vec![0; size])).is_err());
    }
}

#[test]
fn header_mistakes_gambatte_ignores_do_not_stop_a_game() {
    // Homebrew and hacks often leave these stale.
    for (field, value) in [(0x148, 0x09), (0x148, 0x55), (0x149, 0x06), (0x14D, 0)] {
        let mut rom = rom(0);
        rom[field] = value;
        if field != 0x14D {
            fix_header_checksum(&mut rom);
        }
        assert!(
            Host::load(Content::Bytes(&rom)).is_ok(),
            "{field:#x} = {value:#x}"
        );
    }
}

fn audio_hash(host: &Host) -> String {
    let mut hash = blake3::Hasher::new();
    for s in host.audio.samples() {
        hash.update(&s.left.to_le_bytes());
        hash.update(&s.right.to_le_bytes());
    }
    hash.finalize().to_hex().to_string()
}

#[test]
fn presents_the_post_boot_tile_map_and_dac_transient() {
    let mut image = rom(0);
    image[0x100..0x102].copy_from_slice(&[0x18, 0xfe]);
    let mut host = Host::load(Content::Bytes(&image)).unwrap();
    assert_eq!(host.run_frames(8).unwrap(), Step::Continue);
    let [av] = host.av.changes() else {
        panic!("expected one AV configuration")
    };
    assert_eq!(av.geometry.aspect_ratio, Some(160.0 / 144.0));
    assert_eq!(av.frames_per_second, 4_194_304.0 / 70_224.0);
    assert_eq!(av.sample_rate_hz, 32_768.0);
    assert_eq!(host.video.presentations(), 8);
    let lcd = host.video.last_frame().unwrap();
    assert_eq!((lcd.width, lcd.height, lcd.pitch), (160, 144, 320));
    assert_eq!(lcd.format, retroflux_sdk::PixelFormat::Rgb565);
    assert_eq!(lcd.data.len(), 144 * 320);
    // The first set bit of tile 1 at map offset $1904.
    let (pixels, _) = lcd.data.as_chunks::<2>();
    assert_eq!(pixels[64 * 160 + 31], DMG_SHADES[0].to_le_bytes());
    assert_eq!(pixels[64 * 160 + 32], DMG_SHADES[3].to_le_bytes());
    // Pinned Gambatte c29be25, default sinc. The DAC is on at digital
    // zero: its signed offset decays through the resampler, not silence.
    assert_eq!(host.audio.samples()[1].left, -1);
    assert_eq!(
        host.audio.samples().len(),
        (65724 + 7 * DOTS_PER_FRAME).div_ceil(128)
    );
    assert_eq!(
        audio_hash(&host),
        "1483393708784e437d0bfefb6d4103b7d33eab1d3213ee2b38fd9a9d0720207d"
    );
}

#[test]
fn cgb_audio_preserves_fractional_phase_across_steps() {
    let mut image = rom(0);
    image[0x143] = 0x80;
    image[0x100..0x102].copy_from_slice(&[0x18, 0xfe]);
    fix_header_checksum(&mut image);
    let mut host = Host::load(Content::Bytes(&image)).unwrap();
    for count in [548, 549, 548, 549, 548, 549, 549, 548] {
        let before = host.audio.samples().len();
        host.run_frames(1).unwrap();
        assert_eq!(host.audio.samples().len() - before, count);
    }
    assert_eq!(
        audio_hash(&host),
        "ddce14f859f2b2082e248fa4b0c517bee28d786e2261b185e2f6ba8688e3e302"
    );
}

/**
 * A 32 KiB ROM-only cartridge whose entry code programs the audio: NR52
 * takes `power`, then full volume on both terminals, every channel to both,
 * and channel 1 at volume 15 with a 50% duty square, before spinning.
 */
fn sound_rom(power: u8) -> Vec<u8> {
    let mut rom = rom(0);
    // LD A, n; LD ($FFxx), A for NR52, NR50, NR51, NR11 and NR12.
    let mut code = Vec::new();
    for (address, value) in [
        (0xFF26, power),
        (0xFF24, 0x77),
        (0xFF25, 0xFF),
        (0xFF11, 0x80),
        (0xFF12, 0xF0),
    ] {
        code.extend_from_slice(&[0x3E, value, 0xEA, address as u8, (address >> 8) as u8]);
    }
    // LD A, $C0; LD ($FF14), A: trigger with length enabled; then JR loop.
    code.extend_from_slice(&[0x3E, 0xC0, 0xEA, 0x14, 0xFF, 0x18, 0xFE]);
    rom[0x100..0x100 + code.len()].copy_from_slice(&code);
    fix_header_checksum(&mut rom);
    rom
}

fn channel_rom(registers: &[(u8, u8)]) -> Vec<u8> {
    let mut image = rom(0);
    let mut pc = 0x100;
    for &(address, value) in registers {
        image[pc..pc + 5].copy_from_slice(&[0x3e, value, 0xea, address, 0xff]);
        pc += 5;
    }
    image[pc..pc + 2].copy_from_slice(&[0x18, 0xfe]);
    image
}

#[test]
fn envelope_starts_on_the_post_boot_sequencer_phase() {
    for (model, expected) in [
        (
            0,
            "df895212ac50d8ae121a8cfb9d2c6a2480d6613c91d8ae7c7fc4bdf2ef451009",
        ),
        (
            0x80,
            "c8def91a9d1f6850ab379fe417072a696a475407d0f382eef707ffb0e6601044",
        ),
    ] {
        let mut image = channel_rom(&[
            (0x25, 34),
            (0x16, 128),
            (0x17, 241),
            (0x18, 123),
            (0x19, 135),
        ]);
        image[0x143] = model;
        fix_header_checksum(&mut image);
        let mut host = Host::load(Content::Bytes(&image)).unwrap();
        host.run_frames(3).unwrap();
        assert_eq!(audio_hash(&host), expected);
    }
}

fn channel_hash(registers: &[(u8, u8)]) -> String {
    let image = channel_rom(registers);
    let mut host = Host::load(Content::Bytes(&image)).unwrap();
    host.run_frames(1).unwrap();
    audio_hash(&host)
}

// Little-endian stereo hashes from the pinned core after cycling NR52.
// Pulse 2 starts low even when position zero of the new duty is high.
#[test]
fn cold_pulse_holds_its_output_until_the_first_duty_edge() {
    assert_eq!(
        channel_hash(&[
            (0x26, 0),
            (0x26, 128),
            (0x24, 119),
            (0x25, 34),
            (0x16, 128),
            (0x17, 240),
            (0x18, 123),
            (0x19, 135),
        ]),
        "d446beb7e755a717b18d955469a3d48b12cc2069c780664b3b00c17de39825d8"
    );
}

#[test]
fn noise_clock_write_can_change_a_disconnected_dac_before_routing() {
    // Without triggering NR44, NR43 clocks the short LFSR until NR51
    // connects only the right output. The pinned mix goes to +4608.
    assert_eq!(
        channel_hash(&[
            (0x26, 0),
            (0x26, 128),
            (0x24, 119),
            (0x25, 0),
            (0x21, 8),
            (0x22, 8),
            (0x24, 119),
            (0x24, 119),
            (0x25, 8),
        ]),
        "0ddaa3bc0f2dbf0c58724104dcfd1a75921855294856a409d71595fa28f3553b"
    );
}

#[test]
fn short_noise_matches_the_pinned_audio_stream() {
    assert_eq!(
        channel_hash(&[
            (0x26, 0),
            (0x26, 128),
            (0x24, 119),
            (0x25, 136),
            (0x21, 240),
            (0x22, 9),
            (0x23, 128),
        ]),
        "e7686c0d0498d540ba6c73d80ab421e0085dd287472606234deba33eb4601809"
    );
}

#[test]
fn wave_channel_matches_the_pinned_audio_stream() {
    assert_eq!(
        channel_hash(&[
            (0x26, 0),
            (0x26, 128),
            (0x24, 119),
            (0x25, 68),
            (0x1a, 128),
            (0x1c, 32),
            (0x1d, 200),
            (0x1e, 135),
        ]),
        "9273a806af334d24e0c34d00ad453be7b2dd94961cb46a1a139e6631d14a2166"
    );
}

#[test]
fn pulse_matches_the_pinned_sinc_output() {
    let mut host = Host::load(Content::Bytes(&sound_rom(0x80))).unwrap();
    host.run_frames(2).unwrap();
    let samples = host.audio.samples();
    assert_eq!(samples.len(), (65724 + DOTS_PER_FRAME).div_ceil(128));
    assert!(samples.iter().any(|s| s.left != 0), "channel 1 is playing");
    assert!(
        samples.iter().all(|s| s.left == s.right),
        "both terminals at full volume"
    );
    assert_eq!(
        audio_hash(&host),
        "75a7e690a9baac46f106d2d42ff45209daa3cc3ebe0e5e05ddb16be97bd7fbac"
    );
}

#[test]
fn power_off_retains_the_filter_tail_but_ignores_channel_writes() {
    let mut silent = Host::load(Content::Bytes(&sound_rom(0x00))).unwrap();
    silent.run_frames(2).unwrap();
    assert_eq!(
        audio_hash(&silent),
        "af39f6bbe67ec680afb72dac23f05cf6845c81b562de989aa8e3224ee3edd2c3"
    );
    assert!(
        silent.audio.samples()[512..]
            .iter()
            .all(|s| s.left == 0 && s.right == 0)
    );
}

#[test]
fn reset_restarts_audio_phase() {
    let mut host = load();
    host.run_frames(1).unwrap();
    let first = host.audio.samples().to_vec();
    assert_eq!(first.len(), 514);
    host.reset().unwrap();
    host.run_frames(1).unwrap();
    assert_eq!(&host.audio.samples()[first.len()..], first);
}

/// A 32 KiB MBC cartridge whose entry code keeps the machine busy: it
/// enables RAM, leaves a marker in RAM bank 2, then loops scrolling the
/// screen and feeding WRAM, VRAM and HRAM from a counter while copying
/// RAM bank 1 into tile 0, so the picture depends on the battery too.
/// `with_rtc` latches the MBC3 clock first.
fn working_rom(cart_type: u8, ram_size_code: u8, with_rtc: bool) -> Vec<u8> {
    let mut rom = vec![0u8; 32768];
    rom[0x134..0x134 + 11].copy_from_slice(b"RETROFLUXGB");
    rom[0x147] = cart_type;
    rom[0x148] = 0;
    rom[0x149] = ram_size_code;
    // RAM enable, banking mode 1 (without it RAM stays on bank 0), a marker
    // written to RAM bank 2, then bank 1 selected for the loop to read.
    let mut code = vec![
        0x3E, 0x0A, 0xEA, 0x00, 0x00, 0x3E, 0x01, 0xEA, 0x00, 0x60, 0x3E, 0x02, 0xEA, 0x00, 0x40,
        0x21, 0x00, 0xA0, 0x36, 0xAB, 0x3E, 0x01, 0xEA, 0x00, 0x40,
    ];
    if with_rtc {
        code.extend_from_slice(&[0x3E, 0x00, 0xEA, 0x00, 0x60, 0x3E, 0x01, 0xEA, 0x00, 0x60]);
    }
    // LCD on with the background showing unsigned tiles; WRAM pointer.
    code.extend_from_slice(&[0x3E, 0x91, 0xEA, 0x40, 0xFF, 0x21, 0x00, 0xC1]);
    // loop: INC (HL); LD A,(HL); LD ($FF42),A; LD ($8000),A; LD A,($A000);
    //       LD ($8001),A; LD ($FF80),A; JR loop
    let body = [
        0x34, 0x7E, 0xEA, 0x42, 0xFF, 0xEA, 0x00, 0x80, 0xFA, 0x00, 0xA0, 0xEA, 0x01, 0x80, 0xEA,
        0x80, 0xFF,
    ];
    code.extend_from_slice(&body);
    code.push(0x18);
    code.push((-(body.len() as i8 + 2)) as u8);
    rom[0x100..0x100 + code.len()].copy_from_slice(&code);
    fix_header_checksum(&mut rom);
    rom
}

fn native(rom: &[u8], model: Model) -> GameBoy {
    GameBoy::new(rom, ModelPreference::Force(model)).unwrap()
}

fn native_frames(gb: &mut GameBoy, count: usize) -> Vec<Vec<u8>> {
    (0..count)
        .map(|_| {
            gb.run_cycles(DOTS_PER_FRAME as u32);
            gb.frame()
                .iter()
                .flatten()
                .flat_map(|p| p.to_le_bytes())
                .collect()
        })
        .collect()
}

#[test]
fn a_restored_state_resumes_the_same_run() {
    let rom = working_rom(0x03, 2, false);
    let mut original = Host::load(Content::Bytes(&rom)).unwrap();
    original.run_frames(120).unwrap();
    let state = original.capture_state().unwrap();
    assert_eq!(state.len(), original.session().state_bytes());
    let battery = original.save_ram().unwrap();
    let mut expected = Vec::new();
    for _ in 0..90 {
        original.run_frames(1).unwrap();
        expected.push(original.video.last_frame().unwrap().data.to_vec());
    }
    assert!(
        expected.iter().any(|frame| frame != &expected[0]),
        "the run keeps changing"
    );

    // Battery RAM is not part of a state; the host restores it separately.
    let mut resumed = Host::load(Content::Bytes(&rom)).unwrap();
    resumed.run_frames(5).unwrap();
    resumed.restore_save_ram(&battery).unwrap();
    resumed.restore_state(&state).unwrap();
    for frame in &expected {
        resumed.run_frames(1).unwrap();
        assert_eq!(&resumed.video.last_frame().unwrap().data, frame);
    }
    assert_eq!(resumed.save_ram().unwrap(), original.save_ram().unwrap());
}

#[test]
fn state_replay_uses_the_hosts_current_battery_bytes() {
    let rom = working_rom(0x03, 3, false);
    let mut host = Host::load(Content::Bytes(&rom)).unwrap();
    host.run_frames(5).unwrap();
    let state = host.capture_state().unwrap();
    let checkpoint = host.save_ram().unwrap();
    host.run_frames(2).unwrap();
    let expected = host.video.last_frame().unwrap().data.to_vec();

    // The guest copies $A000 in bank 1 into the background tile each loop.
    let mut newer = checkpoint.clone();
    newer[0x2000] ^= 0xff;
    host.restore_save_ram(&newer).unwrap();
    host.restore_state(&state).unwrap();
    host.run_frames(2).unwrap();
    assert_eq!(host.save_ram().unwrap(), newer);
    assert_ne!(host.video.last_frame().unwrap().data, expected);

    host.restore_save_ram(&checkpoint).unwrap();
    host.restore_state(&state).unwrap();
    host.run_frames(2).unwrap();
    assert_eq!(host.video.last_frame().unwrap().data, expected);
}

#[test]
fn roms_with_identical_headers_cannot_exchange_states() {
    let first = sound_rom(0x80);
    let second = sound_rom(0x00);
    assert_eq!(first[0x134..0x150], second[0x134..0x150]);
    let mut target = native(&second, Model::Dmg);
    target.run_cycles(300);
    let mut before = vec![0; GameBoy::SAVE_STATE_BYTES];
    target.save_state(&mut before).unwrap();
    let mut state = vec![0; GameBoy::SAVE_STATE_BYTES];
    native(&first, Model::Dmg).save_state(&mut state).unwrap();
    assert_eq!(
        target.restore_state(&state),
        Err(StateError::DifferentCartridge)
    );
    target.save_state(&mut state).unwrap();
    assert_eq!(state, before);
}

#[test]
fn save_states_are_rejected_without_touching_the_machine() {
    let rom = working_rom(0x03, 2, false);
    let mut gb = native(&rom, Model::Dmg);
    native_frames(&mut gb, 30);
    let size = GameBoy::SAVE_STATE_BYTES;
    let mut state = vec![0u8; size];
    gb.save_state(&mut state).unwrap();
    let mut wrong_version = state.clone();
    wrong_version[4..6].copy_from_slice(&9u16.to_le_bytes());
    let mut other_cartridge = state.clone();
    other_cartridge[6] ^= 0xFF;
    let mut reserved_set = state.clone();
    reserved_set[39] = 1; // A running CPU cannot have a timed STOP wait.
    let mut too_long = state.clone();
    too_long.push(0);
    let cases: Vec<(Vec<u8>, StateError)> = vec![
        (
            Vec::new(),
            StateError::WrongSize {
                expected: size,
                actual: 0,
            },
        ),
        (
            too_long,
            StateError::WrongSize {
                expected: size,
                actual: size + 1,
            },
        ),
        (vec![0u8; size], StateError::BadMagic),
        (wrong_version, StateError::UnsupportedVersion(9)),
        (other_cartridge, StateError::DifferentCartridge),
        (reserved_set, StateError::Corrupt),
    ];
    for (bytes, expected) in cases {
        let mut after = vec![0; size];
        assert_eq!(
            gb.restore_state(&bytes),
            Err(expected.clone()),
            "{} bytes",
            bytes.len()
        );
        gb.save_state(&mut after).unwrap();
        assert!(after == state, "a rejected state changes nothing");
    }
    // A state is also refused by the same cartridge on the other model.
    let mut cgb = native(&rom, Model::Cgb);
    assert_eq!(cgb.restore_state(&state), Err(StateError::DifferentModel));
    let mut wrong_buffer = vec![0u8; size - 1];
    assert_eq!(
        gb.save_state(&mut wrong_buffer),
        Err(StateError::WrongSize {
            expected: size,
            actual: size - 1
        })
    );
}

#[test]
fn mid_scanline_snapshots_resume_identically_on_both_models() {
    let rom = working_rom(0x03, 2, false);
    let mut state = vec![0; GameBoy::SAVE_STATE_BYTES];
    let mut after = state.clone();
    let mut expected = state.clone();
    for model in [Model::Dmg, Model::Cgb] {
        let mut gb = native(&rom, model);
        // Walk through visible lines in small, irregular instruction steps.
        gb.run_cycles(4560);
        for step in 1..=80 {
            gb.run_cycles(1 + step * 17 % 41);
            gb.save_state(&mut state).unwrap();
            let mut resumed = gb.clone();
            resumed.run_cycles(28);
            resumed.restore_state(&state).unwrap();
            let mut original = gb.clone();
            original.run_cycles(456);
            resumed.run_cycles(456);
            original.save_state(&mut expected).unwrap();
            resumed.save_state(&mut after).unwrap();
            assert!(after == expected, "{model:?} step {step}");
        }
    }
}

#[test]
fn a_restored_native_state_matches_an_uninterrupted_run() {
    let rom = working_rom(0x13, 3, false);
    let mut uninterrupted = native(&rom, Model::Dmg);
    let mut resumed = native(&rom, Model::Dmg);
    native_frames(&mut uninterrupted, 40);
    native_frames(&mut resumed, 40);
    let mut state = vec![0u8; GameBoy::SAVE_STATE_BYTES];
    resumed.save_state(&mut state).unwrap();
    let expected = native_frames(&mut uninterrupted, 120);
    // Wander elsewhere first, then come back to the saved point.
    native_frames(&mut resumed, 77);
    resumed.restore_state(&state).unwrap();
    assert_eq!(native_frames(&mut resumed, 120), expected);
    assert_eq!(resumed.cpu().pc, uninterrupted.cpu().pc);
}

#[test]
fn battery_ram_round_trips_through_the_host() {
    // 32 KiB of RAM is four 8 KiB banks; the marker goes into bank 2.
    let rom = working_rom(0x03, 3, false);
    let mut first = Host::load(Content::Bytes(&rom)).unwrap();
    first.run_frames(30).unwrap();
    let saved = first.save_ram().unwrap();
    assert_eq!(saved.len(), 32768);
    assert_eq!(saved[2 * 8192], 0xAB, "the marker landed in RAM bank 2");
    assert!(
        saved
            .iter()
            .enumerate()
            .all(|(i, byte)| i == 2 * 8192 || *byte == 0xFF)
    );

    // Only the host can put data into the bank the game reads.
    let mut stored = saved.clone();
    stored[8192] = 0x42;
    let mut blank = Host::load(Content::Bytes(&rom)).unwrap();
    assert_eq!(blank.save_ram().unwrap()[8192], 0xFF);
    let mut restored = Host::load(Content::Bytes(&rom)).unwrap();
    restored.restore_save_ram(&stored).unwrap();
    restored.run_frames(2).unwrap();
    blank.run_frames(2).unwrap();
    assert_eq!(restored.save_ram().unwrap(), stored);
    // The game copies bank 1 into tile 0, so what it draws shows what it was given.
    assert_ne!(
        restored.video.last_frame().unwrap().data,
        blank.video.last_frame().unwrap().data
    );
    assert!(
        restored.restore_save_ram(&saved[..1]).is_err(),
        "the size must match"
    );
}

/// Halt the RTC, latch 17 seconds, then report each register immediately
/// after writing it and again after a fresh latch. No elapsed-time input.
fn mbc3_readback_rom(model_flag: u8) -> Vec<u8> {
    let mut image = rom(0);
    image[0x100..0x103].copy_from_slice(&[0xc3, 0x50, 1]);
    image[0x143] = model_flag;
    image[0x147] = 0x10;
    image[0x149] = 2;
    fix_header_checksum(&mut image);

    let store = |page, value| [0x3e, value, 0xea, 0, page];
    let report = |offset| [0xfa, 0, 0xa0, 0xea, offset, 0xc0];
    let latch = [store(0x60, 0), store(0x60, 1)].concat();
    let mut code = store(0, 10).to_vec(); // enable RAM and RTC
    code.extend(store(0x40, 12));
    code.extend(store(0xa0, 0x40)); // halt
    code.extend(store(0x40, 8));
    code.extend(store(0xa0, 17));
    code.extend(&latch);
    code.extend(report(0));
    for (index, value) in (0..5).zip([37, 42, 13, 200, 0x41]) {
        code.extend(store(0x40, 8 + index));
        code.extend(store(0xa0, value));
        code.extend(report(1 + index));
    }
    code.extend(&latch);
    for index in 0..5 {
        code.extend(store(0x40, 8 + index));
        code.extend(report(6 + index));
    }
    code.push(0x76);
    image[0x150..0x150 + code.len()].copy_from_slice(&code);
    image
}

#[test]
fn mbc3_register_writes_are_visible_before_relatching() {
    for flag in [0, 0xc0] {
        let image = mbc3_readback_rom(flag);
        let load = Load::content(Content::Bytes(&image))
            .options(&[(retroflux_gb::RTC_OPTION, "Emulated")]);
        let mut host = Host::load(load).unwrap();
        host.run_frames(1).unwrap();
        // Pinned Gambatte, DMG and CGB, $C000..=$C00A.
        assert_eq!(
            &host.session().system_ram()[..11],
            &[17, 37, 42, 13, 200, 65, 37, 42, 13, 200, 65]
        );
    }
}

const TODAY: u64 = 1_700_000_000;

fn fixed_host(rom: &[u8]) -> Host {
    use retroflux_sdk::{FixedClock, SessionClock, UnixNanos};
    let clock = SessionClock::new(FixedClock(UnixNanos(i128::from(TODAY) * 1_000_000_000)));
    Host::load(Load::content(Content::Bytes(rom)).clock(&clock)).unwrap()
}

#[test]
fn fixed_wall_time_catches_up_before_latching_and_preserves_halted_saves() {
    let rom = working_rom(0x10, 2, true);
    for halt in [0, 0x40] {
        let mut host = fixed_host(&rom);
        let mut saved = [0; 16];
        saved[4] = halt;
        let yesterday = TODAY - 86_400;
        saved[10..14].copy_from_slice(&(yesterday as u32).to_le_bytes());
        saved[15] = 0x80 | (yesterday >> 32) as u8;
        host.restore_rtc(&saved).unwrap();
        host.run_frames(2).unwrap();
        let now = host.rtc().unwrap();
        assert_eq!(now[3], u8::from(halt == 0));
        assert_eq!(now[8], now[3], "first latch sees elapsed days");
        assert_eq!(now[4], halt);
        assert_ne!(&now[10..14], &saved[10..14]);
    }
}

#[test]
fn huc3_switches_clock_sources_without_restarting_the_live_calendar() {
    use retroflux_gb::RTC_OPTION;

    let rom = working_rom(0xfe, 2, false);
    let mut host = fixed_host(&rom);
    let mut saved = host.rtc().unwrap();
    assert_eq!(saved.len(), 264);
    let yesterday = TODAY - 86_400;
    saved[257..261].copy_from_slice(&(yesterday as u32).to_le_bytes());
    saved[261] = 0x80 | ((yesterday >> 32) as u8) << 3;
    host.restore_rtc(&saved).unwrap();
    host.run_frames(1).unwrap();
    let live = host.rtc().unwrap();
    assert_eq!(live[0x13], 1, "live day counter");
    assert_eq!(live[0x03], 0, "latch unchanged");
    host.session_mut()
        .set_option(RTC_OPTION, "Emulated")
        .unwrap();
    assert!(
        host.session_mut()
            .set_option(RTC_OPTION, "invalid")
            .is_err()
    );
    host.run_frames(65).unwrap();
    let emulated = host.rtc().unwrap();
    assert_eq!(emulated[261] & 0x80, 0);
    assert_eq!(emulated[256], (live[256] + 1) % 60);
    host.session_mut()
        .set_option(RTC_OPTION, "Real time")
        .unwrap();
    host.run_frames(1).unwrap();
    let resumed = host.rtc().unwrap();
    assert_ne!(resumed[261] & 0x80, 0);
    assert_eq!(&resumed[..257], &emulated[..257]);
}

#[test]
fn real_time_does_not_add_emulated_seconds_or_rewind_host_saves() {
    let rom = working_rom(0x10, 2, false);
    let mut host = Host::load(Content::Bytes(&rom)).unwrap();
    host.run_frames(1).unwrap();
    let checkpoint = host.capture_state().unwrap();
    let mut clock = host.rtc().unwrap();
    let stamp = |bytes: &[u8]| {
        u64::from(u32::from_le_bytes(bytes[10..14].try_into().unwrap()))
            | (u64::from(bytes[15] & 0x7f) << 32)
    };
    clock[3] = 7;
    host.restore_rtc(&clock).unwrap();
    host.restore_state(&checkpoint).unwrap();
    assert_eq!(host.rtc().unwrap(), clock);
    host.reset().unwrap();
    host.run_frames(125).unwrap();
    let after = host.rtc().unwrap();
    assert_eq!(after[3], 7);
    assert_eq!(u64::from(after[0]), (stamp(&after) - stamp(&clock)) % 60);
}

#[test]
fn mbc3_state_only_restore_uses_both_newer_host_buffers_on_the_next_frame() {
    let image = working_rom(0x10, 2, true);
    let load =
        Load::content(Content::Bytes(&image)).options(&[(retroflux_gb::RTC_OPTION, "Emulated")]);
    let mut host = Host::load(load).unwrap();
    host.run_frames(1).unwrap(); // past the guest's only RAM write and latch
    let checkpoint = host.capture_state().unwrap();
    let mut ram = host.save_ram().unwrap();
    ram[0] = 0x42;
    let mut clock = host.rtc().unwrap();
    clock[0] = 37;
    clock[4] = 0x40; // halted: even the fractional phase must survive
    clock[5] = 17;
    host.restore_save_ram(&ram).unwrap();
    host.restore_rtc(&clock).unwrap();
    host.restore_state(&checkpoint).unwrap();
    assert_eq!(host.rtc().unwrap(), clock);
    assert_eq!(host.save_ram().unwrap(), ram);
    host.run_frames(1).unwrap();
    assert_eq!(host.rtc().unwrap(), clock);
    assert_eq!(host.save_ram().unwrap(), ram);
    assert_eq!(host.session().video_ram()[1], 0x42, "guest read newer RAM");
}

#[test]
fn the_mbc3_clock_round_trips_through_the_host() {
    let rom = working_rom(0x10, 2, true);
    let load =
        Load::content(Content::Bytes(&rom)).options(&[(retroflux_gb::RTC_OPTION, "Emulated")]);
    let mut first = Host::load(load).unwrap();
    assert_eq!(first.session().rtc().len(), 16);
    first.run_frames(75).unwrap();
    let saved = first.rtc().unwrap();
    assert_eq!(saved.len(), 16);
    assert_eq!(saved[5], 0, "the game latched the clock at power-on");
    assert!(
        (1..=3).contains(&saved[0]),
        "75 frames are about 1.3 s: {}",
        saved[0]
    );

    // A new session continues from the stored time instead of restarting.
    let mut resumed = Host::load(load).unwrap();
    assert_eq!(resumed.rtc().unwrap()[0], 0);
    resumed.restore_rtc(&saved).unwrap();
    resumed.run_frames(1).unwrap();
    let now = resumed.rtc().unwrap();
    assert!(
        now[0] == saved[0] || now[0] == saved[0] + 1,
        "{} then {}",
        saved[0],
        now[0]
    );
    assert!(
        resumed.restore_rtc(&saved[..4]).is_err(),
        "the size must match"
    );

    let mut plain = Host::load(Content::Bytes(&working_rom(0x03, 2, false))).unwrap();
    assert!(plain.rtc().unwrap().is_empty(), "no clock, no storage");
}

/// A CGB-compatible ROM that optionally switches to double speed, then
/// counts in a fixed five-M-cycle loop forever.
fn speed_rom(switch: bool) -> Vec<u8> {
    let mut rom = vec![0u8; 32768];
    rom[0x143] = 0x80;
    let mut code = Vec::new();
    if switch {
        code.extend_from_slice(&[0x3E, 0x01, 0xEA, 0x4D, 0xFF, 0x10, 0x00]);
    }
    code.extend_from_slice(&[0x21, 0x00, 0xC0, 0x23, 0x18, 0xFC]);
    rom[0x100..0x100 + code.len()].copy_from_slice(&code);
    fix_header_checksum(&mut rom);
    rom
}

#[test]
fn double_speed_runs_the_cpu_twice_per_base_clock_dot() {
    // One frame is the same 70224 dots of the base clock either way; the
    // CPU gets twice as many M-cycles out of it after the switch.
    let instructions = |switch: bool| {
        let mut gb = native(&speed_rom(switch), Model::Cgb);
        // The first frame absorbs the 65,536-dot wait of the switch itself.
        gb.run_cycles(DOTS_PER_FRAME as u32);
        assert_eq!(gb.peek_raw(0xFF4D) & 0x80 != 0, switch, "KEY1 speed bit");
        let before = gb.cpu().instructions;
        gb.run_cycles(DOTS_PER_FRAME as u32);
        gb.cpu().instructions - before
    };
    let normal = instructions(false);
    let switched = instructions(true);
    assert!(
        switched.abs_diff(2 * normal) < 200,
        "double speed retired {switched} instructions per frame, normal {normal}"
    );
}

#[test]
fn rejected_clocked_snapshots_preserve_mapper_ram_and_continuation() {
    use retroflux_sdk::Emulator;

    // Check both the mapper directly and persistence owned by a live SDK session.
    let snapshot = |gb: &GameBoy| {
        let mut bytes = vec![0; gb.state_bytes()];
        gb.serialize(&mut bytes).unwrap();
        bytes
    };
    for kind in [0x10, 0xfe] {
        let rom = working_rom(kind, 2, false);
        let mut live = native(&rom, Model::Dmg);
        live.run_cycles(1024);
        assert_eq!(live.peek_raw(0xa000), 0xab);
        let before = snapshot(&live);
        let mut control = live.clone();

        let mut other = rom.clone();
        *other.last_mut().unwrap() ^= 1;
        let foreign = snapshot(&native(&other, Model::Dmg));
        let mut malformed = snapshot(&native(&rom, Model::Dmg));
        let lead = malformed.len() - 8;
        malformed[lead..].copy_from_slice(&i64::MAX.to_le_bytes());
        let wrong_model = snapshot(&native(&rom, Model::Cgb));
        let mut host = Host::load(Content::Bytes(&rom)).unwrap();
        host.run_frames(1).unwrap();
        let state = host.capture_state().unwrap();
        let ram = host.save_ram().unwrap();
        let rtc = host.rtc().unwrap();
        for image in [&foreign, &wrong_model, &malformed] {
            assert!(host.restore_state(image).is_err());
            assert!(host.capture_state().unwrap() == state);
            assert_eq!(host.save_ram().unwrap(), ram);
            assert_eq!(host.rtc().unwrap(), rtc);

            assert!(live.unserialize(image).is_err());
            assert!(snapshot(&live) == before);
            assert_eq!(live.peek_raw(0xa000), 0xab);
        }
        assert_eq!(host.run_frames(1).unwrap(), Step::Continue);
        assert!(host.capture_state().unwrap() != state);
        live.run_cycles(DOTS_PER_FRAME as u32);
        control.run_cycles(DOTS_PER_FRAME as u32);
        assert!(snapshot(&live) == snapshot(&control));
    }
}

#[test]
fn mapper_errors_identify_the_header_byte_and_known_hardware() {
    for (kind, label) in [
        (0x0b, "MMM01"),
        (0x16, "MBC4"),
        (0x20, "MBC6"),
        (0x22, "MBC7"),
        (0xfc, "Pocket Camera"),
        (0xfd, "TAMA5"),
        (0x7f, "unknown"),
    ] {
        let error = Load::content(Content::Bytes(&working_rom(kind, 0, false)))
            .build::<GameBoy>()
            .err()
            .unwrap()
            .to_string();
        for part in ["0x0147", &format!("{kind:#04x}"), label, "not supported"] {
            assert!(error.contains(part), "{error}");
        }
    }
}
