//! Complete opt-in SM83 decoder following Gambatte's `libgambatte/src/cpu.cpp` at
//! c29be25 (Copyright 2007 sinamas, GPL-2.0-only).

use super::{Bus, Cpu, FLAG_C, FLAG_H, FLAG_N, FLAG_Z, add_half_words, add_offset, flags};
use retroflux_cpu::Word;

struct AluResult<W: Word> {
    write: Option<W>,
    zero: W::Flag,
    subtract: bool,
    half: W::Flag,
    carry: W::Flag,
}

// Specialize the ALU selector alongside the literal dispatch opcode.
#[inline(always)]
fn accumulator<W: Word<Bits = u8>>(op: u32, a: W, b: W, carry: W::Flag) -> AluResult<W> {
    // Return the ALU result, half carry and carry. CP discards the result
    // only after testing it for zero; SUB and CP ignore the incoming carry.
    let (result, half, carry) = match op {
        0 => a.add_with_carry(b, false.into(), 0x0f), // ADD
        1 => a.add_with_carry(b, carry, 0x0f),        // ADC
        2 | 7 => a.sub_with_borrow(b, false.into(), 0x0f), // SUB, CP
        3 => a.sub_with_borrow(b, carry, 0x0f),       // SBC
        // Put the source first for commutative logic. On arm64 the
        // opposite order added branches to shared tails in the hot loop.
        4 => (b & a, true.into(), false.into()),  // AND
        5 => (b ^ a, false.into(), false.into()), // XOR
        6 => (b | a, false.into(), false.into()), // OR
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

// Specialize instruction helpers along with the literal opcode. Otherwise
// release builds can dispatch a second time on an already-known selector.
impl Cpu {
    #[inline(always)]
    fn toolkit_alu(&mut self, op: u32, value: u8) {
        let out = accumulator(op, self.a, value, self.f & FLAG_C != 0);
        if let Some(result) = out.write {
            self.a = result;
        }
        self.set_flags(out.zero, out.subtract, out.half, out.carry);
    }

    // The same first four operations also rotate A without setting Z.
    #[inline(always)]
    fn rotate_shift(&mut self, op: u32, value: u8, test_zero: bool) -> u8 {
        let incoming = u8::from(self.f & FLAG_C != 0);
        let (result, carry) = match op {
            0 => rlc(value),
            1 => (value.rotate_right(1), value & 1 != 0),
            2 => (value << 1 | incoming, value & 0x80 != 0),
            3 => (value >> 1 | incoming << 7, value & 1 != 0),
            4 => (value << 1, value & 0x80 != 0),
            5 => ((value as i8 >> 1) as u8, value & 1 != 0),
            6 => (value.rotate_left(4), false),
            7 => (value >> 1, value & 1 != 0),
            _ => unreachable!("three-bit shift selector"),
        };
        self.set_flags(test_zero && result == 0, false, false, carry);
        result
    }

    #[inline(always)]
    fn decimal_adjust(&mut self) {
        let subtract = self.f & FLAG_N != 0;
        let carry = self.f & FLAG_C != 0 || (!subtract && self.a > 0x99);
        let low = self.f & FLAG_H != 0 || (!subtract && self.a & 15 > 9);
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
    fn indirect_a(&mut self, bus: &mut Bus, mode: usize, load: bool) {
        // BC, DE, HL+, HL−. Update HL only after the access.
        let address = self.pair(mode.min(2));
        self.transfer_a(bus, address, load);
        match mode {
            2 => self.set_hl(address.wrapping_add(1)),
            3 => self.set_hl(address.wrapping_sub(1)),
            _ => {}
        }
    }

    #[inline(always)]
    fn stack_pair(&mut self, bus: &mut Bus, pair: usize, push: bool) {
        // The fourth stack pair is AF, not SP. set_af masks F.
        if push {
            bus.idle();
            let value = if pair == 3 {
                self.af()
            } else {
                self.pair(pair)
            };
            self.push(bus, value);
        } else {
            let value = self.pop(bus);
            if pair == 3 {
                self.set_af(value);
            } else {
                self.set_pair(pair, value);
            }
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
    fn inc_dec(&mut self, bus: &mut Bus, dst: u8, dec: bool) {
        let value = self.read_operand(bus, dst);
        let (result, half) = if !dec {
            (value.wrapping_add(1), value & 15 == 15)
        } else {
            (value.wrapping_sub(1), value & 15 == 0)
        };
        self.f = (self.f & FLAG_C) | flags(result == 0, dec, half, false);
        self.write_operand(bus, dst, result);
    }

    #[inline(always)]
    fn move_or_halt(&mut self, bus: &mut Bus, dst: u8, src: u8) {
        if dst == 6 && src == 6 {
            self.halt(bus);
        } else {
            let value = self.read_operand(bus, src);
            self.write_operand(bus, dst, value);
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

    // One map, specialized by the same literal dispatch as the stock CPU.
    #[cfg_attr(not(debug_assertions), inline(always))]
    #[retroflux_cpu::decoder(8, identify = base_row)]
    pub(super) fn dispatch_toolkit(&mut self, opcode: u8, bus: &mut Bus) {
        match opcode {
            Nop("00000000") => {}
            StoreSp("00001000") => {
                let address = self.fetch_word(bus);
                let [lo, hi] = self.sp.to_le_bytes();
                Self::write(bus, address, lo);
                Self::write(bus, address.wrapping_add(1), hi);
            }
            Stop("00010000") => {
                // Skip the padding byte without a second fetch.
                self.pc = self.pc.wrapping_add(1);
                self.switch_wait = bus.stop();
                self.halted = self.switch_wait != 0;
            }
            Jr("00011000") => self.relative_jump(bus),
            JrIf("001 cc:u2 000") => {
                if self.condition(cc as u8) {
                    self.relative_jump(bus);
                } else {
                    self.fetch(bus);
                }
            }
            LoadPair("00 pair:r2 0001") => {
                let value = self.fetch_word(bus);
                self.set_pair(pair, value);
            }
            AddHl("00 pair:r2 1001") => {
                let (sum, half, carry) = add_half_words(self.hl(), self.pair(pair));
                self.set_hl(sum);
                self.f = (self.f & FLAG_Z) | flags(false, false, half, carry);
                bus.idle();
            }
            IndirectA("00 mode:r2 load:u1 010") => self.indirect_a(bus, mode, load != 0),
            IncDecPair("00 pair:r2 dec:u1 011") => {
                let delta = if dec == 0 { 1 } else { -1 };
                self.set_pair(pair, self.pair(pair).wrapping_add_signed(delta));
                bus.idle();
            }
            IncDec("00 dst:r3 10 dec:u1") => self.inc_dec(bus, dst as u8, dec != 0),
            LoadByte("00 dst:r3 110") => {
                let value = self.fetch(bus);
                self.write_operand(bus, dst as u8, value);
            }
            RotateA("000 op:u2 111") => self.a = self.rotate_shift(op, self.a, false),
            Daa("00100111") => self.decimal_adjust(),
            Complement("00101111") => {
                self.a = !self.a;
                self.f |= FLAG_N | FLAG_H;
            }
            Scf("00110111") => self.f = (self.f & FLAG_Z) | FLAG_C,
            Ccf("00111111") => self.f = (self.f & FLAG_Z) | (!self.f & FLAG_C),

            Move("01 dst:r3 src:r3") => self.move_or_halt(bus, dst as u8, src as u8),
            Register("10 op:u3 src:r3") => {
                let value = self.read_operand(bus, src as u8);
                self.toolkit_alu(op, value);
            }
            Immediate("11 op:u3 110") => {
                let value = self.fetch(bus);
                self.toolkit_alu(op, value);
            }

            RetIf("110 cc:u2 000") => {
                bus.idle();
                if self.condition(cc as u8) {
                    self.return_from_call(bus, false);
                }
            }
            Return("110 enable:u1 1001") => self.return_from_call(bus, enable != 0),
            Stack("11 pair:r2 0 push:u1 01") => self.stack_pair(bus, pair, push != 0),
            JumpIf("110 cc:u2 010") => self.absolute_jump(bus, self.condition(cc as u8)),
            Jump("11000011") => self.absolute_jump(bus, true),
            JumpHl("11101001") => self.pc = self.hl(),
            CallIf("110 cc:u2 100") => self.absolute_call(bus, self.condition(cc as u8)),
            Call("11001101") => self.absolute_call(bus, true),
            Restart("11 vector:u3 111") => self.call_target(bus, (vector << 3) as u16),
            HighA("111 load:u1 00 indirect:u1 0") => {
                let offset = if indirect == 0 {
                    self.fetch(bus)
                } else {
                    self.c
                };
                self.transfer_a(bus, 0xff00 | u16::from(offset), load != 0);
            }
            AbsoluteA("111 load:u1 1010") => {
                let address = self.fetch_word(bus);
                self.transfer_a(bus, address, load != 0);
            }
            OffsetSp("111 to_hl:u1 1000") => self.offset_sp(bus, to_hl != 0),
            LoadSp("11111001") => {
                bus.idle();
                self.sp = self.hl();
            }
            Di("11110011") => {
                self.ime = false;
                self.ei_defer = false;
            }
            Ei("11111011") => {
                if !self.ime {
                    self.ei_defer = true;
                }
                self.ime = true;
            }
            Prefix("11001011") => self.prefixed(bus),
            // Gambatte treats the eleven unspecified bytes as one-cycle NOPs.
            _ => {}
        }
    }

    #[inline(always)]
    fn prefixed(&mut self, bus: &mut Bus) {
        let opcode = self.fetch_opcode(bus);
        // All CB operations read exactly once. Only BIT skips the write.
        let dst = opcode & 7;
        let value = self.read_operand(bus, dst);
        if let Some(result) = self.toolkit_cb(opcode, value) {
            self.write_operand(bus, dst, result);
        }
    }

    #[inline(always)]
    #[retroflux_cpu::decoder(8, identify = cb_row)]
    fn toolkit_cb(&mut self, opcode: u8, value: u8) -> Option<u8> {
        match opcode {
            Shift("00 op:u3 ...") => Some(self.rotate_shift(op, value, true)),
            Bit("01 bit:u3 ...") => {
                self.f = (self.f & FLAG_C) | flags(value & (1 << bit) == 0, false, true, false);
                None
            }
            Reset("10 bit:u3 ...") => Some(value & !(1 << bit)),
            Set("11 bit:u3 ...") => Some(value | (1 << bit)),
            _ => unreachable!("complete CB map"),
        }
    }
}

// A missing row must fail the build, not silently inherit illegal-byte timing.
const _: () = {
    let mut op = 0;
    loop {
        assert!(Cpu::cb_row(op).is_some());
        assert!(
            Cpu::base_row(op).is_none()
                == matches!(
                    op,
                    0xd3 | 0xdb | 0xdd | 0xe3 | 0xe4 | 0xeb | 0xec | 0xed | 0xf4 | 0xfc | 0xfd
                )
        );
        if op == 255 {
            break;
        }
        op += 1;
    }
};

#[cfg(test)]
mod tests;
