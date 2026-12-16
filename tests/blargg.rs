//! Blargg's Game Boy hardware test ROMs: CPU instruction behaviour and
//! timing, memory access timing, the halt bug, the DMG OAM bug and the DMG
//! and CGB sound units. Each suite is pinned in `tools/fetch-blargg.sh` and
//! runs on a fresh machine of the model it targets. A ROM reports through
//! one of three channels: a status block in cartridge RAM ($A000 is $80
//! while running, then 0 on success or the failing test's number, with
//! $A001-$A003 holding DE B0 61), text on the serial port ending in
//! "Passed" or "Failed #n", or a screen-only verdict on text row 16.
//! See PLAN.md for comparison limits and provenance.

use std::{fs, process::Command};

use retroflux_gb::{GameBoy, model::Model, model::ModelPreference};

mod support;

const FRAME_DOTS: u32 = 70_224;
/// Frames to give a reporting ROM; the slowest, dmg_sound's 03-trigger,
/// needs about a thousand.
const VERDICT_FRAMES: u32 = 8000;
/// Frames after which a screen-only ROM has long since settled.
const SCREEN_FRAMES: u32 = 1200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Verdict {
    Passed,
    Failed(u8),
}

impl Verdict {
    fn passes(self) -> bool {
        self == Verdict::Passed
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Channel {
    CartridgeRam,
    SerialText,
    Screen,
}

struct Suite {
    name: &'static str,
    model: Model,
    channel: Channel,
    /// One line per ROM: the pinned reference's verdict.
    expectations: &'static str,
}

const SUITES: &[Suite] = &[
    Suite {
        name: "dmg_sound",
        model: Model::Dmg,
        channel: Channel::CartridgeRam,
        expectations: include_str!("blargg/dmg_sound.txt"),
    },
    Suite {
        name: "cgb_sound",
        model: Model::Cgb,
        channel: Channel::CartridgeRam,
        expectations: include_str!("blargg/cgb_sound.txt"),
    },
    Suite {
        name: "mem_timing-2",
        model: Model::Dmg,
        channel: Channel::CartridgeRam,
        expectations: include_str!("blargg/mem_timing-2.txt"),
    },
    Suite {
        name: "oam_bug",
        model: Model::Dmg,
        channel: Channel::CartridgeRam,
        expectations: include_str!("blargg/oam_bug.txt"),
    },
    Suite {
        name: "cpu_instrs",
        model: Model::Dmg,
        channel: Channel::SerialText,
        expectations: include_str!("blargg/cpu_instrs.txt"),
    },
    Suite {
        name: "instr_timing",
        model: Model::Dmg,
        channel: Channel::SerialText,
        expectations: include_str!("blargg/instr_timing.txt"),
    },
    Suite {
        name: "mem_timing",
        model: Model::Dmg,
        channel: Channel::SerialText,
        expectations: include_str!("blargg/mem_timing.txt"),
    },
    Suite {
        name: "halt_bug",
        model: Model::Dmg,
        channel: Channel::Screen,
        expectations: include_str!("blargg/halt_bug.txt"),
    },
    Suite {
        name: "interrupt_time",
        model: Model::Cgb,
        channel: Channel::Screen,
        expectations: include_str!("blargg/interrupt_time.txt"),
    },
];

/// A ROM of a suite and whether the pinned reference passes it.
struct Case {
    name: &'static str,
    reference_passes: bool,
}

fn cases(suite: &Suite) -> impl Iterator<Item = Case> + '_ {
    suite.expectations.lines().map(move |line| {
        let (verdict, name) = line.split_once(' ').expect("expected verdict and ROM name");
        let reference_passes = match verdict {
            "pass" => true,
            "fail" => false,
            _ => panic!("invalid reference verdict: {line}"),
        };
        Case {
            name,
            reference_passes,
        }
    })
}

fn path(suite: &str, name: &str) -> String {
    format!("target/blargg/{suite}/{name}")
}

fn frames(channel: Channel) -> u32 {
    match channel {
        Channel::Screen => SCREEN_FRAMES,
        _ => VERDICT_FRAMES,
    }
}

/// The verdict a reporting ROM holds in cartridge RAM, if it has one.
fn cartridge_verdict(peek: impl Fn(u16) -> u8) -> Option<Verdict> {
    if peek(0xA001) != 0xDE || peek(0xA002) != 0xB0 || peek(0xA003) != 0x61 {
        return None;
    }
    match peek(0xA000) {
        0x80 => None,
        0 => Some(Verdict::Passed),
        test => Some(Verdict::Failed(test)),
    }
}

/// The verdict at the end of a ROM's serial output: Blargg's text
/// framework prints "Passed" or "Failed #n" as its final line.
fn serial_verdict(bytes: &[u8]) -> Option<Verdict> {
    let text = String::from_utf8_lossy(bytes);
    text.lines().rev().find_map(|line| {
        let line = line.trim_end_matches('\r');
        if line == "Passed" {
            return Some(Verdict::Passed);
        }
        let failed = line.strip_prefix("Failed")?;
        let code = failed
            .strip_prefix(" #")
            .and_then(|code| code.parse().ok())
            .unwrap_or(0);
        Some(Verdict::Failed(code))
    })
}

/// The reference's verdict for one ROM, from its stdout and stderr.
fn reference_verdict(channel: Channel, stdout: &[u8], stderr: &str) -> Option<Verdict> {
    match channel {
        Channel::CartridgeRam => {
            let line = stderr
                .lines()
                .find_map(|line| line.strip_prefix("blargg-status: "))?;
            match line.trim() {
                "0" => Some(Verdict::Passed),
                "running" => None,
                test => Some(Verdict::Failed(test.parse().expect("failing test number"))),
            }
        }
        Channel::SerialText => serial_verdict(stdout),
        Channel::Screen => screen_verdict(&support::reference_frame(stderr)),
    }
}

/// Both screen-only ROMs print the verdict at y=128. Pin the exact text
/// band, not diagnostic numbers above it. Unknown output is not a verdict.
fn screen_verdict(frame: &[u16]) -> Option<Verdict> {
    const WIDTH: usize = retroflux_gb::ppu::WIDTH;
    let digest = support::digest(&frame[128 * WIDTH..136 * WIDTH]);
    match digest.as_str() {
        // "Passed" in halt_bug's DMG palette and interrupt_time's CGB palette.
        "396f7b4fdb3a365e315685242c0b327df259b2abd971a9e9e5ac862089cfc599"
        | "b4708cd379236fda4cc72029a3d74a35ecf51e92ac7de8bfa7975caf4a2c5fc1" => {
            Some(Verdict::Passed)
        }
        _ => {
            eprintln!("unknown verdict band: {digest}");
            None
        }
    }
}

fn run_reference(path: &str, model: Model, channel: Channel) -> Option<Verdict> {
    let output = Command::new("target/gambatte-reference")
        .arg(path)
        .arg(frames(channel).to_string())
        .arg(match model {
            Model::Dmg => "dmg",
            Model::Cgb => "cgb",
        })
        .output()
        .expect("build with mise run blargg:reference");
    assert!(output.status.success(), "{path}: {}", output.status);
    let stderr = String::from_utf8_lossy(&output.stderr);
    reference_verdict(channel, &output.stdout, &stderr)
}

fn run_native(rom: &[u8], model: Model, channel: Channel) -> Option<Verdict> {
    let mut game_boy = GameBoy::new(rom, ModelPreference::Force(model)).expect("load cartridge");
    for _ in 0..frames(channel) {
        game_boy.run_cycles(FRAME_DOTS);
        let verdict = match channel {
            Channel::CartridgeRam => cartridge_verdict(|address| game_boy.bus().peek(address)),
            Channel::SerialText => serial_verdict(&game_boy.serial_output()),
            Channel::Screen => continue,
        };
        if verdict.is_some() {
            return verdict;
        }
    }
    if channel != Channel::Screen {
        return None;
    }
    screen_verdict(game_boy.bus().ppu.frame().as_flattened())
}

fn gate(reference: bool) {
    let mut failures = Vec::new();
    let mut passed = 0;
    let mut total = 0;
    for suite in SUITES {
        for case in cases(suite) {
            let path = path(suite.name, case.name);
            let rom = fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
            assert!(
                rom[0x143] != 0xC0 || suite.model.is_cgb(),
                "{path} requires CGB"
            );
            let result = if reference {
                run_reference(&path, suite.model, suite.channel)
            } else {
                run_native(&rom, suite.model, suite.channel)
            };
            total += 1;
            passed += usize::from(result == Some(Verdict::Passed));
            let expected = case.reference_passes;
            eprintln!("reference pass={expected} -> {result:?}  {path}");
            // Only the native core may improve on a recorded failure.
            if result.is_none()
                || ((reference || expected) && result.map(Verdict::passes) != Some(expected))
            {
                failures.push(format!("{path}: reference pass={expected}, got {result:?}"));
            }
        }
    }
    let core = if reference { "Gambatte" } else { "native" };
    eprintln!("{core} Blargg: {passed} of {total} passed");
    assert!(failures.is_empty(), "{core}:\n{}", failures.join("\n"));
}

#[test]
#[ignore = "mise run blargg:native (requires fetched ROMs)"]
fn native_blargg() {
    gate(false);
}

#[test]
#[ignore = "mise run blargg:reference (requires pinned sibling Gambatte source)"]
fn reference_blargg() {
    gate(true);
}

#[test]
fn every_suite_lists_distinct_roms() {
    let mut suites = std::collections::HashSet::new();
    assert_eq!(SUITES.len(), 9);
    for suite in SUITES {
        assert!(suites.insert(suite.name), "duplicate suite: {}", suite.name);
        let mut names = std::collections::HashSet::new();
        for case in cases(suite) {
            assert!(
                names.insert(case.name),
                "duplicate ROM: {}/{}",
                suite.name,
                case.name
            );
        }
        assert!(!names.is_empty(), "{}: no ROMs", suite.name);
    }
}

#[test]
fn verdicts_come_from_the_status_block_the_serial_text_or_the_frame() {
    let signature = [0xDE, 0xB0, 0x61];
    let ram = |status: Option<u8>, signed: bool| {
        move |address: u16| match address {
            0xA000 => status.unwrap_or(0x80),
            0xA001..=0xA003 if signed => signature[usize::from(address - 0xA001)],
            _ => 0,
        }
    };
    assert_eq!(cartridge_verdict(ram(None, true)), None, "still running");
    assert_eq!(
        cartridge_verdict(ram(Some(0), false)),
        None,
        "no signature yet"
    );
    assert_eq!(cartridge_verdict(ram(Some(0), true)), Some(Verdict::Passed));
    assert_eq!(
        cartridge_verdict(ram(Some(6), true)),
        Some(Verdict::Failed(6))
    );

    assert_eq!(
        serial_verdict(b"01-special\n\n\nPassed\n"),
        Some(Verdict::Passed)
    );
    assert_eq!(
        serial_verdict(b"instr_timing\n\nFailed #12\n"),
        Some(Verdict::Failed(12))
    );
    assert_eq!(serial_verdict(b"Failed\n"), Some(Verdict::Failed(0)));
    assert_eq!(serial_verdict(b"instr_timing\n\n"), None, "not finished");
    assert_eq!(serial_verdict(b""), None);

    let stderr = "blargg-status: 6\nframe-rgb565: 001ff800\n";
    assert_eq!(
        reference_verdict(Channel::CartridgeRam, b"", stderr),
        Some(Verdict::Failed(6))
    );
    assert_eq!(
        reference_verdict(Channel::SerialText, b"x\nPassed\n", stderr),
        Some(Verdict::Passed)
    );
    assert_eq!(screen_verdict(&[0; 160 * 144]), None);
}
