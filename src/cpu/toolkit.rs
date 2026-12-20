//! Opt-in SM83 rows following Gambatte's `libgambatte/src/cpu.cpp` at
//! c29be25 (Copyright 2007 sinamas, GPL-2.0-only).

use super::{Bus, Cpu, FLAG_C};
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

impl Cpu {
    #[inline(always)]
    fn toolkit_alu(&mut self, op: u32, value: u8) {
        let out = accumulator(op, self.a, value, self.f & FLAG_C != 0);
        if let Some(result) = out.write {
            self.a = result;
        }
        self.set_flags(out.zero, out.subtract, out.half, out.carry);
    }

    // Both paths finish the instruction. False reports stock involvement to
    // tests; it is never a request to fetch again, even after a CB prefix.
    #[cfg_attr(not(debug_assertions), inline(always))]
    #[retroflux_cpu::decoder(8)]
    pub(super) fn dispatch_toolkit(&mut self, opcode: u8, bus: &mut Bus) -> bool {
        match opcode {
            Register("10 op:u3 src:r3") => {
                let value = self.read_operand(bus, src as u8);
                self.toolkit_alu(op, value);
                true
            }
            Immediate("11 op:u3 110") => {
                let value = self.fetch(bus);
                self.toolkit_alu(op, value);
                true
            }
            Load("00000110") => {
                self.b = self.fetch(bus);
                true
            }
            Prefix("11001011") => {
                let extended = self.fetch_opcode(bus);
                // CB instructions always read the operand, even BIT.
                let dst = extended & 7;
                let value = self.read_operand(bus, dst);
                if let Some(result) = self.toolkit_cb(extended, value) {
                    self.write_operand(bus, dst, result);
                    true
                } else {
                    self.dispatch_cb(extended, bus, Some(value));
                    false
                }
            }
            _ => {
                self.execute(opcode, bus);
                false
            }
        }
    }

    #[inline(always)]
    #[retroflux_cpu::decoder(8)]
    fn toolkit_cb(&mut self, opcode: u8, value: u8) -> Option<u8> {
        // The prefix handler has already read the register or (HL).
        match opcode {
            Rlc("00000 ...") => {
                let (result, carry) = rlc(value);
                self.set_flags(result == 0, false, false, carry);
                Some(result)
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests;
