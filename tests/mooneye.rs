//! Opt-in conformance inputs. Three selections run against the pinned
//! reference: the DMG acceptance cases, the same acceptance cases that are
//! documented for CGB run on a CGB, and the emulator-only mapper tests.
//! Gambatte's outcomes are observations, never expectations for the native
//! core. See PLAN.md for scope and commands.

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

struct Selection {
    /// The selection's short name, for task names and reports.
    name: &'static str,
    /// One line per ROM: the pinned reference's verdict.
    list: &'static str,
    root: &'static str,
    model: Model,
}

const DMG: Selection = Selection {
    name: "dmg",
    list: include_str!("gambatte-dmg.txt"),
    root: "target/mooneye/acceptance",
    model: Model::Dmg,
};
const CGB: Selection = Selection {
    name: "cgb",
    list: include_str!("gambatte-cgb.txt"),
    root: "target/mooneye/acceptance",
    model: Model::Cgb,
};
const MAPPERS: Selection = Selection {
    name: "mappers",
    list: include_str!("gambatte-dmg-mappers.txt"),
    root: "target/mooneye/emulator-only",
    model: Model::Dmg,
};

fn cases(selection: &Selection) -> impl Iterator<Item = (&'static str, ResultCode)> {
    selection.list.lines().map(move |line| {
        let (result, name) = line.split_once(' ').expect("expected verdict and ROM stem");
        let observed = match result {
            "pass" => ResultCode::Pass,
            "fail" => ResultCode::Fail,
            _ => panic!("invalid reference verdict: {line}"),
        };
        (name, observed)
    })
}

fn path(selection: &Selection, name: &str) -> String {
    format!("{}/{name}.gb", selection.root)
}

#[test]
fn the_selections_have_distinct_cases() {
    for (selection, count) in [(&DMG, 66), (&CGB, 53), (&MAPPERS, 28)] {
        let mut names = std::collections::HashSet::new();
        for (name, _) in cases(selection) {
            assert!(
                names.insert(name),
                "{}/{}: duplicate case",
                selection.name,
                name
            );
        }
        assert_eq!(names.len(), count, "{} selection", selection.name);
    }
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
    for selection in [&DMG, &CGB, &MAPPERS] {
        for (name, _) in cases(selection) {
            let rom = fs::read(path(selection, name)).unwrap_or_else(|e| panic!("{name}: {e}"));
            TestHost::<GameBoy>::load(Content::Bytes(&rom))
                .unwrap_or_else(|e| panic!("{name}: {e}"));
            loaded += 1;
        }
    }
    eprintln!("native: {loaded} loaded; no instructions executed");
}

/// Emulated seconds to give one test before declaring no verdict.
const NATIVE_BUDGET_SECONDS: u32 = 20;
/// Bounded runFor calls; `mbc1/bits_ramg` needs about six seconds.
const REFERENCE_BUDGET_FRAMES: &str = "600";

/// Run one cartridge on a fresh machine until it reports a verdict.
fn native_result(rom: &[u8], model: Model) -> ResultCode {
    let mut game_boy =
        GameBoy::new(rom, ModelPreference::Force(model)).unwrap_or_else(|e| panic!("load: {e}"));
    for _ in 0..NATIVE_BUDGET_SECONDS {
        game_boy.run_cycles(4_194_304);
        let verdict = serial_result(&game_boy.serial_output());
        if verdict != ResultCode::NoReport {
            return verdict;
        }
    }
    ResultCode::NoReport
}

fn reference_result(selection: &Selection, name: &str) -> ResultCode {
    let output = Command::new("target/gambatte-reference")
        .arg(path(selection, name))
        .arg(REFERENCE_BUDGET_FRAMES)
        .arg(match selection.model {
            Model::Dmg => "dmg",
            Model::Cgb => "cgb",
        })
        .output()
        .expect("build with mise run mooneye:reference");
    assert!(output.status.success(), "{name}: {}", output.status);
    serial_result(&output.stdout)
}

/// Only these shared failures are still open. Protect the additional native
/// passes too; an improvement should remove the corresponding exception.
fn open_failure(name: &str) -> bool {
    matches!(
        name,
        "interrupts/ie_push"
            | "oam_dma/sources-GS"
            | "ppu/hblank_ly_scx_timing-GS"
            | "ppu/lcdon_timing-GS"
            | "ppu/lcdon_write_timing-GS"
            | "ppu/stat_lyc_onoff"
            | "timer/rapid_toggle"
            | "timer/tima_write_reloading"
            | "timer/tma_write_reloading"
            | "mbc1/multicart_rom_8Mb"
            | "mbc2/ram"
    )
}

fn native_gate(selection: &Selection) {
    let reference_passes = cases(selection)
        .filter(|(_, code)| *code == ResultCode::Pass)
        .count();
    let mut table = Vec::new();
    let mut regressions = Vec::new();
    let mut passed = 0;
    let mut failed = 0;
    let mut no_report = Vec::new();
    for (name, reference) in cases(selection) {
        let rom = fs::read(path(selection, name)).unwrap_or_else(|e| panic!("{name}: {e}"));
        let actual = native_result(&rom, selection.model);
        match actual {
            ResultCode::Pass => passed += 1,
            ResultCode::Fail => failed += 1,
            ResultCode::NoReport => no_report.push(name),
        }
        if actual == ResultCode::NoReport
            || (actual == ResultCode::Fail
                && (reference == ResultCode::Pass || !open_failure(name)))
        {
            regressions.push(name);
        }
        table.push(format!("{reference:>8?} -> {actual:>8?}  {name}",));
    }
    eprintln!("{}", table.join("\n"));
    eprintln!(
        "native {} ({}): {passed} passed, {failed} failed, {} no verdict; reference passes {reference_passes}",
        selection.name,
        match selection.model {
            Model::Dmg => "DMG",
            Model::Cgb => "CGB",
        },
        no_report.len()
    );
    assert!(
        regressions.is_empty(),
        "lost a reference or native pass, or missing a verdict:\n{}",
        regressions.join("\n")
    );
}

/// The baseline check for one selection: the pinned Gambatte still gives
/// the recorded verdict for every case.
fn reference_gate(selection: &Selection) {
    let mut changed = Vec::new();
    let mut passed = 0;
    let mut failed = 0;
    for (name, expected) in cases(selection) {
        let actual = reference_result(selection, name);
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
        "Gambatte {}: {passed} passed, {failed} failed (checking baseline, not conformance)",
        selection.name
    );
    assert!(
        changed.is_empty(),
        "reference drift:\n{}",
        changed.join("\n")
    );
}

#[test]
#[ignore = "mise run mooneye:native (requires fetched ROMs)"]
fn native_dmg() {
    native_gate(&DMG);
}

#[test]
#[ignore = "mise run mooneye:reference (requires pinned sibling Gambatte source)"]
fn reference_dmg() {
    reference_gate(&DMG);
}

#[test]
#[ignore = "mise run mooneye:native (requires fetched ROMs)"]
fn native_cgb() {
    native_gate(&CGB);
}

#[test]
#[ignore = "mise run mooneye:reference (requires pinned sibling Gambatte source)"]
fn reference_cgb() {
    reference_gate(&CGB);
}

#[test]
#[ignore = "mise run mooneye:native (requires fetched ROMs)"]
fn native_mappers() {
    native_gate(&MAPPERS);
}

#[test]
#[ignore = "mise run mooneye:reference (requires pinned sibling Gambatte source)"]
fn reference_mappers() {
    reference_gate(&MAPPERS);
}
