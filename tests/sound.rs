//! Opt-in audio conformance inputs: Blargg's dmg_sound ROMs, which check
//! the register read masks, length counters, triggers, the sweep unit and
//! wave RAM access against a DMG. A ROM reports into cartridge RAM: $A000
//! is $80 while running, then 0 on success or the failing test's number,
//! with $A001-$A003 holding DE B0 61 as a signature and the text from
//! $A004. Gambatte's outcomes are observations, never expectations for the
//! native core. See PLAN.md for scope and commands.

use std::{fs, process::Command};

use retroflux_gb::{GameBoy, model::Model, model::ModelPreference};

/// A Blargg test ROM's verdict: $A000 once the signature is present.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Verdict {
    Passed,
    Failed(u8),
    Running,
}

/// Dots in one video frame; the native core is advanced frame by frame
/// so a stuck ROM still reaches the budget.
const FRAME_DOTS: u32 = 70_224;
/// Emulated seconds to give one ROM before declaring no verdict; the
/// slowest ROM of the suite, 03-trigger, needs sixteen.
const NATIVE_BUDGET_SECONDS: u32 = 40;
/// Frames the reference runner may take; it stops as soon as a ROM reports.
const REFERENCE_BUDGET_FRAMES: &str = "2400";

fn dmg_sound_cases() -> impl Iterator<Item = (&'static str, Verdict)> {
    include_str!("gambatte-dmg-sound.txt").lines().map(|line| {
        let (verdict, name) = line.split_once(' ').expect("expected verdict and ROM name");
        assert_eq!(verdict, "pass", "invalid reference verdict: {line}");
        (name, Verdict::Passed)
    })
}

fn path(name: &str) -> String {
    format!("target/blargg/{name}")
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

/// The verdict from the reference runner's stderr, or `None` while the
/// ROM has not reported within its budget.
fn reference_verdict(stderr: &str) -> Option<Verdict> {
    let line = stderr
        .lines()
        .find_map(|line| line.strip_prefix("blargg-status: "))?;
    match line.trim() {
        "0" => Some(Verdict::Passed),
        "running" => None,
        test => Some(Verdict::Failed(test.parse().expect("failing test number"))),
    }
}

/// The text a reporting ROM wrote after its status byte.
fn cartridge_text(peek: impl Fn(u16) -> u8) -> String {
    (0xA004..0xAFFF)
        .map(peek)
        .take_while(|&byte| byte != 0)
        .map(|byte| byte as char)
        .collect()
}

#[test]
fn pinned_selection_has_12_distinct_roms() {
    let mut names = std::collections::HashSet::new();
    for (name, _) in dmg_sound_cases() {
        assert!(names.insert(name), "duplicate ROM: {name}");
    }
    assert_eq!(names.len(), 12);
}

#[test]
fn verdicts_require_the_signature_and_a_final_status() {
    let signature = [0xDE, 0xB0, 0x61];
    let ram = |status: Option<u8>, signed: bool| {
        move |address: u16| match address {
            0xA000 => status.unwrap_or(0x80),
            0xA001..=0xA003 if signed => signature[usize::from(address - 0xA001)],
            0xA004 => b'P',
            0xA005 => 0,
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
    assert_eq!(cartridge_text(ram(Some(0), true)), "P");
}

#[test]
fn reference_verdicts_come_from_the_status_line() {
    assert_eq!(
        reference_verdict("blargg-status: 0\nblargg-text: 01-registers\nPassed\n"),
        Some(Verdict::Passed)
    );
    assert_eq!(
        reference_verdict("blargg-status: 6\n"),
        Some(Verdict::Failed(6))
    );
    assert_eq!(reference_verdict("blargg-status: running\n"), None);
    assert_eq!(reference_verdict(""), None);
}

/// Run one cartridge on a fresh DMG until it reports a verdict.
fn native_verdict(rom: &[u8]) -> (Verdict, String) {
    let mut game_boy = GameBoy::new(rom, ModelPreference::Force(Model::Dmg))
        .unwrap_or_else(|e| panic!("load: {e}"));
    let frames = NATIVE_BUDGET_SECONDS * 4_194_304 / FRAME_DOTS;
    for _ in 0..frames {
        game_boy.run_cycles(FRAME_DOTS);
        if let Some(verdict) = cartridge_verdict(|address| game_boy.bus().peek(address)) {
            let text = cartridge_text(|address| game_boy.bus().peek(address));
            return (verdict, text);
        }
    }
    (Verdict::Running, String::new())
}

/// The audio capability gate: every dmg_sound ROM the pinned Gambatte
/// reference passes must pass natively.
#[test]
#[ignore = "mise run sound:native (requires fetched ROMs)"]
fn native_dmg_sound() {
    let mut table = Vec::new();
    let mut regressions = Vec::new();
    let mut passed = 0;
    for (name, reference) in dmg_sound_cases() {
        let rom = fs::read(path(name)).unwrap_or_else(|e| panic!("{name}: {e}"));
        let (actual, text) = native_verdict(&rom);
        if actual == Verdict::Passed {
            passed += 1;
        }
        if reference == Verdict::Passed && actual != Verdict::Passed {
            regressions.push(format!("{name}: {actual:?}\n{text}"));
        }
        table.push(format!("{reference:>9?} -> {actual:>9?}  {name}"));
    }
    eprintln!("{}", table.join("\n"));
    eprintln!("native DMG: {passed} passed of 12; reference passes 12");
    assert!(
        regressions.is_empty(),
        "ROMs the reference passes but the native core does not:\n{}",
        regressions.join("\n")
    );
}

/// The baseline check: the pinned Gambatte still passes every ROM.
#[test]
#[ignore = "mise run sound:reference (requires pinned sibling Gambatte source)"]
fn reference_dmg_sound() {
    let mut changed = Vec::new();
    let mut passed = 0;
    for (name, expected) in dmg_sound_cases() {
        let output = Command::new("target/gambatte-reference")
            .arg(path(name))
            .arg(REFERENCE_BUDGET_FRAMES)
            .output()
            .expect("build with mise run sound:reference");
        assert!(output.status.success(), "{name}: {}", output.status);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let actual = reference_verdict(&stderr).unwrap_or(Verdict::Running);
        if actual == Verdict::Passed {
            passed += 1;
        }
        if actual != expected {
            changed.push(format!("{name}: {expected:?} -> {actual:?}\n{stderr}"));
        }
    }
    eprintln!("Gambatte DMG: {passed} passed of 12 (checking baseline, not conformance)");
    assert!(
        changed.is_empty(),
        "reference drift:\n{}",
        changed.join("\n")
    );
}
