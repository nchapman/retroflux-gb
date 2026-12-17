//! `mise run bench` runs synthetic cartridges. To measure local games instead:
//! `mise run bench -- game.gb game.gbc` (uncompressed, auto model, no input).
//! Only SDK frame execution including host A/V recording is timed. Compare
//! digests before comparing timings on the same machine and build profile.

use std::{env, fs, path::PathBuf, time::Instant};

use retroflux_gb::GameBoy;
use retroflux_sdk::{Content, CoreError, Step};
use retroflux_test_host::TestHost;

const WARMUP: usize = 12;
const FRAMES: usize = 120;
const REPEATS: usize = 5;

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

fn bench(name: &str, rom: &[u8]) -> Result<(), CoreError> {
    let mut times = [0.0; REPEATS];
    let mut expected = None;
    for time in &mut times {
        let mut host = TestHost::<GameBoy>::load(Content::Bytes(rom))?;
        assert_eq!(host.run_frames(WARMUP)?, Step::Continue);

        let start = Instant::now();
        let step = host.run_frames(FRAMES)?;
        *time = start.elapsed().as_secs_f64();

        assert_eq!(step, Step::Continue);
        assert_eq!(host.video.presentations(), WARMUP + FRAMES);
        let mut hash = blake3::Hasher::new();
        hash.update(&host.capture_state()?);
        hash.update(host.video.last_frame().unwrap().data);
        for sample in host.audio.samples() {
            hash.update(&sample.left.to_le_bytes());
            hash.update(&sample.right.to_le_bytes());
        }
        let digest = hash.finalize();
        assert_eq!(*expected.get_or_insert(digest), digest, "{name} diverged");
    }
    times.sort_unstable_by(f64::total_cmp);
    let seconds = times[REPEATS / 2] / FRAMES as f64;
    println!(
        "{name:20} {:8.2} us/frame  {:8.1} fps  {:.16}",
        seconds * 1e6,
        1.0 / seconds,
        expected.unwrap().to_hex(),
    );
    Ok(())
}

fn main() -> Result<(), CoreError> {
    println!("SDK A/V: median of {REPEATS} runs, {WARMUP} warmup + {FRAMES} timed frames each");
    let paths = env::args_os().skip(1).map(PathBuf::from);
    if paths.len() == 0 {
        for (name, rom) in workloads() {
            bench(name, &rom)?;
        }
    } else {
        for path in paths {
            let name = path.display().to_string();
            let rom = fs::read(path).map_err(|e| format!("{name}: {e}"))?;
            bench(&name, &rom).map_err(|e| format!("{name}: {e}"))?;
        }
    }
    Ok(())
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
    assert!(double.cpu().instructions > busy.cpu().instructions);
}
