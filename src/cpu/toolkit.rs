//! Opt-in SM83 rows following Gambatte's `libgambatte/src/cpu.cpp` at
//! c29be25 (Copyright 2007 sinamas, GPL-2.0-only).

use super::{Bus, Cpu};

impl Cpu {
    // Only the differential tests use the result: false means a stock fallback.
    #[cfg_attr(not(debug_assertions), inline(always))]
    #[retroflux_cpu::decoder(8)]
    pub(super) fn dispatch_toolkit(&mut self, opcode: u8, bus: &mut Bus) -> bool {
        match opcode {
            Add("10000 src:r3") => {
                let value = self.read_operand(bus, src as u8);
                let (sum, carry) = self.a.overflowing_add(value);
                let half = (self.a & 0x0f) + (value & 0x0f) > 0x0f;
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
                self.dispatch_toolkit_cb(extended, bus)
            }
            _ => {
                self.execute(opcode, bus);
                false
            }
        }
    }

    #[inline(always)]
    #[retroflux_cpu::decoder(8)]
    fn dispatch_toolkit_cb(&mut self, opcode: u8, bus: &mut Bus) -> bool {
        match opcode {
            Rlc("00000 dst:r3") => {
                let value = self.read_operand(bus, dst as u8);
                let result = value.rotate_left(1);
                self.set_flags(result == 0, false, false, value & 0x80 != 0);
                self.write_operand(bus, dst as u8, result);
                true
            }
            _ => {
                self.dispatch_cb(opcode, bus);
                false
            }
        }
    }
}

#[cfg(test)]
mod tests;
