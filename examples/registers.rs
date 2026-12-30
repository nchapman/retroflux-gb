//! Candidate-only register coverage. Pipe the complete `mise run lab:workload`
//! export into this example; never print its private file paths in the report.

#[path = "support/workload.rs"]
mod inputs;
use retroflux_gb::GameBoy;
use retroflux_gb::trace::registers::{self, Rows};
use retroflux_sdk::{CoreError, Emulator};
use retroflux_test_host::workload::{Route, require_complete};
use retroflux_trace::registers::{merge, report as rows_json};
use serde_json::json;
use std::io::{self, Read, Write};

const COMPATIBILITY_MAX_FRAMES: u64 = 300_000;

const PLANS: &[(&str, &str, &str)] = &[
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
    (
        "shared-gb",
        "dmg",
        include_str!("../suites/gameplay/acceptance/shared-gb.json"),
    ),
    (
        "shared-gbc",
        "cgb",
        include_str!("../suites/gameplay/acceptance/shared-gbc.json"),
    ),
];

const COMPATIBILITY: &[(&str, &str, &str)] = &[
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

fn workload(reader: impl Read) -> Result<Vec<Route>, CoreError> {
    let routes = inputs::read(reader)?;
    let group = routes[0].group.as_str();
    let (plans, budget) = match group {
        "acceptance" => (PLANS, inputs::LIMITS.max_frames),
        "compatibility" => (COMPATIBILITY, COMPATIBILITY_MAX_FRAMES),
        _ => return Err("unsupported register coverage group".into()),
    };
    require_complete(&routes, group, plans, budget)?;
    Ok(routes)
}

fn run(case: &Route) -> Result<Rows, CoreError> {
    let (rom, movie) = case.open(inputs::resolve_archive(&case.content_id))?;
    let (model, rows) = registers::replay(&rom, movie)?;
    inputs::check_model(model, &case.mode)?;
    Ok(rows)
}

fn report(reader: impl Read, mut writer: impl Write) -> Result<(), CoreError> {
    let mut routes = Vec::new();
    let mut total = Rows::new();
    let cases = workload(reader)?;
    let group = &cases[0].group;
    for case in &cases {
        let rows = run(case).map_err(|e| format!("{}/{}: {e}", case.suite, case.id))?;
        merge(&mut total, &rows);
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
