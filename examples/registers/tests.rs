use super::*;
use retroflux_trace::recording::{ControllerLayout, Frame, Recording, Replay, content_id};
use serde_json::Value;
use std::{
    fs::{self, File},
    path::Path,
};
use zip::{ZipWriter, write::SimpleFileOptions};

fn fixture(dir: &Path) -> Value {
    group_fixture(dir, "acceptance", PLANS)
}

fn group_fixture(dir: &Path, group: &str, plans: &[(&str, &str, &str)]) -> Value {
    let mut cases = Vec::new();
    for &(suite, mode, plan) in plans {
        let color = mode == "cgb";
        let mut rom = vec![0; 32768];
        let program = [
            0x3e,
            if color { 0x81 } else { 1 },
            0xe0,
            0xff, // write IE
            0x3e,
            0x10,
            0xe0,
            0, // select actions
            0xf0,
            0,
            0x18,
            0xfc, // sample JOYP forever
        ];
        rom[0x100..0x100 + program.len()].copy_from_slice(&program);
        rom[0x143] = if color { 0xc0 } else { 0 };
        rom[0x14d] = 0xe7 - rom[0x143];
        let content = dir.join(if color { "test.zip" } else { "test.gb" });
        if color {
            let mut zip = ZipWriter::new(File::create(&content).unwrap());
            // Only the exported name selects the cartridge, not byte identity.
            for name in ["copy.gbc", "test.gbc"] {
                zip.start_file(name, SimpleFileOptions::default()).unwrap();
                zip.write_all(&rom).unwrap();
            }
            zip.finish().unwrap();
        } else {
            fs::write(&content, &rom).unwrap();
        }
        let id = content_id(Some(&rom[..])).unwrap();
        let recording = dir.join(format!("{suite}.{}", if color { "rfr" } else { "rfm" }));
        let mut movie = Recording::create(&recording, id).unwrap();
        // Hold X: Turbo A is pressed twice then released. B only on the last step.
        for pad in [0x200u16, 0x200, 0x201] {
            let mut frame = Frame::default();
            frame.0[..2].copy_from_slice(&pad.to_le_bytes());
            movie.push(frame).unwrap();
        }
        movie.publish(3, |_| Ok(())).unwrap();
        let movie = Replay::open(&recording).unwrap();
        let checksum = blake3::Hash::from(movie.checksum());
        let plan: Value = serde_json::from_str(plan).unwrap();
        for case in plan["cases"].as_array().unwrap() {
            cases.push(json!({
                "suite":suite,"group":group,"mode":mode,"id":case["id"],
                "content":content,"zip_member":color.then_some("test.gbc"),
                "content_id":blake3::Hash::from(id).to_string(),"recording":recording,
                "encoding":movie.encoding(),"recording_checksum":checksum.to_string(),
                "frames":3,"candidate_options":[],"reference_options":{}
            }));
        }
    }
    json!({"schema":"retroflux.workload.v1","project":"retroflux-gb","cases":cases})
}

#[test]
fn complete_report_combines_every_route_and_replays_turbo_through_last_step() {
    let dir = tempfile::tempdir().unwrap();
    let data = fixture(dir.path()).to_string();
    let mut bytes = Vec::new();
    report(data.as_bytes(), &mut bytes).unwrap();
    let mut again = Vec::new();
    report(data.as_bytes(), &mut again).unwrap();
    assert_eq!(bytes, again);
    let result: Value = serde_json::from_slice(&bytes).unwrap();
    assert!(!result.to_string().contains(dir.path().to_str().unwrap()));
    assert_eq!(result["source"], "candidate-only");
    let routes = result["routes"].as_array().unwrap();
    assert_eq!(routes.len(), 211);
    let mut reads = 0;
    for route in routes {
        let rows = route["registers"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["address"], 0xff00);
        // JOYP returned both DE (A) and DD (B), including the turbo release.
        assert_eq!(rows[0]["reads"]["seen_one"], 0xdf);
        assert_eq!(rows[0]["reads"]["seen_zero"], 0x23);
        reads += rows[0]["reads"]["count"].as_u64().unwrap();
        assert_eq!(rows[1]["address"], 0xffff);
        assert_eq!(
            rows[1]["reads"],
            json!({"count":0,"seen_zero":0,"seen_one":0})
        );
        assert_eq!(
            rows[1]["writes"]["seen_one"],
            if route["model"] == "cgb" { 129 } else { 1 }
        );
    }
    let rows = &result["io"]["registers"];
    assert_eq!(rows[0]["reads"]["count"], reads);
    assert_eq!(
        rows[1]["writes"],
        json!({"count":211,"seen_zero":254,"seen_one":129})
    );
}

#[test]
fn full_acceptance_fits_both_budgets_and_requires_shared_suites() {
    let dir = tempfile::tempdir().unwrap();
    let mut data = fixture(dir.path());
    let cases = data["cases"].as_array_mut().unwrap();
    assert_eq!(cases.len(), 211);
    for case in cases.iter_mut() {
        case["frames"] = json!(inputs::LIMITS.max_frames / 211);
    }
    let mut export = data.to_string();
    // Leave room for real private paths and reference options.
    export.extend(std::iter::repeat_n(
        ' ',
        414_000usize.saturating_sub(export.len()),
    ));
    assert_eq!(workload(export.as_bytes()).unwrap().len(), 211);
    let mut over = data.clone();
    over["cases"][0]["frames"] = json!(5_000);
    assert!(workload(over.to_string().as_bytes()).is_err());
    data["cases"].as_array_mut().unwrap().truncate(11);
    assert!(workload(data.to_string().as_bytes()).is_err());
}

#[test]
fn compatibility_requires_its_own_complete_roster() {
    let dir = tempfile::tempdir().unwrap();
    let mut data = group_fixture(dir.path(), "compatibility", COMPATIBILITY);
    let mut bytes = Vec::new();
    report(data.to_string().as_bytes(), &mut bytes).unwrap();
    let result: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(result["group"], "compatibility");
    assert_eq!(result["routes"].as_array().unwrap().len(), 48);
    data["cases"][0]["frames"] = json!(COMPATIBILITY_MAX_FRAMES);
    assert!(workload(data.to_string().as_bytes()).is_err());
    data["cases"][0]["frames"] = json!(3);
    data["cases"][1]["group"] = json!("acceptance");
    rejects(data.to_string().as_bytes());
    data["cases"][1]["group"] = json!("compatibility");
    data["cases"].as_array_mut().unwrap().pop();
    rejects(data.to_string().as_bytes());
}

fn rejects(input: &[u8]) {
    let mut out = Vec::new();
    assert!(report(input, &mut out).is_err());
    assert!(out.is_empty());
}

#[test]
fn rejects_malformed_filtered_duplicate_and_over_budget_exports() {
    rejects(b"{");
    let dir = tempfile::tempdir().unwrap();
    let data = fixture(dir.path());
    let mut oversized = data.to_string();
    oversized.extend(std::iter::repeat_n(' ', inputs::LIMITS.max_json as usize));
    rejects(oversized.as_bytes());
    for (key, value) in [
        ("id", json!("super-mario-land")),
        ("mode", json!("cgb")),
        ("group", json!("compatibility")),
        ("candidate_options", json!(["model=dmg"])),
        ("frames", json!(0)),
        ("frames", json!(inputs::LIMITS.max_frames)),
    ] {
        let mut bad = data.clone();
        bad["cases"][0][key] = value;
        rejects(bad.to_string().as_bytes());
    }
    let mut missing = data;
    missing["cases"].as_array_mut().unwrap().pop();
    rejects(missing.to_string().as_bytes());
}

#[test]
fn rejects_changed_inputs_and_late_errors_without_partial_output() {
    let dir = tempfile::tempdir().unwrap();
    let data = fixture(dir.path());
    for (key, value) in [
        ("content_id", json!("0".repeat(64))),
        ("recording_checksum", json!("0".repeat(64))),
        ("frames", json!(2)),
        ("encoding", json!("raw")),
        ("zip_member", json!("missing.gbc")),
    ] {
        let mut bad = data.clone();
        bad["cases"].as_array_mut().unwrap().last_mut().unwrap()[key] = value;
        rejects(bad.to_string().as_bytes());
    }
    let mut wrong = data.clone();
    wrong["cases"][0]["content"] = data["cases"][10]["content"].clone();
    wrong["cases"][0]["zip_member"] = json!("test.gbc");
    rejects(wrong.to_string().as_bytes());
    fs::write(dir.path().join("shared-gbc.rfr"), b"truncated").unwrap();
    rejects(data.to_string().as_bytes());
    fs::remove_file(dir.path().join("shared-gbc.rfr")).unwrap();
    rejects(data.to_string().as_bytes());
}

fn rejects_pinned_layout(single_pad: bool, layout: ControllerLayout) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("pinned.rfr");
    let mut rom = vec![0; 32768];
    rom[0x14d] = 0xe7;
    let id = content_id(Some(&rom[..])).unwrap();
    let mut movie = Recording::create_with_layout(&path, id, single_pad, &layout).unwrap();
    movie.push(Frame::default()).unwrap();
    movie.publish(1, |_| Ok(())).unwrap();

    let movie = Replay::open(&path).unwrap();
    let error = registers::replay(&rom, movie).unwrap_err();
    assert!(error.to_string().contains("controller layout"), "{error}");
}

#[test]
fn rejects_pinned_v2_single_pad() {
    rejects_pinned_layout(true, ControllerLayout::default());
}

#[test]
fn rejects_pinned_v3_candidate_layout() {
    rejects_pinned_layout(
        false,
        ControllerLayout {
            candidate: vec![(0, 0)],
            ..ControllerLayout::default()
        },
    );
}

#[test]
fn rejects_partly_consumed_movies_and_oversized_extracted_roms() {
    let dir = tempfile::tempdir().unwrap();
    let data = fixture(dir.path());
    let routes = workload(data.to_string().as_bytes()).unwrap();
    let (rom, mut movie) = routes[0].open_member(inputs::read_member).unwrap();
    movie.read_frame().unwrap();
    assert!(registers::replay(&rom, movie).is_err());

    let color = routes.last().unwrap();
    let mut zip = ZipWriter::new(File::create(dir.path().join("test.zip")).unwrap());
    zip.start_file("test.gbc", SimpleFileOptions::default())
        .unwrap();
    zip.write_all(&vec![0; inputs::LIMITS.max_content as usize + 1])
        .unwrap();
    zip.finish().unwrap();
    assert!(
        inputs::read_member(
            &dir.path().join("test.zip"),
            "test.gbc",
            inputs::LIMITS.max_content
        )
        .unwrap_err()
        .to_string()
        .contains("limit")
    );
    assert!(color.open_member(inputs::read_member).is_err());
}
