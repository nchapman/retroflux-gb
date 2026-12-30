//! `mise run bench` runs synthetic cartridges. To measure local games instead:
//! `mise run bench -- game.gb game.gbc` (uncompressed, auto model, no input).
//! `mise run lab:workload | mise run bench -- --workload` replays frozen inputs.
//! One native SDK JSON trial by default. Use --median for five checked runs.

#[path = "support/workload.rs"]
mod inputs;

use inputs::read as read_workload;
use retroflux_core::{Host, Session};
use retroflux_gb::GameBoy;
use retroflux_sdk::{Content, CoreError, Emulator, NativeSession, Step};
use retroflux_test_host::{
    AudioCount, LatestAv, VideoCount,
    bench::{self, Inputs},
};
use retroflux_trace::recording::Frame;
use std::{
    env, fs,
    path::{Path, PathBuf},
    time::Instant,
};

const WARMUP: usize = 12;
const FRAMES: usize = 120;
const REPEATS: usize = 5;
const WINDOW: usize = 30;

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Json,
    JsonWindows,
    Median,
    Trial,
    Windows,
}

fn synthetic(cgb: bool, program: &[u8]) -> Vec<u8> {
    let mut rom = vec![0; 32768];
    rom[0x100..0x100 + program.len()].copy_from_slice(program);
    rom[0x143] = if cgb { 0xc0 } else { 0 };
    rom[0x14d] = rom[0x134..=0x14c]
        .iter()
        .fold(0u8, |sum, byte| sum.wrapping_sub(*byte).wrapping_sub(1));
    rom
}

fn workloads() -> [(&'static str, Vec<u8>); 4] {
    let off = [0xaf, 0xe0, 0x40, 0x76]; // XOR A; LDH (LCDC),A; HALT
    let busy = [0x04, 0xa8, 0x18, 0xfc]; // INC B; XOR B; JR back
    let mut double = vec![0x3e, 1, 0xe0, 0x4d, 0x10, 0]; // arm KEY1; STOP
    double.extend(busy);
    [
        ("DMG HALT LCD off", synthetic(false, &off)),
        ("DMG HALT LCD on", synthetic(false, &[0x76])),
        ("DMG busy", synthetic(false, &busy)),
        ("CGB busy 2x", synthetic(true, &double)),
    ]
}

fn cpu_probe() -> Vec<u8> {
    synthetic(
        false,
        &[
            0x21, 0x00, 0xc0, // LD HL,$C000
            0x06, 0x01, // LD B,1
            0xaf, // XOR A
            0xcb, 0x00, // RLC B
            0x88, // ADC A,B
            0xcb, 0x37, // SWAP A
            0xc6, 0x03, // ADD A,3
            0x77, // LD (HL),A
            0x2c, // INC L (wrap within the WRAM page)
            0x18, 0xf5, // JR back to RLC B
        ],
    )
}

// Historical --windows metric: time complete non-overlapping 30-step blocks
// on a separate fresh session, never perturbing SDK frame timings.
fn blocks(rom: &[u8], inputs: Inputs<'_>) -> Result<u128, CoreError> {
    let mut session = NativeSession::<GameBoy>::load(Content::Bytes(rom))?;
    let mut video = VideoCount::default();
    let mut audio = AudioCount::default();
    let mut av = LatestAv::default();
    let mut step = |mut input: Frame| -> Result<(), CoreError> {
        if session.step(&mut Host {
            input: &mut input,
            video: &mut video,
            audio: &mut audio,
            av: &mut av,
        })? != Step::Continue
        {
            return Err("shutdown during window benchmark".into());
        }
        Ok(())
    };
    let frames = match inputs {
        Inputs::Synthetic { warmup, frames } => {
            for _ in 0..warmup {
                step(Frame::default())?;
            }
            frames
        }
        Inputs::Replay(script) => script.len(),
    };
    let mut slowest = 0;
    for block in 0..frames / WINDOW {
        let start = Instant::now();
        for i in block * WINDOW..(block + 1) * WINDOW {
            step(match inputs {
                Inputs::Synthetic { .. } => Frame::default(),
                Inputs::Replay(script) => script[i],
            })?;
        }
        slowest = slowest.max(start.elapsed().as_nanos());
    }
    Ok(slowest)
}

fn measure(mode: Mode, name: &str, rom: &[u8], inputs: Inputs<'_>) -> Result<u128, CoreError> {
    let run = || bench::run::<GameBoy>(name, Content::Bytes(rom), inputs);
    let first = run()?;
    let frames = first.frames;
    let elapsed = first.elapsed_ns;
    match mode {
        Mode::Json => first.print()?,
        Mode::JsonWindows => {
            let mut report = serde_json::to_value(&first)?;
            report["block_ns"] = serde_json::to_value(blocks(rom, inputs)?)?;
            println!("{report}");
        }
        Mode::Trial | Mode::Windows => {
            let ns = if mode == Mode::Windows {
                blocks(rom, inputs)?
            } else {
                0
            };
            println!("{name}\t{frames}\t{elapsed}\t{}\t{ns}", first.digest);
        }
        Mode::Median => {
            let mut times = [elapsed; REPEATS];
            for time in &mut times[1..] {
                let next = run()?;
                if first.digest != next.digest {
                    return Err(format!("{name} diverged").into());
                }
                *time = next.elapsed_ns;
            }
            times.sort_unstable();
            let median = times[REPEATS / 2];
            let us = median as f64 / frames as f64 / 1000.;
            println!(
                "{name:20} {us:8.2} us/frame  {:8.1} fps  {}",
                1e6 / us,
                first.digest
            );
            return Ok(median);
        }
    }
    Ok(elapsed)
}

fn main() -> Result<(), CoreError> {
    let paths: Vec<_> = env::args_os().skip(1).map(PathBuf::from).collect();
    let (mode, paths) = match paths.first().and_then(|p| p.to_str()) {
        Some("--trial") => (Mode::Trial, &paths[1..]),
        Some("--trial-windows") => (Mode::Windows, &paths[1..]),
        Some("--windows") => (Mode::JsonWindows, &paths[1..]),
        Some("--median") => (Mode::Median, &paths[1..]),
        _ => (Mode::Json, paths.as_slice()),
    };
    let synthetic = Inputs::Synthetic {
        warmup: WARMUP,
        frames: FRAMES,
    };
    if paths.first().is_some_and(|p| p == Path::new("--workload")) {
        if paths.len() != 1 {
            return Err("--workload reads Lab JSON from stdin, not paths".into());
        }
        let mut total = 0;
        let mut frames = 0;
        for route in read_workload(std::io::stdin().lock())? {
            let name = format!("{}/{}", route.suite, route.id);
            let (rom, script) = route.load(inputs::resolve_archive(&route.content_id))?;
            inputs::check_model(GameBoy::load(Content::Bytes(&rom))?.model(), &route.mode)?;
            total += measure(mode, &name, &rom, Inputs::Replay(&script))?;
            frames += script.len();
        }
        if mode == Mode::Median {
            println!(
                "{frames} frames in {:.3} s, {:.2} us/frame",
                total as f64 / 1e9,
                total as f64 / frames as f64 / 1e3
            );
        }
    } else if paths.is_empty() {
        for (name, rom) in workloads() {
            measure(mode, name, &rom, synthetic)?;
        }
        if mode == Mode::Json {
            measure(mode, "DMG CPU CB arithmetic", &cpu_probe(), synthetic)?;
        }
    } else {
        for (index, path) in paths.iter().enumerate() {
            measure(
                mode,
                &format!("local-{}", index + 1),
                &fs::read(path)?,
                synthetic,
            )?;
        }
    }
    Ok(())
}

#[test]
fn workload_rejects_unsupported_or_ambiguous_trials() {
    let case = serde_json::json!({
        "suite": "v1", "id": "buttons", "content": env::temp_dir().join("rom.gb"), "recording": env::temp_dir().join("inputs.rfr"),
        "group":"acceptance", "mode":"dmg", "encoding":"raw", "zip_member":null, "reference_options":{},
        "frames": 3, "content_id": "0".repeat(64), "recording_checksum": "1".repeat(64),
        "candidate_options": []
    });
    let mut data = serde_json::json!({
        "schema": "retroflux.workload.v1", "project": "retroflux-gb", "cases": []
    });
    assert!(read_workload(data.to_string().as_bytes()).is_err());
    data["cases"] = serde_json::json!([case, case]);
    assert!(read_workload(data.to_string().as_bytes()).is_err());
    data["cases"][1]["suite"] = "v2".into();
    assert_eq!(read_workload(data.to_string().as_bytes()).unwrap().len(), 2);
    data["cases"][1]["frames"] = 0.into();
    assert!(read_workload(data.to_string().as_bytes()).is_err());
    data["cases"][1]["frames"] = 3.into();
    data["cases"][1]["candidate_options"] = serde_json::json!(["model=dmg"]);
    assert!(read_workload(data.to_string().as_bytes()).is_err());
    data["cases"][1]["candidate_options"] =
        serde_json::json!(["retroflux_gb_color_correction=Disabled"]);
    assert!(read_workload(data.to_string().as_bytes()).is_ok());
}

#[cfg(test)]
fn identity(bytes: &[u8]) -> String {
    blake3::Hash::from(retroflux_trace::recording::content_id(Some(bytes)).unwrap()).to_string()
}

#[test]
fn shared_cartridge_uses_the_original_name_and_bounded_zstd_decoder() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.gb.zst");
    // printf cartridge | zstd -q -c --stream-size=9
    let frame = b"\x28\xb5\x2f\xfd\x24\x09\x49\x00\x00cartridge\x2d\xa9\x62\xd2";
    std::fs::write(&path, frame).unwrap();
    let id = identity(b"cartridge");
    assert_eq!(
        inputs::resolve_archive(&id)(&path).unwrap(),
        ("test.gb".into(), b"cartridge".to_vec())
    );
    // Only the header: reject 8 MiB + 1 before attempting to read blocks.
    std::fs::write(&path, b"\x28\xb5\x2f\xfd\xa0\x01\x00\x80\x00").unwrap();
    assert_eq!(
        inputs::resolve_archive(&id)(&path).unwrap_err().to_string(),
        "cartridge exceeds 8 MiB"
    );
}

#[test]
fn replay_rejects_ambiguous_archives_instead_of_guessing_a_member() {
    use std::io::Write;
    use zip::{ZipWriter, write::SimpleFileOptions};
    let file = tempfile::NamedTempFile::new().unwrap();
    let mut zip = ZipWriter::new(file.as_file());
    for name in ["first.gb", "second.gb"] {
        zip.start_file(name, SimpleFileOptions::default()).unwrap();
        zip.write_all(b"cartridge").unwrap();
    }
    zip.finish().unwrap();
    assert!(inputs::resolve_archive(&identity(b"cartridge"))(file.path()).is_err());
}

#[test]
fn replay_rejects_oversized_cartridge_entries() {
    use std::io::Write;
    use zip::{ZipWriter, write::SimpleFileOptions};

    let file = tempfile::NamedTempFile::new().unwrap();
    let mut zip = ZipWriter::new(file.as_file());
    zip.start_file("small.gb", SimpleFileOptions::default())
        .unwrap();
    zip.write_all(b"cartridge").unwrap();
    zip.start_file(
        "too-large.gb",
        SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
    )
    .unwrap();
    let large = vec![0; 8 * 1024 * 1024 + 1];
    zip.write_all(&large).unwrap();
    zip.finish().unwrap();
    assert_eq!(
        inputs::resolve_archive(&identity(b"cartridge"))(file.path()).unwrap(),
        ("small.gb".into(), b"cartridge".to_vec())
    );
    assert!(inputs::resolve_archive(&identity(&large))(file.path()).is_err());
}

#[test]
fn replay_samples_player_one_from_the_first_frame_and_checks_the_workload() {
    use retroflux_trace::recording::{FRAME_BYTES, MAGIC, content_id};

    // Select action buttons and copy JOYP to WRAM in a loop.
    let rom = synthetic(
        false,
        &[0x3e, 0x10, 0xe0, 0, 0xf0, 0, 0xea, 0, 0xc0, 0x18, 0xf9],
    );
    let mut movie = MAGIC.to_vec();
    movie.extend(
        blake3::Hasher::new()
            .update(&[1])
            .update(&rom)
            .finalize()
            .as_bytes(),
    );
    for [low, high] in [[0, 1], [1, 0], [0, 0]] {
        // A, B, released
        let mut frame = [0; FRAME_BYTES];
        frame[..2].copy_from_slice(&[low, high]);
        movie.extend(frame);
    }
    let checksum = blake3::hash(&movie);
    movie.extend(checksum.as_bytes());
    let file = tempfile::NamedTempFile::new().unwrap();
    fs::write(file.path(), movie).unwrap();
    let cartridge = tempfile::NamedTempFile::new().unwrap();
    fs::write(cartridge.path(), &rom).unwrap();
    let item = serde_json::json!({
        "group":"acceptance", "mode":"dmg", "encoding":"raw", "zip_member":null, "reference_options":{},
        "suite": "v1", "id": "buttons", "content": cartridge.path(),
        "content_id": blake3::Hash::from(content_id(Some(rom.as_slice())).unwrap()).to_string(),
        "frames": 3, "candidate_options": [], "recording": file.path(),
        "recording_checksum": checksum.to_string(),
    });
    let data = serde_json::json!({
        "schema": "retroflux.workload.v1", "project": "retroflux-gb", "cases": [item]
    });
    let mut route = read_workload(data.to_string().as_bytes())
        .unwrap()
        .remove(0);
    let (_, inputs) = route
        .load(inputs::resolve_archive(&route.content_id))
        .unwrap();
    route.frames += 1;
    assert!(
        route
            .load(inputs::resolve_archive(&route.content_id))
            .is_err()
    );
    route.frames -= 1;
    route.recording_checksum = "0".repeat(64);
    assert!(
        route
            .load(inputs::resolve_archive(&route.content_id))
            .is_err()
    );
    let run = |frames: &[Frame]| {
        bench::run::<GameBoy>("buttons", Content::Bytes(&rom), Inputs::Replay(frames))
            .unwrap()
            .digest
    };
    assert_eq!(run(&inputs), run(&inputs));
    assert_ne!(run(&inputs), run(&[Frame::default(); 3]));
    let mut session = NativeSession::<GameBoy>::load(Content::Bytes(&rom)).unwrap();
    for (mut input, expected) in inputs.into_iter().zip([0x0e, 0x0d, 0x0f]) {
        session
            .step(&mut Host {
                input: &mut input,
                video: &mut VideoCount::default(),
                audio: &mut AudioCount::default(),
                av: &mut LatestAv::default(),
            })
            .unwrap();
        assert_eq!(session.system_ram()[0] & 0x0f, expected);
    }
}

#[test]
fn synthetic_workloads_reach_their_steady_states() {
    let [off, on, busy, double] = workloads().map(|(_, rom)| {
        let mut gb = GameBoy::new(&rom, retroflux_gb::ModelPreference::Auto).unwrap();
        gb.run_cycles(retroflux_gb::DOTS_PER_FRAME as u32);
        gb
    });
    assert!(off.cpu().halted && on.cpu().halted);
    assert_eq!(off.peek_raw(0xff40) & 0x80, 0);
    assert_ne!(on.peek_raw(0xff40) & 0x80, 0);
    assert!(!busy.cpu().halted && !double.cpu().halted);
    assert_ne!(double.peek_raw(0xff4d) & 0x80, 0);
    // Compare steady-state throughput, excluding the initial STOP wait.
    let instructions = |mut gb: GameBoy| {
        let before = gb.cpu().instructions;
        gb.run_cycles(retroflux_gb::DOTS_PER_FRAME as u32);
        gb.cpu().instructions - before
    };
    assert!(instructions(double) > instructions(busy));
}

#[test]
fn cb_arithmetic_keeps_writing_wram() {
    let mut gb = GameBoy::new(&cpu_probe(), retroflux_gb::ModelPreference::Auto).unwrap();
    gb.run_cycles(256);
    assert_eq!(
        [0xc000, 0xc001, 0xc002].map(|addr| gb.peek_raw(addr)),
        [35, 117, 218]
    );
    let sample = |gb: &GameBoy| [0xc000, 0xc080, 0xc0ff].map(|addr| gb.peek_raw(addr));
    gb.run_cycles(retroflux_gb::DOTS_PER_FRAME as u32);
    let before = sample(&gb);
    gb.run_cycles(retroflux_gb::DOTS_PER_FRAME as u32);
    assert!(!gb.cpu().halted);
    assert_ne!(before, sample(&gb));
}
