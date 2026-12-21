//! SM83 decoder following Gambatte's `libgambatte/src/cpu.cpp` at c29be25.
//! Copyright (C) 2007 by sinamas `<sinamas at users.sourceforge.net>`, GPL-2.0-only.

use super::{Bus, Cpu, FLAG_C, FLAG_H, FLAG_N, FLAG_Z, add_offset, flags};
use operand::{Operand, Pair};
use retroflux_cpu::Word;

mod operand;

struct AluResult<W: Word> {
    write: Option<W>,
    zero: W::Flag,
    subtract: bool,
    half: W::Flag,
    carry: W::Flag,
}

// Specialize the ALU selector alongside the literal dispatch opcode.
#[inline(always)]
fn accumulator<W: Word<Bits = u8>>(op: u8, a: W, b: W, carry: W::Flag) -> AluResult<W> {
    // Return the ALU result, half carry and carry. CP discards the result
    // only after testing it for zero; SUB and CP ignore the incoming carry.
    let (result, half, carry) = match op {
        0 => a.add_with_carry(b, false.into(), 0x0f), // ADD
        1 => a.add_with_carry(b, carry, 0x0f),        // ADC
        2 | 7 => a.sub_with_borrow(b, false.into(), 0x0f), // SUB, CP
        3 => a.sub_with_borrow(b, carry, 0x0f),       // SBC
        4 => (a & b, true.into(), false.into()),      // AND
        5 => (a ^ b, false.into(), false.into()),     // XOR
        6 => (a | b, false.into(), false.into()),     // OR
        _ => unreachable!("three-bit ALU selector"),
    };
    AluResult {
        zero: result.is_zero(),
        subtract: matches!(op, 2 | 3 | 7),
        half,
        carry,
        write: (op != 7).then_some(result),
    }
}

fn rlc<W: Word<Bits = u8>>(value: W) -> (W, W::Flag) {
    let carry = value.high_bit();
    (value.rotate_left(1), carry)
}

// The first four operations also rotate A. Return the outgoing bit;
// only the CB forms test the result for zero.
#[inline(always)]
fn rotate_shift(op: u8, value: u8, carry: bool) -> (u8, bool) {
    let low = value & 1 != 0;
    let high = value.high_bit();
    match op {
        0 => rlc(value),
        1 => (value.rotate_right(1), low),
        2 => (value << 1 | u8::from(carry), high),
        3 => (value >> 1 | u8::from(carry) << 7, low),
        4 => (value << 1, high),
        5 => ((value as i8 >> 1) as u8, low),
        6 => (value.rotate_left(4), false), // SWAP, not a shift
        7 => (value >> 1, low),
        _ => unreachable!("three-bit shift selector"),
    }
}

// Specialize instruction helpers along with the literal opcode. Otherwise
// release builds can dispatch a second time on an already-known selector.
impl Cpu {
    #[inline(always)]
    fn alu(&mut self, op: u8, value: u8) {
        let out = accumulator(op, self.a, value, self.f & FLAG_C != 0);
        if let Some(result) = out.write {
            self.a = result;
        }
        self.set_flags(out.zero, out.subtract, out.half, out.carry);
    }

    fn decimal_adjust(&mut self) {
        let subtract = self.f & FLAG_N != 0;
        // Subtraction undoes only the recorded borrows. Addition also
        // corrects invalid digits, testing both against the original A.
        let mut carry = self.f & FLAG_C != 0;
        let mut low = self.f & FLAG_H != 0;
        if !subtract {
            carry |= self.a > 0x99;
            low |= self.a & 0x0f > 9;
        }
        let correction = (if carry { 0x60 } else { 0 }) | (if low { 6 } else { 0 });
        self.a = if subtract {
            self.a.wrapping_sub(correction)
        } else {
            self.a.wrapping_add(correction)
        };
        self.set_flags(self.a == 0, subtract, false, carry);
    }

    #[inline(always)]
    fn transfer_a(&mut self, bus: &mut Bus, address: u16, load: bool) {
        if load {
            self.a = Self::read(bus, address);
        } else {
            Self::write(bus, address, self.a);
        }
    }

    #[inline(always)]
    fn condition(&self, cc: u8) -> bool {
        match cc {
            0 => self.f & FLAG_Z == 0, // NZ
            1 => self.f & FLAG_Z != 0, // Z
            2 => self.f & FLAG_C == 0, // NC
            3 => self.f & FLAG_C != 0, // C
            _ => unreachable!("two-bit branch condition"),
        }
    }

    // JR, JP and CALL always consume their operands. Only a taken branch
    // charges the internal cycle, after the last read and before any push.
    #[inline(always)]
    fn relative_jump(&mut self, bus: &mut Bus, taken: bool) {
        let offset = self.fetch(bus) as i8;
        if taken {
            bus.idle();
            self.pc = self.pc.wrapping_add_signed(i16::from(offset));
        }
    }

    #[inline(always)]
    fn absolute_jump(&mut self, bus: &mut Bus, taken: bool) {
        let target = self.fetch_word(bus);
        if taken {
            bus.idle();
            self.pc = target;
        }
    }

    #[inline(always)]
    fn absolute_call(&mut self, bus: &mut Bus, taken: bool) {
        let target = self.fetch_word(bus);
        if taken {
            self.call_target(bus, target);
        }
    }

    #[inline(always)]
    fn call_target(&mut self, bus: &mut Bus, target: u16) {
        bus.idle();
        self.push(bus, self.pc);
        self.pc = target;
    }

    #[inline(always)]
    fn return_from_call(&mut self, bus: &mut Bus, enable: bool) {
        self.pc = self.pop(bus);
        // RETI enables interrupts before its last internal cycle, but
        // cannot postpone a request that was already enabled.
        if enable && !self.ime {
            bus.begin_dispatch_window();
            self.ime = true;
        }
        bus.idle();
    }

    #[inline(always)]
    fn stack_pair(&mut self, bus: &mut Bus, pair: Pair, push: bool) {
        if push {
            bus.idle();
            self.push(bus, pair.read(self));
        } else {
            let value = self.pop(bus);
            pair.write(self, value);
        }
    }

    #[inline(always)]
    fn offset_sp(&mut self, bus: &mut Bus, to_hl: bool) {
        let offset = self.fetch(bus) as i8;
        let (sum, f) = add_offset(self.sp, offset);
        bus.idle();
        if to_hl {
            self.set_hl(sum);
        } else {
            bus.idle();
            self.sp = sum;
        }
        self.f = f;
    }

    #[inline(always)]
    fn inc_dec(&mut self, bus: &mut Bus, dst: Operand, dec: bool) {
        let value = dst.read(self, bus);
        let (result, half, _) = if dec {
            value.sub_with_borrow(1, false, 0x0f)
        } else {
            value.add_with_carry(1, false, 0x0f)
        };
        self.f = (self.f & FLAG_C) | flags(result == 0, dec, half, false);
        dst.write(self, bus, result);
    }

    #[inline(always)]
    fn move_or_halt(&mut self, bus: &mut Bus, dst: Operand, src: Operand) {
        if dst == Operand::IndirectHl && src == Operand::IndirectHl {
            self.halt(bus);
        } else {
            let value = src.read(self, bus);
            dst.write(self, bus, value);
        }
    }

    // Specialize the entire step so the common retirement code doesn't
    // add a branch to every instruction. The checked base map below owns
    // the instruction set, including the one-cycle illegal bytes.
    #[inline(always)]
    #[retroflux_cpu::decoder(8, specialize)]
    pub(super) fn dispatch(&mut self, opcode: u8, bus: &mut Bus) {
        match opcode {
            Step("byte:b8") => {
                self.execute(byte, bus);
                Self::finish_step(bus);
            }
        }
    }

    #[cfg_attr(not(debug_assertions), inline(always))]
    #[retroflux_cpu::decoder(8, identify = base_row)]
    #[expect(
        clippy::cognitive_complexity,
        reason = "keep conditional instruction effects beside their checked encodings"
    )]
    fn execute(&mut self, opcode: u8, bus: &mut Bus) {
        match opcode {
            Nop(0x00) => {}
            StoreSp(0x08) => {
                let address = self.fetch_word(bus);
                let [lo, hi] = self.sp.to_le_bytes();
                Self::write(bus, address, lo);
                Self::write(bus, address.wrapping_add(1), hi);
            }
            Stop(0x10) => {
                // Skip the padding byte without a second fetch.
                self.pc = self.pc.wrapping_add(1);
                self.switch_wait = bus.stop();
                self.halted = self.switch_wait != 0;
            }
            Jr(0x18) => self.relative_jump(bus, true),
            JrIf("001 cc:b2 000") => self.relative_jump(bus, self.condition(cc)),
            LoadPair("00 pair:r2 0001") => {
                let value = self.fetch_word(bus);
                Pair::GENERAL[pair].write(self, value);
            }
            AddHl("00 pair:r2 1001") => {
                let rhs = Pair::GENERAL[pair].read(self);
                let (sum, half, carry) = self.hl().add_with_carry(rhs, false, 0x0fff);
                self.set_hl(sum);
                self.f = (self.f & FLAG_Z) | flags(false, false, half, carry);
                bus.idle();
            }
            IndirectA("000 de:bool load:bool 010") => {
                let address = if de { self.de() } else { self.bc() };
                self.transfer_a(bus, address, load);
            }
            PostUpdateA("001 dec:bool load:bool 010") => {
                let address = self.hl();
                self.transfer_a(bus, address, load);
                self.set_hl(address.wrapping_add_signed(if dec { -1 } else { 1 }));
            }
            IncDecPair("00 pair:r2 dec:bool 011") => {
                let delta = if dec { -1 } else { 1 };
                let pair = Pair::GENERAL[pair];
                let value = pair.read(self).wrapping_add_signed(delta);
                pair.write(self, value);
                bus.idle();
            }
            IncDec("00 dst:b3 10 dec:bool") => self.inc_dec(bus, Operand::decode(dst), dec),
            LoadByte("00 dst:b3 110") => {
                let value = self.fetch(bus);
                Operand::decode(dst).write(self, bus, value);
            }
            RotateA("000 op:b2 111") => {
                let (result, carry) = rotate_shift(op, self.a, self.f & FLAG_C != 0);
                self.a = result;
                self.set_flags(false, false, false, carry);
            }
            Daa(0x27) => self.decimal_adjust(),
            Complement(0x2f) => {
                self.a = !self.a;
                self.f |= FLAG_N | FLAG_H;
            }
            Scf(0x37) => self.f = (self.f & FLAG_Z) | FLAG_C,
            Ccf(0x3f) => self.f = (self.f & FLAG_Z) | (!self.f & FLAG_C),

            Move("01 dst:b3 src:b3") => {
                self.move_or_halt(bus, Operand::decode(dst), Operand::decode(src))
            }
            Register("10 op:b3 src:b3") => {
                let value = Operand::decode(src).read(self, bus);
                self.alu(op, value);
            }
            Immediate("11 op:b3 110") => {
                let value = self.fetch(bus);
                self.alu(op, value);
            }

            RetIf("110 cc:b2 000") => {
                // RET cc tests the condition in its own cycle, even on fallthrough.
                bus.idle();
                if self.condition(cc) {
                    self.return_from_call(bus, false);
                }
            }
            Return("110 enable:bool 1001") => self.return_from_call(bus, enable),
            Stack("11 pair:r2 0 push:bool 01") => self.stack_pair(bus, Pair::STACK[pair], push),
            JumpIf("110 cc:b2 010") => self.absolute_jump(bus, self.condition(cc)),
            Jump(0xc3) => self.absolute_jump(bus, true),
            JumpHl(0xe9) => self.pc = self.hl(),
            CallIf("110 cc:b2 100") => self.absolute_call(bus, self.condition(cc)),
            Call(0xcd) => self.absolute_call(bus, true),
            Restart("11 vector:u3 111") => self.call_target(bus, (vector << 3) as u16),
            HighA("111 load:bool 00 use_c:bool 0") => {
                let offset = if use_c { self.c } else { self.fetch(bus) };
                self.transfer_a(bus, u16::from_be_bytes([0xff, offset]), load);
            }
            AbsoluteA("111 load:bool 1010") => {
                let address = self.fetch_word(bus);
                self.transfer_a(bus, address, load);
            }
            OffsetSp("111 to_hl:bool 1000") => self.offset_sp(bus, to_hl),
            LoadSp(0xf9) => {
                bus.idle();
                self.sp = self.hl();
            }
            Di(0xf3) => {
                self.ime = false;
                self.ei_defer = false;
            }
            Ei(0xfb) => {
                if !self.ime {
                    self.ei_defer = true;
                }
                self.ime = true;
            }
            Prefix(0xcb) => self.prefixed(bus),
            // Gambatte treats the eleven unspecified bytes as one-cycle NOPs.
            _ => {}
        }
    }

    #[inline(always)]
    fn prefixed(&mut self, bus: &mut Bus) {
        let opcode = self.fetch_opcode(bus);
        // All CB operations read exactly once. Only BIT skips the write.
        let dst = Operand::decode(opcode & 7);
        let value = dst.read(self, bus);
        if let Some(result) = self.execute_cb(opcode, value) {
            dst.write(self, bus, result);
        }
    }

    #[inline(always)]
    #[retroflux_cpu::decoder(8)]
    fn execute_cb(&mut self, opcode: u8, value: u8) -> Option<u8> {
        match opcode {
            Shift("00 op:b3 ...") => {
                let (result, carry) = rotate_shift(op, value, self.f & FLAG_C != 0);
                self.set_flags(result == 0, false, false, carry);
                Some(result)
            }
            Bit("01 bit:u3 ...") => {
                self.f = (self.f & FLAG_C) | flags(value & (1 << bit) == 0, false, true, false);
                None
            }
            WriteBit("1 set:bool bit:u3 ...") => {
                let mask = 1 << bit;
                Some(if set { value | mask } else { value & !mask })
            }
        }
    }
}

// Do not silently give a missing instruction the illegal-byte timing.
retroflux_cpu::assert_byte_map!(
    Cpu::base_row,
    except 0xd3 | 0xdb | 0xdd | 0xe3 | 0xe4 | 0xeb | 0xec | 0xed | 0xf4 | 0xfc | 0xfd,
);

#[cfg(test)]
mod tests;
