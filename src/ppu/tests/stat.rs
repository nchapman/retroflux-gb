//! STAT requests as Gambatte schedules them, checked against its pinned core.

use super::*;

/// The first dot of line 1 at which `source` requests an interrupt.
fn request_dot(ppu: &mut Ppu) -> Option<u16> {
    let mut irq = Interrupts::default();
    ppu.advance(Dots(u32::from(DOTS_PER_LINE)), &mut irq);
    irq.flagged = 0;
    (1..400).find(|_| {
        ppu.tick(&mut irq);
        irq.flagged & STAT != 0
    })
}

fn hblank_ppu(model: Model, wx: u8, sprite_x: Option<u8>) -> Ppu {
    let mut ppu = Ppu::new(model);
    ppu.stat = STAT_HBLANK_INT;
    ppu.lcdc |= LCDC_WIN_ENABLE | LCDC_OBJ_ENABLE;
    ppu.wx = wx;
    if let Some(x) = sprite_x {
        ppu.oam[..2].copy_from_slice(&[17, x]);
        ppu.oam_mask_dirty = true;
    }
    ppu
}

#[test]
fn a_window_at_wx_166_starts_too_late_to_delay_the_hblank_request() {
    for model in [Model::Dmg, Model::Cgb] {
        let expected = request_dot(&mut hblank_ppu(model, 255, None));
        assert!(expected.is_some());
        assert_eq!(request_dot(&mut hblank_ppu(model, 166, None)), expected);
        assert_ne!(request_dot(&mut hblank_ppu(model, 165, None)), expected);
    }
}

#[test]
fn a_sprite_on_the_last_pixel_never_delays_the_hblank_request() {
    for model in [Model::Dmg, Model::Cgb] {
        for wx in [160, 165, 166, 255] {
            let expected = request_dot(&mut hblank_ppu(model, wx, None));
            let actual = request_dot(&mut hblank_ppu(model, wx, Some(167)));
            assert_eq!(actual, expected, "{model:?} wx={wx}");
        }
    }
}

#[test]
fn a_normal_speed_cgb_lyc_write_requests_five_dots_later_even_after_restore() {
    let mut ppu = Ppu::new(Model::Cgb);
    let mut irq = Interrupts::default();
    ppu.stat = STAT_LYC_INT;
    ppu.lyc = 200;
    ppu.advance(Dots(456 + 100), &mut irq);
    ppu.write(0xff45, 1, &mut irq);
    ppu.advance(Dots(4), &mut irq);
    assert_eq!(irq.flagged & STAT, 0);
    let mut restored = Ppu::new(Model::Cgb);
    restored.load(&mut Reader::new(&snapshot(&ppu))).unwrap();
    for ppu in [&mut ppu, &mut restored] {
        irq.flagged = 0;
        ppu.tick(&mut irq);
        assert_eq!(irq.flagged & STAT, STAT);
    }
}

#[test]
fn enabling_cgb_hblank_requests_on_the_last_tick_waits_for_the_next_line() {
    let request = request_dot(&mut hblank_ppu(Model::Cgb, 255, None)).unwrap();
    for (first, scheduled) in [(0, false), (STAT_HBLANK_INT, true)] {
        let mut ppu = Ppu::new(Model::Cgb);
        let mut irq = Interrupts::default();
        ppu.stat = first;
        ppu.advance(Dots(456 + 100), &mut irq);
        // Disabling the source leaves the event of this line scheduled.
        ppu.write(0xff41, 0, &mut irq);
        ppu.advance(Dots(u32::from(request) - 101), &mut irq);
        irq.flagged = 0;
        ppu.write(0xff41, STAT_HBLANK_INT, &mut irq);
        ppu.tick(&mut irq);
        assert_eq!(irq.flagged & STAT != 0, scheduled);
    }
}

#[test]
fn reject_unknown_stat_event_bits() {
    let mut ppu = Ppu::new(Model::Cgb);
    let mut bytes = snapshot(&ppu);
    ppu.restore_stat_events(2).unwrap();
    let pending = snapshot(&ppu);
    let stat_events = bytes.iter().zip(&pending).position(|(a, b)| a != b);
    let stat_events = stat_events.unwrap();
    for (byte, valid) in [(0, true), (1, true), (0x80, false), (0x0c, false)] {
        bytes[stat_events] = byte;
        let loaded = Ppu::new(Model::Cgb).load(&mut Reader::new(&bytes));
        assert_eq!(loaded.is_ok(), valid, "{byte:#x}");
    }
}
