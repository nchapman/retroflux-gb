//! Write a native SM83 recording for comparison with Retroflux Lab.
//!
//! ```sh
//! cargo run --release --features trace --example rft -- --model dmg \
//!     --instructions 100000 --output candidate.rft game.gb
//! ```
//!
//! Use `--bus-events` instead for CPU accesses. For movie input, add
//! `--replay-input route.rfr --from-frame 600`. Legacy `.rfm` inputs also work.
//! Earlier steps still execute.

use retroflux_trace::sm83::{Format, Model};
use std::{
    env, fs,
    io::{BufWriter, Read},
    path::PathBuf,
};

const USAGE: &str = "usage: rft --model dmg|cgb (--instructions N | --bus-events N) [--replay-input FILE [--from-frame N]] --output FILE ROM";

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args_os().skip(1);
    let mut model = None;
    let mut budget = None;
    let mut replay = None;
    let mut first = None;
    let mut output = None;
    let mut rom = None;
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(USAGE);
        match arg.to_str() {
            Some("--model") if model.is_none() => {
                model = Some(match value()?.to_str() {
                    Some("dmg") => Model::Dmg,
                    Some("cgb") => Model::Cgb,
                    _ => return Err(USAGE.into()),
                })
            }
            Some("--instructions" | "--bus-events") if budget.is_none() => {
                let format = if arg == "--instructions" {
                    Format::Instructions
                } else {
                    Format::Bus
                };
                budget = Some((format, value()?.to_str().ok_or(USAGE)?.parse()?));
            }
            Some("--replay-input") if replay.is_none() => replay = Some(PathBuf::from(value()?)),
            Some("--from-frame") if first.is_none() => {
                first = Some(value()?.to_str().ok_or(USAGE)?.parse()?)
            }
            Some("--output") if output.is_none() => output = Some(PathBuf::from(value()?)),
            Some("--help" | "-h") => {
                println!("{USAGE}");
                return Ok(());
            }
            Some(s) if s.starts_with('-') => return Err(USAGE.into()),
            _ if rom.is_none() => rom = Some(arg),
            _ => return Err(USAGE.into()),
        }
    }
    let model = model.ok_or(USAGE)?;
    let (format, count) = budget.ok_or(USAGE)?;
    let output = output.ok_or(USAGE)?;
    if replay.is_none() && first.is_some() {
        return Err(USAGE.into());
    }
    let mut bytes = Vec::new();
    fs::File::open(rom.ok_or(USAGE)?)?
        .take(8 * 1024 * 1024 + 1)
        .read_to_end(&mut bytes)?;
    if !(32768..=8 * 1024 * 1024).contains(&bytes.len()) {
        return Err("expected a 32 KiB to 8 MiB uncompressed cartridge".into());
    }
    let movie = replay
        .map(|path| retroflux_gb::trace::open_movie(&path, &bytes, first.unwrap_or(1)))
        .transpose()?;
    let out = BufWriter::new(fs::File::create_new(&output)?);
    if let Err(error) =
        retroflux_gb::trace::capture(out, &bytes, model, format, count, movie.as_ref())
    {
        fs::remove_file(output)?;
        return Err(error.into());
    }
    Ok(())
}
