//! The CPU can sample IF and contend with DMA without an I/O barrier.
//! Compare those observations before settling, then compare all device phases.

use super::{Bus, bus};
use crate::interrupt::{SERIAL, STAT, TIMER, VBLANK};
use crate::state::Writer;
use crate::{DOTS_PER_FRAME, Model};

const NORMAL_DOTS_PER_M_CYCLE: u64 = 4;
const DOUBLE_SPEED_DOTS_PER_M_CYCLE: u64 = 2;
const LCDC: u16 = 0xff40;
const LCD_ON: u8 = 0x91;
const KEY1: u16 = 0xff4d;
const IF: u16 = 0xff0f;
const TIMA: u16 = 0xff05;
const TAC: u16 = 0xff07;
const FAST_TIMER: u8 = 0x05;
const SC: u16 = 0xff02;
const INTERNAL_CLOCK: u8 = 0x81;
const FAST_INTERNAL_CLOCK: u8 = 0x83;

#[test]
fn clearing_if_before_the_timer_reload_does_not_erase_its_interrupt() {
    let mut b = bus(Model::Dmg);
    b.poke_raw(TIMA, 0xff);
    b.poke_raw(TAC, FAST_TIMER);
    b.pass_dots(4); // post-boot phase $cc: TIMA just overflowed
    assert_eq!(b.peek(TIMA), 0);
    b.write(IF, 0);
    assert_eq!(b.read(IF), 0xe0 | TIMER);
}

#[test]
fn coincidence_follows_hblank_even_when_the_stat_line_stayed_high() {
    let mut b = bus(Model::Dmg);
    b.write(LCDC, 0);
    b.write(0xff45, 2);
    b.write(0xff41, 0x48);
    b.write(LCDC, LCD_ON);
    b.pass_dots(456 + 400);
    assert_ne!(b.peek(IF) & STAT, 0);
    b.write(IF, 0);
    b.pass_dots(48);
    assert_eq!(b.peek(IF) & STAT, STAT);
}

#[test]
fn dmg_replacing_lyc_before_the_line_edge_cancels_the_old_request() {
    let mut b = bus(Model::Dmg);
    b.write(LCDC, 0);
    b.write(0xff45, 145);
    b.write(0xff41, 0x40);
    b.write(LCDC, LCD_ON);
    b.pass_dots(145 * 456 - 8);
    b.write(0xff45, 0);
    assert_eq!(b.read(IF) & STAT, 0);
}

fn snapshot(bus: &mut Bus) -> Vec<u8> {
    bus.synchronize();
    let mut bytes = vec![0; Bus::STATE_BYTES];
    bus.save(&mut Writer::new(&mut bytes));
    bytes
}

fn assert_settled_eq(actual: &mut Bus, reference: &mut Bus) {
    let actual = snapshot(actual);
    let expected = snapshot(reference);
    assert_eq!(
        actual.iter().zip(expected).position(|(&a, b)| a != b),
        None,
        "first different snapshot byte at dot {}",
        reference.dots()
    );
}

fn check_next_request(normal: &mut Bus, request: u8) {
    let mut eager = normal.clone();
    let mut split = normal.clone();
    let start_dots = normal.dots();
    assert_eq!(normal.interrupts().flagged & request, 0);
    let mut elapsed_m_cycles = 0usize;
    while eager.interrupts().flagged & request == 0 {
        assert!(
            eager.dots() - start_dots < DOTS_PER_FRAME as u64,
            "missing IF {request:#04x}"
        );
        eager.idle();
        eager.synchronize();
        normal.idle();
        elapsed_m_cycles += 1;
        assert_eq!(
            normal.interrupts(),
            eager.interrupts(),
            "dot {}",
            normal.dots()
        );
    }

    // Replay with a host return one M-cycle before the observed edge.
    for _ in 1..elapsed_m_cycles {
        split.idle();
    }
    split.synchronize();
    assert_eq!(split.interrupts().flagged & request, 0);
    split.idle();
    assert_eq!(split.interrupts(), eager.interrupts());
    assert_settled_eq(&mut split, &mut eager);
    assert_settled_eq(normal, &mut eager);
}

#[test]
fn boot_div_and_timer_interrupt_share_the_same_edge() {
    // In boot_div-dmgABCmgb the DIV read at T=48 (mod 256) still
    // samples the old value, but the read at T=52 sees the next one.
    const DIV: u16 = 0xff04;
    const DIV_TIMER: u8 = 0x07; // TIMA ticks on the DIV increment.
    let mut dmg = bus(Model::Dmg);
    dmg.write(TIMA, 0xff);
    dmg.write(TAC, DIV_TIMER);
    while dmg.dots() < 48 {
        dmg.idle();
    }
    assert_eq!(dmg.read(DIV), 0xab);
    assert_eq!(dmg.interrupts().flagged & TIMER, 0);
    assert_eq!(dmg.read(DIV), 0xac);
    assert_eq!(dmg.interrupts().flagged & TIMER, TIMER, "reload at T=56");
}

#[test]
fn disabling_tac_on_a_high_bit_can_request_an_interrupt_before_the_next_fetch() {
    for model in [Model::Dmg, Model::Cgb] {
        let mut b = bus(model);
        b.write(TIMA, 0xff);
        b.write(0xff04, 0);
        b.write(TAC, FAST_TIMER);
        b.write(TAC, 0); // bit 3 high, eight T-cycles after the DIV write
        assert_eq!(b.interrupts().flagged & TIMER, TIMER);
    }
}

#[test]
fn timer_reload_and_serial_completion_are_visible_without_an_io_read() {
    const TWO_TICKS_TO_OVERFLOW: u8 = 0xfe;
    for (model, double_speed) in [(Model::Dmg, false), (Model::Cgb, false), (Model::Cgb, true)] {
        let mut normal = bus(model);
        if double_speed {
            normal.write(KEY1, 1);
            normal.stop();
        }
        normal.write(IF, 0);
        normal.write(
            SC,
            if model.is_cgb() {
                FAST_INTERNAL_CLOCK
            } else {
                INTERNAL_CLOCK
            },
        );
        normal.write(TAC, FAST_TIMER);
        // Shorten the timer deadline while a serial byte is in flight.
        normal.write(TIMA, TWO_TICKS_TO_OVERFLOW);
        check_next_request(&mut normal, TIMER);
        check_next_request(&mut normal, SERIAL);
    }
}

#[test]
fn lcd_requests_are_visible_without_reading_stat() {
    const STAT_CONTROL: u16 = 0xff41;
    const HBLANK_IRQ: u8 = 0x08;
    for model in [Model::Dmg, Model::Cgb] {
        let mut normal = bus(model);
        normal.write(LCDC, 0);
        normal.write(STAT_CONTROL, HBLANK_IRQ);
        normal.write(LCDC, LCD_ON);
        normal.write(IF, 0);
        check_next_request(&mut normal, STAT);
        check_next_request(&mut normal, VBLANK);
    }
}

#[test]
fn speed_switch_settles_deferred_cycles_at_the_old_rate() {
    const DEFERRED_M_CYCLES: usize = 7;
    let mut normal = bus(Model::Cgb);
    normal.write(LCDC, 0);
    normal.write(TAC, FAST_TIMER);
    for expected_dots in [DOUBLE_SPEED_DOTS_PER_M_CYCLE, NORMAL_DOTS_PER_M_CYCLE] {
        normal.write(KEY1, 1);
        let mut eager = normal.clone();
        for _ in 0..DEFERRED_M_CYCLES {
            normal.idle();
            eager.idle();
            eager.synchronize();
        }
        normal.stop();
        eager.stop();
        assert_settled_eq(&mut normal, &mut eager);
        let before = normal.dots();
        normal.idle();
        assert_eq!(normal.dots() - before, expected_dots);
    }
}

#[cfg(feature = "stats")]
#[test]
fn hblank_stall_does_not_reopen_an_invalidated_window() {
    const HDMA5: u16 = 0xff55;
    const ONE_HBLANK_BLOCK: u8 = 0x80;
    const TRANSFER_COMPLETE: u8 = 0xff;
    let mut cgb = bus(Model::Cgb);
    cgb.write(HDMA5, ONE_HBLANK_BLOCK);
    let before = cgb.work;
    while cgb.peek(HDMA5) != TRANSFER_COMPLETE {
        assert!(cgb.dots() < DOTS_PER_FRAME as u64);
        cgb.idle();
    }
    // Each M-cycle while armed is a DMA step. The nested stall
    // adds the block and its completion cycle, which OAM DMA sees apart. It
    // is neither an invalidation nor a deadline.
    const STALL_SPANS: u64 = 2;
    let dma_steps = cgb.work.dma_steps - before.dma_steps;
    assert!(dma_steps > 0);
    assert_eq!(
        cgb.work.synchronizations - before.synchronizations,
        dma_steps + STALL_SPANS
    );
    assert_eq!(cgb.work.stall_spans - before.stall_spans, STALL_SPANS);
    assert_eq!(cgb.work.closed_windows, before.closed_windows);
    assert_eq!(cgb.work.deadlines, before.deadlines);
}

#[test]
fn wram_dma_contends_rom_only_on_dmg() {
    for model in [Model::Dmg, Model::Cgb] {
        let mut bus = bus(model);
        for offset in 0..crate::dma::LENGTH {
            bus.write(0xc000 + u16::from(offset), offset + 1);
        }
        bus.write(0xff46, 0xc0);
        assert_eq!(bus.read(0x4000), 0);
        for byte in 1..=crate::dma::LENGTH {
            assert_eq!(bus.read(0x4000), if model.is_cgb() { 0 } else { byte });
            assert_eq!(bus.peek(0xFDFF), byte);
        }
        assert_eq!(bus.read(0x4000), 0);
    }
}

#[test]
fn non_barrier_reads_observe_dma_contention_and_hblank_stalls() {
    const WRAM: u16 = 0xc000;
    const CONTENDED_ADDRESS: u16 = WRAM + 1;
    const OAM_DMA: u16 = 0xff46;
    const HDMA5: u16 = 0xff55;
    const ONE_HBLANK_BLOCK: u8 = 0x80;
    const START_DELAY_M_CYCLES: usize = 2;
    let mut normal = bus(Model::Cgb);
    normal.write(LCDC, 0);
    for offset in 0..crate::dma::LENGTH {
        normal.write(WRAM + u16::from(offset), offset);
    }
    normal.write(LCDC, LCD_ON);
    normal.write(HDMA5, ONE_HBLANK_BLOCK);
    normal.write(OAM_DMA, (WRAM >> 8) as u8);
    let mut eager = normal.clone();
    let start_dots = normal.dots();
    let span_m_cycles = START_DELAY_M_CYCLES + usize::from(crate::dma::LENGTH);
    for m_cycle in 1..=span_m_cycles {
        eager.idle();
        eager.synchronize();
        assert_eq!(
            normal.read(CONTENDED_ADDRESS),
            eager.peek(CONTENDED_ADDRESS),
            "M-cycle {m_cycle}"
        );
        assert_eq!(normal.dots(), eager.dots(), "M-cycle {m_cycle}");
    }
    assert!(normal.dots() - start_dots > span_m_cycles as u64 * NORMAL_DOTS_PER_M_CYCLE);
    assert_settled_eq(&mut normal, &mut eager);
}

#[test]
fn cgb_cartridge_dma_leaves_work_ram_writable() {
    let mut bus = bus(Model::Cgb);
    bus.write(0xff46, 0x40);
    bus.idle();
    bus.write(0xc000, 0x52);
    assert_eq!(bus.ppu.oam[0], 0);
    assert_eq!(bus.read(0xe000), 0x52);
}

#[test]
#[should_panic(expected = "stall must span whole CPU M-cycles")]
fn reject_a_partial_stall_before_rounding_timer_deadlines() {
    let mut bus = bus(Model::Dmg);
    bus.poke_raw(0xffff, TIMER);
    bus.pass_dots(6);
}

#[test]
fn vram_write_settles_the_lcd_before_dispatching_an_overdue_timer() {
    for (address, vector) in [(0x8000, 0x48), (0xc000, 0x50)] {
        let mut b = bus(Model::Cgb);
        b.double_speed = true;
        b.poke_raw(LCDC, 0);
        b.poke_raw(0xff41, 0x20);
        b.pass_dots(6);
        b.poke_raw(LCDC, LCD_ON);
        b.pass_dots(442);
        b.poke_raw(TIMA, 0xff);
        b.poke_raw(TAC, FAST_TIMER);
        b.poke_raw(IF, 0);
        b.poke_raw(0xffff, STAT | TIMER);
        b.pass_dots(8);
        b.begin_instruction();
        b.idle();
        assert_eq!(b.interrupts().pending(), STAT | TIMER);
        b.write(address, 0);
        b.finish_instruction();
        assert_eq!(b.acknowledge_interrupt(), Some(vector));
    }
}

#[test]
fn stat_read_settles_the_lcd_before_dispatching_an_overdue_timer() {
    // LY is unchanged until the next line, so reading it settles nothing.
    for (address, vector) in [(0xff41, 0x48), (0xff44, 0x50), (0xc000, 0x50)] {
        let mut b = bus(Model::Cgb);
        b.double_speed = true;
        b.poke_raw(LCDC, 0);
        b.poke_raw(0xff41, 0x20);
        b.pass_dots(6);
        b.poke_raw(LCDC, LCD_ON);
        b.pass_dots(442);
        b.poke_raw(TIMA, 0xff);
        b.poke_raw(TAC, FAST_TIMER);
        b.poke_raw(IF, 0);
        b.poke_raw(0xffff, STAT | TIMER);
        b.pass_dots(8);
        b.begin_instruction();
        b.idle();
        assert_eq!(b.interrupts().pending(), STAT | TIMER);
        b.read(address);
        b.finish_instruction();
        assert_eq!(b.acknowledge_interrupt(), Some(vector), "{address:#x}");
    }
}

#[test]
fn vblank_can_precede_tima_at_normal_speed_after_a_key1_switch() {
    // An LCD enabled at double speed keeps a two-dot lead, so at normal
    // speed VBlank falls halfway through the cycle, before TIMA's edge.
    let mut simultaneous = 0;
    for (phase, tima) in (0..8).flat_map(|phase| (0xe0..=0xff).map(move |tima| (phase, tima))) {
        let mut b = bus(Model::Cgb);
        b.double_speed = true;
        b.poke_raw(LCDC, 0);
        b.pass_dots(phase * 2);
        b.poke_raw(LCDC, LCD_ON);
        b.poke_raw(KEY1, 1);
        b.stop();
        assert!(!b.double_speed);
        b.pass_dots(143 * 456);
        b.poke_raw(TIMA, tima);
        b.poke_raw(TAC, FAST_TIMER);
        b.poke_raw(IF, 0);
        b.poke_raw(0xffff, VBLANK | TIMER);
        while b.interrupts().pending() == 0 {
            b.begin_instruction();
            b.idle();
            b.finish_instruction();
        }
        if b.interrupts().pending() == VBLANK | TIMER {
            simultaneous += 1;
            assert_eq!(b.acknowledge_interrupt(), Some(0x40));
        }
    }
    assert_ne!(simultaneous, 0);
}

#[test]
fn double_speed_hblank_can_precede_tima_within_one_machine_cycle() {
    // LCD starts at dot 6. Fine scroll puts the STAT edge at dot 257
    // or 258, either side of TIMA's request at CPU tick 515.
    for (scroll, vector, pending) in [(1, 0x48, TIMER), (2, 0x50, STAT)] {
        let mut b = bus(Model::Cgb);
        b.double_speed = true;
        b.poke_raw(LCDC, 0);
        b.poke_raw(0xff41, 8);
        b.poke_raw(0xff43, scroll);
        b.pass_dots(6);
        b.poke_raw(LCDC, LCD_ON);
        b.pass_dots(242);
        b.poke_raw(TIMA, 0xff);
        b.poke_raw(TAC, FAST_TIMER);
        b.poke_raw(IF, 0);
        b.poke_raw(0xffff, STAT | TIMER);
        b.pass_dots(8);
        assert_eq!(b.interrupts().pending(), 0);
        b.idle();
        assert_eq!(b.interrupts().pending(), STAT | TIMER);
        assert_eq!(b.acknowledge_interrupt(), Some(vector));
        assert_eq!(b.interrupts().pending(), pending);
    }
}

#[test]
fn cgb_hblank_request_tracks_key1_without_restarting_the_lcd_on_restore() {
    let mut original = bus(Model::Cgb);
    original.write(LCDC, 0);
    original.write(0xff41, 8);
    original.write(KEY1, 1);
    original.write(LCDC, LCD_ON);
    original.stop();
    original.pass_dots(456 - 4);
    original.write(IF, 0);
    let image = snapshot(&mut original);
    let mut restored = bus(Model::Cgb);
    restored
        .load(&mut crate::state::Reader::new(&image))
        .unwrap();
    for machine in [&mut original, &mut restored] {
        // The original write led the renderer by four dots. At double
        // speed the unscrolled mode-0 request is at line-clock dot 252.
        machine.pass_dots(246 - 2);
        assert_eq!(machine.interrupts().flagged & STAT, 0);
        machine.idle();
        assert_eq!(machine.interrupts().flagged & STAT, STAT);
    }
}
