//! One native pass over a verified workload from stdin. Use `mise run profile`
//! to combine release timing and counter passes into a Lab capture.

#[path = "support/workload.rs"]
mod inputs;

use retroflux_core::{Host, Session};
use retroflux_gb::GameBoy;
use retroflux_sdk::{Content, CoreError, Emulator, NativeSession, Step};
use retroflux_test_host::{
    AudioCount, LatestAv, VideoCount,
    bench::{self, Inputs},
};
use retroflux_trace::recording::Frame;
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, Read, Write},
    ops::Range,
};

fn window(first: usize, frames: usize, total: usize) -> Result<Range<usize>, CoreError> {
    let start = first.checked_sub(1).ok_or("first frame must be positive")?;
    let end = start.checked_add(frames).ok_or("frame window overflow")?;
    if frames == 0 || end > total {
        return Err("profile window outside recording".into());
    }
    Ok(start..end)
}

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
    content: Content<'_>,
    script: &[Frame],
    range: Range<usize>,
) -> Result<Value, CoreError> {
    let mut session = NativeSession::<GameBoy>::load(content)?;
    let (mut video, mut audio, mut av) = (
        VideoCount::default(),
        AudioCount::default(),
        LatestAv::default(),
    );
    #[cfg(feature = "profile")]
    let mut series: std::collections::BTreeMap<_, Vec<u64>> = counters(Default::default())
        .map(|(name, _)| (name, Vec::with_capacity(range.len())))
        .into_iter()
        .collect();
    #[cfg(not(feature = "profile"))]
    let mut ns = Vec::with_capacity(range.len());
    for (index, mut frame) in script[..range.end].iter().copied().enumerate() {
        let measured = index >= range.start;
        let mut host = std::hint::black_box(Host {
            input: &mut frame,
            video: &mut video,
            audio: &mut audio,
            av: &mut av,
        });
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
    match args {
        [first] => Ok((first.parse()?, None, None)),
        [first, frames] => Ok((first.parse()?, Some(frames.parse()?), None)),
        [
            "--mode",
            "sample",
            "--first",
            first,
            "--repeat",
            repeat,
            rest @ ..,
        ] if !cfg!(feature = "profile") => {
            let frames = match rest {
                [] => None,
                ["--frames", n] => Some(n.parse()?),
                _ => return Err("expected optional --frames N".into()),
            };
            let repeat = repeat.parse()?;
            if !(1..=1000).contains(&repeat) {
                return Err("expected 1-1000 sample repetitions".into());
            }
            Ok((first.parse()?, frames, Some(repeat)))
        }
        _ => Err("expected FIRST [FRAMES] or Lab sample arguments".into()),
    }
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

struct Player {
    session: NativeSession<GameBoy>,
    video: VideoCount,
    audio: AudioCount,
    av: LatestAv,
}

impl Player {
    fn step(&mut self, mut input: Frame) -> Result<(), CoreError> {
        let mut host = std::hint::black_box(Host {
            input: &mut input,
            video: &mut self.video,
            audio: &mut self.audio,
            av: &mut self.av,
        });
        if self.session.step(&mut host)? != Step::Continue {
            return Err("unexpected shutdown during sampling".into());
        }
        Ok(())
    }
}

// Lab recognizes this non-generic symbol even without a Rust demangler.
#[inline(never)]
fn profile_window(player: &mut Player, frames: &[Frame]) -> Result<(), CoreError> {
    for &frame in frames {
        player.step(frame)?;
    }
    Ok(())
}

fn sample(
    stdin: &mut impl BufRead,
    content: Content<'_>,
    frames: &[Frame],
    skip: usize,
    repeat: usize,
) -> Result<(), CoreError> {
    println!("READY");
    io::stdout().flush()?;
    if stdin.fill_buf()?.first() != Some(&b'\n') {
        return Err("missing sampler acknowledgement".into());
    }
    for _ in 0..repeat {
        let mut player = Player {
            session: NativeSession::<GameBoy>::load(content)?,
            video: VideoCount::default(),
            audio: AudioCount::default(),
            av: LatestAv::default(),
        };
        for &frame in &frames[..skip] {
            player.step(frame)?;
        }
        profile_window(&mut player, &frames[skip..])?;
    }
    println!("DONE");
    Ok(())
}

fn main() -> Result<(), CoreError> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let (first, frames, repeat) = arguments(&args.iter().map(String::as_str).collect::<Vec<_>>())?;
    let mut stdin = io::stdin().lock();
    let routes = if repeat.is_some() {
        // Leave the sampler's acknowledgement on stdin for the READY handshake.
        let mut line = Vec::new();
        stdin
            .by_ref()
            .take(inputs::LIMITS.max_json + 1)
            .read_until(b'\n', &mut line)?;
        if line.last() != Some(&b'\n') {
            return Err("missing sample workload line".into());
        }
        let routes = inputs::read(&line[..])?;
        if routes.len() != 1 {
            return Err("sample requires one route".into());
        }
        routes
    } else {
        inputs::read(&mut stdin)?
    };
    for route in routes {
        let (rom, script) = route.load(inputs::resolve_archive(&route.content_id))?;
        let content = Content::Bytes(&rom);
        inputs::check_model(GameBoy::load(content)?.model(), &route.mode)?;
        let frames = frames.unwrap_or(0);
        let count = if frames == 0 {
            script.len().saturating_sub(first.saturating_sub(1))
        } else {
            frames
        };
        let range = window(first, count, script.len())?;
        if let Some(repeat) = repeat {
            return sample(
                &mut stdin,
                content,
                &script[..range.end],
                range.start,
                repeat,
            );
        }
        let mut row = observe(content, &script, range)?;
        let name = format!("{}/{}", route.suite, route.id);
        // The pinned host exposes its full replay digest through bench::run only.
        // Discard its timing results in both builds; hash the full route, not the window.
        let digest = bench::run::<GameBoy>(&name, content, Inputs::Replay(&script))?.digest;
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
