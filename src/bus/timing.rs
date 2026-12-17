//! Machine scheduling. The CPU owns the leading edge (`dots`); other
//! devices may trail it only inside a window with no possible interaction.
//! Derive one deadline from the devices rather than duplicating their state
//! in an event queue. An I/O write invalidates the prediction. Settle the
//! devices before returning to the host; the window is never serialized.

use super::{Bus, CYCLES_PER_M_CYCLE};

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Window {
    /// Base dots through which all devices except audio have advanced.
    through: u64,
    /// First possible interaction, in absolute base dots. May be inside
    /// an M-cycle: devices see the exact edge; the CPU polls at its end.
    deadline: u64,
}

impl Window {
    pub(super) fn closed(now: u64) -> Self {
        Self {
            through: now,
            deadline: now,
        }
    }
}

impl Bus {
    /// CPU-side events are measured in T-cycles. Round *up* when crossing
    /// clock domains: never deliver an edge early, even at double speed.
    fn next_deadline(&self) -> u64 {
        if self.dma.pending() || self.hdma.active() {
            // OAM writes can race sprite evaluation. HBlank DMA can stall
            // the very access that crosses mode 0. Retain M-cycle ordering.
            return self.dots + u64::from(self.cycles_per_m_cycle());
        }
        let cpu_cycles = self
            .timer
            .cycles_to_interrupt()
            .min(self.serial.cycles_to_interrupt());
        let dots = self
            .ppu
            .dots_to_event()
            .min(cpu_cycles.div_ceil(self.speed()));
        // Blits continue even with the LCD off and bound the catch-up span.
        self.blit.next.min(self.dots + u64::from(dots))
    }

    #[inline]
    fn elapse(&mut self, dots: u32) {
        self.dots += u64::from(dots);
        #[cfg(feature = "trace")]
        let cycles = dots * self.speed();
        #[cfg(feature = "trace")]
        if let Some(probe) = &mut self.probe {
            probe.ticks += u64::from(cycles);
        }
    }

    /// A ROM fetch or plain RAM access cannot observe an intermediate
    /// device state. I/O, VRAM, OAM and cartridge data accesses always can.
    #[inline]
    pub(super) fn cpu_cycle(&mut self, barrier: bool) -> u32 {
        let step = self.cycles_per_m_cycle();
        self.elapse(step);
        if barrier || self.dots >= self.window.deadline {
            self.synchronize();
        }
        step
    }

    pub fn idle(&mut self) {
        let dots = self.cpu_cycle(false);
        self.apu.defer(dots);
    }

    /// HALT samples pending requests after at least one M-cycle, even
    /// when a request was already pending on entry. Never skip a blit or
    /// the caller's execution horizon to reach a more distant interrupt.
    pub fn halt_until(&mut self, limit: u64) {
        let step = self.cycles_per_m_cycle();
        let until = limit.min(self.window.deadline);
        let dots = if self.interrupts.pending() != 0 || until <= self.dots {
            step
        } else {
            let remaining = (until - self.dots) as u32;
            remaining.div_ceil(step) * step
        };
        self.elapse(dots);
        self.synchronize();
        self.apu.defer(dots);
    }

    /// Uninterruptible elapsed time (STOP and DMA stalls). Unlike HALT,
    /// interrupts may accumulate but cannot end the stall. Only DMA can
    /// observe another device before the caller regains control.
    pub fn pass_dots(&mut self, dots: u32) {
        self.synchronize();
        let step = self.cycles_per_m_cycle();
        debug_assert!(dots.is_multiple_of(step));
        let mut remaining = dots;
        while remaining != 0 {
            let span = if self.dma.pending() || self.hdma.active() {
                step
            } else {
                remaining
            };
            self.elapse(span);
            self.synchronize();
            remaining -= span;
        }
        self.apu.defer(dots);
    }

    /// Settle all due hardware in bus order before sampling a request or
    /// touching a device. Audio has its own cursor: its register accesses
    /// precede the tick for the current M-cycle, not follow it.
    pub fn synchronize(&mut self) {
        let dots = (self.dots - self.window.through) as u32;
        if dots == 0 {
            return;
        }
        debug_assert!(
            !(self.dma.pending() || self.hdma.active()) || dots == self.cycles_per_m_cycle()
        );
        self.window.through = self.dots;
        let cycles = dots * self.speed();
        debug_assert!(cycles.is_multiple_of(CYCLES_PER_M_CYCLE));
        self.ppu.advance(dots, &mut self.interrupts);
        self.timer.tick(cycles, &mut self.interrupts);
        self.serial.tick(cycles, &mut self.interrupts);
        if let Some(rtc) = self.cartridge.rtc_mut() {
            rtc.tick(dots);
        }
        if let Some(huc3) = self.cartridge.huc3_mut() {
            huc3.tick(dots);
        }
        if let Some((source, index)) = self.dma.step() {
            self.ppu.oam[index] = self.peek_raw(source);
        }
        if self.ppu.take_hdma_request() {
            let mut hdma = core::mem::take(&mut self.hdma);
            hdma.hblank(self);
            self.hdma = hdma;
        }
        self.window.deadline = self.next_deadline();
    }
}
