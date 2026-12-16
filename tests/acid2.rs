//! Matt Currie's acid2 ROMs are the PPU acceptance tests: each draws a
//! picture that is right only if window handling, object priority and
//! size, flips, tile addressing, LCDC bits and, on CGB, BG-to-OAM
//! priority and VRAM banks all behave. There is no
//! verdict but the picture, so the final frame is compared with the one
//! the pinned Gambatte reference draws, recorded as a BLAKE3 hash of the
//! raw RGB565 frame in `tests/acid2-reference.txt`. See PLAN.md.

use std::{fs, process::Command};

use retroflux_gb::{GameBoy, model::Model, model::ModelPreference};

mod support;

const FRAME_DOTS: u32 = 70_224;
/// The picture is complete and static long before this.
const FRAMES: u32 = 300;

struct Case {
    name: &'static str,
    model: Model,
}

const CASES: &[Case] = &[
    Case {
        name: "dmg-acid2.gb",
        model: Model::Dmg,
    },
    Case {
        name: "cgb-acid2.gbc",
        model: Model::Cgb,
    },
];

/// The reference's raw frames, one `<blake3>  <name>` line each.
const REFERENCE_FRAMES: &str = include_str!("acid2-reference.txt");

fn reference_hash(name: &str) -> Option<&str> {
    REFERENCE_FRAMES
        .lines()
        .filter_map(|line| line.split_once("  "))
        .find(|(_, file)| *file == name)
        .map(|(hash, _)| hash)
}

fn native_frame(rom: &[u8], model: Model) -> Vec<u16> {
    let mut game_boy =
        GameBoy::new(rom, ModelPreference::Force(model)).unwrap_or_else(|e| panic!("load: {e}"));
    for _ in 0..FRAMES {
        game_boy.run_cycles(FRAME_DOTS);
    }
    game_boy
        .bus()
        .ppu
        .frame()
        .iter()
        .flatten()
        .copied()
        .collect()
}

fn reference_frame(rom: &str, model: Model) -> Vec<u16> {
    let output = Command::new("target/gambatte-reference")
        .arg(format!("target/acid2/{rom}"))
        .arg(FRAMES.to_string())
        .arg(match model {
            Model::Dmg => "dmg",
            Model::Cgb => "cgb",
        })
        .output()
        .expect("build with mise run acid2:reference");
    assert!(output.status.success(), "{rom}: {}", output.status);
    let stderr = String::from_utf8_lossy(&output.stderr);
    support::reference_frame(&stderr)
}

fn record(case: &Case) -> String {
    format!(
        "{}  {}",
        support::digest(&reference_frame(case.name, case.model)),
        case.name
    )
}

/// Compare the settled images, not the timing or intermediate frames.
#[test]
#[ignore = "mise run acid2:native (requires fetched ROMs)"]
fn native_acid2() {
    let mut mismatches = Vec::new();
    for case in CASES {
        let rom = fs::read(format!("target/acid2/{}", case.name)).unwrap();
        let frame = native_frame(&rom, case.model);
        let actual = support::digest(&frame);
        let expected = reference_hash(case.name).expect("recorded reference frame");
        if actual != expected {
            mismatches.push(format!("{}: expected {expected}, got {actual}", case.name));
        }
    }
    eprintln!(
        "native acid2: {} of {} match the reference",
        CASES.len() - mismatches.len(),
        CASES.len()
    );
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
}

/// The baseline check: the pinned Gambatte still draws the recorded
/// frames. Review any drift before updating the pinned digests.
#[test]
#[ignore = "mise run acid2:reference (requires pinned sibling Gambatte source)"]
fn reference_acid2() {
    let recorded: Vec<String> = CASES.iter().map(record).collect();
    let changed: Vec<String> = recorded
        .iter()
        .filter(|line| {
            !REFERENCE_FRAMES
                .lines()
                .any(|pinned| pinned == line.as_str())
        })
        .cloned()
        .collect();
    eprintln!(
        "Gambatte acid2: {} of {} recorded frames reproduced",
        CASES.len() - changed.len(),
        CASES.len()
    );
    assert!(
        changed.is_empty(),
        "reference drift:\n{}",
        changed.join("\n")
    );
}

#[test]
fn every_case_has_a_recorded_reference_frame() {
    for case in CASES {
        let hash = reference_hash(case.name).expect("recorded reference frame");
        assert_eq!(hash.len(), 64, "{}: blake3 hex", case.name);
    }
}
