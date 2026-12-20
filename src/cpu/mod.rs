//! SM83 CPU core.
//!
//! Fetches, operand accesses and explicit idle cycles drive the bus. Each
//! M-cycle costs four CPU ticks, but the number of LCD dots per cycle depends
//! on the current speed. DMA can stall the CPU beyond the instruction cost.

mod decode;
#[cfg(feature = "cpu-toolkit")]
mod toolkit;

use crate::bus::Bus;
use crate::model::Model;
use crate::state::{Reader, StateError, StateValue, Writer};

pub const FLAG_Z: u8 = 0x80;
pub const FLAG_N: u8 = 0x40;
pub const FLAG_H: u8 = 0x20;
pub const FLAG_C: u8 = 0x10;

/// Registers and execution latches shared by single steps and frame playback.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cpu {
    pub a: u8,
    /// Flags: Z N H C in the top nibble; the low nibble is always zero.
    pub f: u8,
    pub b: u8,
    pub c: u8,
    pub d: u8,
    pub e: u8,
    pub h: u8,
    pub l: u8,
    pub sp: u16,
    pub pc: u16,
    /// Interrupt master enable. DI and interrupt entry clear this latch.
    pub ime: bool,
    /// When EI raises IME, skip dispatch at the end of EI itself. Both
    /// execution loops consume this flag before the following instruction.
    pub ei_defer: bool,
    pub halted: bool,
    /// Remaining M-cycles of a timed CGB halt. Zero for ordinary HALT.
    pub switch_wait: u16,
    /// Instructions retired since reset; a liveness signal for hosts.
    pub instructions: u64,
    /// HALT executed with IME clear and an interrupt pending: the next
    /// opcode byte is fetched twice.
    pub halt_bug: bool,
}

impl Default for Cpu {
    fn default() -> Self {
        Self {
            a: 0,
            f: 0,
            b: 0,
            c: 0,
            d: 0,
            e: 0,
            h: 0,
            l: 0,
            sp: 0,
            pc: 0x0100,
            ime: false,
            ei_defer: false,
            halted: false,
            switch_wait: 0,
            instructions: 0,
            halt_bug: false,
        }
    }
}

impl Cpu {
    /// Gambatte's no-firmware entry point (initstate.cpp::setInitState).
    /// With GBA mode off, only A differs between DMG and CGB.
    pub fn post_boot(model: Model) -> Self {
        Self {
            a: if model.is_cgb() { 0x11 } else { 0x01 },
            f: 0xB0,
            c: 0x13,
            e: 0xD8,
            h: 0x01,
            l: 0x4D,
            sp: 0xFFFE,
            ..Self::default()
        }
    }

    pub fn af(&self) -> u16 {
        (self.a as u16) << 8 | self.f as u16
    }

    pub fn bc(&self) -> u16 {
        (self.b as u16) << 8 | self.c as u16
    }

    pub fn de(&self) -> u16 {
        (self.d as u16) << 8 | self.e as u16
    }

    pub fn hl(&self) -> u16 {
        (self.h as u16) << 8 | self.l as u16
    }

    pub fn set_af(&mut self, value: u16) {
        self.a = (value >> 8) as u8;
        self.f = value as u8 & 0xF0;
    }

    pub fn set_bc(&mut self, value: u16) {
        self.b = (value >> 8) as u8;
        self.c = value as u8;
    }

    pub fn set_de(&mut self, value: u16) {
        self.d = (value >> 8) as u8;
        self.e = value as u8;
    }

    pub fn set_hl(&mut self, value: u16) {
        self.h = (value >> 8) as u8;
        self.l = value as u8;
    }

    /// Bits 4–5 select BC, DE, HL or SP. Stack opcodes use AF instead
    /// of SP and decode their final pair separately.
    fn pair(&self, index: usize) -> u16 {
        match index {
            0 => self.bc(),
            1 => self.de(),
            2 => self.hl(),
            _ => self.sp,
        }
    }

    fn set_pair(&mut self, index: usize, value: u16) {
        match index {
            0 => self.set_bc(value),
            1 => self.set_de(value),
            2 => self.set_hl(value),
            _ => self.sp = value,
        }
    }

    // Share the full address decoder across specialized opcodes instead of
    // inlining it at every operand access. Keep instruction fetches inline.
    #[inline(never)]
    fn read(bus: &mut Bus, address: u16) -> u8 {
        bus.read(address)
    }

    #[inline(never)]
    fn write(bus: &mut Bus, address: u16, value: u8) {
        bus.write(address, value);
    }

    /// Read the byte at `pc` and advance.
    #[inline(always)]
    fn fetch(&mut self, bus: &mut Bus) -> u8 {
        let byte = bus.fetch(self.pc);
        self.pc = self.pc.wrapping_add(1);
        byte
    }

    #[inline(always)]
    fn fetch_opcode(&mut self, bus: &mut Bus) -> u8 {
        #[cfg(feature = "trace")]
        if let Some(probe) = &mut bus.probe {
            probe.fetch = true;
        }
        self.fetch(bus)
    }

    #[inline(always)]
    fn fetch_word(&mut self, bus: &mut Bus) -> u16 {
        let low = self.fetch(bus);
        let high = self.fetch(bus);
        (high as u16) << 8 | low as u16
    }

    /// JR n: the taken jump spends a third M-cycle, like every other branch.
    #[inline(always)]
    fn relative_jump(&mut self, bus: &mut Bus) {
        let offset = self.fetch(bus) as i8;
        bus.idle();
        self.pc = self.pc.wrapping_add_signed(offset as i16);
    }

    #[inline(always)]
    fn push(&mut self, bus: &mut Bus, value: u16) {
        self.sp = self.sp.wrapping_sub(1);
        Self::write(bus, self.sp, (value >> 8) as u8);
        self.sp = self.sp.wrapping_sub(1);
        Self::write(bus, self.sp, value as u8);
    }

    #[inline(always)]
    fn pop(&mut self, bus: &mut Bus) -> u16 {
        let low = Self::read(bus, self.sp);
        self.sp = self.sp.wrapping_add(1);
        let high = Self::read(bus, self.sp);
        self.sp = self.sp.wrapping_add(1);
        (high as u16) << 8 | low as u16
    }

    /// Register or `(HL)` selected by an opcode's low three bits.
    #[inline(always)]
    fn read_operand(&mut self, bus: &mut Bus, index: u8) -> u8 {
        match index {
            0 => self.b,
            1 => self.c,
            2 => self.d,
            3 => self.e,
            4 => self.h,
            5 => self.l,
            6 => Self::read(bus, self.hl()),
            _ => self.a,
        }
    }

    #[inline(always)]
    fn write_operand(&mut self, bus: &mut Bus, index: u8, value: u8) {
        match index {
            0 => self.b = value,
            1 => self.c = value,
            2 => self.d = value,
            3 => self.e = value,
            4 => self.h = value,
            5 => self.l = value,
            6 => Self::write(bus, self.hl(), value),
            _ => self.a = value,
        }
    }

    #[inline(always)]
    fn condition(&self, index: u8) -> bool {
        match index {
            0 => self.f & FLAG_Z == 0,
            1 => self.f & FLAG_Z != 0,
            2 => self.f & FLAG_C == 0,
            _ => self.f & FLAG_C != 0,
        }
    }

    #[inline(always)]
    fn set_flags(&mut self, zero: bool, subtract: bool, half: bool, carry: bool) {
        self.f = flags(zero, subtract, half, carry);
    }

    /// Execute one instruction. The caller handles HALT and interrupts.
    #[inline(always)]
    pub fn step(&mut self, bus: &mut Bus) {
        self.step_with::<{ cfg!(feature = "cpu-toolkit") }>(bus);
    }

    // A callback here can move dispatch out of run_until even in release builds.
    // Select at compile time so the hot loop keeps the CPU registers live.
    #[inline(always)]
    fn step_with<const TOOLKIT: bool>(&mut self, bus: &mut Bus) {
        // Gambatte dispatches HBlank DMA between instructions. Finish all
        // bus accesses before borrowing the bus, then arbitrate interrupts.
        bus.begin_instruction();
        // Scope attribution to dispatch. Interrupt-entry pushes outside this
        // boundary have no writer instruction; CB's second fetch is not a new PC.
        #[cfg(feature = "trace")]
        {
            bus.instruction_pc = Some(self.pc);
        }
        self.instructions += 1;
        let opcode = self.fetch_opcode(bus);
        if self.halt_bug {
            // The byte after HALT was read without incrementing pc; read it again.
            self.pc = self.pc.wrapping_sub(1);
            self.halt_bug = false;
        }
        self.dispatch::<TOOLKIT>(opcode, bus);
    }

    #[inline(always)]
    fn finish_step(bus: &mut Bus) {
        #[cfg(feature = "trace")]
        {
            bus.instruction_pc = None;
        }
        bus.finish_instruction();
    }

    /// Run instructions until HALT, `limit`, or the next blit deadline.
    ///
    /// The playback loop mirrors [`Self::step`] plus the machine's interrupt
    /// check. Dispatch precedes the deadline test: a return address pushed
    /// at presentation must already be visible in that step's RAM.
    pub fn run_until(&mut self, bus: &mut Bus, limit: u64) {
        // A local CPU lets the optimizer keep registers and latches live
        // across instructions. The bus never observes CPU state directly.
        let mut cpu = self.clone();
        loop {
            cpu.step(bus);
            // EI takes effect after the *following* instruction, so suppress
            // interrupt dispatch for this iteration when `ei_defer` is set.
            if cpu.ei_defer {
                cpu.ei_defer = false;
            } else if !cpu.halted
                && cpu.ime
                && let Some(vector) = bus.acknowledge_interrupt()
            {
                cpu.service_interrupt(bus, vector);
            }
            if cpu.halted || bus.dots() >= limit.min(bus.blit_next()) {
                break;
            }
        }
        *self = cpu;
    }

    /// Accept the interrupt whose request bit has already been cleared:
    /// two idle cycles, the push, then one more before the handler's fetch.
    #[inline(always)]
    pub fn service_interrupt(&mut self, bus: &mut Bus, vector: u16) {
        self.ime = false;
        self.halted = false;
        bus.idle();
        bus.idle();
        self.push(bus, self.pc);
        self.pc = vector;
        bus.idle();
    }

    // Select the interrupt before the CGB wake cycle. A request in
    // that cycle must not displace the one which woke the CPU.
    #[inline(always)]
    pub fn wake(&mut self, bus: &mut Bus) {
        self.halted = false;
        self.switch_wait = 0;
        let vector = if self.ime {
            bus.acknowledge_interrupt()
        } else {
            None
        };
        if bus.is_cgb() {
            bus.idle();
        }
        if let Some(vector) = vector {
            self.service_interrupt(bus, vector);
        }
    }

    #[inline(always)]
    fn halt(&mut self, bus: &mut Bus) {
        let pending = bus.interrupts().pending() != 0;
        if !pending {
            self.halted = true;
        } else if bus.is_cgb() {
            self.wake(bus);
        } else if !self.ime {
            self.halt_bug = true;
        }
    }
}

fn flags(zero: bool, subtract: bool, half: bool, carry: bool) -> u8 {
    (zero as u8) << 7 | (subtract as u8) << 6 | (half as u8) << 5 | (carry as u8) << 4
}

fn add_with_carry(a: u8, b: u8, carry_in: bool) -> (u8, bool, bool) {
    let sum = a as u16 + b as u16 + carry_in as u16;
    let half = (a & 0x0F) + (b & 0x0F) + carry_in as u8 > 0x0F;
    (sum as u8, half, sum > 0xFF)
}

fn subtract_with_borrow(a: u8, b: u8, borrow_in: bool) -> (u8, bool, bool) {
    let diff = a as i16 - b as i16 - borrow_in as i16;
    let half = (a & 0x0F) < (b & 0x0F) + borrow_in as u8;
    (diff as u8, half, diff < 0)
}

fn add_half_words(a: u16, b: u16) -> (u16, bool, bool) {
    let sum = a as u32 + b as u32;
    let half = (a & 0x0FFF) + (b & 0x0FFF) > 0x0FFF;
    (sum as u16, half, sum > 0xFFFF)
}

/// Eight-bit addition of a signed offset to a 16-bit value for SP arithmetic;
/// the flags come from the low byte only.
fn add_offset(base: u16, offset: i8) -> (u16, u8) {
    let half = (base & 0x0F) + (offset as i16 as u16 & 0x0F) > 0x0F;
    let carry = (base as u8 as u16) + (offset as i16 as u16 & 0xFF) > 0xFF;
    (
        base.wrapping_add_signed(offset as i16),
        flags(false, false, half, carry),
    )
}

impl Cpu {
    /// Register file and interrupt state, as the save-state image stores it.
    pub const STATE_BYTES: usize = 8 * u8::SIZE + 2 * u16::SIZE + 4 * bool::SIZE + u64::SIZE;

    pub fn save(&self, writer: &mut Writer<'_>) {
        for register in [
            self.a, self.f, self.b, self.c, self.d, self.e, self.h, self.l,
        ] {
            writer.put(register);
        }
        writer.put(self.sp);
        writer.put(self.pc);
        writer.put(self.ime);
        writer.put(self.ei_defer);
        writer.put(self.halted);
        writer.put(self.halt_bug);
        writer.put(self.instructions);
    }

    pub fn load(&mut self, reader: &mut Reader<'_>) -> Result<(), StateError> {
        for register in [
            &mut self.a,
            &mut self.f,
            &mut self.b,
            &mut self.c,
            &mut self.d,
            &mut self.e,
            &mut self.h,
            &mut self.l,
        ] {
            *register = reader.get()?;
        }
        self.sp = reader.get()?;
        self.pc = reader.get()?;
        self.ime = reader.get()?;
        self.ei_defer = reader.get()?;
        self.halted = reader.get()?;
        self.halt_bug = reader.get()?;
        self.instructions = reader.get()?;
        if self.f & 0x0F != 0 || self.instructions > u64::MAX / 2 {
            return Err(StateError::Corrupt);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn register_file_fills_its_snapshot_section() {
        let mut bytes = [0; Cpu::STATE_BYTES];
        let mut writer = Writer::new(&mut bytes);
        Cpu::post_boot(Model::Dmg).save(&mut writer);
        assert_eq!(writer.position(), bytes.len());
    }

    #[test]
    fn post_boot_registers_match_gambatte_at_the_first_fetch() {
        let cpu = Cpu::post_boot(Model::Dmg);
        assert_eq!(
            (cpu.a, cpu.f, cpu.bc(), cpu.de(), cpu.hl(), cpu.sp, cpu.pc),
            (0x01, 0xB0, 0x0013, 0x00D8, 0x014D, 0xFFFE, 0x0100)
        );
        let cpu = Cpu::post_boot(Model::Cgb);
        assert_eq!(
            (cpu.a, cpu.f, cpu.bc(), cpu.de(), cpu.hl(), cpu.sp, cpu.pc),
            (0x11, 0xB0, 0x0013, 0x00D8, 0x014D, 0xFFFE, 0x0100)
        );
    }

    #[test]
    fn bit_tests_the_named_bit_and_sets_only_zero_and_half_carry() {
        let (cpu, _) = run(&[0x3E, 0xC0, 0xCB, 0x7F, 0x00], 3);
        assert_eq!(cpu.f, 0x20, "BIT 7,A with bit set: Z clear, N clear, H set");
        let (cpu, _) = run(&[0x3E, 0x7F, 0xCB, 0x7F, 0x00], 3);
        assert_eq!(cpu.f, 0xA0, "BIT 7,A with bit clear: Z set");
        let (cpu, _) = run(&[0x3E, 0xC0, 0xCB, 0x47, 0x00], 3);
        assert_eq!(cpu.f, 0xA0, "BIT 0,A with bit clear: Z set");
    }

    #[test]
    fn offset_arithmetic_sets_flags_from_the_low_byte() {
        let (value, f) = add_offset(0x010F, 1);
        assert_eq!(value, 0x0110);
        assert_eq!(f & FLAG_H, FLAG_H, "bit 3 carry");
        assert_eq!(f & FLAG_C, 0);
        let (value, f) = add_offset(0x00F0, 0x10);
        assert_eq!(value, 0x0100);
        assert_eq!(f & FLAG_C, FLAG_C, "bit 7 carry");
        assert_eq!(f & FLAG_Z, 0, "never zero");
        assert_eq!(f & FLAG_N, 0, "never subtract");
    }

    /// A DMG bus with `program` at the reset entry point, and a post-boot CPU
    /// pointed at it. Returns the M-cycles the run took.
    fn run(program: &[u8], steps: usize) -> (Cpu, Bus) {
        run_with_flags(program, steps, 0)
    }

    /// [`run`] with the flags register preset.
    fn run_with_flags(program: &[u8], steps: usize, flags: u8) -> (Cpu, Bus) {
        let mut rom = vec![0u8; 32 * 1024];
        rom[0x143] = 0x00;
        rom[0x14D] = rom[0x134..=0x14C]
            .iter()
            .fold(0u8, |acc, byte| acc.wrapping_sub(*byte).wrapping_sub(1));
        rom[0x100..0x100 + program.len()].copy_from_slice(program);
        let mut bus = Bus::new(
            crate::cartridge::Cartridge::parse(&rom).unwrap(),
            Model::Dmg,
        );
        let mut cpu = Cpu::post_boot(Model::Dmg);
        cpu.f = flags;
        for _ in 0..steps {
            cpu.step(&mut bus);
        }
        (cpu, bus)
    }

    /// Documented T-cycle counts for every opcode; branches list
    /// (not taken, taken). Mirrors the SM83 instruction table.
    fn expected_cycles(opcode: u8) -> (u32, u32) {
        let low = opcode & 7;
        match opcode {
            0x00 | 0x07 | 0x0F | 0x17 | 0x1F | 0x27 | 0x2F | 0x37 | 0x3F | 0xF3 | 0xFB | 0xE9 => {
                (4, 4)
            }
            0x10 | 0xF9 => (8, 8),
            0x08 => (20, 20),
            0x18 => (12, 12),
            0x20 | 0x28 | 0x30 | 0x38 => (8, 12),
            0xC3 => (16, 16),
            0xC2 | 0xCA | 0xD2 | 0xDA => (12, 16),
            0xCD => (24, 24),
            0xC4 | 0xCC | 0xD4 | 0xDC => (12, 24),
            0xC7 | 0xCF | 0xD7 | 0xDF | 0xE7 | 0xEF | 0xF7 | 0xFF => (16, 16),
            0xC0 | 0xC8 | 0xD0 | 0xD8 => (8, 20),
            0xC9 | 0xD9 => (16, 16),
            0xC1 | 0xD1 | 0xE1 | 0xF1 => (12, 12),
            0xC5 | 0xD5 | 0xE5 | 0xF5 => (16, 16),
            0x01 | 0x11 | 0x21 | 0x31 => (12, 12),
            0x02 | 0x12 | 0x22 | 0x32 | 0x0A | 0x1A | 0x2A | 0x3A => (8, 8),
            0x03 | 0x13 | 0x23 | 0x33 | 0x0B | 0x1B | 0x2B | 0x3B => (8, 8),
            0x09 | 0x19 | 0x29 | 0x39 => (8, 8),
            0xE8 => (16, 16),
            0xF8 => (12, 12),
            0x04 | 0x0C | 0x14 | 0x1C | 0x24 | 0x2C | 0x3C | 0x05 | 0x0D | 0x15 | 0x1D | 0x25
            | 0x2D | 0x3D => (4, 4),
            0x34 | 0x35 => (12, 12),
            0x06 | 0x0E | 0x16 | 0x1E | 0x26 | 0x2E | 0x3E => (8, 8),
            0x36 => (12, 12),
            0x40..=0x7F if opcode != 0x76 => {
                if low == 6 || (opcode >> 3) & 7 == 6 {
                    (8, 8)
                } else {
                    (4, 4)
                }
            }
            0x80..=0xBF => {
                if low == 6 {
                    (8, 8)
                } else {
                    (4, 4)
                }
            }
            0xC6 | 0xCE | 0xD6 | 0xDE | 0xE6 | 0xEE | 0xF6 | 0xFE => (8, 8),
            0xE0 | 0xF0 => (12, 12),
            0xE2 | 0xF2 => (8, 8),
            0xEA | 0xFA => (16, 16),
            // HALT, CB prefix and the invalid opcodes are covered separately.
            _ => (0, 0),
        }
    }

    fn cycles_for(opcode: u8, flags: u8) -> u64 {
        // Operand bytes are 0x00 (n), 0x0050 (d16, inside ROM) and 0xC000 (d16
        // data); (HL) is 0x014D, which reads ROM and ignores writes.
        run_with_flags(&[opcode, 0x00, 0x50, 0x01, 0x00, 0xC0], 1, flags)
            .1
            .dots()
    }

    #[test]
    fn every_opcode_takes_its_documented_cycles() {
        for opcode in 0u8..=0xFF {
            let (not_taken, taken) = expected_cycles(opcode);
            if not_taken == 0 {
                continue;
            }
            // Flags clear: NZ and NC are taken, Z and C are not.
            let (flags_clear, z_and_c) = if taken != not_taken && (opcode >> 3) & 1 == 1 {
                (not_taken, taken)
            } else if taken != not_taken {
                (taken, not_taken)
            } else {
                (not_taken, taken)
            };
            assert_eq!(
                cycles_for(opcode, 0),
                flags_clear as u64,
                "opcode {opcode:#04x}, flags clear"
            );
            assert_eq!(
                cycles_for(opcode, FLAG_Z | FLAG_C),
                z_and_c as u64,
                "opcode {opcode:#04x}, Z and C set"
            );
        }
    }

    #[test]
    fn cb_opcodes_take_8_cycles_except_memory_ones() {
        for opcode in 0u8..=0xFF {
            let expected = match opcode & 7 {
                6 if (0x40..=0x7F).contains(&opcode) => 12, // BIT n,(HL)
                6 => 16,
                _ => 8,
            };
            let (_, bus) = run(&[0xCB, opcode], 1);
            assert_eq!(bus.dots(), expected, "CB {opcode:#04x}");
        }
    }

    #[test]
    fn playback_commits_interrupt_entry_at_the_deadline() {
        // EI; INC B. Dispatch must push the PC after INC B, even when that
        // instruction reaches the playback deadline exactly.
        let (mut cpu, mut bus) = run(&[0xFB, 0x04], 0);
        bus.interrupts_mut().enabled = crate::interrupt::VBLANK;
        bus.interrupts_mut().flagged = crate::interrupt::VBLANK;
        cpu.run_until(&mut bus, 8);
        assert_eq!((cpu.b, cpu.instructions), (1, 2));
        assert!(!cpu.ime && !cpu.ei_defer);
        assert_eq!((cpu.pc, cpu.sp, bus.dots()), (0x40, 0xFFFC, 28));
        assert_eq!(bus.peek_raw(cpu.sp), 0x02);
        assert_eq!(bus.peek_raw(cpu.sp + 1), 0x01);
    }

    #[test]
    fn register_a_is_an_operand_not_memory_at_hl() {
        // LD A,$5F; LD B,A; XOR A. HL is $014D, so reading (HL) instead of A
        // would make B the header byte and XOR A take an extra M-cycle.
        let (cpu, bus) = run(&[0x3E, 0x5F, 0x47, 0xAF], 3);
        assert_eq!(cpu.b, 0x5F);
        assert_eq!((cpu.a, cpu.f), (0x00, FLAG_Z));
        assert_eq!(bus.dots(), 8 + 4 + 4, "XOR A is a single fetch cycle");
    }

    #[test]
    fn unconditional_jr_costs_three_m_cycles() {
        // JR +1 (skips the byte after it); NOP; NOP
        let (cpu, bus) = run(&[0x18, 0x01, 0x00, 0x00], 1);
        assert_eq!((cpu.pc, bus.dots()), (0x0103, 12));
    }

    #[test]
    fn inc_and_ld_write_register_a_in_place() {
        // LD A,$40; INC A; LD H,A; ADD A,A; PUSH HL
        let (cpu, bus) = run(&[0x3E, 0x40, 0x3C, 0x67, 0x87, 0xE5], 5);
        assert_eq!((cpu.h, cpu.a), (0x41, 0x82));
        assert_eq!(bus.peek_raw(0xFFFD), 0x41, "H reached the stack");

        // LD HL,$C000; LD A,$82; LD (HL),A
        let (cpu, bus) = run(&[0x21, 0x00, 0xC0, 0x3E, 0x82, 0x77], 3);
        assert_eq!(
            (cpu.a, bus.peek_raw(0xC000)),
            (0x82, 0x82),
            "(HL) is a memory operand"
        );
    }
}
