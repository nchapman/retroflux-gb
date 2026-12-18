//! MBC2: 256 KiB ROM with 512 half-bytes of internal RAM. Control is selected
//! by A8 within each register range, and RAM is always bank 0.

use crate::state::{Reader, StateError, StateValue, Writer};

#[derive(Clone, Debug, Default)]
pub struct Mbc2 {
    pub ram_enabled: bool,
    rom_bank: u8,
}

impl Mbc2 {
    pub fn rom_bank(&self) -> u8 {
        // Earlier v8 writers used zero for the power-on mapping (bank 1).
        // Reserve 16 for explicit bank-zero writes, which Gambatte honors.
        match self.rom_bank {
            0 => 1,
            16 => 0,
            bank => bank,
        }
    }

    pub fn write(&mut self, address: u16, value: u8) {
        match address & 0x6100 {
            0 => self.ram_enabled = value & 0x0F == 0x0A,
            0x2100 => {
                self.rom_bank = match value & 0x0F {
                    0 => 16,
                    bank => bank,
                }
            }
            _ => {}
        }
    }
}

impl Mbc2 {
    pub const STATE_BYTES: usize = bool::SIZE + u8::SIZE;

    /// Writes [`Self::STATE_BYTES`] and returns that size.
    pub fn save(&self, writer: &mut Writer<'_>) -> usize {
        writer.put(self.ram_enabled);
        writer.put(self.rom_bank);
        Self::STATE_BYTES
    }

    pub fn load(&mut self, reader: &mut Reader<'_>) -> Result<(), StateError> {
        self.ram_enabled = reader.get()?;
        self.rom_bank = reader.get()?;
        if self.rom_bank > 16 {
            return Err(StateError::Corrupt);
        }
        Ok(())
    }
}
