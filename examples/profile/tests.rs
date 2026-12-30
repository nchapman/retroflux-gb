use super::*;

#[test]
fn window_is_one_based_and_rejects_empty_or_out_of_bounds() {
    assert_eq!(arguments(&["2", "0"]).unwrap(), (2, None, None));
    assert_eq!(worker::window(2, Some(3), 4).unwrap(), 1..4);
    for (first, count) in [(0, 1), (1, 0), (4, 2), (5, 1), (2, usize::MAX)] {
        assert!(worker::window(first, Some(count), 4).is_err());
    }
}

#[test]
fn pass_emits_only_the_measured_window() {
    let mut rom = vec![0; 32768];
    rom[0x100] = 0x76; // HALT, leaving the LCD on
    rom[0x14d] = 0xe7;
    let script = [Frame::default(); 4];
    let session = NativeSession::load(Content::Bytes(&rom)).unwrap();
    let row = observe(session, &script, 2..4).unwrap();
    #[cfg(not(feature = "profile"))]
    {
        let times = row["ns"].as_array().unwrap();
        assert_eq!(times.len(), 2);
        assert!(times.iter().all(|ns| ns.as_u64().unwrap() > 0));
        assert!(row.get("counters").is_none());
    }
    #[cfg(feature = "profile")]
    {
        let series = row["counters"].as_object().unwrap();
        assert_eq!(series.len(), 20);
        assert!(series.values().all(|s| s.as_array().unwrap().len() == 2));
        assert_eq!(series["cpu.instructions"], json!([0, 0]));
        assert_eq!(series["dma.oam_bytes"], json!([0, 0]));
        assert_eq!(series["dma.vram_blocks"], json!([0, 0]));
        assert_eq!(series["dist.bus.early_barrier.lcd_poll"], json!([0, 0]));
        assert_eq!(series["dist.bus.early_barrier.other"], json!([0, 0]));
        for i in 0..2 {
            let count = |key: &str| series[key][i].as_u64().unwrap();
            assert!(count("apu.spans") > 0);
            assert_eq!(
                count("ppu.fast_tiles") * 8 + count("ppu.detailed_pixels"),
                (retroflux_gb::WIDTH * retroflux_gb::HEIGHT) as u64,
            );
        }
        assert!(row.get("ns").is_none());
    }
}

#[cfg(feature = "profile")]
#[test]
fn observed_steps_count_dma_and_timer_without_changing_output() {
    use retroflux_compare::capture::Capture;
    use retroflux_gb::stats::ExecutionStats;

    let mut rom = vec![0; 32768];
    let code = [
        0xaf, 0xe0, 0x40, // LCD off
        0x3e, 0x01, 0xe0, 0x55, // two general-purpose VRAM DMA blocks
        0x3e, 0x80, 0xe0, 0x46, // copy VRAM page to OAM without blocking ROM fetches
        0x3e, 0x05, 0xe0, 0x07, // start the fast timer without enabling interrupts
        0x76, // HALT
    ];
    rom[0x100..0x100 + code.len()].copy_from_slice(&code);
    rom[0x143] = 0xc0;
    rom[0x14d] = 0x27;
    let load = || NativeSession::<GameBoy>::load(Content::Bytes(&rom)).unwrap();
    let (mut observed, mut plain) = (load(), load());
    let (mut left, mut right) = (Capture::default(), Capture::default());
    let mut work = ExecutionStats::default();
    for (oam, vram) in [(160, 2), (0, 0)] {
        left.begin();
        right.begin();
        assert_eq!(
            observed
                .step_observed(&mut left.host(&mut Frame::default()), &mut work)
                .unwrap(),
            plain.step(&mut right.host(&mut Frame::default())).unwrap(),
        );
        let (a, b) = (left.finish().unwrap(), right.finish().unwrap());
        assert_eq!((a.video, a.audio, a.av), (b.video, b.audio, b.av));
        assert_eq!(
            (work.bus.oam_dma_bytes, work.bus.vram_dma_blocks),
            (oam, vram)
        );
        assert!(work.bus.timer_request_spans > 0);
        assert_eq!(work.instructions == 0, oam == 0);
    }
    let snapshot = |session: &NativeSession<GameBoy>| {
        let mut bytes = vec![0; session.state_bytes()];
        session.serialize(&mut bytes).unwrap();
        bytes
    };
    assert!(snapshot(&observed) == snapshot(&plain));
}
