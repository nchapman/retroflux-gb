//! Candidate-only register coverage. Pipe the complete `mise run lab:workload`
//! export into this example; never print its private file paths in the report.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use retroflux_gb::trace::registers::{self, Access, Rows};
use retroflux_gb::{GameBoy, Model};
use retroflux_sdk::{CoreError, Emulator};
use retroflux_trace::recording::Replay;
use serde::Deserialize;
use serde_json::{Value, json};

const MAX_JSON: u64 = 256 * 1024;
const MAX_ROM: u64 = 8 * 1024 * 1024;
const MAX_FILE: u64 = 16 * 1024 * 1024;
const MAX_FRAMES: u64 = 100_000;

const PLANS: [(&str, &str, &str); 2] = [
    (
        "v1",
        "dmg",
        include_str!("../suites/gameplay/acceptance/dmg.json"),
    ),
    (
        "cgb-v1",
        "cgb",
        include_str!("../suites/gameplay/acceptance/cgb.json"),
    ),
];

const COMPATIBILITY: [(&str, &str, &str); 2] = [
    (
        "v2",
        "dmg",
        include_str!("../suites/gameplay/compatibility/dmg.json"),
    ),
    (
        "cgb-v2",
        "cgb",
        include_str!("../suites/gameplay/compatibility/cgb.json"),
    ),
];

#[derive(Deserialize)]
struct Workload {
    schema: String,
    project: String,
    cases: Vec<Route>,
}

#[derive(Deserialize)]
struct Route {
    suite: String,
    group: String,
    mode: String,
    id: String,
    content: PathBuf,
    zip_member: Option<String>,
    content_id: String,
    recording: PathBuf,
    encoding: String,
    recording_checksum: String,
    frames: u64,
    candidate_options: Vec<String>,
}

fn bounded(reader: impl Read, limit: u64) -> Result<Vec<u8>, CoreError> {
    let mut bytes = Vec::new();
    reader.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(format!("input exceeds {limit} bytes").into());
    }
    Ok(bytes)
}

// Lab verifies the private locks. Independently require the entire public
// group roster, so a filtered export cannot masquerade as a full run.
fn workload(reader: impl Read) -> Result<Vec<Route>, CoreError> {
    #[derive(Deserialize)]
    struct Case {
        id: String,
    }
    #[derive(Deserialize)]
    struct Plan {
        cases: Vec<Case>,
    }
    let data: Workload = serde_json::from_slice(&bounded(reader, MAX_JSON)?)?;
    if data.schema != "retroflux.workload.v1" || data.project != "retroflux-gb" {
        return Err("expected a retroflux-gb workload from Lab".into());
    }
    let group = &data.cases.first().ok_or("empty workload")?.group;
    let (plans, mut budget) = match group.as_str() {
        "acceptance" => (PLANS, MAX_FRAMES),
        "compatibility" => (COMPATIBILITY, 300_000),
        _ => return Err("unsupported register coverage group".into()),
    };
    let mut expected = std::collections::BTreeSet::new();
    for (suite, mode, plan) in plans {
        for case in serde_json::from_str::<Plan>(plan)?.cases {
            expected.insert((suite, mode, case.id));
        }
    }

    for case in &data.cases {
        if &case.group != group || !expected.remove(&(&case.suite, &case.mode, case.id.clone())) {
            return Err("unexpected or duplicate group route".into());
        }
        if !case.candidate_options.is_empty() || !(1..=budget).contains(&case.frames) {
            return Err(
                "expected default options and nonempty routes within the group step budget".into(),
            );
        }
        budget -= case.frames;
    }
    if let Some((suite, _, id)) = expected.first() {
        return Err(format!("missing {group} route {suite}/{id}").into());
    }
    Ok(data.cases)
}

fn check_file(path: &Path) -> Result<(), CoreError> {
    let meta = fs::metadata(path)?;
    if !meta.is_file() || meta.len() > MAX_FILE {
        return Err("expected a regular file up to 16 MiB".into());
    }
    Ok(())
}

fn cartridge(case: &Route) -> Result<Vec<u8>, CoreError> {
    check_file(&case.content)?;
    let file = File::open(&case.content)?;
    if let Some(name) = &case.zip_member {
        let mut archive = zip::ZipArchive::new(file)?;
        if archive.has_duplicate_names() {
            return Err("ambiguous cartridge archive".into());
        }
        bounded(archive.by_name(name)?, MAX_ROM)
    } else {
        bounded(file, MAX_ROM)
    }
}

fn run(case: &Route) -> Result<Rows, CoreError> {
    let rom = cartridge(case)?;
    check_file(&case.recording)?;
    let movie = Replay::open(&case.recording)?;
    if movie.frames != case.frames
        || movie.encoding() != case.encoding
        || blake3::Hash::from(movie.content()).to_string() != case.content_id
        || blake3::Hash::from(movie.checksum).to_string() != case.recording_checksum
    {
        return Err("recording differs from Lab workload".into());
    }
    // replay also verifies the actual ROM against the movie's content ID.
    let (model, rows) = registers::replay(&rom, movie)?;
    if !matches!(
        (model, case.mode.as_str()),
        (Model::Dmg, "dmg") | (Model::Cgb, "cgb")
    ) {
        return Err("cartridge model differs from workload mode".into());
    }
    Ok(rows)
}

fn merge(total: &mut Access, access: &Access) {
    total.count += access.count;
    total.seen_zero |= access.seen_zero;
    total.seen_one |= access.seen_one;
}

fn rows_json(rows: &Rows) -> Vec<Value> {
    let access =
        |a: &Access| json!({"count": a.count, "seen_zero": a.seen_zero, "seen_one": a.seen_one});
    rows.iter()
        .map(|(address, row)| {
            json!({
                "address": address, "reads": access(&row.reads), "writes": access(&row.writes)
            })
        })
        .collect()
}

fn report(reader: impl Read, mut writer: impl Write) -> Result<(), CoreError> {
    let mut routes = Vec::new();
    let mut total = Rows::new();
    let cases = workload(reader)?;
    let group = &cases[0].group;
    for case in &cases {
        let rows = run(case).map_err(|e| format!("{}/{}: {e}", case.suite, case.id))?;
        for (&address, row) in &rows {
            let all = total.entry(address).or_default();
            merge(&mut all.reads, &row.reads);
            merge(&mut all.writes, &row.writes);
        }
        routes.push(json!({
            "suite": case.suite, "id": case.id, "model": case.mode, "frames": case.frames,
            "content_id": case.content_id, "recording_checksum": case.recording_checksum,
            "candidate_options": case.candidate_options, "registers": rows_json(&rows)
        }));
    }
    let defaults: serde_json::Map<_, _> = GameBoy::OPTIONS
        .iter()
        .map(|o| (o.key.into(), json!(o.default)))
        .collect();
    let report = json!({
        "schema": "retroflux-gb.register-coverage.v1", "source": "candidate-only",
        "project": "retroflux-gb", "group": group, "defaults": defaults,
        "routes": routes,
        "io": {
            "space": "cpu", "ranges": [[0xff00, 0xff7f], [0xffff, 0xffff]],
            "registers": rows_json(&total)
        }
    });
    writeln!(writer, "{report}")?;
    writer.flush()?;
    Ok(())
}

fn main() -> Result<(), CoreError> {
    if std::env::args_os().nth(1).is_some() {
        return Err("registers takes no arguments; pipe Lab workload JSON to stdin".into());
    }
    report(io::stdin().lock(), io::stdout().lock())
}

#[cfg(test)]
#[path = "registers/tests.rs"]
mod tests;
