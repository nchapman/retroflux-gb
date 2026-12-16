//! Opt-in conformance inputs. Gambatte's outcomes are observations, never
//! expectations for the native core. See PLAN.md for scope and commands.

use std::{fs, process::Command};

use retroflux_gb::{GameBoy, model::Model, model::ModelPreference};
use retroflux_sdk::Content;
use retroflux_test_host::TestHost;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ResultCode {
    Pass,
    Fail,
    NoReport,
}

fn serial_result(bytes: &[u8]) -> ResultCode {
    // Some tests exercise serial before reporting (e.g. boot_sclk_align).
    // Only the final six bytes of the bounded run carry the verdict.
    match bytes {
        [.., 3, 5, 8, 13, 21, 34] => ResultCode::Pass,
        [.., 0x42, 0x42, 0x42, 0x42, 0x42, 0x42] => ResultCode::Fail,
        _ => ResultCode::NoReport,
    }
}

fn dmg_cases() -> impl Iterator<Item = (&'static str, ResultCode)> {
    include_str!("gambatte-dmg.txt").lines().map(|line| {
        let (result, name) = line.split_once(' ').expect("expected verdict and ROM stem");
        let observed = match result {
            "pass" => ResultCode::Pass,
            "fail" => ResultCode::Fail,
            _ => panic!("invalid reference verdict: {line}"),
        };
        (name, observed)
    })
}

fn path(name: &str) -> String {
    format!("target/mooneye/acceptance/{name}.gb")
}

#[test]
fn pinned_selection_has_66_distinct_cases() {
    let mut names = std::collections::HashSet::new();
    for (name, _) in dmg_cases() {
        assert!(names.insert(name), "duplicate case: {name}");
    }
    assert_eq!(names.len(), 66);
}

#[test]
fn serial_reports_require_complete_terminal_sequences() {
    assert_eq!(serial_result(&[0, 3, 5, 8, 13, 21, 34]), ResultCode::Pass);
    assert_eq!(serial_result(&[0x42; 6]), ResultCode::Fail);
    for bytes in [&[][..], &[0x42; 5], &[3, 5, 8, 13, 21, 34, 0]] {
        assert_eq!(serial_result(bytes), ResultCode::NoReport);
    }
}

#[test]
#[ignore = "mise run mooneye:load (loader only, not conformance)"]
fn native_load() {
    let mut loaded = 0;
    for (name, _) in dmg_cases() {
        let rom = fs::read(path(name)).unwrap_or_else(|e| panic!("{name}: {e}"));
        let result = TestHost::<GameBoy>::load(Content::Bytes(&rom));
        result.unwrap_or_else(|e| panic!("{name}: {e}"));
        loaded += 1;
    }
    assert_eq!(loaded, 66);
    eprintln!("native: {loaded} loaded; no instructions executed");
}

/// Emulated seconds to give one test before declaring no verdict.
const NATIVE_BUDGET_SECONDS: u32 = 20;

/// Run one cartridge on a fresh DMG until it reports a verdict.
fn native_result(rom: &[u8]) -> ResultCode {
    let mut game_boy = GameBoy::new(rom, ModelPreference::Force(Model::Dmg))
        .unwrap_or_else(|e| panic!("load: {e}"));
    for _ in 0..NATIVE_BUDGET_SECONDS {
        game_boy.run_cycles(4_194_304);
        let verdict = serial_result(&game_boy.serial_output());
        if verdict != ResultCode::NoReport {
            return verdict;
        }
    }
    ResultCode::NoReport
}

/// The capability gate: every case the pinned Gambatte reference passes must
/// pass natively. Failures the reference also has are reported, not asserted.
#[test]
#[ignore = "mise run mooneye:native (requires fetched ROMs)"]
fn native_dmg() {
    let mut table = Vec::new();
    let mut regressions = Vec::new();
    let mut passed = 0;
    let mut failed = 0;
    let mut no_report = Vec::new();
    for (name, reference) in dmg_cases() {
        let rom = fs::read(path(name)).unwrap_or_else(|e| panic!("{name}: {e}"));
        let actual = native_result(&rom);
        match actual {
            ResultCode::Pass => passed += 1,
            ResultCode::Fail => failed += 1,
            ResultCode::NoReport => no_report.push(name),
        }
        if reference == ResultCode::Pass && actual != ResultCode::Pass {
            regressions.push(name);
        }
        table.push(format!("{:>8?} -> {:>8?}  {name}", reference, actual));
    }
    eprintln!("{}", table.join("\n"));
    eprintln!(
        "native DMG: {passed} passed, {failed} failed, {} no verdict; reference passes 40",
        no_report.len()
    );
    assert!(
        regressions.is_empty(),
        "cases the reference passes but the native core does not:\n{}",
        regressions.join("\n")
    );
}

#[test]
#[ignore = "mise run mooneye:reference (requires pinned sibling Gambatte source)"]
fn reference_dmg() {
    let mut changed = Vec::new();
    let mut passed = 0;
    let mut failed = 0;
    for (name, expected) in dmg_cases() {
        let output = Command::new("target/gambatte-reference")
            .arg(path(name))
            .output()
            .expect("build with mise run mooneye:reference");
        assert!(output.status.success(), "{name}: {}", output.status);
        let actual = serial_result(&output.stdout);
        match actual {
            ResultCode::Pass => passed += 1,
            ResultCode::Fail => failed += 1,
            ResultCode::NoReport => eprintln!("no verdict within budget: {name}"),
        }
        if actual != expected {
            changed.push(format!("{name}: {expected:?} -> {actual:?}"));
        }
    }
    eprintln!(
        "Gambatte DMG: {passed} passed, {failed} failed (checking baseline, not conformance)"
    );
    assert!(
        changed.is_empty(),
        "reference drift:\n{}",
        changed.join("\n")
    );
}
