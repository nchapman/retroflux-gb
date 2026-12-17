//! Compare batched execution with the detailed dot pipeline.

use super::*;

#[test]
fn batches_match_dot_snapshots_including_partial_scans_and_multiple_frames() {
    for model in [Model::Dmg, Model::Cgb] {
        let mut reference = Ppu::new(model);
        reference.lcdc |= LCDC_OBJ_ENABLE | LCDC_WIN_ENABLE;
        reference.scx = 7;
        reference.wx = 2;
        reference.stat = 0x78;
        reference.vram[..16].fill(0x55);
        for (i, x) in [167, 168, 175, 176, 0, 8, 12, 32, 34, 90, 99]
            .into_iter()
            .enumerate()
        {
            reference.oam[i * 4..i * 4 + 2].copy_from_slice(&[16, x]);
        }
        let mut batched = reference.clone();
        let mut elapsed = 0;
        for end in [
            0, 3, 4, 9, 18, 79, 80, 81, 250, 340, 401, 451, 452, 456, 533, 65_663, 65_664, 69_770,
            70_224, 211_001,
        ] {
            let mut expected = Interrupts::default();
            let mut actual = Interrupts::default();
            for _ in elapsed..end {
                reference.tick(&mut expected);
            }
            batched.advance(end - elapsed, &mut actual);
            assert_eq!(actual, expected, "{model:?} dot {end}");
            assert!(
                snapshot(&batched) == snapshot(&reference),
                "{model:?} dot {end}"
            );
            assert!(batched.frame() == reference.frame());
            assert_eq!(batched.take_hdma_request(), reference.take_hdma_request());
            elapsed = end;
        }
    }
}

#[test]
fn mid_tile_observations_match_the_dot_pipeline() {
    for model in [Model::Dmg, Model::Cgb] {
        for (scroll, window, sprite) in [(0, 255, 0), (5, 103, 0), (251, 57, 139), (7, 0, 0)] {
            let mut reference = Ppu::new(model);
            reference.scx = scroll;
            reference.lcdc |= LCDC_WIN_ENABLE | LCDC_OBJ_ENABLE;
            reference.wx = window;
            if sprite != 0 {
                reference.oam[..4].copy_from_slice(&[16, sprite, 0x41, 0]);
            }
            for (i, byte) in reference.vram.iter_mut().enumerate() {
                *byte = (i as u8).wrapping_mul(73).wrapping_add((i >> 8) as u8);
            }
            for (i, word) in reference.bg_palette.colors.iter_mut().enumerate() {
                *word = i as u16 * 433;
            }
            let mut actual = reference.clone();
            let mut expected_irq = Interrupts::default();
            let mut irq = Interrupts::default();
            for span in [93, 8, 43, 7, 67, 37, 201, 252] {
                for _ in 0..span {
                    reference.tick(&mut expected_irq);
                }
                actual.advance(span, &mut irq);
                assert!(
                    snapshot(&reference) == snapshot(&actual),
                    "{model:?} SCX={scroll} WX={window} dot={}",
                    actual.dot
                );
                assert!(reference.frame() == actual.frame());
                assert_eq!(expected_irq, irq);
                // Subsequent reads must use the new map row, without
                // refetching pixels already latched before the write.
                reference.scy = reference.scy.wrapping_add(3);
                actual.scy = reference.scy;
            }
        }
    }
}

#[test]
fn event_bounds_never_skip_an_interrupt_or_hdma_edge() {
    for (model, lead) in [(Model::Dmg, 4), (Model::Cgb, 4), (Model::Cgb, 2)] {
        for stat in [
            STAT_LYC_INT,
            STAT_OAM_INT,
            STAT_HBLANK_INT | STAT_VBLANK_INT,
        ] {
            let mut reference = Ppu::new(model);
            let mut irq = Interrupts::default();
            reference.write_lcdc(0, &mut irq, lead);
            reference.write(0xFF41, stat, &mut irq);
            assert_eq!(reference.dots_to_event(), u32::MAX);
            let parked = snapshot(&reference);
            reference.advance(u32::MAX, &mut irq);
            assert!(snapshot(&reference) == parked);
            reference.write_lcdc(0xb3, &mut irq, lead);
            assert!(reference.dots_to_event() > 1);
            reference.oam[..4].copy_from_slice(&[17, 8, 0, 0]);
            let mut batched = reference.clone();
            let mut deadline = 0;
            let mut previous = 0;
            for dot in 1..=70_224u32 {
                // Check every prediction made since the previous observed edge.
                let bound = reference.dots_to_event();
                assert!(bound > 0);
                deadline = deadline.max(dot - 1 + bound);
                irq.flagged = 0;
                reference.tick(&mut irq);
                let hdma = reference.take_hdma_request();
                assert_eq!(irq.flagged & VBLANK != 0, dot == 65_664 - u32::from(lead));
                if stat == STAT_LYC_INT {
                    assert_eq!(
                        irq.flagged & STAT != 0,
                        dot == 153 * 456 + 8 - u32::from(lead)
                    );
                }
                if hdma || irq.flagged != 0 {
                    assert!(
                        deadline <= dot,
                        "{model:?} {stat:#x}: {deadline} past {dot}"
                    );
                    let mut actual = Interrupts::default();
                    batched.advance(dot - previous - 1, &mut actual);
                    assert_eq!(actual.flagged, 0);
                    assert!(!batched.take_hdma_request());
                    batched.advance(1, &mut actual);
                    assert_eq!(actual, irq);
                    assert_eq!(batched.take_hdma_request(), hdma);
                    previous = dot;
                }
            }
        }
    }
}
