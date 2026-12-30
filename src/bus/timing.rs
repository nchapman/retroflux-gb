//! Machine scheduling. The CPU owns the leading edge (`dots`); other
//! devices may trail it only inside a window with no possible interaction.
//! Derive one deadline from the devices rather than duplicating their state
//! in an event queue. An I/O write invalidates the prediction. Settle the
//! devices before returning to the host; the window is never serialized.

use super::{Access, Bus, CpuTicks, Dots};

#[derive(Clone, Copy, Debug)]
pub(super) struct Window {
    /// Base dots through which all devices except audio have advanced.
    through: u64,
    /// First possible interaction, in absolute base dots. May be inside
    /// an M-cycle: devices see the exact edge; the CPU polls at its end.
    deadline: u64,
    // An already-due blit can also leave deadline == through. Only an
    // explicit closure counts as an invalidation in the work report.
    #[cfg(feature = "stats")]
    invalidated: bool,
}

impl Window {
    pub(super) fn closed(now: u64) -> Self {
        Self {
            through: now,
            deadline: now,
            #[cfg(feature = "stats")]
            invalidated: true,
        }
    }
}

impl Bus {
    /// CPU-side events are measured in T-cycles. Round *up* when crossing
    /// clock domains: never deliver an edge early, even at double speed.
    fn next_deadline(&self) -> u64 {
        if self.dma.pending() {
            // OAM writes can race sprite evaluation. Retain M-cycle ordering.
            return self.dots + u64::from(self.m_cycle_dots().0);
        }
        let cpu_deadline = self
            .timer
            .ticks_to_interrupt()
            .min(self.serial.ticks_to_interrupt())
            .dots_ceil(self.double_speed);
        let ppu_dots = if self.hdma.active() {
            self.ppu.dots_to_event()
        } else {
            self.ppu.dots_to_interrupt()
        };
        let dots = ppu_dots.min(cpu_deadline.0);
        // Blits continue even with the LCD off and bound the catch-up span.
        self.blit.next.min(self.dots + u64::from(dots))
    }

    #[inline]
    fn elapse(&mut self, elapsed: Dots) {
        self.dots += u64::from(elapsed.0);
        #[cfg(feature = "trace")]
        if let Some(probe) = &mut self.probe {
            probe.ticks += u64::from(elapsed.cpu_ticks(self.double_speed).0);
        }
    }

    #[inline(always)]
    pub(super) fn cpu_cycle_no_barrier(&mut self) {
        let elapsed = self.m_cycle_dots();
        self.elapse(elapsed);
        if self.dots >= self.window.deadline {
            self.synchronize();
        }
    }

    /// Charge the access before deciding whether devices must catch up.
    /// Inside the predicted window, [`Access::needs_barrier`] classifies
    /// ordinary accesses. STAT and LY polls also need a runtime proof that
    /// the register stayed constant through the end of this cycle.
    #[inline]
    pub(super) fn cpu_cycle(&mut self, access: Access) -> Dots {
        let elapsed = self.m_cycle_dots();
        self.elapse(elapsed);
        let barrier = if self.dots < self.window.deadline {
            match access {
                Access::Read(super::LCD_STATUS) => !self
                    .ppu
                    .stat_unchanged_for((self.dots - self.window.through) as u32),
                Access::Read(super::LCD_LINE) => !self
                    .ppu
                    .ly_unchanged_for((self.dots - self.window.through) as u32),
                _ => access.needs_barrier(self.cartridge.has_clock()),
            }
        } else {
            true
        };
        if barrier {
            #[cfg(feature = "stats")]
            if self.dots < self.window.deadline {
                self.work.early_barriers += 1;
                if matches!(access, Access::Read(super::LCD_STATUS | super::LCD_LINE)) {
                    self.work.early_lcd_reads += 1;
                }
            }
            self.synchronize();
        }
        elapsed
    }

    #[inline(always)]
    pub fn idle(&mut self) {
        self.cpu_cycle_no_barrier();
    }

    /// HALT samples pending requests after at least one M-cycle, even
    /// when a request was already pending on entry. Never skip a blit or
    /// the caller's execution horizon to reach a more distant interrupt.
    pub fn halt_until(&mut self, limit: u64) {
        self.begin_dispatch_window();
        let m_cycle_dots = self.m_cycle_dots().0;
        let until = limit.min(self.window.deadline);
        let dots = if self.interrupts.pending() != 0 || until <= self.dots {
            m_cycle_dots
        } else {
            let remaining = (until - self.dots) as u32;
            remaining.div_ceil(m_cycle_dots) * m_cycle_dots
        };
        #[cfg(feature = "stats")]
        {
            self.work.halted_dots += u64::from(dots);
        }
        self.elapse(Dots(dots));
        self.synchronize();
    }

    /// A speed switch can outlast a blit or include DMA stalls. Charge all
    /// elapsed cycles, not just the interval requested from the scheduler.
    pub fn wait_for_switch(&mut self, limit: u64, remaining: &mut u16) {
        let cycle = u64::from(self.m_cycle_dots().0);
        let end = self.dots + u64::from(*remaining) * cycle;
        self.halt_until(limit.min(end));
        *remaining = (end.saturating_sub(self.dots) / cycle) as u16;
    }

    /// Uninterruptible elapsed time (DMA stalls). Unlike HALT,
    /// interrupts may accumulate but cannot end the stall. Only DMA can
    /// observe another device before the caller regains control.
    pub fn pass_dots(&mut self, dots: u32) {
        let m_cycle_dots = self.m_cycle_dots().0;
        assert!(
            dots.is_multiple_of(m_cycle_dots),
            "stall must span whole CPU M-cycles"
        );
        self.synchronize();
        let mut remaining = dots;
        while remaining != 0 {
            let span = if self.dma.pending() || self.hdma.active() {
                m_cycle_dots
            } else if self.interrupts.enabled & crate::interrupt::TIMER != 0 {
                // Don't merge two timer reloads into one pending bit.
                let next = self
                    .timer
                    .ticks_to_interrupt()
                    .dots_ceil(self.double_speed)
                    .0;
                remaining.min(next).next_multiple_of(m_cycle_dots)
            } else {
                remaining
            };
            // A stall is explicit elapsed time, not a prediction. In
            // particular, HDMA may be borrowing the bus inside a catch-up.
            self.elapse(Dots(span));
            #[cfg(feature = "stats")]
            {
                self.work.stall_spans += 1;
            }
            self.advance_devices(Dots(span));
            remaining -= span;
        }
    }

    /// Settle all due hardware in bus order before sampling a request or
    /// touching a device. Audio has its own cursor: its register accesses
    /// precede the tick for the current M-cycle, not follow it.
    pub fn synchronize(&mut self) {
        let elapsed = Dots((self.dots - self.window.through) as u32);
        if elapsed.0 == 0 {
            return;
        }
        #[cfg(feature = "stats")]
        {
            if self.dma.pending() || self.hdma.active() {
                self.work.dma_steps += 1;
            } else if self.window.invalidated {
                self.work.closed_windows += 1;
            } else if self.window.deadline > self.window.through
                && self.dots >= self.window.deadline
            {
                self.work.deadlines += 1;
            }
        }
        self.advance_devices(elapsed);
    }

    fn advance_devices(&mut self, elapsed: Dots) {
        debug_assert_eq!(self.dots - self.window.through, u64::from(elapsed.0));
        debug_assert!(!self.dma.pending() || elapsed == self.m_cycle_dots());
        #[cfg(feature = "stats")]
        {
            self.work.synchronizations += 1;
            self.window.invalidated = false;
        }
        // An HBlank request below can re-enter device advancement through
        // pass_dots. Mark this span consumed before charging that stall.
        self.window.through = self.dots;
        let ticks = elapsed.cpu_ticks(self.double_speed);
        debug_assert!(ticks.0.is_multiple_of(CpuTicks::M_CYCLE.0));
        // Gambatte schedules TIMA at overflow + 3, just before its
        // reload is visible to the CPU at +4. Memory::event can dispatch
        // that request before processing the LCD event due at +4.
        let pending = self.interrupts.pending();
        let mut requests = super::Interrupts::default();
        self.timer.advance(ticks, &mut requests);
        #[cfg(feature = "stats")]
        if requests.flagged & crate::interrupt::TIMER != 0 {
            self.work.timer_request_spans += 1;
        }
        let mut lcd_span = elapsed;
        if pending == 0 && requests.flagged & self.interrupts.enabled != 0 {
            // DMG and double-speed CGB can enter HBlank mid-M-cycle.
            // In double speed the penultimate dot precedes TIMA by one
            // CPU tick; only the final dot falls after its request.
            self.advance_lcd(Dots(elapsed.0 - 1), &mut requests);
            lcd_span = Dots(1);
            self.first_pending = requests.flagged & self.interrupts.enabled;
        }
        self.advance_lcd(lcd_span, &mut requests);
        self.serial.advance(ticks, &mut requests);
        // The oracle can acknowledge an older request before processing
        // a second overdue event. IF remains readable until CPU dispatch.
        // IE may unmask an older flag in this same instruction. The new
        // request must survive acknowledgement of that older flag too.
        self.repeated_irqs |= self.interrupts.flagged & requests.flagged;
        self.interrupts.request(requests.flagged);
        if !self.external_rtc {
            if let Some(rtc) = self.cartridge.rtc_mut() {
                rtc.advance(elapsed);
            } else if let Some(huc3) = self.cartridge.huc3_mut() {
                huc3.advance(elapsed);
            }
        }
        let vram_dma_byte = if self.dma.pending() {
            self.vram_dma.next(elapsed)
        } else {
            None
        };
        if let Some((source, index)) = self.dma.step() {
            #[cfg(feature = "stats")]
            {
                self.work.oam_dma_bytes += 1;
            }
            let (index, data) =
                vram_dma_byte.unwrap_or_else(|| (index, self.oam_dma_source(source)));
            self.write_dma_byte(index, data);
        }
        // Discard unarmed requests immediately: an HDMA5 write later in
        // this instruction must not retroactively claim an earlier edge.
        if !self.defer_hdma || !self.hdma.active() {
            self.service_hblank();
        }
        self.window.deadline = self.next_deadline();
    }

    /// CGB excludes the WRAM echo. Only DMG page $FF has a zero source; other
    /// invalid pages use Gambatte's disabled RAM. The copy reads VRAM through
    /// a direct pointer, so drawing does not lock it out.
    fn oam_dma_source(&self, source: u16) -> u8 {
        match source {
            0x8000..=0x9FFF => self.ppu.read_vram_unlocked(source),
            0xE000.. if self.is_cgb() => 0xFF,
            0xFF00.. => 0,
            0xFE00.. => 0xFF,
            _ => self.peek_raw(source),
        }
    }

    /// VRAM DMA can redirect a byte past the 160 of OAM proper.
    fn write_dma_byte(&mut self, index: usize, data: u8) {
        if let Some(tail) = index.checked_sub(crate::dma::LENGTH.into()) {
            self.oam_tail[tail] = data;
        } else {
            self.ppu.write_oam_byte(index, data);
        }
    }

    fn advance_lcd(&mut self, elapsed: Dots, requests: &mut super::Interrupts) {
        if self.dma.is_blocking() {
            self.ppu.advance_during_oam_dma(elapsed, requests);
        } else {
            self.ppu.advance(elapsed, requests);
        }
    }

    pub(crate) fn begin_dispatch_window(&mut self) {
        self.first_pending = self.interrupts.pending();
        self.repeated_irqs = 0;
    }

    pub(crate) fn begin_instruction(&mut self) {
        self.begin_dispatch_window();
        self.defer_hdma = true;
    }

    pub(crate) fn finish_instruction(&mut self) {
        self.defer_hdma = false;
        if self.hdma.active() && self.service_hblank() {
            self.window.deadline = self.next_deadline();
        }
    }

    fn service_hblank(&mut self) -> bool {
        if !self.ppu.take_hdma_request() {
            return false;
        }
        let mut hdma = core::mem::take(&mut self.hdma);
        hdma.hblank(self);
        self.hdma = hdma;
        true
    }
}
