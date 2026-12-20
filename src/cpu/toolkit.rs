//! Opt-in SM83 rows following Gambatte's `libgambatte/src/cpu.cpp` at
//! c29be25 (Copyright 2007 sinamas, GPL-2.0-only).

use super::{Bus, Cpu};
use retroflux_cpu::Word;

// Only the pure arithmetic is replayable. Operand access and flag packing
// stay on the timed CPU path.
fn add<W: Word<Bits = u8>>(a: W, b: W) -> (W, W::Flag, W::Flag) {
    let half = a.carry_out(&b, 0x0f);
    let carry = a.carry_out(&b, 0xff);
    (a.wrapping_add(b), half, carry)
}

fn rlc<W: Word<Bits = u8>>(value: W) -> (W, W::Flag) {
    let carry = value.high_bit();
    (value.rotate_left(1), carry)
}

impl Cpu {
    // Only the differential tests use the result: false means a stock fallback.
    #[cfg_attr(not(debug_assertions), inline(always))]
    #[retroflux_cpu::decoder(8)]
    pub(super) fn dispatch_toolkit(&mut self, opcode: u8, bus: &mut Bus) -> bool {
        match opcode {
            Add("10000 src:r3") => {
                let value = self.read_operand(bus, src as u8);
                let (sum, half, carry) = add(self.a, value);
                self.a = sum;
                self.set_flags(sum == 0, false, half, carry);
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
