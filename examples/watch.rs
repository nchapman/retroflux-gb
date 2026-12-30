//! Replay one Lab route through a one-based step, watching physical WRAM.
#[path = "support/workload.rs"]
mod inputs;

use retroflux_gb::GameBoy;
use retroflux_sdk::{Content, CoreError, InspectMemory, NativeSession, Step};
use retroflux_test_host::TestHost;
use retroflux_trace::{recording::Frame, watch::Watch};
use serde_json::{Value, json};
use std::io::{self, Read};

fn report(input: impl Read, offset: u64, through: u64) -> Result<Value, CoreError> {
    let routes = inputs::read(input)?;
    let [route] = routes.as_slice() else {
        return Err("select exactly one route".into());
    };
    if !(1..=route.frames).contains(&through) {
        return Err("through must be in 1..=route frames".into());
    }
    let (rom, mut movie) = route.open_member(inputs::read_member)?;
    let (session, model) = NativeSession::load_with_metadata(Content::Bytes(&rom), GameBoy::model)?;
    inputs::check_model(model, &route.mode)?;
    if !session.rtc().is_empty() {
        return Err("real-time cartridge replay is unsupported".into());
    }
    let target = session.regions()[0]
        .location(offset)
        .ok_or("offset outside physical WRAM")?;
    let mut watch = Watch::new(target);
    let mut player = TestHost::counting(session);
    for _ in 0..through {
        let mut frame = Frame(movie.read_frame()?);
        let (session, mut host) = player.parts_with_input(&mut frame);
        if session.step_observed(&mut host, &mut watch)? != Step::Continue {
            return Err("unexpected shutdown during replay".into());
        }
    }
    Ok(json!({"suite":route.suite,"id":route.id,"model":route.mode,
        "content_id":route.content_id,"recording_checksum":route.recording_checksum,
        "scope":"committed CPU WRAM stores", "value":player.session().peek(target), "watch":watch.report()}))
}

fn main() -> Result<(), CoreError> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [offset, through] = args.as_slice() else {
        return Err("usage: watch OFFSET THROUGH < workload.json".into());
    };
    let offset = match offset.strip_prefix("0x") {
        Some(hex) => u64::from_str_radix(hex, 16)?,
        None => offset.parse()?,
    };
    println!("{}", report(io::stdin().lock(), offset, through.parse()?)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use retroflux_compare::capture::Capture;

    use retroflux_sdk::LogicalAddress;
    use retroflux_trace::recording::{Recording, Replay, content_id};

    fn cartridge() -> Vec<u8> {
        let mut rom = vec![0; 32768];
        let program = [
            0x3e, 2, 0xe0, 0x70, // SVBK=2
            0x3e, 0x56, 0xea, 5, 0xd0, // $106: LD ($D005),A
            0xea, 5, 0xf0, // $109: same byte via echo, no change
            0x3e, 3, 0xe0, 0x70, 0xea, 5, 0xd0, // remap and overwrite bank 3
            0x76,
        ];
        rom[0x100..0x100 + program.len()].copy_from_slice(&program);
        rom[0x143] = 0xc0;
        rom[0x14d] = 0x27;
        rom
    }

    #[test]
    fn bank_and_echo_are_resolved_at_commit_with_identical_sdk_output() {
        let rom = cartridge();
        let load = || NativeSession::<GameBoy>::load(Content::Bytes(&rom)).unwrap();
        let (mut observed, mut plain) = (load(), load());
        let (mut left, mut right) = (Capture::default(), Capture::default());
        let address = |address| LogicalAddress {
            space: "cpu",
            address,
        };
        let target = observed.regions()[0].location(0x2005).unwrap();
        let mut watch = Watch::new(target);
        for _ in 0..3 {
            left.begin();
            right.begin();
            assert_eq!(
                observed
                    .step_observed(&mut left.host(&mut Frame::default()), &mut watch)
                    .unwrap(),
                plain.step(&mut right.host(&mut Frame::default())).unwrap()
            );
            let (a, b) = (left.finish().unwrap(), right.finish().unwrap());
            assert_eq!((a.video, a.audio, a.av), (b.video, b.audio, b.av));
            assert_eq!(
                observed.resolve(address(0xc005)),
                observed.resolve(address(0xe005))
            );
            assert_eq!(observed.resolve(address(0xd005)).unwrap().offset, 0x3005);
            assert_eq!(
                observed.resolve(address(0xd005)),
                observed.resolve(address(0xf005))
            );
            assert_eq!(observed.peek_logical(address(0xf005)), Some(3));
            assert_eq!(observed.peek(target), Some(0x56));
            for outside in [0xbfff, 0xfe00, 0x1c005] {
                assert_eq!(observed.resolve(address(outside)), None);
            }
            assert_eq!(
                observed.resolve(LogicalAddress {
                    space: "ppu",
                    address: 0xc005
                }),
                None
            );
            assert_eq!(
                observed.peek(retroflux_sdk::Location {
                    region: "wram",
                    offset: u64::MAX
                }),
                None
            );
            let snapshot = |s: &NativeSession<GameBoy>| {
                let mut bytes = vec![0; s.state_bytes()];
                s.serialize(&mut bytes).unwrap();
                bytes
            };
            assert_eq!(snapshot(&observed), snapshot(&plain));
        }
        let change = watch.last_change().unwrap();
        assert_eq!(
            (
                change.frame,
                change.index,
                change.address,
                change.pc,
                change.before,
                change.after
            ),
            (1, 1, 0xd005, Some(0x106), 0, 0x56)
        );
        let store = watch.last_store().unwrap();
        assert_eq!(
            (
                store.index,
                store.address,
                store.pc,
                store.before,
                store.after
            ),
            (2, 0xf005, Some(0x109), 0x56, 0x56)
        );
        assert_eq!(watch.report()["frames"], 3);
    }

    fn fixture(dir: &std::path::Path) -> Value {
        let path = dir.join("probe.gbc");
        let movie = dir.join("probe.rfr");
        let rom = cartridge();
        std::fs::write(&path, &rom).unwrap();
        let id = content_id(Some(rom.as_slice())).unwrap();
        let mut recording = Recording::create(&movie, id).unwrap();
        for _ in 0..2 {
            recording.push(Frame::default()).unwrap();
        }
        recording.publish(2, |_| Ok(())).unwrap();
        let replay = Replay::open(&movie).unwrap();
        let case = json!({"suite":"v1","group":"acceptance","mode":"cgb","id":"writer",
            "content":path,"zip_member":null,"content_id":blake3::Hash::from(id).to_string(),
            "recording":movie,"encoding":replay.encoding(),"recording_checksum":blake3::Hash::from(replay.checksum()).to_string(),
            "frames":2,"candidate_options":[],"reference_options":{}});
        json!({"schema":"retroflux.workload.v1","project":"retroflux-gb","cases":[case]})
    }

    #[test]
    fn repeated_queries_need_the_stores_before_the_checkpoint() {
        use retroflux_test_host::seek::{Limits, SeekIndex};

        let dir = tempfile::tempdir().unwrap();
        let input = fixture(dir.path()).to_string();
        let rom = cartridge();
        let mut index = SeekIndex::<GameBoy>::build(
            &dir.path().join("probe.rfr"),
            Content::Bytes(&rom),
            &[],
            Limits {
                interval: 1,
                ..Limits::default()
            },
        )
        .unwrap();
        let target = retroflux_sdk::Location {
            region: "wram",
            offset: 0x2005,
        };
        for end in [2, 1, 2] {
            let cold = report(input.as_bytes(), target.offset, end as u64).unwrap();
            let mut full = Watch::new(target);
            let hit = index.observe(1, end, &mut full).unwrap();
            assert_eq!(hit.skipped, 0);
            assert_eq!(full.report(), cold["watch"]);
            assert_eq!(cold["value"], 0x56);
        }

        // Both the change and its no-op echo occurred in the skipped step.
        let mut tail = Watch::new(target);
        assert_eq!(index.observe(2, 2, &mut tail).unwrap().skipped, 1);
        assert!(tail.last_store().is_none());
    }

    #[test]
    fn one_verified_route_only_with_bounded_steps_and_no_private_output() {
        let dir = tempfile::tempdir().unwrap();
        let mut data = fixture(dir.path());
        let run =
            |data: &Value, offset, through| report(data.to_string().as_bytes(), offset, through);
        let result = run(&data, 0x2005, 1).unwrap();
        assert_eq!(result["watch"]["frames"], 1);
        assert_eq!(result["watch"]["last_change"]["pc"], 0x106);
        assert!(!result.to_string().contains(dir.path().to_str().unwrap()));
        for (offset, through) in [(0, 0), (0, 3), (0x8000, 1)] {
            assert!(run(&data, offset, through).is_err());
        }
        let case = data["cases"][0].clone();
        data["cases"].as_array_mut().unwrap().push(case);
        data["cases"][1]["id"] = json!("other");
        assert!(run(&data, 0, 1).is_err());
    }
}
