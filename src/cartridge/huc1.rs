//! HuC1: a Hudson MBC with ROM banking, RAM banking and an infrared
//! transceiver behind the RAM window. The low nibble written to
//! `$0000-$1FFF` selects RAM reads and writes (`$A`), the IR register (`$E`)
//! or read-only RAM. As on MBC1, `$6000-$7FFF` chooses whether the second
//! bank register extends the ROM bank or selects a RAM bank.

use crate::state::{Reader, StateError, StateValue, Writer};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HuC1 {
    /// The IR register, not RAM, answers at `$A000-$BFFF`.
    pub ir_mode: bool,
    ram_writable: bool,
    rom_bank: u8,
    upper_bank: u8,
    /// The upper register selects a RAM bank instead of ROM bits 6-7.
    ram_banking: bool,
}

impl Default for HuC1 {
    fn default() -> Self {
        Self {
            ir_mode: false,
            ram_writable: false,
            rom_bank: 1,
            upper_bank: 0,
            ram_banking: false,
        }
    }
}

/// IR register read with no light on the receiver; `$C1` means light seen.
const IR_DARK: u8 = 0xC0;

// Earlier v8 states had no write gate or banking mode: RAM was writable, its
// bank always applied and ROM bank zero meant one. Mark what is new instead.
const RAM_READ_ONLY: u8 = 2;
const EXPLICIT_ROM_ZERO: u8 = 0x40;
const ROM_BANKING: u8 = 4;

impl HuC1 {
    /// Unlike MBC1, bank zero can appear in the upper window.
    pub fn rom_bank_high(&self) -> u16 {
        let upper = if self.ram_banking { 0 } else { self.upper_bank };
        u16::from(upper) << 6 | u16::from(self.rom_bank)
    }

    pub fn rom_bank_low(&self) -> u16 {
        0
    }

    pub fn ram_bank(&self) -> u8 {
        if self.ram_banking { self.upper_bank } else { 0 }
    }

    pub fn ram_writable(&self) -> bool {
        self.ram_writable
    }

    /// Read the IR register: light on the receiver sets bit 0.
    pub fn read_ir(&self) -> u8 {
        IR_DARK
    }

    pub fn write(&mut self, address: u16, value: u8) {
        match address {
            0x0000..=0x1FFF => {
                self.ir_mode = value & 0x0F == 0x0E;
                self.ram_writable = value & 0x0F == 0x0A;
            }
            0x2000..=0x3FFF => self.rom_bank = value & 0x3F,
            0x4000..=0x5FFF => self.upper_bank = value & 0x03,
            0x6000..=0x7FFF => self.ram_banking = value & 1 != 0,
            _ => {}
        }
    }
}

impl HuC1 {
    pub const STATE_BYTES: usize = 3 * u8::SIZE;

    /// Writes [`Self::STATE_BYTES`] and returns that size.
    pub fn save(&self, writer: &mut Writer<'_>) -> usize {
        let window = match (self.ir_mode, self.ram_writable) {
            (true, _) => 1,
            (false, true) => 0,
            (false, false) => RAM_READ_ONLY,
        };
        writer.put(window);
        writer.put(match self.rom_bank {
            0 => EXPLICIT_ROM_ZERO,
            bank => bank,
        });
        writer.put(self.upper_bank | if self.ram_banking { 0 } else { ROM_BANKING });
        Self::STATE_BYTES
    }

    pub fn load(&mut self, reader: &mut Reader<'_>) -> Result<(), StateError> {
        let window = reader.get::<u8>()?;
        let rom_bank = reader.get::<u8>()?;
        let upper = reader.get::<u8>()?;
        if window > RAM_READ_ONLY || rom_bank > EXPLICIT_ROM_ZERO || upper > ROM_BANKING | 3 {
            return Err(StateError::Corrupt);
        }
        *self = Self {
            ir_mode: window == 1,
            ram_writable: window == 0,
            rom_bank: match rom_bank {
                0 => 1,
                EXPLICIT_ROM_ZERO => 0,
                bank => bank,
            },
            upper_bank: upper & 3,
            ram_banking: upper & ROM_BANKING == 0,
        };
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved(huc1: &HuC1) -> [u8; HuC1::STATE_BYTES] {
        let mut bytes = [0; HuC1::STATE_BYTES];
        huc1.save(&mut Writer::new(&mut bytes));
        bytes
    }

    #[test]
    fn the_low_nibble_selects_writable_ram_the_ir_register_or_read_only_ram() {
        let mut huc1 = HuC1::default();
        assert!(!huc1.ir_mode && !huc1.ram_writable(), "after power-on");
        for (value, ir, writable) in [(0x0A, false, true), (0x0E, true, false), (0, false, false)] {
            huc1.write(0x1FFF, value);
            assert_eq!((huc1.ir_mode, huc1.ram_writable()), (ir, writable));
        }
    }

    #[test]
    fn the_mode_moves_the_upper_bank_between_rom_and_ram() {
        let mut huc1 = HuC1::default();
        assert_eq!(huc1.rom_bank_high(), 1);
        huc1.write(0x2000, 0x40);
        assert_eq!(huc1.rom_bank_high(), 0, "bank 0 is not remapped");
        huc1.write(0x2000, 0x7F);
        huc1.write(0x4000, 0xFF);
        assert_eq!((huc1.rom_bank_high(), huc1.ram_bank()), (0xFF, 0));
        huc1.write(0x6000, 1);
        assert_eq!((huc1.rom_bank_high(), huc1.ram_bank()), (0x3F, 3));
    }

    #[test]
    fn states_round_trip_and_older_ones_keep_their_banking() {
        for window in [0, 0x0A, 0x0E] {
            for (rom, mode) in [(0, 0), (0x3F, 1)] {
                let mut huc1 = HuC1::default();
                huc1.write(0, window);
                huc1.write(0x2000, rom);
                huc1.write(0x4000, 2);
                huc1.write(0x6000, mode);
                let mut restored = HuC1::default();
                restored.load(&mut Reader::new(&saved(&huc1))).unwrap();
                assert_eq!(restored, huc1);
            }
        }
        // 0.3.0 saved writable RAM bank 2 with ROM bank zero meaning one.
        let mut old = HuC1::default();
        old.load(&mut Reader::new(&[0, 0, 2])).unwrap();
        assert!(old.ram_writable());
        assert_eq!((old.rom_bank_high(), old.ram_bank()), (1, 2));
    }
}
