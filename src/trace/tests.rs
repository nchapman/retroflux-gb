//! Decode the emitted recording rather than inspecting the probe's buffers.
//! The tuples below are in CPU ticks, including idle time and DMA stalls.

use super::*;
use Kind::{Fetch, Read, Write};
use retroflux_trace::sm83::TraceReader;

fn rom(program: &[u8]) -> Vec<u8> {
    let mut bytes = vec![0; 32768];
    bytes[0x100..0x100 + program.len()].copy_from_slice(program);
    bytes[0x14d] = 0xe7; // checksum of the all-zero header
    bytes
}

fn records(program: &[u8], model: Model, format: Format, count: u32) -> Vec<Record> {
    let rom = rom(program);
    let mut bytes = Vec::new();
    capture(&mut bytes, &rom, model, format, count, None).unwrap();
    let mut reader = TraceReader::new(&bytes[..], bytes.len() as u64).unwrap();
    assert_eq!(
        reader.header(),
        sm83::TraceHeader::new(format, model, &rom, count)
    );
    let records = (0..count)
        .map(|_| reader.read().unwrap().unwrap())
        .collect();
    assert_eq!(reader.read().unwrap(), None);
    records
}

fn accesses(program: &[u8], model: Model, count: u32) -> Vec<(u64, Kind, u16, u8)> {
    records(program, model, Format::Bus, count)
        .into_iter()
        .map(|r| {
            let Record::Bus(e) = r else { panic!() };
            (e.ticks, e.kind, e.address, e.data)
        })
        .collect()
}

#[test]
fn tracing_and_sdk_playback_start_with_the_same_unwritten_ram() {
    use retroflux_sdk::Content;
    use retroflux_test_host::TestHost;

    // Enable MBC1 RAM, copy the first byte to the second, then loop.
    let mut rom = rom(&[
        0x3e, 10, 0xea, 0, 0, 0xfa, 0, 0xa0, 0xea, 1, 0xa0, 0x18, 0xfe,
    ]);
    rom[0x147] = 3;
    rom[0x149] = 2;
    rom[0x14d] -= 5;
    let mut host = TestHost::<GameBoy>::load(Content::Bytes(&rom)).unwrap();
    host.run_frames(1).unwrap();
    let expected = host.save_ram().unwrap()[1];
    assert_eq!(expected, 0xff);

    let mut bytes = Vec::new();
    capture(&mut bytes, &rom, Model::Dmg, Format::Bus, 10, None).unwrap();
    let mut reader = TraceReader::new(&bytes[..], bytes.len() as u64).unwrap();
    let mut reads = Vec::new();
    while let Some(Record::Bus(e)) = reader.read().unwrap() {
        if e.kind == Read && e.address == 0xa000 {
            reads.push(e.data);
        }
    }
    assert_eq!(reads, [expected]);
}

#[test]
fn hblank_dma_waits_for_the_in_flight_status_read() {
    // Double speed, one HBlank block. The last LDH overlapping the request
    // still sees HDMA5 active. Gambatte stalls before the following RLCA.
    let program = [
        0xf3, 0xaf, 0xe0, 0x40, // DI; LCD off
        0x3e, 1, 0xe0, 0x4d, 0x10, 0, // double speed
        0xaf, 0xe0, 0x51, 0xe0, 0x52, 0xe0, 0x53, 0xe0, 0x54, // ROM to VRAM
        0x3e, 0x91, 0xe0, 0x40, 0x3e, 0x80, 0xe0, 0x55, // LCD on; arm HDMA
        0xf0, 0x55, 0x07, 0x30, 0xfb, // poll until bit 7 is set
        0x3e, 0x44, 0xe0, 0x25, 0x18, 0xfe, // route audio; loop
    ];
    let events = accesses(&program, Model::Cgb, 220);
    assert!(events.contains(&(131696, Read, 0xff55, 0)));
    assert!(events.contains(&(131792, Read, 0xff55, 0xff)));
    assert!(events.contains(&(131824, Write, 0xff25, 0x44)));
}

#[test]
fn cgb_line_zero_oam_wake_includes_one_idle_m_cycle() {
    // Set SP=$d000, enable the STAT OAM source, clear IF, enable STAT and HALT.
    let events = accesses(
        &[
            0x31, 0, 0xd0, 0x3e, 32, 0xe0, 0x41, 0xaf, 0xe0, 0x0f, 0x3e, 2, 0xea, 0xff, 0xff, 0xfb,
            0, 0x76, 0x18, 0xfe,
        ],
        Model::Cgb,
        24,
    );
    assert!(events.contains(&(4408, Write, 0xcfff, 1)), "{events:?}");
    assert!(events.contains(&(4412, Write, 0xcffe, 0x12)));
    assert!(events.contains(&(4420, Fetch, 0x48, 0)));
}

#[test]
fn cb_uses_original_registers_and_both_actual_fetches() {
    // LD A,$10; SWAP A; JR -2
    let program = [0x3e, 0x10, 0xcb, 0x37, 0x18, 0xfe];
    let snapshots: Vec<_> = records(&program, Model::Dmg, Format::Instructions, 4)
        .into_iter()
        .map(|r| {
            let Record::Instruction(i) = r else { panic!() };
            (i.ticks, i.pc, i.opcode, i.a, i.f)
        })
        .collect();
    assert_eq!(
        snapshots,
        [
            (0, 0x100, 0x3e, 1, 0xb0),
            (8, 0x102, 0xcb37, 0x10, 0xb0),
            (16, 0x104, 0x18, 1, 0),
            (28, 0x104, 0x18, 1, 0),
        ]
    );
    let events = [
        (0, Fetch, 0x100, 0x3e),
        (4, Read, 0x101, 0x10),
        (8, Fetch, 0x102, 0xcb),
        (12, Fetch, 0x103, 0x37),
    ];
    for count in [3, 4] {
        assert_eq!(
            accesses(&program, Model::Dmg, count),
            events[..count as usize]
        );
    }
}

#[test]
fn halt_bug_reuses_the_same_address_for_the_cb_extension() {
    // Post-boot IF has VBlank pending. Enable it without IME, then HALT.
    let program = [0xea, 0xff, 0xff, 0x76, 0xcb, 0x37];
    let records = records(&program, Model::Dmg, Format::Instructions, 3);
    let Record::Instruction(i) = records[2] else {
        panic!()
    };
    assert_eq!((i.ticks, i.pc, i.opcode), (20, 0x104, 0xcbcb));
    assert_eq!(
        accesses(&program, Model::Dmg, 7)[5..],
        [(20, Fetch, 0x104, 0xcb), (24, Fetch, 0x104, 0xcb)]
    );
}

#[test]
fn interrupt_pushes_have_idle_gaps_and_no_synthetic_fetch() {
    // LD ($ffff),A; EI; NOP; vector $40
    let program = [0xea, 0xff, 0xff, 0xfb, 0];
    assert_eq!(
        accesses(&program, Model::Dmg, 9)[6..],
        [
            (32, Write, 0xfffd, 1),
            (36, Write, 0xfffc, 5),
            (44, Fetch, 0x40, 0)
        ]
    );
    let Record::Instruction(i) = records(&program, Model::Dmg, Format::Instructions, 4)[3] else {
        panic!()
    };
    assert_eq!((i.ticks, i.pc, i.sp), (44, 0x40, 0xfffc));
}

#[test]
fn speed_switch_fetch_gaps_match_gambatte_in_both_directions() {
    // The pinned adapter skips the STOP padding byte. As in tools/speed-switch.py,
    // IE & IF can wake a switch even with IME clear.
    for (pending, expected) in [(0, [131080, 131092]), (4, [12, 16])] {
        let program = [
            0x3e, pending, 0xe0, 0xff, 0xe0, 0x0f, // IE and IF
            0x3e, 1, 0xe0, 0x4d, 0x10, 0, // switch to double
            0xe0, 0x4d, 0x10, 0, 0x18, 0xfe, // switch back and loop
        ];
        let events = accesses(&program, Model::Cgb, 32);
        let fetches: Vec<_> = events.iter().filter(|e| e.1 == Fetch).collect();
        let gaps: Vec<_> = fetches
            .windows(2)
            .filter(|p| p[0].3 == 0x10)
            .map(|p| p[1].0 - p[0].0)
            .collect();
        assert_eq!(gaps, expected);
    }
}

#[test]
fn cgb_stat_exposes_one_hblank_cycle_at_the_end_of_vblank() {
    for (ticks, mode) in [(4388, 1), (4392, 0), (4396, 2)] {
        let mut program = vec![0xc3, 0x50, 0x01]; // skip the header
        program.resize(0x50 + (ticks - 24) / 4, 0);
        program.extend([0xf0, 0x41, 0x18, 0xfe]);
        let events = accesses(&program, Model::Cgb, 1104);
        let stat = events.iter().find(|e| e.2 == 0xff41).unwrap();
        assert_eq!((stat.0, stat.3 & 3), (ticks as u64, mode));
    }
}

#[test]
fn switching_to_double_speed_skips_the_line_153_hblank_read() {
    // A pending request wakes STOP immediately. LCDC is never rewritten.
    for (ticks, mode) in [(8712, 1), (8716, 1), (8720, 2)] {
        let mut program = vec![0xc3, 0x50, 0x01];
        program.resize(0x50, 0);
        program.extend([0x3e, 1, 0xea, 0xff, 0xff, 0xe0, 0x0f, 0xe0, 0x4d, 0x10, 0]);
        program.resize(program.len() + (ticks - 84) / 4, 0);
        program.extend([0xf0, 0x41, 0x18, 0xfe]);
        let events = accesses(&program, Model::Cgb, 2200);
        let stat = events.iter().find(|e| e.2 == 0xff41).unwrap();
        assert_eq!((stat.0, stat.3 & 3), (ticks as u64, mode));
    }
}

#[test]
fn cgb_divider_starts_on_gambattes_color_phase() {
    // JP $0103 followed by LDH A,(DIV); JR back. The first four reads
    // from the pinned adapter are at T=24, 48, 72 and 96.
    let events = accesses(&[0xc3, 3, 1, 0xf0, 4, 0x18, 0xfc], Model::Cgb, 23);
    let div: Vec<_> = events
        .iter()
        .filter(|e| e.2 == 0xff04)
        .map(|e| (e.0, e.3))
        .collect();
    assert_eq!(div, [(24, 0x1e), (48, 0x1e), (72, 0x1e), (96, 0x1f)]);
}

#[test]
fn timer_overflow_wakes_the_switch_on_the_oracle_tick() {
    // First half of the armed case in tools/speed-switch.py. Resetting DIV
    // does not move the TIMA tick grid in Gambatte's Tima::setTac.
    let program = [
        0xc3, 3, 1, 0xf3, 0xaf, 0xe0, 7, 0xe0, 4, // jump; DI; TAC=DIV=0
        0x3e, 0xfe, 0xe0, 5, 0x3e, 4, 0xe0, 7, // TIMA=$fe; TAC=4
        0x3e, 4, 0xea, 0xff, 0xff, 0x3e, 0, 0xe0, 0x0f, // IE=4; IF=0
        0x3e, 1, 0xe0, 0x4d, 0x10, 0, 0xf0, 0x4d, 0x18, 0xfe,
    ];
    let events = accesses(&program, Model::Cgb, 44);
    assert!(events.contains(&(152, Fetch, 0x11e, 0x10)), "{events:?}");
    assert!(events.contains(&(1384, Fetch, 0x120, 0xf0)), "{events:?}");
}

#[test]
fn general_dma_charges_one_completion_cycle_per_request() {
    // Write-to-fetch gaps from the pinned adapter for 1, 2 and 128 blocks.
    let program = [
        0xaf, 0xe0, 0x55, 0x3e, 1, 0xe0, 0x55, 0x3e, 127, 0xe0, 0x55, 0,
    ];
    for (prefix, expected) in [
        (&[][..], [40, 72, 4104]),
        (&[0x3e, 1, 0xe0, 0x4d, 0x10, 0][..], [72, 136, 8200]),
    ] {
        let events = accesses(&[prefix, &program].concat(), Model::Cgb, 24);
        let gaps: Vec<_> = events
            .windows(2)
            .filter(|pair| pair[0].2 == 0xff55)
            .map(|pair| pair[1].0 - pair[0].0)
            .collect();
        assert_eq!(gaps, expected);
    }
}

#[test]
fn double_speed_and_dma_wait_use_cpu_ticks_not_dots() {
    // Arm KEY1; STOP; XOR A; start a one-block GDMA; NOP.
    let program = [0xe0, 0x4d, 0x10, 0, 0xaf, 0xe0, 0x55, 0];
    let events = accesses(&program, Model::Cgb, 9);
    assert_eq!(
        events[4..],
        [
            (131092, Fetch, 0x104, 0xaf),
            (131096, Fetch, 0x105, 0xe0),
            (131100, Read, 0x106, 0x55),
            (131104, Write, 0xff55, 0),
            (131176, Fetch, 0x107, 0),
        ]
    );
}

#[test]
fn writes_report_driven_bytes_even_when_ignored() {
    // HL starts in ROM. The attempted write must not be replaced by a peek.
    let events = accesses(&[0x36, 15, 0x7e], Model::Dmg, 5);
    assert_eq!(events[2], (8, Write, 0x14d, 15));
    assert_eq!(events[4], (16, Read, 0x14d, 0xe7));
}

fn write_movie(path: &std::path::Path, guest: &[u8], masks: &[u16]) {
    let mut bytes = retroflux_trace::recording::MAGIC.to_vec();
    bytes.extend(
        blake3::Hasher::new()
            .update(&[1])
            .update(guest)
            .finalize()
            .as_bytes(),
    );
    for mask in masks {
        bytes.extend(mask.to_le_bytes());
        bytes.extend([0; retroflux_trace::recording::FRAME_BYTES - 2]);
    }
    bytes.extend(blake3::hash(&bytes).as_bytes());
    std::fs::write(path, bytes).unwrap();
}

#[test]
fn invalid_counts_and_roms_fail_before_the_trace_header() {
    let guest = rom(&[0x18, 0xfe]);
    for (bytes, count) in [(&guest[..], 0), (&guest, 10_000_001), (&[], 1)] {
        let mut out = Vec::new();
        assert!(capture(&mut out, bytes, Model::Dmg, Format::Bus, count, None).is_err());
        assert!(out.is_empty());
    }
}

#[test]
fn movie_start_and_rom_are_checked_before_recording() {
    let guest = rom(&[0]);
    let other = rom(&[1]);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("one.rfm");
    write_movie(&path, &guest, &[0]);
    for first in [0, 2] {
        assert!(open_movie(&path, &guest, first).is_err());
    }
    assert!(open_movie(&path, &other, 1).is_err());

    // A verified movie can still be passed to capture with the wrong ROM.
    let movie = open_movie(&path, &guest, 1).unwrap();
    let mut out = Vec::new();
    assert!(capture(&mut out, &other, Model::Dmg, Format::Bus, 1, Some(&movie)).is_err());
    assert!(out.is_empty());
}

#[test]
fn a_short_output_buffer_leaves_only_the_written_prefix() {
    let guest = rom(&[0x3e, 0x42]);
    for format in [Format::Bus, Format::Instructions] {
        let mut complete = Vec::new();
        capture(&mut complete, &guest, Model::Dmg, format, 2, None).unwrap();
        let mut short = vec![0; complete.len() - 1];
        let err = capture(&mut short[..], &guest, Model::Dmg, format, 2, None).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::WriteZero);
        assert_eq!(short, complete[..short.len()]);
    }
}

#[test]
fn native_movie_uses_export_controls_including_pre_roll() {
    let guest = rom(&[0x18, 0xfe]);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("controls.rfm");
    // Raw libretro P1 masks: hold X/Y and both direction pairs through
    // the start, release, then press each of the eight GB buttons.
    write_movie(
        &path,
        &guest,
        &[0x2f2, 0x2f2, 0x2f2, 0x2f2, 0, 256, 1, 4, 8, 128, 64, 16, 32],
    );

    let reference = Recording::open(&path, &guest, 2).unwrap();
    let native = open_movie(&path, &guest, 2).unwrap();
    assert_eq!(&reference.buttons()[..5], [3, 3, 0, 0, 0]);
    assert_eq!(
        native.buttons(),
        [0xf0, 0xf0, 0xf0, 0xf0, 0, 1, 2, 4, 8, 16, 32, 64, 128]
    );
    let header = |m: &Recording| m.header(Format::Bus, Model::Dmg, 1);
    assert_eq!(header(&native), header(&reference));
}

#[test]
fn movie_preserves_prefix_time_and_samples_the_next_buttons() {
    // Select just the action row; read P1 in a loop. The port completes
    // the instruction straddling its step boundary before taking new input.
    let bytes = rom(&[0x3e, 0x10, 0xe0, 0, 0xf0, 0, 0x18, 0xfc]);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("actions.rfm");
    write_movie(&path, &bytes, &[0, 256]);
    let movie = open_movie(&path, &bytes, 2).unwrap();
    let mut out = Vec::new();
    capture(&mut out, &bytes, Model::Dmg, Format::Bus, 5, Some(&movie)).unwrap();
    let mut reader = TraceReader::new(&out[..], out.len() as u64).unwrap();
    assert_eq!(reader.header(), movie.header(Format::Bus, Model::Dmg, 5));
    let mut events = Vec::new();
    while let Some(Record::Bus(e)) = reader.read().unwrap() {
        events.push((reader.frame().unwrap(), e.ticks, e.address, e.data));
    }
    assert_eq!(
        events,
        [
            (2, 65732, 0x104, 0xf0),
            (2, 65736, 0x105, 0),
            (2, 65740, 0xff00, 0xde),
            (2, 65744, 0x106, 0x18),
            (2, 65748, 0x107, 0xfc)
        ]
    );
}

#[test]
fn halt_wait_does_not_fill_a_short_movie_with_fake_records() {
    let guest = rom(&[0x76]);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("halt.rfm");
    write_movie(&path, &guest, &[0]);
    let movie = open_movie(&path, &guest, 1).unwrap();
    let mut out = Vec::new();
    let result = capture(
        &mut out,
        &guest,
        Model::Dmg,
        Format::Instructions,
        2,
        Some(&movie),
    );
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
    assert!(TraceReader::new(&out[..], out.len() as u64).is_err());

    // Supply the advertised size to inspect the prefix despite the truncation.
    let header = movie.header(Format::Instructions, Model::Dmg, 2);
    let mut reader = TraceReader::new(&out[..], header.file_size()).unwrap();
    assert_eq!(reader.header(), header);
    let Some(Record::Instruction(i)) = reader.read().unwrap() else {
        panic!()
    };
    assert_eq!((reader.frame(), i.ticks, i.opcode), (Some(1), 0, 0x76));
    assert_eq!(
        reader.read().unwrap_err().kind(),
        io::ErrorKind::UnexpectedEof
    );
}

#[test]
fn duplicate_consumes_a_movie_step_but_only_the_next_input_reaches_the_guest() {
    use retroflux_sdk::{Button, Content};
    use retroflux_test_host::TestHost;

    // Delay 8200 ticks, toggle LCDC briefly and copy the action row to WRAM.
    let bytes = rom(&[
        6, 0, 5, 0x20, 0xfd, 6, 0, 5, 0x20, 0xfd, 0xaf, 0xe0, 0x40, 0x3e, 0x91, 0xe0, 0x40, 0x3e,
        0x10, 0xe0, 0, 0xf0, 0, 0xea, 0, 0xc0, 0x18, 0xf9,
    ]);
    let mut host = TestHost::<GameBoy>::load(Content::Bytes(&bytes)).unwrap();
    host.run_frames(1).unwrap();
    assert_eq!(host.session().system_ram()[0], 0xdf);
    let samples = host.audio.samples().len();
    for (button, expected) in [(Button::A, 0xdf), (Button::B, 0xdd)] {
        host.input.push([((0, button.control()), 1)].into());
        host.run_frames(1).unwrap();
        assert_eq!(host.session().system_ram()[0], expected);
        if button == Button::A {
            assert_eq!(host.audio.samples().len(), samples);
        }
    }

    // Gambatte's first JOYP read and WRAM write after the duplicate.
    let gb = GameBoy::new(&bytes, ModelPreference::Auto).unwrap();
    let mut accesses = Vec::new();
    run(gb, Format::Bus, 9, Some(&[0, 1, 2]), 2, |step, record| {
        let Record::Bus(e) = record else { panic!() };
        if e.address == 0xff00 || e.address == 0xc000 {
            accesses.push((step, e.ticks, e.kind, e.address, e.data));
        }
        Ok(())
    })
    .unwrap();
    assert_eq!(
        accesses,
        [
            (3, 144144, Read, 0xff00, 0xdd),
            (3, 144160, Write, 0xc000, 0xdd)
        ]
    );
}
