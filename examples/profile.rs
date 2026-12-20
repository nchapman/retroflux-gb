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
use std::{io, io::Write, ops::Range};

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

fn main() -> Result<(), CoreError> {
    let [first, frames]: [String; 2] = std::env::args()
        .skip(1)
        .collect::<Vec<_>>()
        .try_into()
        .map_err(|_| "expected FIRST FRAMES (0 frames means through end), and Lab workload JSON on stdin")?;
    let first: usize = first.parse()?;
    let frames: usize = frames.parse()?;
    let mut output = io::stdout().lock();
    for route in inputs::read(io::stdin().lock())? {
        let (rom, script) = route.load(inputs::resolve_zip(&route.content_id))?;
        let content = Content::Bytes(&rom);
        inputs::check_model(GameBoy::load(content)?.model(), &route.mode)?;
        let count = if frames == 0 {
            script.len().saturating_sub(first.saturating_sub(1))
        } else {
            frames
        };
        let mut row = observe(content, &script, window(first, count, script.len())?)?;
        let name = format!("{}/{}", route.suite, route.id);
        // The pinned host exposes its full replay digest through bench::run only.
        // Discard its timing results in both builds; hash the full route, not the window.
        let digest = bench::run::<GameBoy>(&name, content, Inputs::Replay(&script))?.digest;
        row["digest"] = json!(digest);
        row["name"] = json!(name);
        row["first"] = json!(first);
        row["content_id"] = json!(route.content_id);
        row["recording_checksum"] = json!(route.recording_checksum);
        writeln!(output, "{row}")?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "profile/tests.rs"]
mod tests;
