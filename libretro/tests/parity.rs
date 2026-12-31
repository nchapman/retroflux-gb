//! End-to-end gate: the exported cdylib must behave exactly like the native
//! core, frame by frame, on a purpose-built cartridge and on the tracked
//! sample (ROMs under `$RETROFLUX_GB_ROMS`, default `~/Code/ROMs`).

mod support;

use std::{fs, process::Command, time::SystemTime};

use retroflux_input::ScriptedInput;
use retroflux_libretro::{Directories, LibretroCore, MemoryRegion};
use retroflux_runtime::{AvHistory, run_steps};
use retroflux_sdk::host::{Host, Rtc, SaveRam, SaveState};
use retroflux_sdk::{Button, Content, Control, Device, Step};
use retroflux_test_host::{AudioRecorder, FrameRecorder, TestHost};

use support::TestDir;

/// Frames each sample game runs through both cores.
const FRAMES: usize = 600;
/// Names the one game a child process compares.
const GAME_ENV: &str = "RETROFLUX_GB_PARITY_GAME";

#[derive(Default)]
struct Capture {
    video: FrameRecorder,
    audio: AudioRecorder,
    input: ScriptedInput,
    av: AvHistory,
}

impl Capture {
    fn host(&mut self) -> Host<'_> {
        Host {
            video: &mut self.video,
            audio: &mut self.audio,
            input: &mut self.input,
            av: &mut self.av,
        }
    }
}

/// The native core and the loaded export, stepped in lockstep. The save
/// directory outlives the session.
struct Pair {
    native: TestHost<retroflux_gb::GameBoy>,
    exported: Capture,
    session: retroflux_libretro::LibretroSession,
    frame: usize,
    _directory: TestDir,
}

impl Pair {
    fn open(rom: &[u8], prefix: &str) -> Self {
        let temp = TestDir::new(prefix);
        let content = temp.0.join("game.gb");
        fs::write(&content, rom).unwrap();
        let directories = Directories {
            system: temp.0.join("system"),
            save: temp.0.join("save"),
        };
        let mut native = TestHost::load(Content::Bytes(rom)).unwrap();
        let mut exported = Capture {
            av: AvHistory::with_rumble(),
            ..Capture::default()
        };
        #[expect(
            unsafe_code,
            reason = "Loading our own test cdylib requires an unsafe FFI call"
        )]
        // SAFETY: The only plugin in this process is this workspace's own
        // export, built against the libretro ABI with synchronous callbacks.
        let core = unsafe { LibretroCore::open(support::core_library()) }.unwrap();
        let mut session = core
            .start(&mut exported.host(), Some(&content), directories)
            .unwrap();
        assert_eq!(exported.av.changes(), [native.session().av_info()]);
        let native_battery = native.save_ram().unwrap();
        let mut exported_battery = vec![0; native_battery.len()];
        session
            .read_save_ram(&mut exported.host(), &mut exported_battery)
            .unwrap();
        assert_eq!(exported_battery, native_battery, "battery at power-on");
        let native_rtc = native.rtc().unwrap();
        let mut exported_rtc = vec![0; native_rtc.len()];
        session
            .read_rtc(&mut exported.host(), &mut exported_rtc)
            .unwrap();
        assert_eq!(exported_rtc, native_rtc, "clock at power-on");
        let mut pair = Self {
            native,
            exported,
            session,
            frame: 0,
            _directory: temp,
        };
        pair.check_ram();
        pair
    }

    // Reacquire the two views independently at every boundary. Neither
    // the native allocation nor the plugin's snapshot pointer is stable.
    fn check_ram(&mut self) {
        for region in [MemoryRegion::SystemRam, MemoryRegion::VideoRam] {
            let exported = self
                .session
                .read_memory(&mut self.exported.host(), region)
                .unwrap();
            let native = match region {
                MemoryRegion::SystemRam => self.native.session().system_ram(),
                MemoryRegion::VideoRam => self.native.session().video_ram(),
                _ => unreachable!(),
            };
            assert!(!native.is_empty(), "{region:?} unavailable");
            assert_eq!(
                exported.len(),
                native.len(),
                "{region:?} at frame {}",
                self.frame
            );
            if let Some(i) = exported.iter().zip(native).position(|(a, b)| a != b) {
                panic!(
                    "{region:?} at frame {}, offset {i:#06x}: export {:#04x}, native {:#04x}",
                    self.frame, exported[i], native[i]
                );
            }
        }
    }

    /// Drive the SDK by button name and the plugin by libretro joypad ID.
    fn check_input(&mut self, pressed: &[(Button, u32)], expected: [u8; 4]) {
        self.native.input.push(
            pressed
                .iter()
                .map(|(button, _)| ((0, button.control()), 1))
                .collect(),
        );
        self.exported.input.push(
            pressed
                .iter()
                .map(|&(_, id)| {
                    let control = Control {
                        device: Device::Joypad,
                        index: 0,
                        id,
                    };
                    ((0, control), 1)
                })
                .collect(),
        );
        self.step();

        // The guest stores the four JOYP reads at $A001..=$A004 in RAM bank 1.
        let samples = 8192 + 1..8192 + 5;
        let native = self.native.save_ram().unwrap();
        let mut exported = vec![0; native.len()];
        self.session
            .read_save_ram(&mut self.exported.host(), &mut exported)
            .unwrap();
        assert_eq!(
            &native[samples.clone()],
            expected,
            "SDK frame {}: {pressed:?}",
            self.frame
        );
        assert_eq!(
            &exported[samples], expected,
            "cdylib frame {}: {pressed:?}",
            self.frame
        );
    }

    fn step(&mut self) {
        assert_eq!(self.native.run_frames(1).unwrap(), Step::Continue);
        assert_eq!(
            run_steps(&mut self.session, &mut self.exported.host(), 1).unwrap(),
            Step::Continue
        );
        self.frame += 1;
        self.check_ram();
        assert_eq!(
            self.exported.video.presentations(),
            self.native.video.presentations()
        );
        assert_eq!(
            self.exported.av.changes(),
            self.native.av.changes(),
            "frame {}",
            self.frame
        );
        let exported = self.exported.video.last_frame().unwrap();
        let native = self.native.video.last_frame().unwrap();
        for frame in [native, exported] {
            assert_eq!((frame.width, frame.height, frame.pitch), (160, 144, 320));
            assert_eq!(frame.format, retroflux_sdk::PixelFormat::Rgb565);
            assert_eq!(frame.data.len(), 144 * 320);
        }
        let pixels = exported
            .data
            .iter()
            .zip(native.data.iter())
            .position(|(a, b)| a != b);
        if let Some(pixels) = pixels {
            let exported_state = self
                .session
                .capture_state(&mut self.exported.host())
                .unwrap();
            let native_state = self.native.capture_state().unwrap();
            let first = exported_state
                .iter()
                .zip(&native_state)
                .position(|(a, b)| a != b)
                .unwrap_or(usize::MAX);
            panic!(
                "frame {} differs between the export and the native core; first state byte {} of {}, first pixel byte {:?}, lengths {}/{}",
                self.frame,
                first,
                native_state.len(),
                pixels,
                exported_state.len(),
                native_state.len()
            );
        }
        assert_eq!(self.exported.audio.samples(), self.native.audio.samples());
    }

    fn run(&mut self, frames: usize) {
        for _ in 0..frames {
            self.step();
        }
    }
}

/// Start at 00:00:59, poll latched seconds, then report seconds, minutes
/// and a completion marker at $C000. No host clock or save file is needed.
fn rollover_rom() -> Vec<u8> {
    let mut rom = vec![0; 32768];
    rom[0x147] = 0x0f; // MBC3 + timer + battery, no RAM
    rom[0x14d] = 0xe7 - 0x0f; // otherwise zero header
    let code = [
        0x3e, 10, 0xea, 0, 0, // enable clock
        0x3e, 8, 0xea, 0, 0x40, // select seconds
        0x3e, 59, 0xea, 0, 0xa0, // set seconds
        0xaf, 0xea, 0, 0x60, 0x3c, 0xea, 0, 0x60, // latch: 0 then 1
        0xfa, 0, 0xa0, 0xea, 0, 0xc0, // copy seconds
        0xb7, 0x20, 0xef, // OR A; JR NZ back to latch
        0x3e, 9, 0xea, 0, 0x40, // select minutes from the same latch
        0xfa, 0, 0xa0, 0xea, 1, 0xc0, // copy minutes
        0x3e, 0xab, 0xea, 2, 0xc0, 0x76, // signal completion and HALT
    ];
    rom[0x100..0x100 + code.len()].copy_from_slice(&code);
    rom
}

// The loader admits only one plugin per process, even after unloading.
fn isolated_child(test: &str, run: impl FnOnce()) {
    const CHILD: &str = "RETROFLUX_GB_PARITY_CHILD";
    if std::env::var_os(CHILD).is_some() {
        run();
        println!("Parity matched: {test}");
        return;
    }
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env(CHILD, "1")
        .output()
        .unwrap();
    assert!(
        output.status.success()
            && String::from_utf8_lossy(&output.stdout).contains(&format!("Parity matched: {test}")),
        "{output:?}"
    );
}

#[test]
fn rumble_pulse_uses_only_lower_window_writes_and_stops_on_silence() {
    isolated_child(
        "rumble_pulse_uses_only_lower_window_writes_and_stops_on_silence",
        || {
            use retroflux_sdk::RumbleMotor::{Strong, Weak};
            let mut rom = support::working_rom(0x1c, 0);
            let code = [
                0x3e, 8, 0xea, 0, 0x40, 0xea, 0xff, 0x4f, // on twice
                0xaf, 0xea, 0, 0x40, // off once
                0xea, 0, 0x50, // bank only
                0x18, 0xfe, // no more writes
            ];
            rom[0x100..0x100 + code.len()].copy_from_slice(&code);
            let mut pair = Pair::open(&rom, "rumble-pulse");
            pair.step();
            // Callback trace from the same program on pinned Gambatte.
            let pulse = [(0, Weak, 43690), (0, Strong, 43690)];
            assert_eq!(pair.native.av.rumble(), pulse);
            assert_eq!(pair.exported.av.rumble(), pulse);
            pair.run(3);
            let stop = [(0, Weak, 0), (0, Strong, 0)];
            let expected = [pulse, stop].concat();
            assert_eq!(pair.native.av.rumble(), expected);
            assert_eq!(pair.exported.av.rumble(), expected);

            // The guest is now silent. Restart the pulse, then jump back
            // to silence while both motors are on. Only the export has
            // access to the output callback during restore itself.
            let silent = pair.native.capture_state().unwrap();
            pair.native.reset().unwrap();
            pair.session.reset(&mut pair.exported.host()).unwrap();
            pair.step();
            assert!(pair.native.av.rumble().ends_with(&pulse));
            assert!(pair.exported.av.rumble().ends_with(&pulse));
            pair.native.restore_state(&silent).unwrap();
            pair.session
                .restore_state(&mut pair.exported.host(), &silent)
                .unwrap();
            assert!(pair.exported.av.rumble().ends_with(&expected));
            pair.step();
            assert!(pair.native.av.rumble().ends_with(&expected));
            // The adapter may repeat the export’s stop after invalidation.
            assert!(pair.exported.av.rumble().ends_with(&stop));
        },
    );
}

#[test]
fn short_audio_write_silences_active_motors() {
    use retroflux_sdk::NativeSession;
    use retroflux_sdk::{
        RumbleMotor::{Strong, Weak},
        StereoSample,
        host::AudioSink,
    };
    struct Audio {
        reject: bool,
    }
    impl AudioSink for Audio {
        fn write_samples(&mut self, samples: &[StereoSample]) -> usize {
            if self.reject { 0 } else { samples.len() }
        }
    }
    let mut rom = support::working_rom(0x1c, 0);
    rom[0x100..0x107].copy_from_slice(&[0x3e, 8, 0xea, 0, 0x40, 0x18, 0xfb]);
    let session = NativeSession::<retroflux_gb::GameBoy>::load(Content::Bytes(&rom)).unwrap();
    let mut host = TestHost::from_session(
        session,
        FrameRecorder::default(),
        Audio { reject: false },
        AvHistory::with_rumble(),
    );
    host.run_frames(1).unwrap();
    assert_eq!(host.av.rumble().last(), Some(&(0, Strong, u16::MAX)));
    host.audio.reject = true;
    assert!(host.run_frames(1).is_err());
    assert!(host.av.rumble().ends_with(&[(0, Weak, 0), (0, Strong, 0)]));
}

#[test]
fn rumble_reaches_native_and_exported_hosts() {
    isolated_child("rumble_reaches_native_and_exported_hosts", || {
        use retroflux_gb::RUMBLE_OPTION;
        use retroflux_sdk::RumbleMotor::{Strong, Weak};
        let mut rom = support::working_rom(0x1e, 3);
        // Write motor-on continuously, even though RAM is disabled.
        rom[0x100..0x107].copy_from_slice(&[0x3e, 8, 0xea, 0, 0x40, 0x18, 0xfb]);
        let mut pair = Pair::open(&rom, "rumble");
        pair.run(3);
        let mut expected = vec![(0, Weak, u16::MAX), (0, Strong, u16::MAX)];
        assert_eq!(pair.native.av.rumble(), expected);
        assert_eq!(pair.exported.av.rumble(), expected);
        for (value, strength) in [("5", 32770), ("0", 0), ("10", u16::MAX)] {
            pair.native
                .session_mut()
                .set_option(RUMBLE_OPTION, value)
                .unwrap();
            pair.session.set_option(RUMBLE_OPTION, value).unwrap();
            pair.run(2);
            expected.extend([(0, Weak, strength), (0, Strong, strength)]);
            assert_eq!(pair.native.av.rumble(), expected);
            assert_eq!(pair.exported.av.rumble(), expected);
        }
        pair.session.reset(&mut pair.exported.host()).unwrap();
        pair.native.reset().unwrap();
        assert_eq!(
            &pair.exported.av.rumble()[expected.len()..],
            [(0, Weak, 0), (0, Strong, 0)]
        );
        pair.step();
        assert_eq!(
            pair.exported.av.rumble().last(),
            Some(&(0, Strong, u16::MAX))
        );
        // Disconnect stops both motors outside the guest. The cartridge
        // keeps requesting full strength across a reconnect without a reset.
        let before = pair.exported.av.rumble().len();
        pair.session
            .set_controller(&mut pair.exported.host(), 0, 0)
            .unwrap();
        pair.step();
        pair.session
            .set_controller(&mut pair.exported.host(), 0, 1)
            .unwrap();
        pair.run(2);
        assert_eq!(
            &pair.exported.av.rumble()[before..],
            [
                (0, Weak, 0),
                (0, Strong, 0),
                (0, Weak, u16::MAX),
                (0, Strong, u16::MAX)
            ]
        );
        pair.session.close(&mut pair.exported.host()).unwrap();
        assert!(
            pair.exported
                .av
                .rumble()
                .ends_with(&[(0, Weak, 0), (0, Strong, 0)])
        );
    });
}

#[test]
fn mbc3_rollover_and_replay() {
    isolated_child("mbc3_rollover_and_replay", rollover_and_replay);
}

fn rollover_and_replay() {
    let mut pair = Pair::open(&rollover_rom(), "parity-rtc");
    let key = "retroflux_gb_rtc";
    pair.native
        .session_mut()
        .set_option(key, "Emulated")
        .unwrap();
    pair.session.set_option(key, "Emulated").unwrap();
    pair.run(30);
    assert_eq!(pair.native.session().system_ram()[0], 59);
    let state = pair.native.capture_state().unwrap();
    let clock = pair.native.rtc().unwrap();
    pair.run(45);
    assert_eq!(&pair.native.session().system_ram()[..3], &[0, 1, 0xab]);
    let end = pair.native.capture_state().unwrap();
    let newer = pair.native.rtc().unwrap();
    assert_ne!(clock, newer);

    // State-only load must leave both hosts' live RTC bytes untouched.
    pair.native.restore_state(&state).unwrap();
    pair.session
        .restore_state(&mut pair.exported.host(), &state)
        .unwrap();
    assert_eq!(pair.native.rtc().unwrap(), newer);
    let mut exported = vec![0; newer.len()];
    pair.session
        .read_rtc(&mut pair.exported.host(), &mut exported)
        .unwrap();
    assert_eq!(exported, newer);

    // Exact continuation requires the earlier clock, including subsecond phase.
    pair.native.restore_rtc(&clock).unwrap();
    pair.session
        .restore_rtc(&mut pair.exported.host(), &clock)
        .unwrap();
    pair.run(45);
    assert_eq!(pair.native.capture_state().unwrap(), end);
    assert_eq!(pair.native.rtc().unwrap(), newer);
    pair.session
        .read_rtc(&mut pair.exported.host(), &mut exported)
        .unwrap();
    assert_eq!(exported, newer);
}

fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

#[test]
fn mbc3_default_offline_catch_up() {
    isolated_child("mbc3_default_offline_catch_up", || {
        // Timer + RAM + battery. This guest exercises RAM without touching the clock.
        let mut pair = Pair::open(&support::working_rom(0x10, 3), "parity-offline");
        let mut clock = [0_u8; 16];
        let before = unix_seconds();
        let saved = before - 3_723; // 01:02:03 offline
        let bytes = saved.to_le_bytes();
        clock[10..14].copy_from_slice(&bytes[..4]);
        clock[15] = 0x80 | (bytes[4] & 0x7f);
        pair.native.restore_rtc(&clock).unwrap();
        pair.session
            .restore_rtc(&mut pair.exported.host(), &clock)
            .unwrap();

        // The second frame must not charge the offline interval again.
        for _ in 0..2 {
            pair.step();
            let native = pair.native.rtc().unwrap();
            let mut exported = [0; 16];
            pair.session
                .read_rtc(&mut pair.exported.host(), &mut exported)
                .unwrap();
            let after = unix_seconds();
            // The two hosts may sample different seconds. Each clock must
            // have advanced exactly to its own newly persisted timestamp.
            for (host, rtc) in [("native", native.as_slice()), ("export", &exported)] {
                assert_ne!(rtc[15] & 0x80, 0, "{host}: missing timestamp");
                let low = u32::from_le_bytes(rtc[10..14].try_into().unwrap());
                let stamp = u64::from(low) | (u64::from(rtc[15] & 0x7f) << 32);
                assert!(
                    (before..=after).contains(&stamp),
                    "{host}: {stamp} outside {before}..={after}"
                );
                let elapsed = stamp - saved;
                assert_eq!(
                    &rtc[..3],
                    &[
                        (elapsed % 60) as u8,
                        (elapsed / 60 % 60) as u8,
                        (elapsed / 3600) as u8
                    ],
                    "{host}: offline catch-up at frame {}",
                    pair.frame
                );
            }
        }
    });
}

#[test]
fn exported_core_matches_native_frame_by_frame() {
    let rom = support::working_rom(0x13, 3);
    let mut pair = Pair::open(&rom, "parity-working");
    pair.run(90);
    // Active-low $FF00 bytes for actions, directions, both and neither.
    // Keep these independent of the core's button masks and row logic.
    let released = [0xDF, 0xEF, 0xCF, 0xFF];
    pair.check_input(&[], released);
    for (button, id, expected) in [
        (Button::A, 8, [0xDE, 0xEF, 0xCE, 0xFF]),
        (Button::B, 0, [0xDD, 0xEF, 0xCD, 0xFF]),
        (Button::Select, 2, [0xDB, 0xEF, 0xCB, 0xFF]),
        (Button::Start, 3, [0xD7, 0xEF, 0xC7, 0xFF]),
        (Button::Right, 7, [0xDF, 0xEE, 0xCE, 0xFF]),
        (Button::Left, 6, [0xDF, 0xED, 0xCD, 0xFF]),
        (Button::Up, 4, [0xDF, 0xEB, 0xCB, 0xFF]),
        (Button::Down, 5, [0xDF, 0xE7, 0xC7, 0xFF]),
    ] {
        pair.check_input(&[(button, id)], expected);
        pair.check_input(&[(button, id)], expected); // held
        pair.check_input(&[], released);
    }
    pair.check_input(&[(Button::A, 8), (Button::Up, 4)], [0xDE, 0xEB, 0xCA, 0xFF]);
    pair.check_input(&[(Button::Up, 4)], [0xDF, 0xEB, 0xCB, 0xFF]);
    // Both direction pairs cancel; X and Y pulse A and B together.
    pair.check_input(
        &[
            (Button::X, 9),
            (Button::Y, 1),
            (Button::Up, 4),
            (Button::Down, 5),
            (Button::Left, 6),
            (Button::Right, 7),
        ],
        [0xDC, 0xEF, 0xCC, 0xFF],
    );
    let turbo = &[(Button::X, 9), (Button::Y, 1)];
    pair.check_input(turbo, [0xDC, 0xEF, 0xCC, 0xFF]);
    let mid_pulse = pair.native.capture_state().unwrap();
    pair.check_input(turbo, released);
    pair.check_input(turbo, released);
    pair.native.restore_state(&mid_pulse).unwrap();
    pair.session
        .restore_state(&mut pair.exported.host(), &mid_pulse)
        .unwrap();
    pair.check_input(turbo, released);
    pair.check_input(turbo, released);
    pair.check_input(turbo, [0xDC, 0xEF, 0xCC, 0xFF]);
    pair.check_input(&[], released);
    pair.run(150);
    assert!(
        pair.frame >= 240,
        "a meaningful number of frames must have been compared"
    );

    // The same point in the same game has the same machine image, and an
    // image taken by one core resumes in the other.
    let exported_state = pair
        .session
        .capture_state(&mut pair.exported.host())
        .unwrap();
    let native_state = pair.native.capture_state().unwrap();
    assert_eq!(exported_state.len(), native_state.len());
    assert_eq!(exported_state, native_state);
    pair.run(40);
    pair.native.restore_state(&exported_state).unwrap();
    pair.session
        .restore_state(&mut pair.exported.host(), &native_state)
        .unwrap();
    pair.check_ram();
    pair.run(60);

    // Battery RAM seen by both cores after the game has written to it.
    let native_battery = pair.native.save_ram().unwrap();
    assert_eq!(native_battery[2 * 8192], 0xAB);
    let mut exported_battery = vec![0; native_battery.len()];
    pair.session
        .read_save_ram(&mut pair.exported.host(), &mut exported_battery)
        .unwrap();
    assert_eq!(exported_battery, native_battery);

    // Reset returns both machines to the same starting point.
    pair.native.reset().unwrap();
    pair.session.reset(&mut pair.exported.host()).unwrap();
    pair.check_ram();
    pair.run(120);

    // A live option change rebuilds the machine, but the exporter pinned
    // the DMG memory layout before the first frame.
    let key = retroflux_gb::MODEL_OPTION;
    pair.native.session_mut().set_option(key, "CGB").unwrap();
    pair.session.set_option(key, "CGB").unwrap();
    pair.step();
    assert_eq!(pair.native.session().system_ram().len(), 8192);
    assert_eq!(pair.native.session().video_ram().len(), 8192);
}

/// The loader admits one libretro core per process, so every game gets a
/// child run of this test binary.
#[test]
#[ignore = "needs the sample ROMs under $RETROFLUX_GB_ROMS"]
fn exported_core_matches_native_on_the_sample() {
    let names = support::sample_names();
    assert!(
        names.len() >= 15,
        "the sample must be present; see tests/smoke-games.txt"
    );
    for name in &names {
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "exported_core_matches_native_on_one_game",
                "--ignored",
                "--nocapture",
            ])
            .env(GAME_ENV, name)
            .output()
            .expect("run the per-game parity test");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success(),
            "{name} failed:\n{stdout}{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let expected = format!("parity: {name} matches for {FRAMES} frames");
        assert!(
            stdout.contains(&expected),
            "{name}: {expected} not reported"
        );
    }
}

#[test]
#[ignore = "driven by exported_core_matches_native_on_the_sample"]
fn exported_core_matches_native_on_one_game() {
    let Some(name) = std::env::var_os(GAME_ENV) else {
        return;
    };
    let name = name.to_string_lossy().into_owned();
    let rom = support::sample_rom(&name);
    let mut pair = Pair::open(&rom, "parity-sample");
    pair.run(FRAMES);
    println!("parity: {name} matches for {FRAMES} frames");
}

#[test]
fn host_battery_survives_cross_restore_and_reset() {
    isolated_child("host_battery_survives_cross_restore_and_reset", || {
        use retroflux_compare::{
            Channel,
            parity::{Parity, buttons},
        };
        use retroflux_sdk::NativeSession;

        let temp = TestDir::new("battery-parity");
        let content = temp.0.join("game.gb");
        let rom = support::working_rom(0x13, 3);
        fs::write(&content, &rom).unwrap();
        let directories = Directories {
            system: temp.0.join("system"),
            save: temp.0.join("save"),
        };
        let native = NativeSession::<retroflux_gb::GameBoy>::load(Content::Bytes(&rom)).unwrap();
        #[expect(unsafe_code, reason = "Library loading requires an unsafe FFI call")]
        // SAFETY: This child loads only the workspace's freshly built export.
        let core = unsafe { LibretroCore::open(support::core_library()) }.unwrap();
        let mut pair =
            Parity::start(native, |host| core.start(host, Some(&content), directories)).unwrap();
        pair.step(buttons(&[])).unwrap();
        let checkpoint = pair.checkpoint().unwrap();
        let mut save = pair.battery().unwrap();
        assert_eq!(save[2 * 8192], 0xab);
        save[8192] = 0x6d; // sampled into VRAM by the guest, not a dead save byte
        pair.restore_battery(&save).unwrap();
        let input = buttons(&[(0, Button::A)]);
        pair.step(input).unwrap();
        let expected = pair.checkpoint().unwrap();
        let after_press = pair.battery().unwrap();
        assert_eq!(&after_press[8192..8197], &[0x6d, 0xde, 0xef, 0xce, 0xff]);
        pair.restore(&checkpoint).unwrap();
        assert_eq!(pair.battery().unwrap(), after_press);
        pair.step(input).unwrap();
        assert_eq!(pair.checkpoint().unwrap(), expected);
        let vram = pair
            .memory(Channel::Vram, |s, h| {
                s.read_memory(h, MemoryRegion::VideoRam)
            })
            .unwrap();
        assert_eq!(vram[1], 0x6d);
        pair.reset(|s, h| s.reset(h)).unwrap();
        assert_eq!(pair.battery().unwrap(), after_press);
        pair.step(buttons(&[])).unwrap();
        assert_eq!(pair.battery().unwrap(), save);
        pair.close(|s, h| s.close(h)).unwrap();
    });
}
