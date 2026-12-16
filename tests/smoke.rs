//! Playability gate: every game in [`SMOKE_GAMES`] boots and runs for 600
//! frames through the native core. ROMs come from the host's No-Intro sets
//! under `$RETROFLUX_GB_ROMS` (default `~/Desktop`); nothing is committed.

use std::{collections::HashSet, fs, io::Read, path::PathBuf};

use retroflux_gb::{DOTS_PER_FRAME, GameBoy, model::ModelPreference};

/// Frames each game gets: ten seconds, enough for a boot screen and a logo.
const FRAMES: u32 = 600;

/// A line of the sample: the ROM's BLAKE3 digest and the zip holding it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Sample {
    digest: &'static str,
    zip: &'static str,
}

fn sample() -> impl Iterator<Item = Sample> {
    include_str!("smoke-games.txt").lines().filter_map(|line| {
        line.trim()
            .strip_prefix('#')
            .is_none()
            .then(|| line.trim())
            .filter(|line| !line.is_empty())
            .map(|line| {
                let (digest, zip) = line.split_once("  ").expect("digest and zip");
                Sample { digest, zip }
            })
    })
}

fn rom_root() -> PathBuf {
    std::env::var_os("RETROFLUX_GB_ROMS").map_or_else(
        || PathBuf::from(std::env::var_os("HOME").expect("HOME")).join("Desktop"),
        PathBuf::from,
    )
}

fn load(sample: Sample) -> Vec<u8> {
    let path = rom_root().join(sample.zip);
    let file = fs::File::open(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut archive = zip::ZipArchive::new(file).expect("zip archive");
    let mut rom = Vec::new();
    let mut entries = 0;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).expect("zip entry");
        let is_rom = entry
            .name()
            .map(|name| matches!(name.rsplit('.').next(), Some("gb" | "gbc")))
            .unwrap_or(false);
        if entry.is_dir() || !is_rom {
            continue;
        }
        entry.read_to_end(&mut rom).expect("read ROM");
        entries += 1;
    }
    assert_eq!(entries, 1, "{}: expected exactly one ROM", path.display());
    let digest = blake3::hash(&rom).to_hex();
    assert_eq!(
        digest.as_str(),
        sample.digest,
        "{}: unexpected ROM content",
        path.display()
    );
    rom
}

#[test]
fn sample_covers_every_mapper_and_both_models() {
    let lines: Vec<Sample> = sample().collect();
    assert!(lines.len() >= 12, "at least twelve games");
    let digests: HashSet<_> = lines.iter().map(|s| s.digest).collect();
    assert_eq!(digests.len(), lines.len(), "digests are distinct");
    let text = include_str!("smoke-games.txt");
    for needed in ["MBC1", "MBC2", "MBC3", "MBC5", "HuC1", "DMG", "CGB"] {
        assert!(
            text.contains(needed),
            "the sample description names {needed}"
        );
    }
}

#[test]
#[ignore = "mise run verify (needs the Desktop ROM set)"]
fn sample_boots_and_runs_for_600_frames() {
    let mut failures = Vec::new();
    let mut table = Vec::new();
    for entry in sample() {
        let rom = load(entry);
        let name = entry
            .zip
            .rsplit('/')
            .next()
            .unwrap()
            .strip_suffix(".zip")
            .unwrap();
        let mut game_boy = GameBoy::new(&rom, ModelPreference::Auto).expect("load");
        let model = game_boy.model();
        let mapper = game_boy.bus().cartridge.mapper();
        let mut drawn = 0;
        let mut late_drawn = 0;
        let mut late_instructions = 0;
        for frame in 0..FRAMES {
            let before = game_boy.cpu().instructions;
            game_boy.run_cycles(DOTS_PER_FRAME as u32);
            if frame >= FRAMES - 100 {
                late_instructions += game_boy.cpu().instructions - before;
            }
            let lcd = game_boy.bus().ppu.frame();
            let first = lcd[0][0];
            let uniform = lcd.iter().all(|row| row.iter().all(|&c| c == first));
            if !uniform {
                drawn += 1;
                late_drawn += u32::from(frame >= FRAMES / 2);
            }
        }
        // Alive: content in the second half and the CPU still retiring
        // instructions late in the run (not parked in a HALT that never wakes).
        let alive = late_drawn > 0 && late_instructions > 0;
        table.push(format!(
            "{:>6?} {:>8}  drawn {drawn:3} (late {late_drawn:3})  instr {:>9}  {}",
            model,
            format!("{mapper:?}"),
            late_instructions,
            name
        ));
        if !alive {
            failures.push(name.to_string());
        }
    }
    eprintln!("{}", table.join("\n"));
    eprintln!("smoke: {} games, {} failed", table.len(), failures.len());
    assert!(failures.is_empty(), "did not boot and run: {failures:?}");
}
