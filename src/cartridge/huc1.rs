//! HuC1: a Hudson MBC with ROM banking, RAM banking and an infrared
//! transceiver in place of a RAM gate. Writing `$0E` to `$0000-$1FFF` maps
//! the IR register over `$A000-$BFFF`; any other value maps cartridge RAM
//! there. Some games still write `$0A`/`$00` as if it were an MBC1.

use crate::state::{Reader, StateError, StateValue, Writer};

#[derive(Clone, Debug, Default)]
pub struct HuC1 {
    /// The IR register, not RAM, answers at `$A000-$BFFF`.
    pub ir_mode: bool,
    rom_bank: u8,
    ram_bank: u8,
}

/// IR register read with no light on the receiver; `$C1` means light seen.
const IR_DARK: u8 = 0xC0;

impl HuC1 {
    /// The ROM bank register is six bits wide; bank 0 reads bank 1 as on MBC1.
    pub fn rom_bank_high(&self) -> u16 {
        let bank = self.rom_bank as u16 & 0x3F;
        if bank & 0x3F == 0 { bank | 1 } else { bank }
    }

    pub fn rom_bank_low(&self) -> u16 {
        0
    }

    pub fn ram_bank(&self) -> u8 {
        self.ram_bank & 0x03
    }

    /// Read the IR register: light on the receiver sets bit 0.
    pub fn read_ir(&self) -> u8 {
        IR_DARK
    }

    pub fn write(&mut self, address: u16, value: u8) {
        match address {
            0x0000..=0x1FFF => self.ir_mode = value & 0x0F == 0x0E,
            0x2000..=0x3FFF => self.rom_bank = value & 0x3F,
            0x4000..=0x5FFF => self.ram_bank = value & 0x03,
            // Nothing is mapped at $6000-$7FFF.
            _ => {}
        }
    }
}

impl HuC1 {
    pub const STATE_BYTES: usize = bool::SIZE + 2 * u8::SIZE;

    /// Writes [`Self::STATE_BYTES`] and returns that size.
    pub fn save(&self, writer: &mut Writer<'_>) -> usize {
        writer.put(self.ir_mode);
        writer.put(self.rom_bank);
        writer.put(self.ram_bank);
        Self::STATE_BYTES
    }

    pub fn load(&mut self, reader: &mut Reader<'_>) -> Result<(), StateError> {
        self.ir_mode = reader.get()?;
        self.rom_bank = reader.get()?;
        self.ram_bank = reader.get()?;
        if self.rom_bank > 0x3F || self.ram_bank > 3 {
            return Err(StateError::Corrupt);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writing_0e_maps_the_ir_register_and_anything_else_maps_ram() {
        let mut huc1 = HuC1::default();
        assert!(!huc1.ir_mode, "RAM after power-on");
        huc1.write(0x0000, 0x0A);
        assert!(!huc1.ir_mode, "an MBC1-style enable still selects RAM");
        huc1.write(0x1FFF, 0x0E);
        assert!(huc1.ir_mode);
        huc1.write(0x0000, 0x0D);
        assert!(!huc1.ir_mode);
    }

    #[test]
    fn banking_uses_six_rom_bits_and_two_ram_bits() {
        let mut huc1 = HuC1::default();
        huc1.write(0x2000, 0x7F);
        assert_eq!(huc1.rom_bank_high(), 0x3F);
        huc1.write(0x2000, 0x40);
        assert_eq!(huc1.rom_bank_high(), 1, "bank 0 becomes bank 1");
        huc1.write(0x4000, 0xFF);
        assert_eq!(huc1.ram_bank(), 3);
        huc1.write(0x6000, 0x01);
        assert_eq!(huc1.ram_bank(), 3, "$6000-$7FFF does nothing");
        assert_eq!(huc1.rom_bank_high(), 1);
    }
}
