//! End-to-end gate: the exported cdylib must behave exactly like the native
//! core, frame by frame, on a purpose-built cartridge and on the tracked
//! sample (ROMs under `$RETROFLUX_GB_ROMS`, default `~/Desktop`).

mod support;

use std::{fs, process::Command};

use retroflux_audio::AudioRecorder;
use retroflux_core::{Button, Host, Rtc, SaveRam, SaveState, Step};
use retroflux_input::ScriptedInput;
use retroflux_libretro::{Directories, LibretroCore};
use retroflux_runtime::{AvHistory, run_steps};
use retroflux_sdk::Content;
use retroflux_test_host::TestHost;
use retroflux_video::FrameRecorder;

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
        let mut exported = Capture::default();
        #[allow(unsafe_code)]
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
        Self {
            native,
            exported,
            session,
            frame: 0,
            _directory: temp,
        }
    }

    /// Press a button on both machines for the next frame.
    fn press(&mut self, button: Button) {
        press(&mut self.native.input, button);
        press(&mut self.exported.input, button);
    }

    fn step(&mut self) {
        assert_eq!(self.native.run_frames(1).unwrap(), Step::Continue);
        assert_eq!(
            run_steps(&mut self.session, &mut self.exported.host(), 1).unwrap(),
            Step::Continue
        );
        self.frame += 1;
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

fn press(input: &mut ScriptedInput, button: Button) {
    input.push([((0, button.control()), 1)].into());
}

#[test]
fn exported_core_matches_native_frame_by_frame() {
    let rom = support::working_rom(0x13, 3);
    let mut pair = Pair::open(&rom, "parity-working");
    pair.run(90);
    for button in [Button::A, Button::Start, Button::Right, Button::B] {
        pair.press(button);
        pair.step();
    }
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
    pair.run(120);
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
