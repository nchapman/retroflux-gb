//! Instruction decode and execution, following the opcode map's layout:
//! columns repeat every 8 and rows every 0x40. Decode the operands with
//! index arithmetic, but specialize those indices at compile time.
//!
//! In the register groups, selector 6 means memory at HL. Reading or
//! writing that operand charges a bus cycle; register operands do not.
//! Keep operand evaluation in bus order even when the final register
//! result would be the same.

use super::{
    Cpu, FLAG_C, FLAG_H, FLAG_N, FLAG_Z, add_half_words, add_offset, add_with_carry, flags,
    subtract_with_borrow,
};
use crate::bus::Bus;

impl Cpu {
    #[inline(always)]
    pub(super) fn dispatch<const TOOLKIT: bool>(&mut self, opcode: u8, bus: &mut Bus) {
        #[cfg(feature = "cpu-toolkit")]
        if TOOLKIT {
            return self.toolkit_step(opcode, bus);
        }

        // The stock build has no toolkit dependency. Expand the byte one bit
        // at a time, but emit a single exhaustive match. Associated constants
        // let the calculated bytes serve as patterns.
        struct Byte<const N: u8>;
        impl<const N: u8> Byte<N> {
            const VALUE: u8 = N;
        }
        macro_rules! dispatch {
            ([$bit:literal $($rest:literal)*] $($op:expr),*) => {
                dispatch!([$($rest)*] $($op, $op | (1 << $bit)),*)
            };
            ([] $($op:expr),*) => {
                match opcode {
                    $(Byte::<{ $op }>::VALUE => self.execute($op, bus),)*
                }
            };
        }
        dispatch!([7 6 5 4 3 2 1 0] 0);
        Self::finish_step(bus);
    }

    #[expect(
        clippy::too_many_lines,
        reason = "Keep the exhaustive opcode map together to audit operand and bus order"
    )]
    // Avoid expanding the entire decoder 256 times without optimization.
    #[cfg_attr(not(debug_assertions), inline(always))]
    fn execute(&mut self, opcode: u8, bus: &mut Bus) {
        #[cfg(all(test, feature = "cpu-toolkit", feature = "trace"))]
        if let Some(probe) = &mut bus.probe {
            probe.stock_decodes += 1;
        }
        match opcode {
            0x00 => {}
            0x08 => {
                // LD (a16),SP
                let address = self.fetch_word(bus);
                Self::write(bus, address, self.sp as u8);
                Self::write(bus, address.wrapping_add(1), (self.sp >> 8) as u8);
            }
            0x10 => {
                self.pc = self.pc.wrapping_add(1);
                self.switch_wait = bus.stop();
                self.halted = self.switch_wait != 0;
            }
            0x18 => self.relative_jump(bus),
            0x07 => self.rlca(),
            0x0F => self.rrca(),
            0x17 => self.rla(),
            0x1F => self.rra(),
            0x27 => self.daa(),
            0x2F => {
                self.a = !self.a;
                self.f |= FLAG_N | FLAG_H;
            }
            0x37 => self.f = (self.f & FLAG_Z) | FLAG_C,
            0x3F => self.f = (self.f & FLAG_Z) | (!self.f & FLAG_C),

            0x01 | 0x11 | 0x21 | 0x31 => {
                let index = (opcode >> 4) as usize & 3;
                let value = self.fetch_word(bus);
                self.set_pair(index, value);
            }
            0x02 => Self::write(bus, self.bc(), self.a),
            0x12 => Self::write(bus, self.de(), self.a),
            0x22 => {
                Self::write(bus, self.hl(), self.a);
                self.set_hl(self.hl().wrapping_add(1));
            }
            0x32 => {
                Self::write(bus, self.hl(), self.a);
                self.set_hl(self.hl().wrapping_sub(1));
            }
            0x0A => self.a = Self::read(bus, self.bc()),
            0x1A => self.a = Self::read(bus, self.de()),
            0x2A => {
                self.a = Self::read(bus, self.hl());
                self.set_hl(self.hl().wrapping_add(1));
            }
            0x3A => {
                self.a = Self::read(bus, self.hl());
                self.set_hl(self.hl().wrapping_sub(1));
            }
            0x03 | 0x13 | 0x23 | 0x33 => {
                let index = (opcode >> 4) as usize & 3;
                self.set_pair(index, self.pair(index).wrapping_add(1));
                bus.idle();
            }
            0x0B | 0x1B | 0x2B | 0x3B => {
                let index = (opcode >> 4) as usize & 3;
                self.set_pair(index, self.pair(index).wrapping_sub(1));
                bus.idle();
            }
            0x09 | 0x19 | 0x29 | 0x39 => {
                let index = (opcode >> 4) as usize & 3;
                let (sum, half, carry) = add_half_words(self.hl(), self.pair(index));
                self.set_hl(sum);
                self.f = (self.f & FLAG_Z) | flags(false, false, half, carry);
                bus.idle();
            }
            0xE8 => {
                let offset = self.fetch(bus) as i8;
                let (sum, f) = add_offset(self.sp, offset);
                bus.idle();
                bus.idle();
                self.sp = sum;
                self.f = f;
            }
            0xF8 => {
                let offset = self.fetch(bus) as i8;
                bus.idle();
                let (sum, f) = add_offset(self.sp, offset);
                self.set_hl(sum);
                self.f = f;
            }
            0xF9 => {
                bus.idle();
                self.sp = self.hl();
            }

            0x04 | 0x0C | 0x14 | 0x1C | 0x24 | 0x2C | 0x34 | 0x3C => {
                let index = (opcode >> 3) & 7;
                let value = self.read_operand(bus, index);
                let incremented = self.inc(value);
                self.write_operand(bus, index, incremented);
            }
            0x05 | 0x0D | 0x15 | 0x1D | 0x25 | 0x2D | 0x35 | 0x3D => {
                let index = (opcode >> 3) & 7;
                let value = self.read_operand(bus, index);
                let decremented = self.dec(value);
                self.write_operand(bus, index, decremented);
            }
            0x06 | 0x0E | 0x16 | 0x1E | 0x26 | 0x2E | 0x36 | 0x3E => {
                let index = (opcode >> 3) & 7;
                let value = self.fetch(bus);
                self.write_operand(bus, index, value);
            }

            // LD r,r' (and HALT).
            0x40..=0x7F => {
                if opcode == 0x76 {
                    self.halt(bus);
                } else {
                    let value = self.read_operand(bus, opcode & 7);
                    self.write_operand(bus, (opcode >> 3) & 7, value);
                }
            }
            // ALU A,r.
            0x80..=0xBF => {
                let value = self.read_operand(bus, opcode & 7);
                self.alu((opcode >> 3) & 7, value);
            }
            0xC6 | 0xCE | 0xD6 | 0xDE | 0xE6 | 0xEE | 0xF6 | 0xFE => {
                let value = self.fetch(bus);
                self.alu((opcode >> 3) & 7, value);
            }

            0x20 | 0x28 | 0x30 | 0x38 => {
                let taken = self.condition((opcode >> 3) & 3);
                let offset = self.fetch(bus) as i8;
                if taken {
                    bus.idle();
                    self.pc = self.pc.wrapping_add_signed(offset as i16);
                }
            }
            0xC2 | 0xCA | 0xD2 | 0xDA => {
                let taken = self.condition((opcode >> 3) & 3);
                let address = self.fetch_word(bus);
                if taken {
                    bus.idle();
                    self.pc = address;
                }
            }
            0xC3 => {
                let address = self.fetch_word(bus);
                bus.idle();
                self.pc = address;
            }
            0xE9 => self.pc = self.hl(),
            0xC4 | 0xCC | 0xD4 | 0xDC => {
                let taken = self.condition((opcode >> 3) & 3);
                let address = self.fetch_word(bus);
                if taken {
                    self.call(bus, address);
                }
            }
            0xCD => {
                let address = self.fetch_word(bus);
                self.call(bus, address);
            }
            0xC7 | 0xCF | 0xD7 | 0xDF | 0xE7 | 0xEF | 0xF7 | 0xFF => {
                bus.idle();
                self.push(bus, self.pc);
                self.pc = (opcode & 0x38) as u16;
            }

            0xC0 | 0xC8 | 0xD0 | 0xD8 => {
                // Fetch, the condition check, then the two-byte pop.
                let taken = self.condition((opcode >> 3) & 3);
                bus.idle();
                if taken {
                    self.pc = self.pop(bus);
                    bus.idle();
                }
            }
            0xC9 => {
                self.pc = self.pop(bus);
                bus.idle();
            }
            0xD9 => {
                self.pc = self.pop(bus);
                // Gambatte enables IME before RETI's final internal cycle.
                // Like EI, it cannot postpone an already enabled request.
                if !self.ime {
                    bus.begin_dispatch_window();
                    self.ime = true;
                }
                bus.idle();
            }
            0xC1 | 0xD1 | 0xE1 | 0xF1 => {
                let value = self.pop(bus);
                match (opcode >> 4) & 3 {
                    0 => self.set_bc(value),
                    1 => self.set_de(value),
                    2 => self.set_hl(value),
                    _ => self.set_af(value),
                }
            }
            0xC5 | 0xD5 | 0xE5 | 0xF5 => {
                bus.idle();
                let value = match (opcode >> 4) & 3 {
                    0 => self.bc(),
                    1 => self.de(),
                    2 => self.hl(),
                    _ => self.af(),
                };
                self.push(bus, value);
            }

            0xE0 => {
                let offset = self.fetch(bus);
                Self::write(bus, 0xFF00 | offset as u16, self.a);
            }
            0xF0 => {
                let offset = self.fetch(bus);
                self.a = Self::read(bus, 0xFF00 | offset as u16);
            }
            0xE2 => Self::write(bus, 0xFF00 | self.c as u16, self.a),
            0xF2 => self.a = Self::read(bus, 0xFF00 | self.c as u16),
            0xEA => {
                let address = self.fetch_word(bus);
                Self::write(bus, address, self.a);
            }
            0xFA => {
                let address = self.fetch_word(bus);
                self.a = Self::read(bus, address);
            }
            0xF3 => {
                self.ime = false;
                self.ei_defer = false;
            }
            0xFB => {
                // A second EI must not postpone dispatch again when
                // the first EI has already enabled interrupts.
                if !self.ime {
                    self.ei_defer = true;
                }
                self.ime = true;
            }
            0xCB => {
                let extended = self.fetch_opcode(bus);
                self.dispatch_cb(extended, bus);
            }

            // Invalid opcodes lock up hardware; treat them as one-cycle NOPs.
            0xD3 | 0xDB | 0xDD | 0xE3 | 0xE4 | 0xEB | 0xEC | 0xED | 0xF4 | 0xFC | 0xFD => {}
        }
    }

    #[inline(always)]
    fn call(&mut self, bus: &mut Bus, address: u16) {
        bus.idle();
        self.push(bus, self.pc);
        self.pc = address;
    }

    /// ALU operations in opcode order: ADD ADC SUB SBC AND XOR OR CP.
    #[inline(always)]
    fn alu(&mut self, operation: u8, value: u8) {
        let a = self.a;
        match operation {
            0 => {
                let (sum, half, carry) = add_with_carry(a, value, false);
                self.a = sum;
                self.set_flags(sum == 0, false, half, carry);
            }
            1 => {
                let (sum, half, carry) = add_with_carry(a, value, self.f & FLAG_C != 0);
                self.a = sum;
                self.set_flags(sum == 0, false, half, carry);
            }
            2 => {
                let (diff, half, borrow) = subtract_with_borrow(a, value, false);
                self.a = diff;
                self.set_flags(diff == 0, true, half, borrow);
            }
            3 => {
                let (diff, half, borrow) = subtract_with_borrow(a, value, self.f & FLAG_C != 0);
                self.a = diff;
                self.set_flags(diff == 0, true, half, borrow);
            }
            4 => {
                self.a = a & value;
                self.set_flags(self.a == 0, false, true, false);
            }
            5 => {
                self.a = a ^ value;
                self.set_flags(self.a == 0, false, false, false);
            }
            6 => {
                self.a = a | value;
                self.set_flags(self.a == 0, false, false, false);
            }
            _ => {
                let (diff, half, borrow) = subtract_with_borrow(a, value, false);
                self.set_flags(diff == 0, true, half, borrow);
            }
        }
    }

    fn inc(&mut self, value: u8) -> u8 {
        let result = value.wrapping_add(1);
        self.f = (self.f & FLAG_C) | flags(result == 0, false, value & 0x0F == 0x0F, false);
        result
    }

    fn dec(&mut self, value: u8) -> u8 {
        let result = value.wrapping_sub(1);
        self.f = (self.f & FLAG_C) | flags(result == 0, true, value & 0x0F == 0, false);
        result
    }

    fn rlca(&mut self) {
        let carry = self.a >> 7;
        self.a = self.a << 1 | carry;
        self.f = flags(false, false, false, carry != 0);
    }

    fn rrca(&mut self) {
        let carry = self.a & 1;
        self.a = self.a >> 1 | carry << 7;
        self.f = flags(false, false, false, carry != 0);
    }

    fn rla(&mut self) {
        let carry = self.a >> 7;
        self.a = self.a << 1 | (self.f & FLAG_C) >> 4;
        self.f = flags(false, false, false, carry != 0);
    }

    fn rra(&mut self) {
        let carry = self.a & 1;
        self.a = self.a >> 1 | (self.f & FLAG_C) << 3;
        self.f = flags(false, false, false, carry != 0);
    }

    #[inline(always)]
    fn daa(&mut self) {
        let subtract = self.f & FLAG_N != 0;
        let mut carry = self.f & FLAG_C != 0;
        let half = self.f & FLAG_H != 0;
        let mut adjust = 0;
        if half || (!subtract && self.a & 0x0F > 0x09) {
            adjust |= 0x06;
        }
        if carry || (!subtract && self.a > 0x99) {
            adjust |= 0x60;
            carry = true;
        }
        self.a = if subtract {
            self.a.wrapping_sub(adjust)
        } else {
            self.a.wrapping_add(adjust)
        };
        self.f = flags(self.a == 0, subtract, false, carry);
    }

    #[inline(always)]
    fn dispatch_cb(&mut self, opcode: u8, bus: &mut Bus) {
        #[cfg(all(test, feature = "cpu-toolkit", feature = "trace"))]
        if let Some(probe) = &mut bus.probe {
            probe.stock_decodes += 1;
        }
        let register = opcode & 7;
        let bit = (opcode >> 3) & 7;
        match opcode >> 6 {
            0 => {
                let value = self.read_operand(bus, register);
                let (result, f) = Self::shift(bit, value, self.f);
                self.f = f;
                self.write_operand(bus, register, result);
            }
            1 => {
                let value = self.read_operand(bus, register);
                self.f = (self.f & FLAG_C) | flags(value & (1 << bit) == 0, false, true, false);
            }
            2 => {
                let value = self.read_operand(bus, register);
                self.write_operand(bus, register, value & !(1 << bit));
            }
            _ => {
                let value = self.read_operand(bus, register);
                self.write_operand(bus, register, value | (1 << bit));
            }
        }
    }

    /// RLC RRC RL RR SLA SRA SWAP SRL, in CB opcode order.
    fn shift(operation: u8, value: u8, f: u8) -> (u8, u8) {
        let carry_in = (f & FLAG_C != 0) as u8;
        let (result, carry) = match operation {
            0 => {
                let c = value >> 7;
                (value << 1 | c, c)
            }
            1 => {
                let c = value & 1;
                (value >> 1 | c << 7, c)
            }
            2 => (value << 1 | carry_in, value >> 7),
            3 => (value >> 1 | carry_in << 7, value & 1),
            4 => (value << 1, value >> 7),
            5 => (((value as i8) >> 1) as u8, value & 1),
            6 => (value.rotate_left(4), 0),
            _ => (value >> 1, value & 1),
        };
        (result, flags(result == 0, false, false, carry != 0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cpu_with(a: u8, f: u8) -> Cpu {
        Cpu {
            a,
            f,
            ..Cpu::default()
        }
    }

    fn daa(a: u8, f: u8) -> (u8, u8) {
        let mut cpu = cpu_with(a, f);
        cpu.daa();
        (cpu.a, cpu.f)
    }

    #[test]
    fn daa_after_addition() {
        assert_eq!(daa(0x45, 0), (0x45, 0));
        assert_eq!(daa(0x9C, 0), (0x02, FLAG_C), "0x9C + 0x60 wraps with carry");
        assert_eq!(daa(0x0A, 0), (0x10, 0));
        assert_eq!(daa(0x9A, FLAG_H), (0x00, FLAG_Z | FLAG_C));
        assert_eq!(daa(0x00, FLAG_Z), (0x00, FLAG_Z), "zero flag is recomputed");
    }

    #[test]
    fn daa_after_subtraction() {
        assert_eq!(daa(0x0E, FLAG_N | FLAG_H), (0x08, FLAG_N), "0x0F - 0x01");
        assert_eq!(
            daa(0x6D, FLAG_N | FLAG_C),
            (0x0D, FLAG_N | FLAG_C),
            "carry is never cleared"
        );
        assert_eq!(daa(0x06, FLAG_N | FLAG_H), (0x00, FLAG_Z | FLAG_N));
        assert_eq!(daa(0x0E, FLAG_N), (0x0E, FLAG_N), "no adjust without H");
    }

    #[test]
    fn rotate_accumulator_clears_zero_and_keeps_only_carry() {
        let mut cpu = cpu_with(0x80, FLAG_Z | FLAG_N | FLAG_H);
        cpu.rlca();
        assert_eq!((cpu.a, cpu.f), (0x01, FLAG_C));
        let mut cpu = cpu_with(0x01, FLAG_C);
        cpu.rra();
        assert_eq!((cpu.a, cpu.f), (0x80, FLAG_C));
        let mut cpu = cpu_with(0x01, 0);
        cpu.rra();
        assert_eq!(
            (cpu.a, cpu.f),
            (0x00, FLAG_C),
            "old bit 0 becomes the carry"
        );
    }

    #[test]
    fn inc_and_dec_preserve_carry() {
        let mut cpu = Cpu {
            f: FLAG_C | FLAG_Z,
            ..Cpu::default()
        };
        assert_eq!(cpu.inc(0x0F), 0x10);
        assert_eq!(cpu.f, FLAG_C | FLAG_H);
        assert_eq!(cpu.dec(0x00), 0xFF);
        assert_eq!(cpu.f, FLAG_C | FLAG_N | FLAG_H, "0 - 1 borrows");
        assert_eq!(cpu.dec(0x10), 0x0F);
        assert_eq!(cpu.f, FLAG_C | FLAG_N | FLAG_H);
    }

    #[test]
    fn shifts_use_the_incoming_carry_only_for_rl_and_rr() {
        let (value, f) = Cpu::shift(2, 0x01, FLAG_C);
        assert_eq!((value, f), (0x03, 0));
        let (value, f) = Cpu::shift(4, 0x80, FLAG_C | FLAG_Z);
        assert_eq!((value, f), (0x00, FLAG_Z | FLAG_C));
        let (value, f) = Cpu::shift(5, 0x81, 0);
        assert_eq!((value, f), (0xC0, FLAG_C));
        let (value, f) = Cpu::shift(6, 0xF0, FLAG_C);
        assert_eq!((value, f), (0x0F, 0));
    }
}
