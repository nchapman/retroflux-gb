//! SM83 CPU core.
//!
//! Instruction timing is not a table: every bus access advances one M-cycle
//! (4 T-cycles), so an instruction costs exactly what its fetches, reads,
//! writes and internal idle cycles add up to on hardware.

mod decode;

use crate::bus::Bus;
use crate::model::Model;

pub const FLAG_Z: u8 = 0x80;
pub const FLAG_N: u8 = 0x40;
pub const FLAG_H: u8 = 0x20;
pub const FLAG_C: u8 = 0x10;

/// Register pairs selected by bits 4-5 of an opcode: BC, DE, HL, SP.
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
    /// Interrupt master enable. Set one instruction after EI, cleared by DI
    /// and by accepting an interrupt.
    pub ime: bool,
    /// EI executed; `ime` is raised once the following instruction completes.
    pub ei_pending: bool,
    pub halted: bool,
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
            ei_pending: false,
            halted: false,
            halt_bug: false,
        }
    }
}

impl Cpu {
    /// Registers as the boot ROM leaves them when it hands over to the
    /// cartridge at `$0100`. CGB values differ in A, F, BC, DE and HL.
    pub fn post_boot(model: Model) -> Self {
        let (a, f, bc, de, hl) = match model {
            Model::Dmg => (0x01, 0xB0, 0x0013, 0x00D8, 0x014D),
            Model::Cgb => (0x11, 0x80, 0x0000, 0xFF56, 0x000D),
        };
        Self {
            a,
            f,
            b: (bc >> 8) as u8,
            c: bc as u8,
            d: (de >> 8) as u8,
            e: de as u8,
            h: (hl >> 8) as u8,
            l: hl as u8,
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

    /// Read the byte at `pc` and advance.
    fn fetch(&mut self, bus: &mut Bus) -> u8 {
        let byte = bus.read(self.pc);
        self.pc = self.pc.wrapping_add(1);
        byte
    }

    fn fetch_word(&mut self, bus: &mut Bus) -> u16 {
        let low = self.fetch(bus);
        let high = self.fetch(bus);
        (high as u16) << 8 | low as u16
    }

    /// JR n: the taken jump spends a third M-cycle, like every other branch.
    fn relative_jump(&mut self, bus: &mut Bus) {
        let offset = self.fetch(bus) as i8;
        bus.idle();
        self.pc = self.pc.wrapping_add_signed(offset as i16);
    }

    fn push(&mut self, bus: &mut Bus, value: u16) {
        self.sp = self.sp.wrapping_sub(1);
        bus.write(self.sp, (value >> 8) as u8);
        self.sp = self.sp.wrapping_sub(1);
        bus.write(self.sp, value as u8);
    }

    fn pop(&mut self, bus: &mut Bus) -> u16 {
        let low = bus.read(self.sp);
        self.sp = self.sp.wrapping_add(1);
        let high = bus.read(self.sp);
        self.sp = self.sp.wrapping_add(1);
        (high as u16) << 8 | low as u16
    }

    /// Register or `(HL)` selected by an opcode's low three bits.
    fn read_operand(&mut self, bus: &mut Bus, index: u8) -> u8 {
        match index {
            0 => self.b,
            1 => self.c,
            2 => self.d,
            3 => self.e,
            4 => self.h,
            5 => self.l,
            6 => bus.read(self.hl()),
            _ => self.a,
        }
    }

    fn write_operand(&mut self, bus: &mut Bus, index: u8, value: u8) {
        match index {
            0 => self.b = value,
            1 => self.c = value,
            2 => self.d = value,
            3 => self.e = value,
            4 => self.h = value,
            5 => self.l = value,
            6 => bus.write(self.hl(), value),
            _ => self.a = value,
        }
    }

    fn condition(&self, index: u8) -> bool {
        match index {
            0 => self.f & FLAG_Z == 0,
            1 => self.f & FLAG_Z != 0,
            2 => self.f & FLAG_C == 0,
            _ => self.f & FLAG_C != 0,
        }
    }

    fn set_flags(&mut self, zero: bool, subtract: bool, half: bool, carry: bool) {
        self.f = flags(zero, subtract, half, carry);
    }

    /// Execute one instruction. The caller handles HALT and interrupts.
    pub fn step(&mut self, bus: &mut Bus) {
        let opcode = self.fetch(bus);
        if self.halt_bug {
            // The byte after HALT was read without incrementing pc; read it again.
            self.pc = self.pc.wrapping_sub(1);
            self.halt_bug = false;
        }
        self.execute(opcode, bus);
    }

    /// Accept the interrupt whose request bit has already been cleared:
    /// two idle cycles, the push, then one more before the handler's fetch.
    pub fn service_interrupt(&mut self, bus: &mut Bus, vector: u16) {
        self.ime = false;
        self.halted = false;
        bus.idle();
        bus.idle();
        self.push(bus, self.pc);
        self.pc = vector;
        bus.idle();
    }

    fn halt(&mut self, bus: &mut Bus) {
        let pending = bus.interrupts().pending() != 0;
        if pending && !(self.ime || self.ei_pending) {
            self.halt_bug = true;
        } else {
            self.halted = true;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn post_boot_registers_match_the_boot_rom_handoff() {
        let cpu = Cpu::post_boot(Model::Dmg);
        assert_eq!(
            (cpu.a, cpu.f, cpu.bc(), cpu.de(), cpu.hl(), cpu.sp, cpu.pc),
            (0x01, 0xB0, 0x0013, 0x00D8, 0x014D, 0xFFFE, 0x0100)
        );
        let cpu = Cpu::post_boot(Model::Cgb);
        assert_eq!(
            (cpu.a, cpu.f, cpu.bc(), cpu.de(), cpu.hl(), cpu.sp, cpu.pc),
            (0x11, 0x80, 0x0000, 0xFF56, 0x000D, 0xFFFE, 0x0100)
        );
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
        for _ in 0..steps {
            cpu.step(&mut bus);
        }
        (cpu, bus)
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
