//! Timed memory access and address decoding. The bus owns the base-dot
//! timeline; timing coordinates device deadlines and synchronization.
//!
//! CPU execution uses timed fetch/read/write operations. Inspection uses
//! `peek` (with OAM DMA contention) or `peek_raw` (without it). Neither
//! inspection path charges cycles, and neither bypasses bank selection.
//! The SDK's physical memory views are separate from all three paths.

mod blit;
mod timing;
mod wram;

use blit::BlitClock;
use timing::Window;

use crate::apu::Apu;
use crate::cartridge::Cartridge;
use crate::clock::{CpuTicks, Dots};
use crate::dma::OamDma;
use crate::hdma::{Hdma, VramDmaBlock, VramDmaBus};
use crate::interrupt::{Interrupts, VBLANK};
use crate::joypad::Joypad;
use crate::model::Model;
use crate::ppu::Ppu;
use crate::serial::Serial;
use crate::state::{Reader, StateError, StateValue, Writer};
use crate::timer::Timer;

const LCD_STATUS: u16 = 0xff41;
const LCD_LINE: u16 = 0xff44;
const TIMER_REGISTERS: std::ops::RangeInclusive<u16> = 0xff04..=0xff07;
const APU_START: u16 = 0xff10;
const APU_END: u16 = 0xff3f;
const CGB_UNUSED_BYTES: usize = 6;
const OAM_TAIL_BYTES: usize = 0x60;
const HRAM_BYTES: usize = 0x7f;
const WRAM_BANK_SIZE: usize = 0x1000;
const WRAM_BANKS: usize = 8;
// Memory::stop schedules unhalt 0x20000 CPU ticks after the switch, plus
// eight ticks if the old clock was double speed.
const SWITCH_M_CYCLES: u16 = 0x8000;

/// The CPU may run ahead only if the access can't observe a device or
/// change its deadline. DMA overrides both cases at the machine deadline.
#[derive(Clone, Copy)]
enum Access {
    Read(u16),
    Write(u16),
}

impl Access {
    /// Accesses which make Gambatte's LCD process its due events. An LY
    /// read only does so once the line has changed.
    fn settles_lcd(self, cgb: bool) -> bool {
        match self {
            Self::Read(0x8000..=0x9fff | 0xfe00..=0xfe9f | LCD_STATUS)
            | Self::Write(
                0x8000..=0x9fff | 0xfe00..=0xfe9f | 0xff40..=0xff43 | 0xff45 | 0xff4a | 0xff4b,
            ) => true,
            Self::Write(0xff47..=0xff49) => !cgb,
            Self::Read(0xff69 | 0xff6b) | Self::Write(0xff69 | 0xff6b) => cgb,
            _ => false,
        }
    }

    #[inline(always)]
    fn needs_barrier(self, cartridge_has_clock: bool) -> bool {
        match self {
            // ROM reads are stable; ROM writes and cartridge RAM only
            // interact with time when the cartridge carries an RTC/HuC3.
            Self::Read(0x0000..=0x7fff) => false,
            Self::Write(0x0000..=0x7fff)
            | Self::Read(0xa000..=0xbfff)
            | Self::Write(0xa000..=0xbfff) => cartridge_has_clock,
            // WRAM and its echo, then HRAM.
            Self::Read(0xc000..=0xfdff | 0xff80..=0xfffe)
            | Self::Write(0xc000..=0xfdff | 0xff80..=0xfffe) => false,
            // Joypad and APU have no PPU/timer/serial dependency; APU
            // maintains its own deferred clock.
            Self::Read(0xff00 | APU_START..=APU_END)
            | Self::Write(0xff00 | APU_START..=APU_END) => false,
            // Passive CGB/PPU register reads and unused CGB RAM writes cannot
            // observe or alter in-flight PPU/timer/serial state. VBK ($FF4F)
            // and SVBK ($FF70) writes only need a barrier when HDMA is active
            // (checked in Bus::cpu_cycle).
            Self::Read(
                0xff40
                | 0xff42
                | 0xff43
                | 0xff45
                | 0xff47..=0xff4b
                | 0xff4d
                | 0xff4f
                | 0xff68
                | 0xff6a
                | 0xff70
                | 0xff72..=0xff77,
            )
            | Self::Write(0xff72..=0xff77) => false,
            // IE reads are passive, but writes affect interrupt arbitration.
            Self::Read(0xffff) => false,
            _ => true,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Bus {
    interrupts: Interrupts,
    timer: Timer,
    pub(crate) serial: Serial,
    pub(crate) joypad: Joypad,
    pub(crate) ppu: Ppu,
    pub(crate) cartridge: Cartridge,
    /// The SDK has already supplied elapsed seconds for this frame.
    pub(crate) external_rtc: bool,
    dma: OamDma,
    hdma: Hdma,
    // Transient: save states are only captured between instructions.
    defer_hdma: bool,
    /// What an OAM DMA copies while VRAM DMA holds the bus. Also transient.
    vram_dma: VramDmaBus,
    first_pending: u8,
    repeated_irqs: u8,
    model: Model,
    /// CGB registers nothing is mapped to ($FF72-$FF77).
    cgb_unused: [u8; CGB_UNUSED_BYTES],
    /// RP bits 7, 6 and 0. With no infrared peer the receiver stays dark.
    infrared: u8,
    /// Gambatte latches OPRI bit 0 but does not use it for sprite order.
    opri: u8,
    /// Work RAM: bank 0 at $C000, a switchable bank at $D000 (always 1 on DMG).
    wram: Box<[u8; WRAM_BANK_SIZE * WRAM_BANKS]>,
    wram_bank: usize,
    // Gambatte exposes the rest of the OAM page as RAM on CGB.
    oam_tail: [u8; OAM_TAIL_BYTES],
    hram: [u8; HRAM_BYTES],
    /// CGB double speed.
    double_speed: bool,
    /// KEY0 locks on either valid mode write, independently of the model.
    key0: u8,
    /// KEY1 bit 0: a speed switch is armed for the next STOP.
    speed_switch_armed: bool,
    pub(crate) apu: Apu,
    #[cfg(feature = "trace")]
    pub(crate) probe: Option<crate::trace::Probe>,
    #[cfg(feature = "trace")]
    pub(crate) watch: Option<retroflux_trace::watch::Watch>,
    #[cfg(feature = "trace")]
    pub(crate) instruction_pc: Option<u16>,
    /// Base-clock dots since power-on; four per M-cycle, two at double speed.
    dots: u64,
    /// Base-clock dots already deferred into `self.apu`.
    apu_through: u64,
    window: Window,
    #[cfg(feature = "stats")]
    pub(crate) work: crate::stats::BusWork,
    blit: BlitClock,
}

impl Bus {
    pub fn new(cartridge: Cartridge, model: Model) -> Self {
        let mut bus = Self {
            interrupts: Interrupts::default(),
            timer: Timer::default(),
            serial: Serial::new(model.is_cgb()),
            joypad: Joypad::default(),
            ppu: Ppu::post_boot(model),
            cartridge,
            external_rtc: false,
            dma: OamDma::post_boot(model),
            hdma: Hdma::default(),
            defer_hdma: false,
            vram_dma: VramDmaBus::default(),
            first_pending: 0,
            repeated_irqs: 0,
            model,
            cgb_unused: [0; CGB_UNUSED_BYTES],
            infrared: 0,
            opri: 0,
            wram: crate::boxed_fill(0),
            wram_bank: 1,
            oam_tail: [0; OAM_TAIL_BYTES],
            hram: [0; HRAM_BYTES],
            double_speed: false,
            key0: 0xFF,
            speed_switch_armed: false,
            apu: Apu::new(model),
            #[cfg(feature = "trace")]
            probe: None,
            #[cfg(feature = "trace")]
            watch: None,
            #[cfg(feature = "trace")]
            instruction_pc: None,
            dots: 0,
            apu_through: 0,
            window: Window::closed(0),
            #[cfg(feature = "stats")]
            work: Default::default(),
            blit: BlitClock::post_boot(model, 0),
        };
        bus.enter_post_boot_state();
        bus
    }

    /// Gambatte's no-firmware handoff at cartridge entry.
    fn enter_post_boot_state(&mut self) {
        wram::initialize(&mut self.wram, self.model);
        self.hram = if self.model.is_cgb() {
            crate::post_boot::CGB_HRAM
        } else {
            crate::post_boot::DMG_HRAM
        };
        self.wram_bank = if self.model.is_cgb() { 0 } else { 1 };
        self.cgb_unused = [0, 0, 0, 0x8f, 0, 0];
        self.infrared = 0;
        self.opri = 0;
        if self.model.is_cgb() {
            self.oam_tail = crate::post_boot::CGB_OAM_TAIL;
        }
        self.interrupts = Interrupts {
            enabled: 0,
            // The boot ROM's VBlank wait leaves the flag raised.
            flagged: VBLANK,
        };
        self.timer = Timer::post_boot(self.model);
        self.serial = Serial::new(self.model.is_cgb());
        self.apu = Apu::post_boot(self.model);
    }

    #[inline(always)]
    pub(crate) fn blit_next(&self) -> u64 {
        self.blit.next
    }

    pub(crate) fn take_blit(&mut self) -> bool {
        if self.dots < self.blit.next {
            return false;
        }
        self.synchronize();
        self.blit.take(self.dots, &mut self.ppu)
    }

    /// Base-clock dots since power-on, independent of CPU speed.
    pub fn dots(&self) -> u64 {
        self.dots
    }

    /// Base-clock dots in one M-cycle right now: four at normal speed, two
    /// at double speed, where the CPU runs twice per dot.
    pub(crate) fn m_cycle_dots(&self) -> Dots {
        CpuTicks::M_CYCLE.dots_ceil(self.double_speed)
    }

    /// Read for CGB VRAM DMA (not OAM DMA): VRAM and anything above work RAM read as $FF.
    pub fn hdma_source(&self, address: u16) -> u8 {
        if address & 0xE000 == 0x8000 || address > 0xFDFF {
            0xFF
        } else {
            self.peek_raw(address)
        }
    }

    /// Charge the time for one VRAM DMA block, plus `completion` dots.
    pub(crate) fn pass_vram_dma_block(&mut self, block: VramDmaBlock, completion: Dots) {
        self.vram_dma.block = Some(block);
        self.pass_dots(VramDmaBlock::DOTS);
        self.vram_dma.block = None;
        if completion.0 != 0 {
            self.pass_dots(completion.0);
            self.vram_dma.late_byte = None;
        }
    }

    pub fn is_cgb(&self) -> bool {
        self.model.is_cgb()
    }

    pub fn interrupts(&self) -> &Interrupts {
        &self.interrupts
    }

    #[cfg(test)]
    pub fn interrupts_mut(&mut self) -> &mut Interrupts {
        &mut self.interrupts
    }

    pub fn acknowledge_interrupt(&mut self) -> Option<u16> {
        let vector = self.interrupts.acknowledge(self.first_pending)?;
        self.interrupts.request(self.repeated_irqs);
        Some(vector)
    }

    /// Complete STOP at the old rate, returning the interruptible wait in
    /// new-speed M-cycles. Gambatte skips the padding byte without a bus read.
    pub fn stop(&mut self) -> u16 {
        self.idle();
        // Memory::stop schedules unhalt even without KEY1. Both the padding
        // cycle and the extra eight ticks depend on the *old* clock rate.
        let was_double = self.double_speed;
        if was_double {
            self.idle();
        }
        self.synchronize();
        if self.speed_switch_armed {
            self.double_speed = !self.double_speed;
            self.ppu.set_cpu_speed(self.double_speed);
            self.speed_switch_armed = false;
            self.blit
                .speed_changed(self.dots, self.ppu.lcd_enabled(), self.double_speed);
            self.window = Window::closed(self.dots);
        }
        if self.interrupts.pending() != 0 {
            // Already pending: only CGB needs a wake cycle.
            if self.model.is_cgb() {
                self.idle();
            }
            return 0;
        }
        SWITCH_M_CYCLES + if was_double { 2 } else { 0 }
    }

    pub fn valid_switch_wait(&self, remaining: u16) -> bool {
        !self.speed_switch_armed
            && remaining <= SWITCH_M_CYCLES + if self.model.is_cgb() { 2 } else { 0 }
    }

    #[inline(always)]
    pub(crate) fn sync_apu_to(&mut self, target: u64) {
        if target > self.apu_through {
            let remaining = target - self.apu_through;
            self.apu_through = target;
            defer_apu_span(&mut self.apu, remaining);
        }
    }

    pub(crate) fn flush_audio_slices(&mut self) -> (&[[i16; 2]], &[[i16; 2]]) {
        self.apu.flush_and_slices()
    }

    pub(crate) fn clear_audio_samples(&mut self) {
        self.apu.clear_samples();
    }

    #[cfg(any(test, feature = "stats"))]
    pub(crate) fn drain_audio_samples(&mut self, max: usize) -> Vec<[i16; 2]> {
        self.sync_apu_to(self.dots);
        self.apu.drain_samples(max)
    }

    /// Fast instruction/immediate fetch: ROM (`< 0x8000`) without active DMA
    /// is the overwhelming common case; everything else falls back to `read`.
    #[inline(always)]
    pub fn fetch(&mut self, address: u16) -> u8 {
        if address < 0x8000 && !self.dma.is_blocking() {
            #[cfg(feature = "trace")]
            let ticks = self.probe.as_ref().map(|probe| probe.ticks);
            self.cpu_cycle_no_barrier();
            let value = self.cartridge.read_rom(address);
            #[cfg(feature = "trace")]
            if let (Some(probe), Some(ticks)) = (&mut self.probe, ticks) {
                probe.read(ticks, address, value);
            }
            return value;
        }
        self.read(address)
    }

    #[inline(always)]
    pub fn read(&mut self, address: u16) -> u8 {
        #[cfg(feature = "trace")]
        let ticks = self.probe.as_ref().map(|probe| probe.ticks);
        let value = if address < 0x8000 {
            self.cpu_cycle_no_barrier();
            if self.dma.is_blocking() {
                self.peek(address)
            } else {
                self.cartridge.read_rom(address)
            }
        } else if (0xC000..=0xFDFF).contains(&address) {
            self.cpu_cycle_no_barrier();
            if self.dma.is_blocking() {
                self.peek(address)
            } else {
                self.wram[self.wram_offset(address)]
            }
        } else if (0xFF80..=0xFFFE).contains(&address) {
            // HRAM is never blocked by OAM DMA.
            self.cpu_cycle_no_barrier();
            self.hram[(address - 0xFF80) as usize]
        } else {
            self.read_device(address)
        };
        #[cfg(feature = "trace")]
        if let (Some(probe), Some(ticks)) = (&mut self.probe, ticks) {
            probe.read(ticks, address, value);
        }
        value
    }

    // The LCD settles its overdue events at the start of these accesses,
    // before the CPU event loop services a pending TIMA reload. Both
    // requests are then flagged at dispatch, and the LCD has priority.
    fn settle_lcd_interrupts(&mut self, access: Access) {
        if self.first_pending == crate::interrupt::TIMER && access.settles_lcd(self.is_cgb()) {
            self.first_pending |= self.interrupts.pending() & (VBLANK | crate::interrupt::STAT);
        }
    }

    fn read_device(&mut self, address: u16) -> u8 {
        self.settle_lcd_interrupts(Access::Read(address));
        // DIV, TIMA, IF, SB and SC are sampled before this M-cycle's ticks. In
        // particular, reading zero on overflow can end with IF set.
        if TIMER_REGISTERS.contains(&address)
            || address == 0xff0f
            || matches!(address, 0xff01 | 0xff02)
        {
            self.synchronize();
            let value = self.peek(address);
            self.cpu_cycle(Access::Read(address));
            return value;
        }
        let elapsed = self.cpu_cycle(Access::Read(address));
        if (APU_START..=APU_END).contains(&address) {
            self.sync_apu_to(self.dots - u64::from(elapsed.0));
            self.apu.flush();
        }
        self.peek(address)
    }

    #[inline(always)]
    pub fn write(&mut self, address: u16, value: u8) {
        #[cfg(feature = "trace")]
        if let Some(probe) = &mut self.probe {
            probe.write(address, value);
        }
        if (0xC000..=0xFDFF).contains(&address) {
            self.cpu_cycle_no_barrier();
            if self.dma.is_blocking() {
                let write_dot = self.dots - u64::from(self.m_cycle_dots().0);
                self.poke_at(address, value, write_dot);
            } else {
                self.commit_wram(address, value);
            }
        } else if (0xFF80..=0xFFFE).contains(&address) {
            self.cpu_cycle_no_barrier();
            self.hram[(address - 0xFF80) as usize] = value;
        } else {
            self.write_device(address, value);
        }
    }

    fn write_device(&mut self, address: u16, value: u8) {
        let write_dot = self.dots;
        self.settle_lcd_interrupts(Access::Write(address));
        // Overwrite IF at the write start, before any new request during
        // this cycle. Serial and timer writes use the same sampling point.
        // STAT and LYC writes also race the events due by the end of it.
        if TIMER_REGISTERS.contains(&address)
            || matches!(address, 0xff01 | 0xff02 | 0xff0f | LCD_STATUS | 0xff45)
        {
            self.synchronize();
            self.poke_at(address, value, write_dot);
            self.idle();
        } else {
            self.cpu_cycle(Access::Write(address));
            self.poke_at(address, value, write_dot);
        }
    }

    /// Read without advancing time, honouring an OAM DMA transfer in progress.
    pub fn peek(&self, address: u16) -> u8 {
        if self.dma.is_blocking() {
            if (0xFE00..=0xFEFF).contains(&address) {
                return 0xFF;
            }
            if self.dma.conflicts_with(address, self.model)
                && let Some(index) = self.dma.current_index()
            {
                return self.ppu.oam[index];
            }
        }
        self.peek_raw(address)
    }

    fn poke_at(&mut self, address: u16, value: u8, write_dot: u64) {
        if self.dma.is_blocking() {
            if self.dma.conflicts_with(address, self.model)
                && let Some(index) = self.dma.current_index()
            {
                self.ppu.write_oam_byte(index, value);
                return;
            }
            if (0xFE00..=0xFEFF).contains(&address) {
                return;
            }
        }
        self.poke_raw_at(address, value, write_dot);
    }

    /// Mapped device view, also used for the OAM DMA source. Bypasses CPU
    /// contention but not bank selection, register masks or LCD locks.
    pub fn peek_raw(&self, address: u16) -> u8 {
        match address {
            0x0000..=0x7FFF => self.cartridge.read_rom(address),
            0x8000..=0x9FFF => self.ppu.read_vram(address, self.double_speed),
            0xA000..=0xBFFF => self.cartridge.read_ram(address),
            0xC000..=0xFDFF => self.wram[self.wram_offset(address)],
            0xFE00..=0xFE9F => self.ppu.read_oam(address),
            0xFEA0..=0xFEFF if self.ppu.oam_read_blocked() => 0xff,
            0xFEA0..=0xFEFF if self.model.is_cgb() => self.oam_tail[usize::from(address - 0xfea0)],
            0xFEA0..=0xFEFF => 0,
            0xFF00..=0xFF7F => self.read_io(address),
            0xFF80..=0xFFFE => self.hram[(address - 0xFF80) as usize],
            // IE's upper bits are plain RAM: they read back as written.
            0xFFFF => self.interrupts.enabled,
        }
    }

    #[cfg(test)]
    fn poke_raw(&mut self, address: u16, value: u8) {
        self.poke_raw_at(address, value, self.dots);
    }

    fn poke_raw_at(&mut self, address: u16, value: u8, write_dot: u64) {
        match address {
            0x0000..=0x7FFF => self.cartridge.write_rom(address, value),
            0x8000..=0x9FFF => self.ppu.write_vram(address, value, self.double_speed),
            0xA000..=0xBFFF => self.cartridge.write_ram(address, value),
            0xC000..=0xFDFF => {
                self.commit_wram(address, value);
            }
            0xFE00..=0xFE9F => {
                self.ppu.write_oam(address, value);
                // A changed sprite can bring the next HBlank IRQ forward.
                self.window = Window::closed(self.dots);
            }
            0xFEA0..=0xFEFF => {
                if self.model.is_cgb() && !self.ppu.oam_blocked() {
                    self.oam_tail[usize::from(address - 0xfea0)] = value;
                }
            }
            0xFF00..=0xFF7F => self.write_io(address, value, write_dot),
            0xFF80..=0xFFFE => self.hram[(address - 0xFF80) as usize] = value,
            0xFFFF => self.interrupts.enabled = value,
        }
    }

    /// Physical WRAM banks, excluding the echo at $E000-$FDFF.
    pub(crate) fn work_ram(&self, layout: Model) -> &[u8] {
        let banks = if layout.is_cgb() { WRAM_BANKS } else { 2 };
        &self.wram[..banks * WRAM_BANK_SIZE]
    }

    // Both the fast write and the post-DMA arbitration path land here.
    #[inline(always)]
    fn commit_wram(&mut self, address: u16, value: u8) {
        let offset = self.wram_offset(address);
        #[cfg(feature = "trace")]
        let before = self.wram[offset];
        self.wram[offset] = value;
        #[cfg(feature = "trace")]
        if let Some(watch) = &mut self.watch {
            watch.store(
                retroflux_sdk::Location {
                    region: "wram",
                    offset: offset as u64,
                },
                address.into(),
                self.instruction_pc.map(u64::from),
                before,
                value,
            );
        }
    }

    pub(crate) fn wram_offset(&self, address: u16) -> usize {
        let bank = if address & 0x1000 == 0 {
            0
        } else {
            // SVBK zero reads back as zero but maps physical bank one.
            self.wram_bank.max(1)
        };
        (bank * WRAM_BANK_SIZE) | (address as usize & 0x0FFF)
    }

    // ----- I/O ----------------------------------------------------------------

    fn read_io(&self, address: u16) -> u8 {
        match address {
            0xFF00 => self.joypad.read(),
            0xFF01 => self.serial.sb,
            0xFF02 => self.serial.read_sc(),
            0xFF04 => self.timer.read_div(),
            0xFF05 => self.timer.read_tima(),
            0xFF06 => self.timer.tma,
            0xFF07 => self.timer.read_tac(),
            0xFF0F => self.interrupts.flagged | 0xE0,
            0xFF46 => self.dma.read_register(),
            APU_START..=APU_END => self.apu.read((address - APU_START) as usize),
            LCD_STATUS => self.ppu.read_stat(self.double_speed),
            LCD_LINE => self.ppu.read_ly(self.double_speed),
            0xFF40..=0xFF4B => self.ppu.read(address),
            0xFF4C => self.key0,
            0xFF4D if self.model.is_cgb() => {
                0x7E | ((self.double_speed as u8) << 7) | self.speed_switch_armed as u8
            }
            0xFF4F if self.model.is_cgb() => self.ppu.read(address),
            // HDMA1-4 are write-only.
            0xFF51..=0xFF54 => 0xFF,
            0xFF55 if self.model.is_cgb() => self.hdma.read_status(),
            0xFF56 if self.model.is_cgb() => self.infrared | 0x3e,
            0xFF68..=0xFF6B if self.model.is_cgb() => self.ppu.read(address),
            0xFF6C if self.model.is_cgb() => self.opri | 0xfe,
            0xFF70 if self.model.is_cgb() => self.wram_bank as u8 | 0xF8,
            0xFF72..=0xFF77 if self.model.is_cgb() => {
                self.cgb_unused[usize::from(address - 0xFF72)]
            }
            _ => 0xFF,
        }
    }

    fn write_io(&mut self, address: u16, value: u8, write_dot: u64) {
        // Joypad, APU, SVBK and unused CGB registers cannot move a
        // PPU/timer/serial/DMA deadline; avoid closing the window for them.
        match address {
            0xFF00 => {
                self.joypad.write(value, &mut self.interrupts);
                return;
            }
            APU_START..=APU_END => {
                self.sync_apu_to(write_dot);
                self.apu.write((address - APU_START) as usize, value);
                return;
            }
            0xFF4F if self.model.is_cgb() => {
                self.ppu.write(address, value, &mut self.interrupts);
                return;
            }
            0xFF56 if self.model.is_cgb() => {
                self.infrared = value & 0xc1;
                return;
            }
            0xFF6C if self.model.is_cgb() => {
                self.opri = value & 1;
                return;
            }
            0xFF70 if self.model.is_cgb() => {
                self.wram_bank = (value & 7) as usize;
                return;
            }
            0xFF72..=0xFF77 if self.model.is_cgb() => {
                self.write_cgb_unused(address, value);
                return;
            }
            _ => {}
        }
        // A write can move a deadline earlier, including starting DMA.
        // Reopen the window only after the next cycle sees the new state.
        self.window = Window::closed(self.dots);
        match address {
            0xFF01 => self.serial.write_sb(value),
            0xFF02 => self.serial.write_sc(value),
            0xFF04 => self.timer.write_div(),
            0xFF05 => self.timer.write_tima(value),
            0xFF06 => self.timer.write_tma(value),
            0xFF07 => self.timer.write_tac(value, &mut self.interrupts),
            0xFF0F => {
                self.interrupts.flagged = value & 0x1F;
                self.begin_dispatch_window();
            }
            0xFF46 => self.dma.start(value),
            0xFF40 => {
                let was_enabled = self.ppu.lcd_enabled();
                let cycle_dots = self.m_cycle_dots().0 as u16;
                self.ppu.write_lcdc(value, &mut self.interrupts, cycle_dots);
                let enabled = self.ppu.lcd_enabled();
                if was_enabled != enabled {
                    // The CPU drives LCDC at the start of the write cycle.
                    self.blit.lcd_changed(enabled, write_dot);
                }
                if was_enabled && !enabled {
                    let mut hdma = core::mem::take(&mut self.hdma);
                    hdma.lcd_disabled(self);
                    self.hdma = hdma;
                }
            }
            LCD_STATUS..=0xFF4B => {
                self.ppu.write(address, value, &mut self.interrupts);
            }
            0xFF4C if self.key0 == 0xFF && matches!(value, 0x04 | 0x80) => {
                self.key0 = value;
                if value == 4 {
                    self.ppu.switch_key0_palette();
                }
            }
            0xFF4D if self.model.is_cgb() => self.speed_switch_armed = value & 1 != 0,
            0xFF50 => {}
            0xFF51 if self.model.is_cgb() => self.hdma.write_source_high(value),
            0xFF52 if self.model.is_cgb() => self.hdma.write_source_low(value),
            0xFF53 if self.model.is_cgb() => self.hdma.write_destination_high(value),
            0xFF54 if self.model.is_cgb() => self.hdma.write_destination_low(value),
            0xFF55 if self.model.is_cgb() => {
                let mut hdma = core::mem::take(&mut self.hdma);
                hdma.write_control(self, value);
                self.hdma = hdma;
                // An immediate HBlank block advances devices while HDMA is
                // borrowed out, so its deadline omits the next block.
                if self.hdma.active() {
                    self.window = Window::closed(self.dots);
                }
            }
            0xFF68..=0xFF6B if self.model.is_cgb() => {
                self.ppu.write(address, value, &mut self.interrupts);
            }
            _ => {}
        }
    }

    /// Only bits 4-6 of $FF75 are writable. $FF76 and $FF77 are read-only.
    fn write_cgb_unused(&mut self, address: u16, value: u8) {
        let stored = match address {
            0xFF72..=0xFF74 => value,
            0xFF75 => value | 0x8F,
            _ => return,
        };
        self.cgb_unused[usize::from(address - 0xFF72)] = stored;
    }

    /// Set the joypad state, requesting the interrupt on a press.
    pub fn set_buttons(&mut self, buttons: crate::joypad::Buttons) {
        self.joypad.set_buttons(buttons, &mut self.interrupts);
    }

    /// Soft reset restores volatile memory but leaves cartridge RAM intact.
    pub fn reset(&mut self) {
        self.apu = Apu::new(self.model);
        self.apu_through = self.dots;
        self.joypad.reset();
        self.ppu.reset();
        self.window = Window::closed(self.dots);
        self.blit = BlitClock::post_boot(self.model, self.dots);
        self.cartridge.reset_mapper();
        self.dma = OamDma::post_boot(self.model);
        self.hdma = Hdma::default();
        self.double_speed = false;
        self.speed_switch_armed = false;
        self.key0 = 0xFF;
        self.enter_post_boot_state();
    }
}
impl Bus {
    /// Fixed size of the save-state section: every device, the memories the
    /// CPU owns, and the clock.
    pub const STATE_BYTES: usize = Interrupts::STATE_BYTES
        + Timer::STATE_BYTES
        + Serial::STATE_BYTES
        + Joypad::STATE_BYTES
        + Ppu::STATE_BYTES
        + Cartridge::STATE_BYTES
        + OamDma::STATE_BYTES
        + Hdma::STATE_BYTES
        + Model::SIZE
        + CGB_UNUSED_BYTES * u8::SIZE
        + WRAM_BANK_SIZE * WRAM_BANKS
        + u8::SIZE
        + OAM_TAIL_BYTES
        + HRAM_BYTES
        + 2 * bool::SIZE
        + Apu::STATE_BYTES
        + 2 * u64::SIZE
        + bool::SIZE;

    pub fn save(&self, writer: &mut Writer<'_>) {
        self.interrupts.save(writer);
        self.timer.save(writer);
        self.serial.save(writer);
        self.joypad.save(writer);
        self.ppu.save(writer);
        self.cartridge.save(writer);
        self.dma.save(writer);
        self.hdma.save(writer);
        writer.put(self.model);
        writer.put_slice(&self.cgb_unused);
        writer.put_slice(&self.wram[..]);
        // Older v8 images have zeroes above SVBK and the KEY1 arm bit.
        let rp = (self.infrared & 0xc0) | ((self.infrared & 1) << 5);
        writer.put(rp | (self.opri << 4) | self.wram_bank as u8);
        writer.put_slice(&self.oam_tail);
        writer.put_slice(&self.hram);
        writer.put(self.double_speed);
        let lock = match self.key0 {
            0x04 => 0x40,
            0x80 => 0x80,
            _ => 0,
        };
        writer.put(lock | u8::from(self.speed_switch_armed));
        // Encode audio at the same instant as the bus without advancing
        // the live mixer or changing when the next register access flushes it.
        if self.dots > self.apu_through {
            let mut apu = self.apu.clone();
            defer_apu_span(&mut apu, self.dots - self.apu_through);
            apu.save(writer);
        } else {
            self.apu.save(writer);
        }
        writer.put(self.dots);
        writer.put(self.blit.next);
        writer.put(self.blit.blank);
    }

    pub fn load(&mut self, reader: &mut Reader<'_>) -> Result<(), StateError> {
        self.interrupts.load(reader)?;
        self.timer.load(reader)?;
        self.serial.load(reader)?;
        self.joypad.load(reader)?;
        self.ppu.load(reader)?;
        self.cartridge.load(reader)?;
        self.dma.load(reader)?;
        self.hdma.load(reader)?;
        let model = reader.get::<Model>()?;
        if model != self.model {
            return Err(StateError::DifferentModel);
        }
        self.cgb_unused = reader
            .get_slice(CGB_UNUSED_BYTES)?
            .try_into()
            .map_err(|_| StateError::Corrupt)?;
        self.wram
            .copy_from_slice(reader.get_slice(WRAM_BANK_SIZE * WRAM_BANKS)?);
        let controls = reader.get::<u8>()?;
        let wram_bank = usize::from(controls & 0x0f);
        self.opri = (controls >> 4) & 1;
        self.infrared = (controls & 0xc0) | ((controls >> 5) & 1);
        self.oam_tail
            .copy_from_slice(reader.get_slice(OAM_TAIL_BYTES)?);
        self.hram = reader
            .get_slice(HRAM_BYTES)?
            .try_into()
            .map_err(|_| StateError::Corrupt)?;
        self.double_speed = reader.get()?;
        self.ppu.set_cpu_speed(self.double_speed);
        let keys = reader.get::<u8>()?;
        self.speed_switch_armed = keys & 1 != 0;
        self.key0 = match keys & !1 {
            0 => 0xff,
            0x40 => 0x04,
            0x80 => 0x80,
            _ => return Err(StateError::Corrupt),
        };
        self.ppu.restore_key0_palette(self.key0 == 4);
        self.apu.load(reader)?;
        self.dots = reader.get()?;
        self.apu_through = self.dots;
        self.window = Window::closed(self.dots);
        self.blit.next = reader.get()?;
        self.blit.blank = reader.get()?;
        if !self.blit.valid_at(self.dots)
            || wram_bank >= WRAM_BANKS
            || (!self.model.is_cgb()
                && (self.double_speed || self.speed_switch_armed || controls != 1))
            || self.dots > u64::MAX / 2
        {
            return Err(StateError::Corrupt);
        }
        self.wram_bank = wram_bank;
        Ok(())
    }
}

/// Advance an APU's deferred clock by an arbitrary even-dot span.
#[inline]
fn defer_apu_span(apu: &mut Apu, mut remaining: u64) {
    const MAX_CHUNK: u64 = (u32::MAX - 1) as u64;
    while remaining != 0 {
        let chunk = remaining.min(MAX_CHUNK);
        apu.defer(Dots(chunk as u32));
        remaining -= chunk;
    }
}

#[cfg(test)]
mod tests;
