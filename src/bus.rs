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
use crate::hdma::Hdma;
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
    joypad: Joypad,
    pub(crate) ppu: Ppu,
    pub(crate) cartridge: Cartridge,
    dma: OamDma,
    hdma: Hdma,
    model: Model,
    /// CGB registers nothing is mapped to ($FF72-$FF77); plain RAM.
    cgb_unused: [u8; CGB_UNUSED_BYTES],
    /// Work RAM: bank 0 at $C000, a switchable bank at $D000 (always 1 on DMG).
    wram: Box<[u8; WRAM_BANK_SIZE * WRAM_BANKS]>,
    wram_bank: usize,
    // Gambatte exposes the rest of the OAM page as RAM on CGB.
    oam_tail: [u8; OAM_TAIL_BYTES],
    hram: [u8; HRAM_BYTES],
    /// CGB double speed.
    double_speed: bool,
    /// KEY1 bit 0: a speed switch is armed for the next STOP.
    speed_switch_armed: bool,
    pub(crate) apu: Apu,
    #[cfg(feature = "trace")]
    pub(crate) probe: Option<crate::trace::Probe>,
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
            dma: OamDma::post_boot(model),
            hdma: Hdma::default(),
            model,
            cgb_unused: [0; CGB_UNUSED_BYTES],
            wram: Box::new([0; WRAM_BANK_SIZE * WRAM_BANKS]),
            wram_bank: 1,
            oam_tail: [0; OAM_TAIL_BYTES],
            hram: [0; HRAM_BYTES],
            double_speed: false,
            speed_switch_armed: false,
            apu: Apu::new(model),
            #[cfg(feature = "trace")]
            probe: None,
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

    pub fn interrupts(&self) -> &Interrupts {
        &self.interrupts
    }

    pub fn interrupts_mut(&mut self) -> &mut Interrupts {
        &mut self.interrupts
    }

    /// Complete STOP at the old rate, returning the interruptible wait in
    /// new-speed M-cycles. Gambatte skips the padding byte without a bus read.
    pub fn stop(&mut self) -> u16 {
        self.idle();
        if !self.speed_switch_armed {
            return 0;
        }
        if self.double_speed {
            self.idle();
        }
        self.synchronize();
        self.double_speed = !self.double_speed;
        self.speed_switch_armed = false;
        self.blit
            .speed_changed(self.dots, self.ppu.lcd_enabled(), self.double_speed);
        self.window = Window::closed(self.dots);
        if self.interrupts.pending() != 0 {
            // Already pending: just the CGB wake cycle, not a HALT poll.
            self.idle();
            return 0;
        }
        self.switch_duration()
    }

    fn switch_duration(&self) -> u16 {
        SWITCH_M_CYCLES + if self.double_speed { 0 } else { 2 }
    }

    pub fn valid_switch_wait(&self, remaining: u16) -> bool {
        self.model.is_cgb() && !self.speed_switch_armed && remaining <= self.switch_duration()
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

    fn read_device(&mut self, address: u16) -> u8 {
        // DIV and TIMA are sampled before this M-cycle's ticks. In
        // particular, reading zero on overflow can end with IF set.
        if TIMER_REGISTERS.contains(&address) {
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
                let offset = self.wram_offset(address);
                self.wram[offset] = value;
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
        // A falling edge caused by this write can finish reloading
        // before the CPU decides whether to fetch another opcode.
        if TIMER_REGISTERS.contains(&address) {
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
            if self.dma.conflicts_with(address)
                && let Some(index) = self.dma.current_index()
            {
                return self.ppu.oam[index];
            }
        }
        self.peek_raw(address)
    }

    fn poke_at(&mut self, address: u16, value: u8, write_dot: u64) {
        if self.dma.is_blocking() {
            if self.dma.conflicts_with(address)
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
            0x8000..=0x9FFF => self.ppu.read_vram(address),
            0xA000..=0xBFFF => self.cartridge.read_ram(address),
            0xC000..=0xFDFF => self.wram[self.wram_offset(address)],
            0xFE00..=0xFE9F => self.ppu.read_oam(address),
            0xFEA0..=0xFEFF if self.ppu.oam_blocked() => 0xff,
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
            0x8000..=0x9FFF => self.ppu.write_vram(address, value),
            0xA000..=0xBFFF => self.cartridge.write_ram(address, value),
            0xC000..=0xFDFF => {
                let offset = self.wram_offset(address);
                self.wram[offset] = value;
            }
            0xFE00..=0xFE9F => self.ppu.write_oam(address, value),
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

    fn wram_offset(&self, address: u16) -> usize {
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
            0xFF4D if self.model.is_cgb() => {
                0x7E | ((self.double_speed as u8) << 7) | self.speed_switch_armed as u8
            }
            0xFF4F if self.model.is_cgb() => self.ppu.read(address),
            // HDMA1-4 are write-only.
            0xFF51..=0xFF54 => 0xFF,
            0xFF55 if self.model.is_cgb() => self.hdma.read_status(),
            0xFF68..=0xFF6B if self.model.is_cgb() => self.ppu.read(address),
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
                self.joypad.write(value);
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
            0xFF70 if self.model.is_cgb() => {
                self.wram_bank = (value & 7) as usize;
                return;
            }
            0xFF72..=0xFF77 if self.model.is_cgb() => {
                self.cgb_unused[usize::from(address - 0xFF72)] = value;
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
            0xFF0F => self.interrupts.flagged = value & 0x1F,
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
            }
            0xFF68..=0xFF6B if self.model.is_cgb() => {
                self.ppu.write(address, value, &mut self.interrupts);
            }
            _ => {}
        }
    }

    /// Set the joypad state, requesting the interrupt on a press.
    pub fn set_buttons(&mut self, buttons: crate::joypad::Buttons) {
        self.joypad.set_buttons(buttons, &mut self.interrupts);
    }

    /// Soft reset restores volatile memory but leaves cartridge RAM intact.
    pub fn reset(&mut self) {
        self.apu = Apu::new(self.model);
        self.apu_through = self.dots;
        self.joypad = Joypad::default();
        self.ppu.reset();
        self.window = Window::closed(self.dots);
        self.blit = BlitClock::post_boot(self.model, self.dots);
        self.cartridge.reset_mapper();
        self.dma = OamDma::post_boot(self.model);
        self.hdma = Hdma::default();
        self.double_speed = false;
        self.speed_switch_armed = false;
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
        writer.put(self.wram_bank as u8);
        writer.put_slice(&self.oam_tail);
        writer.put_slice(&self.hram);
        writer.put(self.double_speed);
        writer.put(self.speed_switch_armed);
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
        let wram_bank = reader.get::<u8>()? as usize;
        self.oam_tail
            .copy_from_slice(reader.get_slice(OAM_TAIL_BYTES)?);
        self.hram = reader
            .get_slice(HRAM_BYTES)?
            .try_into()
            .map_err(|_| StateError::Corrupt)?;
        self.double_speed = reader.get()?;
        self.speed_switch_armed = reader.get()?;
        self.apu.load(reader)?;
        self.dots = reader.get()?;
        self.apu_through = self.dots;
        self.window = Window::closed(self.dots);
        self.blit.next = reader.get()?;
        self.blit.blank = reader.get()?;
        if !self.blit.valid_at(self.dots)
            || wram_bank >= WRAM_BANKS
            || (!self.model.is_cgb()
                && (self.double_speed || self.speed_switch_armed || wram_bank != 1))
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
mod tests {
    use super::*;
    use crate::cartridge::Cartridge;
    use crate::dma::LENGTH;

    mod timing;

    fn bus(model: Model) -> Bus {
        let mut rom = vec![0u8; 32 * 1024];
        rom[0x143] = model as u8 * 0xC0;
        rom[0x14D] = rom[0x134..=0x14C]
            .iter()
            .fold(0u8, |acc, byte| acc.wrapping_sub(*byte).wrapping_sub(1));
        Bus::new(Cartridge::parse(&rom).unwrap(), model)
    }

    #[test]
    fn cgb_misc_io_uses_six_distinct_bytes_and_is_unmapped_on_dmg() {
        for model in [Model::Cgb, Model::Dmg] {
            let mut bus = bus(model);
            for n in 0..6 {
                bus.write(0xFF72 + n, 0x30 + n as u8);
            }
            for n in 0..6 {
                let expected = if model.is_cgb() { 0x30 + n as u8 } else { 0xFF };
                assert_eq!(bus.read(0xFF72 + n), expected);
            }
        }
    }

    #[test]
    fn snapshots_resume_after_generated_io_writes_on_both_models() {
        let mut image = vec![0; Bus::STATE_BYTES];
        let mut actual = image.clone();
        for model in [Model::Dmg, Model::Cgb] {
            let mut original = bus(model);
            let mut restored = bus(model);
            // Walk every IO register in a permuted order with reproducible
            // values and delays. Raw accesses aren't masked during OAM DMA.
            let mut seed = 0xD07_5EED_u32;
            for i in 0..512 {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let address = 0xFF00 + (i * 53 % 128);
                original.poke_raw(address, (seed >> 24) as u8);
                original.save(&mut Writer::new(&mut image));
                restored
                    .load(&mut Reader::new(&image))
                    .unwrap_or_else(|err| panic!("{model:?} step {i}, {address:#06x}: {err}"));
                let dots = 4 * (1 + (seed >> 8) % 256);
                for machine in [&mut original, &mut restored] {
                    machine.pass_dots(dots);
                    machine.take_blit();
                }
                assert_eq!(original.peek_raw(address), restored.peek_raw(address));
                original.save(&mut Writer::new(&mut image));
                restored.save(&mut Writer::new(&mut actual));
                assert!(image == actual, "{model:?} step {i}, {address:#06x}");
            }
        }
    }

    #[test]
    fn all_device_snapshots_use_exactly_their_declared_size() {
        let bus = bus(Model::Cgb);
        let mut bytes = vec![0; Bus::STATE_BYTES];
        macro_rules! check {
            ($field:ident, $device:ty) => {{
                let mut writer = Writer::new(&mut bytes);
                bus.$field.save(&mut writer);
                assert_eq!(
                    writer.position(),
                    <$device>::STATE_BYTES,
                    stringify!($field)
                );
            }};
        }
        check!(interrupts, Interrupts);
        check!(timer, Timer);
        check!(serial, Serial);
        check!(joypad, Joypad);
        check!(ppu, Ppu);
        check!(cartridge, Cartridge);
        check!(dma, OamDma);
        check!(hdma, Hdma);
        check!(apu, Apu);
    }

    #[test]
    fn reset_clears_ie_even_with_vblank_requested() {
        for model in [Model::Dmg, Model::Cgb] {
            let mut bus = bus(model);
            bus.poke_raw(0xffff, 0xff);
            bus.reset();
            assert_eq!(bus.peek_raw(0xffff), 0);
            assert_eq!(bus.peek_raw(0xff0f), 0xe1);
            assert_eq!(bus.interrupts().pending(), 0);
        }
    }

    #[test]
    fn cgb_oam_tail_is_writable_and_survives_restore_but_not_reset() {
        let mut dmg = bus(Model::Dmg);
        dmg.write(0xfea0, 0x34);
        assert_eq!(dmg.read(0xfea0), 0);

        let mut cgb = bus(Model::Cgb);
        let read = |bus: &Bus| (0xfea0..=0xfeff).map(|a| bus.peek(a)).collect::<Vec<_>>();
        let initial = read(&cgb);
        for (i, chunk) in initial.chunks(8).enumerate() {
            assert_eq!(
                chunk,
                &[
                    [8, 1, 0xef, 0xde, 6, 0x4a, 0xcd, 0xbd],
                    [0, 0x90, 0xf7, 0x7f, 0xc0, 0xb1, 0xbc, 0xfb],
                    [0x24, 0x13, 0xfd, 0x3a, 0x10, 0x10, 0xad, 0x45],
                ][i / 4]
            );
        }
        cgb.write(0xfea0, 0x34);
        cgb.write(0xfeff, 0x56);
        let mut state = vec![0; Bus::STATE_BYTES];
        cgb.save(&mut Writer::new(&mut state));
        cgb.reset();
        assert_eq!(read(&cgb), initial);
        cgb.load(&mut Reader::new(&state)).unwrap();
        assert_eq!(cgb.read(0xfea0), 0x34);
        assert_eq!(cgb.read(0xfeff), 0x56);
        cgb.write(0xff46, 0xc0);
        cgb.pass_dots(16);
        assert_eq!(cgb.peek(0xfea0), 0xff);
        cgb.poke_at(0xfea0, 0, cgb.dots());
        assert_eq!(cgb.peek_raw(0xfea0), 0x34);
    }

    #[test]
    fn video_oam_and_high_ram_match_gambatte_after_load_and_reset() {
        // BLAKE3 of the visible VRAM banks, OAM and $FF80-$FFFE in order,
        // from setInitialVram and setInitial{Dmg,Cgb}Ioamhram in initstate.cpp.
        for (model, expected) in [
            (
                Model::Dmg,
                "b91e7f0500a6d7f479671ac0bea3e0bf261f9357fa659e44dac3df6b72f123d0",
            ),
            (
                Model::Cgb,
                "2b235ee0bb25109a4d49bc45dfbe94452a4aa57d59b3a569784bbfa6d8501224",
            ),
        ] {
            let mut bus = bus(model);
            let size = if model.is_cgb() { 0x4000 } else { 0x2000 };
            for _ in 0..2 {
                let mut digest = blake3::Hasher::new();
                digest
                    .update(&bus.ppu.vram[..size])
                    .update(&bus.ppu.oam)
                    .update(&bus.hram);
                assert_eq!(digest.finalize().to_string(), expected, "{model:?}");
                bus.ppu.vram.fill(0x55);
                bus.ppu.oam.fill(0x55);
                bus.hram.fill(0x55);
                bus.reset();
            }
        }
    }

    #[test]
    fn startup_wave_ram_matches_the_pinned_cpu_bus_trace() {
        for (model, expected) in [
            (
                Model::Dmg,
                [
                    0x71, 0x72, 0xd5, 0x91, 0x58, 0xbb, 0x2a, 0xfa, 0xcf, 0x3c, 0x54, 0x75, 0x48,
                    0xcf, 0x8f, 0xd9,
                ],
            ),
            (
                Model::Cgb,
                [
                    0, 255, 0, 255, 0, 255, 0, 255, 0, 255, 0, 255, 0, 255, 0, 255,
                ],
            ),
        ] {
            let bus = bus(model);
            assert_eq!(
                std::array::from_fn(|i| bus.peek_raw(0xff30 + i as u16)),
                expected
            );
        }
    }

    #[test]
    fn cgb_startup_registers_match_the_pinned_cpu_bus_trace() {
        let mut bus = bus(Model::Cgb);
        let addresses = [
            0xff46, 0xff47, 0xff48, 0xff49, 0xff68, 0xff69, 0xff6a, 0xff6b, 0xff70, 0xff75, 0xff80,
        ];
        for _ in 0..2 {
            assert_eq!(
                addresses.map(|a| bus.peek_raw(a)),
                [0, 0xfc, 0, 0, 0xc0, 0xff, 0xc1, 0, 0xf8, 0x8f, 0xce]
            );
            bus.poke_raw(0xff68, 2);
            assert_eq!(bus.peek_raw(0xff69), 0xff);
            bus.poke_raw(0xff6a, 2);
            assert_eq!(bus.peek_raw(0xff6b), 0xf2);
            bus.poke_raw(0xff6a, 3);
            assert_eq!(bus.peek_raw(0xff6b), 0xab);
            bus.poke_raw(0xff70, 3);
            bus.poke_raw(0xff75, 0x40);
            bus.reset();
        }
    }

    #[test]
    fn post_boot_work_ram_matches_gambatte_in_every_bank() {
        // BLAKE3 over the physical bytes returned by the pinned initstate.cpp
        // setInitialDmgWram (8 KiB) and setInitialCgbWram (32 KiB).
        for (model, expected) in [
            (
                Model::Dmg,
                "6d0c893654ca1eb9686f0607dcec263dee13ce894f36a7e3310d731e358cc96d",
            ),
            (
                Model::Cgb,
                "5deda261bea25ff71cbf38f27916bf45e905e0e7f337c0b01e7670150dac2c04",
            ),
        ] {
            let mut bus = bus(model);
            let digest = |bus: &Bus| blake3::hash(bus.work_ram(model)).to_string();
            assert_eq!(digest(&bus), expected, "{model:?} load");
            bus.wram.fill(0x5a);
            bus.reset();
            assert_eq!(digest(&bus), expected, "{model:?} reset");
        }
    }

    #[test]
    fn wram_echoes_the_low_bank_and_banks_the_upper_one() {
        let mut bus = bus(Model::Cgb);
        bus.poke_raw(0xC100, 0x11);
        bus.poke_raw(0xD100, 0x22);
        bus.poke_raw(0xE100, 0x33);
        bus.poke_raw(0xF100, 0x44);
        assert_eq!(bus.peek_raw(0xC100), 0x33, "echo overwrites bank 0");
        assert_eq!(bus.peek_raw(0xD100), 0x44, "echo at +0x2000 hits bank 1");
        bus.poke_raw(0xFF70, 2);
        assert_eq!(bus.peek_raw(0xD100), 0, "bank 2 is fresh");
        bus.poke_raw(0xD100, 0x55);
        bus.poke_raw(0xFF70, 1);
        assert_eq!(bus.peek_raw(0xD100), 0x44);
        bus.poke_raw(0xFF70, 0);
        assert_eq!(bus.peek_raw(0xD100), 0x44, "bank 0 selects bank 1");
    }

    fn setup_vram_copy(bus: &mut Bus) {
        // The source and destination are both aligned down to 16 bytes.
        for n in 0..32 {
            bus.poke_raw(0xC120 + n, n as u8 + 1);
        }
        bus.poke_raw(0xFF51, 0xC1);
        bus.poke_raw(0xFF52, 0x2F);
        bus.poke_raw(0xFF53, 0xE3);
        bus.poke_raw(0xFF54, 0x4F);
    }

    #[test]
    fn general_dma_skips_only_bytes_blocked_by_drawing() {
        // Gambatte readback after LCD restart, with SCX=0 or 7. HDMA5 finishes
        // five M-cycles after LCDC, then each byte arrives two dots apart.
        for (double, start, scx, blocked) in [
            (false, 20, 0, 27..112),
            (false, 20, 7, 27..115),
            (true, 10, 0, 33..119),
            (true, 10, 7, 33..123),
        ] {
            let mut bus = bus(Model::Cgb);
            bus.double_speed = double;
            bus.poke_raw(0xff40, 0);
            bus.poke_raw(0xff4f, 1);
            bus.poke_raw(0xff51, 0xc0);
            for i in 0..256 {
                bus.poke_raw(0xc000 + i, 0x5a);
                bus.poke_raw(0x8000 + i, 0);
            }
            bus.poke_raw(0xff43, scx);
            bus.poke_raw(0xff40, 0x91);
            bus.pass_dots(start);
            bus.poke_raw(0xff55, 14);
            bus.poke_raw(0xff40, 0);
            for i in 0..240 {
                let expected = if blocked.contains(&i) { 0 } else { 0x5a };
                assert_eq!(
                    bus.peek_raw(0x8000 + i),
                    expected,
                    "double={double}, byte {i}"
                );
            }
        }
    }

    #[test]
    fn general_dma_targets_the_selected_vram_bank_and_finishes_at_cpu_speed() {
        for double_speed in [false, true] {
            let mut bus = bus(Model::Cgb);
            bus.double_speed = double_speed;
            bus.poke_raw(0xFF4F, 1);
            setup_vram_copy(&mut bus);
            let start = bus.dots();
            bus.poke_raw(0xFF55, 1);
            assert_eq!(bus.dots() - start, if double_speed { 66 } else { 68 });
            assert_eq!(bus.peek_raw(0xFF55), 0xFF);
            for n in 0..32 {
                assert_eq!(bus.peek_raw(0x8340 + n), n as u8 + 1);
            }
            bus.poke_raw(0xFF4F, 0);
            assert_eq!(bus.peek_raw(0x8340), 0);
        }
    }

    #[test]
    fn lcdc_deadline_uses_write_start_even_when_hdma_stalls_the_cycle() {
        let mut bus = bus(Model::Cgb);
        setup_vram_copy(&mut bus);
        bus.poke_raw(0xff55, 0x80);
        bus.pass_dots(10 * 456 - 160 + 252);
        let write_start = bus.dots();
        bus.write(0xff40, 0);
        assert_eq!(bus.dots() - write_start, 4 + 32 + 4);
        // Re-enable just past the four-line off event, not four lines
        // after the DMA finished. The next scan must be blank.
        bus.pass_dots(4 * 456 - 40);
        assert!(!bus.take_blit());
        bus.write(0xff40, 0x91);
        bus.pass_dots(144 * 456 - 4);
        assert!(bus.take_blit());
    }

    #[test]
    fn hblank_dma_copies_one_block_per_visible_line_and_can_be_cancelled() {
        for cancel in [false, true] {
            let mut bus = bus(Model::Cgb);
            setup_vram_copy(&mut bus);
            bus.poke_raw(0xFF55, 0x81);
            assert_eq!(bus.peek_raw(0xFF55), 1);
            // CGB starts in VBlank at line 144, dot 160. Reach line 0 HBlank.
            bus.pass_dots(10 * 456 - 160 + 300);
            assert_eq!(bus.peek_raw(0xFF55), 0);
            assert_eq!(bus.peek_raw(0x834F), 16);
            assert_eq!(bus.peek_raw(0x8350), 0);
            if cancel {
                bus.poke_raw(0xFF55, 0);
            }
            bus.pass_dots(456);
            assert_eq!(bus.peek_raw(0x8350), if cancel { 0 } else { 17 });
            assert_eq!(bus.peek_raw(0xFF55), if cancel { 0x80 } else { 0xFF });
        }
    }

    #[test]
    fn vram_dma_does_not_wait_for_hblank_with_the_lcd_off() {
        for disable_before in [false, true] {
            let mut bus = bus(Model::Cgb);
            setup_vram_copy(&mut bus);
            if disable_before {
                bus.poke_raw(0xFF40, 0);
            }
            bus.poke_raw(0xFF55, 0x80);
            if !disable_before {
                bus.poke_raw(0xFF40, 0);
            }
            assert_eq!(bus.peek_raw(0x8340), 1);
            assert_eq!(bus.peek_raw(0xFF55), 0xFF);
        }
    }

    #[test]
    fn dma_contends_its_source_and_hides_oam_but_leaves_the_rest_alone() {
        let mut bus = bus(Model::Dmg);
        bus.poke_raw(0xFF40, 0x00); // LCD off, so only the DMA hides OAM
        bus.hram[0x10] = 0x42;
        bus.poke_raw(0xC000, 0x5A);
        bus.poke_raw(0x8000, 0x33);
        bus.poke_raw(0xFF46, 0xC0);
        assert_eq!(
            bus.peek(0xC000),
            0x5A,
            "the write cycle itself is unaffected"
        );
        bus.idle();
        assert_eq!(bus.peek(0xC000), 0x5A, "the next cycle too");
        bus.idle();
        assert_eq!(
            bus.peek(0x0150),
            0x5A,
            "ROM is contended: the byte being copied"
        );
        assert_eq!(bus.peek(0xC000), 0x5A, "the source itself likewise");
        assert_eq!(bus.peek(0x8000), 0x33, "VRAM is free");
        assert_eq!(bus.peek(0xFF90), 0x42, "HRAM is free");
        assert_eq!(bus.peek(0xFF46), 0xC0, "the DMA register reads back");
        assert_eq!(
            bus.ppu.oam[0], 0x5A,
            "one byte per M-cycle from the source page"
        );
        bus.idle();
        assert_eq!(
            bus.peek(0xFE00),
            0xFF,
            "OAM reads as $FF until the copy ends"
        );
        bus.poke_at(0xFE00, 0x77, bus.dots());
        assert_eq!(
            bus.ppu.oam[0], 0x5A,
            "OAM writes are dropped during the copy"
        );
        for _ in 0..LENGTH - 2 {
            bus.idle();
        }
        assert_eq!(
            bus.peek(0xFE00),
            0xFF,
            "still hidden for the cycle after the last byte"
        );
        bus.idle();
        assert_eq!(bus.peek(0xFE00), 0x5A, "then OAM is back");
        assert_eq!(bus.ppu.oam[0x9F], 0x00);
    }

    #[test]
    fn acid2_first_ly_reads_match_the_post_boot_bus_traces() {
        // diff-trace timestamps mark the start of the CPU read M-cycle.
        for (model, ticks, ly) in [
            (Model::Dmg, 468, 0),
            (Model::Dmg, 1876, 3),
            (Model::Cgb, 148, 144),
        ] {
            let mut bus = bus(model);
            bus.pass_dots(ticks);
            assert_eq!(bus.read(0xFF44), ly, "{model:?}");
        }
    }

    #[test]
    fn ly_read_lead_is_four_cpu_ticks_and_line_153_depends_on_speed() {
        for double_speed in [true, false] {
            let mut bus = bus(Model::Cgb);
            bus.double_speed = double_speed;
            // Boot starts at line 144 dot 160 on the bus timeline.
            bus.pass_dots(8 * 456 + 452 - 160);
            assert_eq!(bus.peek_raw(0xFF44), if double_speed { 152 } else { 153 });
            if double_speed {
                bus.pass_dots(2);
                assert_eq!(bus.peek_raw(0xFF44), 153);
                bus.pass_dots(2);
            } else {
                bus.pass_dots(4);
            }
            assert_eq!(bus.peek_raw(0xFF44), if double_speed { 153 } else { 0 });
            bus.pass_dots(4);
            assert_eq!(bus.peek_raw(0xFF44), 0);
        }
    }

    #[test]
    fn ppu_registers_are_reachable_through_the_bus() {
        let mut bus = bus(Model::Dmg);
        assert_eq!(bus.peek_raw(0xFF40), 0x91, "LCDC after boot");
        bus.poke_raw(0xFF40, 0x80);
        assert_eq!(bus.peek_raw(0xFF40), 0x80);
        assert_eq!(bus.peek_raw(0xFF47), 0xFC, "BGP after boot");
        // At the first access the DMG has 60 dots of VBlank left.
        for _ in 0..(4 + 60 + 456 + 8) / 4 {
            bus.idle();
        }
        bus.synchronize();
        assert_eq!(bus.peek_raw(0xFF44), 1, "LY advanced one line");
        assert_eq!(
            bus.peek_raw(0xFF41) & 0x03,
            2,
            "mode 2 at the start of a line"
        );
        bus.poke_raw(0xFF4B, 123);
        assert_eq!(bus.peek_raw(0xFF4B), 123);
    }

    #[test]
    fn the_rtc_advances_with_emulated_time_once_access_is_enabled() {
        let mut rom = vec![0u8; 32 * 1024];
        rom[0x143] = 0x00;
        rom[0x147] = 0x10; // MBC3 with RAM, battery and clock
        rom[0x149] = 0x03; // 32 KiB of RAM
        rom[0x14D] = rom[0x134..=0x14C]
            .iter()
            .fold(0u8, |acc, &byte| acc.wrapping_sub(byte).wrapping_sub(1));
        let mut bus = Bus::new(Cartridge::parse(&rom).unwrap(), Model::Dmg);
        bus.poke_raw(0x0000, 0x0A); // enable RAM and clock access
        bus.poke_raw(0x4000, 0x08); // seconds register
        for _ in 0..crate::DOTS_PER_SECOND / 4 {
            bus.idle();
        }
        bus.synchronize();
        // The mapped registers are the latched copy of the live ones.
        bus.poke_raw(0x6000, 0x00);
        bus.poke_raw(0x6000, 0x01);
        assert_eq!(bus.peek_raw(0xA000), 1, "one emulated second");
        bus.poke_raw(0x0000, 0x00);
        assert_eq!(bus.peek_raw(0xA000), 0xFF, "closed gate reads $FF");
    }

    #[test]
    fn interrupt_registers_mask_their_upper_bits() {
        let mut bus = bus(Model::Dmg);
        bus.poke_raw(0xFFFF, 0xFF);
        bus.poke_raw(0xFF0F, 0x00);
        // IF's unused bits read as 1; IE's read back as written (Mooneye
        // unused_hwio).
        assert_eq!(bus.peek_raw(0xFFFF), 0xFF);
        bus.poke_raw(0xFFFF, 0x00);
        assert_eq!(bus.peek_raw(0xFFFF), 0x00);
        assert_eq!(bus.peek_raw(0xFF0F), 0xE0);
    }
}
