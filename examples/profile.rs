//! One native pass over a verified workload from stdin. Use `mise run profile`
//! to combine release timing and counter passes into a Lab capture.

#[path = "support/workload.rs"]
mod inputs;

use retroflux_gb::GameBoy;
use retroflux_sdk::{Content, CoreError, Load, NativeSession, Step};
use retroflux_test_host::profile as worker;
use retroflux_test_host::{CountingHost, TestHost, bench};
use retroflux_trace::recording::Frame;
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, Write},
    ops::Range,
};

#[cfg(feature = "profile")]
fn counters(work: retroflux_gb::stats::ExecutionStats) -> [(&'static str, u64); 20] {
    [
        ("machine.dots", work.elapsed_dots),
        ("cpu.instructions", work.instructions),
        ("cpu.halted_dots", work.bus.halted_dots),
        ("bus.synchronizations", work.bus.synchronizations),
        ("bus.dma_steps", work.bus.dma_steps),
        ("bus.stall_spans", work.bus.stall_spans),
        ("bus.closed_windows", work.bus.closed_windows),
        ("bus.deadlines", work.bus.deadlines),
        ("dist.bus.early_barrier.lcd_poll", work.bus.early_lcd_reads),
        (
            "dist.bus.early_barrier.other",
            work.bus.early_barriers - work.bus.early_lcd_reads,
        ),
        ("dma.oam_bytes", work.bus.oam_dma_bytes),
        ("dma.vram_blocks", work.bus.vram_dma_blocks),
        ("timer.request_spans", work.bus.timer_request_spans),
        ("ppu.fast_tiles", work.lcd.fast_tiles),
        ("ppu.detailed_pixels", work.lcd.detailed_pixels),
        ("ppu.detailed_dots", work.lcd.detailed_dots),
        (
            "ppu.pixels_after_sprite_start",
            work.lcd.pixels_after_sprite_start,
        ),
        ("apu.flushes", work.audio.flushes),
        ("apu.spans", work.audio.spans),
        ("apu.mix_changes", work.audio.mix_changes),
    ]
}

fn observe(
    session: NativeSession<GameBoy>,
    script: &[Frame],
    range: Range<usize>,
) -> Result<Value, CoreError> {
    let mut player = TestHost::counting(session);
    #[cfg(feature = "profile")]
    let mut series: std::collections::BTreeMap<_, Vec<u64>> = counters(Default::default())
        .map(|(name, _)| (name, Vec::with_capacity(range.len())))
        .into_iter()
        .collect();
    #[cfg(not(feature = "profile"))]
    let mut ns = Vec::with_capacity(range.len());
    for (index, mut frame) in script[..range.end].iter().copied().enumerate() {
        let measured = index >= range.start;
        let (session, host) = player.parts_with_input(&mut frame);
        let mut host = std::hint::black_box(host);
        #[cfg(feature = "profile")]
        let step = if measured {
            let mut work = Default::default();
            let step = session.step_observed(&mut host, &mut work)?;
            for (name, value) in counters(work) {
                series
                    .get_mut(name)
                    .ok_or("missing counter series")?
                    .push(value);
            }
            step
        } else {
            session.step(&mut host)?
        };
        #[cfg(not(feature = "profile"))]
        let step = {
            let start = measured.then(std::time::Instant::now);
            let step = session.step(&mut host);
            if let Some(start) = start {
                ns.push(start.elapsed().as_nanos().max(1));
            }
            step?
        };
        if step != Step::Continue {
            return Err("unexpected shutdown during profile replay".into());
        }
    }
    #[cfg(feature = "profile")]
    return Ok(json!({"counters": series}));
    #[cfg(not(feature = "profile"))]
    return Ok(json!({"ns": ns}));
}

// Lab uses positional windows for ordinary passes and a two-line handshake for sampling.
fn arguments(args: &[&str]) -> Result<(usize, Option<usize>, Option<usize>), CoreError> {
    let (first, frames, repeat) = worker::positional(args, cfg!(feature = "profile"))?;
    // Lab's positional-zero protocol uses 0 for the rest of the recording.
    Ok((first, frames.filter(|&n| n != 0), repeat))
}

#[test]
fn sample_arguments_match_lab_protocol() {
    let mut args = vec!["--mode", "sample", "--first", "2", "--repeat", "3"];
    if cfg!(feature = "profile") {
        assert!(arguments(&args).is_err());
    } else {
        assert_eq!(arguments(&args).unwrap(), (2, None, Some(3)));
        args.extend(["--frames", "4"]);
        assert_eq!(arguments(&args).unwrap(), (2, Some(4), Some(3)));
    }
    args[5] = "0";
    assert!(arguments(&args).is_err());
}

fn sample_step(player: &mut CountingHost<GameBoy>, mut frame: Frame) -> Result<(), CoreError> {
    let (session, host) = player.parts_with_input(&mut frame);
    if session.step(&mut std::hint::black_box(host))? != Step::Continue {
        return Err("unexpected shutdown during sampling".into());
    }
    Ok(())
}

// Lab recognizes this non-generic symbol even without a Rust demangler.
#[inline(never)]
fn profile_window(player: &mut CountingHost<GameBoy>, frames: &[Frame]) -> Result<(), CoreError> {
    for &frame in frames {
        sample_step(player, frame)?;
    }
    Ok(())
}

fn sample(
    stdin: &mut impl BufRead,
    load: Load<'_>,
    frames: &[Frame],
    skip: usize,
    repeat: usize,
) -> Result<(), CoreError> {
    worker::sample(stdin, io::stdout().lock(), repeat, frames.len(), |_| {
        let mut player = TestHost::<GameBoy>::load_counting(load)?;
        for &frame in &frames[..skip] {
            sample_step(&mut player, frame)?;
        }
        profile_window(&mut player, &frames[skip..])
    })
}

fn main() -> Result<(), CoreError> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let (first, frames, repeat) = arguments(&args.iter().map(String::as_str).collect::<Vec<_>>())?;
    let mut stdin = io::stdin().lock();
    let routes = if repeat.is_some() {
        let line = worker::workload_line(&mut stdin, inputs::LIMITS.max_json)?;
        let routes = inputs::read(&line[..])?;
        if routes.len() != 1 {
            return Err("sample requires one route".into());
        }
        routes
    } else {
        inputs::read(&mut stdin)?
    };
    for route in routes {
        let (rom, script) = route.load_member(inputs::read_member)?;
        let load = Load::content(Content::Bytes(&rom));
        let range = worker::window(first, frames, script.len())?;
        if let Some(repeat) = repeat {
            inputs::check_model(load.build::<GameBoy>()?.model(), &route.mode)?;
            return sample(&mut stdin, load, &script[..range.end], range.start, repeat);
        }
        let (session, model) = NativeSession::load_with_metadata(load, GameBoy::model)?;
        inputs::check_model(model, &route.mode)?;
        let mut row = observe(session, &script, range)?;
        let name = format!("{}/{}", route.suite, route.id);
        // Hash the full route, not just the measured window.
        let digest = bench::replay_digest::<GameBoy>(&name, load, &script)?;
        row["digest"] = json!(digest);
        row["name"] = json!(name);
        row["first"] = json!(first);
        row["content_id"] = json!(route.content_id);
        row["recording_checksum"] = json!(route.recording_checksum);
        writeln!(io::stdout().lock(), "{row}")?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "profile/tests.rs"]
mod tests;
