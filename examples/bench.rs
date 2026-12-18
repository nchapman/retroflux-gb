//! `mise run bench` runs synthetic cartridges. To measure local games instead:
//! `mise run bench -- game.gb game.gbc` (uncompressed, auto model, no input).
//! `--replay ID ZIP RECORDING CHECKSUM` measures one explicit input from power-on.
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
use retroflux_trace::recording::Replay;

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

fn cartridge(zip: &Path) -> Result<Vec<u8>, CoreError> {
    let mut archive = zip::ZipArchive::new(fs::File::open(zip)?)?;
    if archive.len() != 1 {
        return Err("expected one cartridge per archive".into());
    }
    // Limit actual decompressed bytes, not just the ZIP header. Even
    // the largest MBC5 cartridge addresses 512 banks of 16 KiB.
    const MAX_ROM_BYTES: usize = 512 * 16 * 1024;
    let mut rom = Vec::new();
    archive
        .by_index(0)?
        .take(MAX_ROM_BYTES as u64 + 1)
        .read_to_end(&mut rom)?;
    if rom.len() > MAX_ROM_BYTES {
        return Err("replay cartridge exceeds 8 MiB".into());
    }
    Ok(rom)
}

fn read_inputs(rom: &[u8], movie: &Path, checksum: &str) -> Result<Vec<Joypad>, CoreError> {
    let mut replay = Replay::open(movie)?;
    replay.check_content(
        *blake3::Hasher::new()
            .update(&[1])
            .update(rom)
            .finalize()
            .as_bytes(),
    )?;
    if replay.checksum != *blake3::Hash::from_hex(checksum)?.as_bytes() {
        return Err("movie does not match the gameplay lock".into());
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
    if paths.first().is_some_and(|p| p == Path::new("--replay")) {
        if mode == Mode::Median {
            println!("SDK A/V: median of {REPEATS} complete replays from power-on");
        }
        let (routes, extra) = paths[1..].as_chunks::<4>();
        if routes.is_empty() || !extra.is_empty() {
            return Err("expected ID ZIP MOVIE CHECKSUM per replay".into());
        }
        let mut seconds = 0.0;
        let mut frames = 0;
        for [id, zip, movie, checksum] in routes {
            let checksum = checksum.to_str().ok_or("invalid movie checksum")?;
            let rom = cartridge(zip)?;
            let inputs = read_inputs(&rom, movie, checksum)?;
            seconds += bench(mode, &id.display().to_string(), &rom, &inputs)?;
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
fn replay_rejects_oversized_cartridge_entries() {
    use std::io::Write;
    use zip::{ZipWriter, write::SimpleFileOptions};

    let file = tempfile::NamedTempFile::new().unwrap();
    let mut zip = ZipWriter::new(file.as_file());
    zip.start_file(
        "too-large.gb",
        SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
    )
    .unwrap();
    zip.write_all(&vec![0; 8 * 1024 * 1024 + 1]).unwrap();
    zip.finish().unwrap();
    assert!(cartridge(file.path()).is_err());
}

#[test]
fn replay_samples_player_one_from_the_first_frame_and_checks_the_lock() {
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
    assert!(read_inputs(&rom, file.path(), &"0".repeat(64)).is_err());
    let inputs = read_inputs(&rom, file.path(), checksum.to_hex().as_str()).unwrap();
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
