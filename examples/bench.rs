//! `mise run bench` runs synthetic cartridges. To measure local games instead:
//! `mise run bench -- game.gb game.gbc` (uncompressed, auto model, no input).
//! `mise run lab:workload | mise run bench -- --workload` replays frozen inputs.
//! Only SDK frame execution including host A/V recording is timed. Compare
//! digests before comparing timings on the same machine and build profile.

use std::{
    env, fs,
    io::Read,
    path::{Path, PathBuf},
    time::Instant,
};

use retroflux_gb::GameBoy;
use retroflux_sdk::{Button, Content, CoreError, Joypad, Step};
use retroflux_test_host::TestHost;
use retroflux_trace::recording::{Replay, content_id};
use serde::Deserialize;

const WARMUP: usize = 12;
const FRAMES: usize = 120;
const REPEATS: usize = 5;
const WINDOW: usize = 30;

#[derive(Clone, Copy, PartialEq)]
enum Mode {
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

fn queue_inputs(host: &mut TestHost<GameBoy>, inputs: &[Joypad]) {
    for pad in inputs {
        host.input.push(
            Button::ALL
                .into_iter()
                .filter(|&b| pad.pressed(b))
                .map(|b| ((0, b.control()), 1))
                .collect(),
        );
    }
}

fn bench(mode: Mode, name: &str, rom: &[u8], inputs: &[Joypad]) -> Result<f64, CoreError> {
    let (warmup, frames) = if inputs.is_empty() {
        (WARMUP, FRAMES)
    } else {
        (0, inputs.len())
    };
    let mut times = [0.0; REPEATS];
    let mut expected = None;
    for time in &mut times {
        let mut host = TestHost::<GameBoy>::load(Content::Bytes(rom))?;
        queue_inputs(&mut host, inputs);
        if warmup != 0 {
            assert_eq!(host.run_frames(warmup)?, Step::Continue);
        }

        let mut slowest_ns = 0;
        let start = Instant::now();
        let step = if mode == Mode::Windows {
            for _ in 0..frames / WINDOW {
                let window = Instant::now();
                assert_eq!(host.run_frames(WINDOW)?, Step::Continue);
                slowest_ns = slowest_ns.max(window.elapsed().as_nanos());
            }
            if !frames.is_multiple_of(WINDOW) {
                host.run_frames(frames % WINDOW)?
            } else {
                Step::Continue
            }
        } else {
            host.run_frames(frames)?
        };
        let elapsed = start.elapsed();
        assert_eq!(step, Step::Continue);
        *time = elapsed.as_secs_f64();
        assert_eq!(host.video.presentations(), warmup + frames);
        let mut hash = blake3::Hasher::new();
        hash.update(&host.capture_state()?);
        hash.update(host.video.last_frame().unwrap().data);
        for sample in host.audio.samples() {
            hash.update(&sample.left.to_le_bytes());
            hash.update(&sample.right.to_le_bytes());
        }
        let digest = hash.finalize();
        if mode != Mode::Median {
            // One TSV row per workload for tools/bench_compare.py. Never truncate the digest.
            println!(
                "{name}\t{frames}\t{}\t{digest}\t{slowest_ns}",
                elapsed.as_nanos()
            );
            return Ok(*time);
        }
        assert_eq!(*expected.get_or_insert(digest), digest, "{name} diverged");
    }
    times.sort_unstable_by(f64::total_cmp);
    let seconds = times[REPEATS / 2] / frames as f64;
    println!(
        "{name:20} {:8.2} us/frame  {:8.1} fps  {:.16}",
        seconds * 1e6,
        1.0 / seconds,
        expected.unwrap().to_hex(),
    );
    Ok(times[REPEATS / 2])
}

#[derive(Deserialize)]
struct Workload {
    schema: String,
    project: String,
    cases: Vec<Route>,
}

#[derive(Deserialize)]
struct Route {
    suite: String,
    id: String,
    content: PathBuf,
    zip_member: Option<String>,
    content_id: String,
    recording: PathBuf,
    recording_checksum: String,
    frames: u64,
    candidate_options: Vec<String>,
}

fn read_workload(reader: impl Read) -> Result<Vec<Route>, CoreError> {
    let workload: Workload = serde_json::from_reader(reader)?;
    if workload.schema != "retroflux.workload.v1"
        || workload.project != "retroflux-gb"
        || workload.cases.is_empty()
    {
        return Err("expected a nonempty retroflux-gb workload from Lab".into());
    }
    let mut seen = std::collections::HashSet::new();
    for case in &workload.cases {
        if case.frames == 0 {
            return Err("workload routes must have at least one recorded frame".into());
        }
        if !case.candidate_options.is_empty() {
            return Err("native benchmark requires default candidate options".into());
        }
        // Keep the suite/case key unambiguous in paired benchmark TSV rows.
        if [&case.suite, &case.id]
            .iter()
            .any(|s| s.is_empty() || s.contains(['/', '\t', '\n', '\r']))
            || !seen.insert((&case.suite, &case.id))
        {
            return Err("invalid or duplicate workload key".into());
        }
    }
    Ok(workload.cases)
}

fn cartridge(path: &Path, member: Option<&str>) -> Result<Vec<u8>, CoreError> {
    // Limit actual decompressed bytes, not just the ZIP header. Even
    // the largest MBC5 cartridge addresses 512 banks of 16 KiB.
    const MAX_ROM_BYTES: usize = 512 * 16 * 1024;
    let file = fs::File::open(path)?;
    let mut rom = Vec::new();
    let limit = MAX_ROM_BYTES as u64 + 1;
    if let Some(name) = member {
        let mut archive = zip::ZipArchive::new(file)?;
        if archive.has_duplicate_names() {
            return Err("ambiguous cartridge archive".into());
        }
        archive.by_name(name)?.take(limit).read_to_end(&mut rom)?;
    } else {
        file.take(limit).read_to_end(&mut rom)?;
    }
    if rom.len() > MAX_ROM_BYTES {
        return Err("replay cartridge exceeds 8 MiB".into());
    }
    Ok(rom)
}

fn read_inputs(rom: &[u8], route: &Route) -> Result<Vec<Joypad>, CoreError> {
    // Lab verified the frozen lock. Recheck the actual bytes opened for this trial.
    let mut replay = Replay::open(&route.recording)?;
    let id = content_id(Some(rom))?;
    replay.check_content(id)?;
    if id != *blake3::Hash::from_hex(&route.content_id)?.as_bytes()
        || replay.checksum != *blake3::Hash::from_hex(&route.recording_checksum)?.as_bytes()
        || replay.frames != route.frames
    {
        return Err("inputs do not match the exported workload".into());
    }
    let mut inputs = Vec::new();
    for _ in 0..replay.frames {
        let frame = replay.read_frame()?;
        inputs.push(Joypad(u16::from_le_bytes([frame[0], frame[1]])));
    }
    Ok(inputs)
}

fn main() -> Result<(), CoreError> {
    let paths: Vec<_> = env::args_os().skip(1).map(PathBuf::from).collect();
    let (mode, paths) = match paths.first().and_then(|p| p.to_str()) {
        Some("--trial") => (Mode::Trial, &paths[1..]),
        Some("--trial-windows") => (Mode::Windows, &paths[1..]),
        _ => (Mode::Median, paths.as_slice()),
    };
    if paths.first().is_some_and(|p| p == Path::new("--workload")) {
        if paths.len() != 1 {
            return Err("--workload reads Lab JSON from stdin, not paths".into());
        }
        let routes = read_workload(std::io::stdin().lock())?;
        if mode == Mode::Median {
            println!("SDK A/V: median of {REPEATS} complete replays from power-on");
        }
        let mut seconds = 0.0;
        let mut frames = 0;
        for route in routes {
            let name = format!("{}/{}", route.suite, route.id);
            let rom = cartridge(&route.content, route.zip_member.as_deref())?;
            let inputs = read_inputs(&rom, &route)?;
            seconds += bench(mode, &name, &rom, &inputs)?;
            frames += inputs.len();
        }
        if mode == Mode::Median {
            println!(
                "{frames} frames in {seconds:.3} s, {:.2} us/frame",
                seconds * 1e6 / frames as f64
            );
        }
        return Ok(());
    }
    if mode == Mode::Median {
        println!("SDK A/V: median of {REPEATS} runs, {WARMUP} warmup + {FRAMES} timed frames each");
    }
    if paths.is_empty() {
        for (name, rom) in workloads() {
            bench(mode, name, &rom, &[])?;
        }
    } else {
        for path in paths {
            let name = path.display().to_string();
            let rom = fs::read(path).map_err(|e| format!("{name}: {e}"))?;
            bench(mode, &name, &rom, &[]).map_err(|e| format!("{name}: {e}"))?;
        }
    }
    Ok(())
}

#[test]
fn workload_rejects_unsupported_or_ambiguous_trials() {
    let case = serde_json::json!({
        "suite": "v1", "id": "buttons", "content": "rom.gb", "recording": "inputs.rfr",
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
    zip.write_all(&vec![0; 8 * 1024 * 1024 + 1]).unwrap();
    zip.finish().unwrap();
    assert_eq!(
        cartridge(file.path(), Some("small.gb")).unwrap(),
        b"cartridge"
    );
    assert!(cartridge(file.path(), Some("too-large.gb")).is_err());
}

#[test]
fn replay_samples_player_one_from_the_first_frame_and_checks_the_workload() {
    use retroflux_trace::recording::{FRAME_BYTES, MAGIC};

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
    let item = serde_json::json!({
        "suite": "v1", "id": "buttons", "content": "Game Boy/Guest.gb",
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
    let inputs = read_inputs(&rom, &route).unwrap();
    route.frames += 1;
    assert!(read_inputs(&rom, &route).is_err());
    route.frames -= 1;
    route.recording_checksum = "0".repeat(64);
    assert!(read_inputs(&rom, &route).is_err());
    let mut host = TestHost::<GameBoy>::load(Content::Bytes(&rom)).unwrap();
    queue_inputs(&mut host, &inputs);
    for expected in [0x0e, 0x0d, 0x0f] {
        host.run_frames(1).unwrap();
        assert_eq!(host.session().system_ram()[0] & 0x0f, expected);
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
