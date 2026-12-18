//! CPU observations around CGB LCD edges, including double-speed operation.

use super::*;

#[test]
fn cgb_stat_enters_drawing_on_the_last_oam_dot() {
    for cycle in [2, 4] {
        let mut ppu = Ppu::new(Model::Cgb);
        let mut irq = Interrupts::default();
        ppu.write_lcdc(0, &mut irq, cycle);
        ppu.write_lcdc(0x91, &mut irq, cycle);
        ppu.advance(Dots(456 + 80 - u32::from(cycle)), &mut irq);
        assert_eq!(ppu.read(0xff41) & 3, 2);
        ppu.advance(Dots(u32::from(cycle)), &mut irq);
        assert_eq!(ppu.read(0xff41) & 3, 3);
    }
}

#[test]
fn cgb_stat_coincidence_changes_after_the_interrupt_edge() {
    for cycle in [2, 4] {
        let mut ppu = Ppu::new(Model::Cgb);
        let mut irq = Interrupts::default();
        ppu.write_lcdc(0, &mut irq, cycle);
        ppu.write(0xff45, 1, &mut irq);
        ppu.write(0xff41, STAT_LYC_INT, &mut irq);
        ppu.write_lcdc(0x91, &mut irq, cycle);
        ppu.advance(Dots(456 - u32::from(cycle)), &mut irq);
        assert_eq!(irq.flagged & STAT, STAT);
        assert_eq!(ppu.read(0xff41) & 4, 0);
        ppu.write(0xff45, 0, &mut irq);
        assert_eq!(ppu.read(0xff41) & 4, if cycle == 2 { 4 } else { 0 });
        ppu.write(0xff45, 1, &mut irq);
        ppu.advance(Dots(u32::from(cycle)), &mut irq);
        assert_eq!(ppu.read(0xff41) & 4, 4);
    }
}

#[test]
fn cgb_lcd_enable_is_not_a_hblank_interrupt() {
    let mut ppu = Ppu::new(Model::Cgb);
    let mut irq = Interrupts::default();
    ppu.write_lcdc(0, &mut irq, 2);
    ppu.write(0xff41, STAT_HBLANK_INT, &mut irq);
    ppu.write_lcdc(0x91, &mut irq, 2);
    assert_eq!(ppu.read(0xff41) & 3, 0);
    assert_eq!(irq.flagged & STAT, 0);
    ppu.advance(Dots(260), &mut irq);
    assert_eq!(irq.flagged & STAT, STAT);
}

#[test]
fn double_speed_hblank_interrupt_and_dma_follow_fine_scroll() {
    for scx in 0..8 {
        let mut ppu = Ppu::new(Model::Cgb);
        let mut irq = Interrupts::default();
        ppu.write_lcdc(0, &mut irq, 2);
        ppu.write(0xff41, STAT_HBLANK_INT, &mut irq);
        ppu.write(0xff43, scx, &mut irq);
        ppu.write_lcdc(0x91, &mut irq, 2);
        for start in [249 + u32::from(scx), 454] {
            ppu.advance(Dots(start), &mut irq);
            assert_eq!(irq.flagged & STAT, 0);
            ppu.tick(&mut irq);
            assert_eq!(irq.flagged & STAT, STAT);
            irq.flagged = 0;
            assert!(!ppu.take_hdma_request());
            ppu.tick(&mut irq);
            assert!(ppu.take_hdma_request());
        }
    }
}

#[test]
fn double_speed_oam_interrupt_leads_the_line_clock_by_four_cpu_ticks() {
    let mut ppu = Ppu::new(Model::Cgb);
    let mut irq = Interrupts::default();
    ppu.write_lcdc(0, &mut irq, 2);
    ppu.write(0xff41, STAT_OAM_INT, &mut irq);
    ppu.write_lcdc(0x91, &mut irq, 2);
    ppu.advance(Dots(451), &mut irq);
    assert_eq!(irq.flagged & STAT, 0);
    ppu.tick(&mut irq);
    assert_eq!(irq.flagged & STAT, STAT);
    assert_eq!(ppu.read(0xff41) & 3, 0);
    irq.flagged = 0;
    ppu.advance(Dots(4), &mut irq);
    assert_eq!(ppu.read(0xff41) & 3, 2);
    assert_eq!(irq.flagged & STAT, 0);
}

#[test]
fn double_speed_vblank_does_not_start_an_oam_scan() {
    let mut ppu = Ppu::new(Model::Cgb);
    let mut irq = Interrupts::default();
    ppu.write_lcdc(0, &mut irq, 2);
    ppu.write(0xff41, STAT_OAM_INT, &mut irq);
    ppu.write_lcdc(0x91, &mut irq, 2);
    ppu.advance(Dots(143 * 456), &mut irq);
    irq.flagged = 0;
    ppu.advance(Dots(456), &mut irq);
    assert_eq!(irq.flagged, VBLANK);
}

#[test]
fn enabling_cgb_oam_interrupt_during_scan_waits_for_the_next_edge() {
    let mut ppu = Ppu::new(Model::Cgb);
    let mut irq = Interrupts::default();
    ppu.write_lcdc(0, &mut irq, 2);
    ppu.write_lcdc(0x91, &mut irq, 2);
    ppu.advance(Dots(456 + 76), &mut irq);
    ppu.write(0xff41, STAT_OAM_INT, &mut irq);
    assert_eq!(irq.flagged & STAT, 0);
    ppu.advance(Dots(452 - 76), &mut irq);
    assert_eq!(irq.flagged & STAT, STAT);
}

#[test]
fn last_pixel_sprite_delays_double_speed_hdma_but_not_the_mode_zero_request() {
    let mut ppu = Ppu::new(Model::Cgb);
    ppu.irq_lead = 2;
    ppu.oam[..2].copy_from_slice(&[16, 167]);
    ppu.stat = STAT_HBLANK_INT;
    let mut irq = Interrupts::default();
    ppu.advance(Dots(250), &mut irq);
    assert_eq!(irq.flagged & STAT, STAT);
    ppu.advance(Dots(6), &mut irq);
    assert!(!ppu.take_hdma_request());
    ppu.tick(&mut irq);
    assert!(ppu.take_hdma_request());
}

#[test]
fn double_speed_stat_after_key1_without_lcd_restart_uses_the_new_poll_phase() {
    let mut ppu = Ppu::new(Model::Cgb);
    let mut irq = Interrupts::default();
    ppu.write(0xff43, 1, &mut irq);
    ppu.advance(Dots(250), &mut irq);
    assert_eq!(ppu.read_stat(false) & 3, 0);
    assert_eq!(ppu.read_stat(true) & 3, 3);
    ppu.tick(&mut irq);
    assert_eq!(ppu.read_stat(true) & 3, 0);
}
