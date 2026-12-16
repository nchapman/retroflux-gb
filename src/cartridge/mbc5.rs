//! MBC5: up to 8 MiB ROM with a 9-bit bank number and up to 128 KiB RAM.
//! Unlike MBC1 it accepts bank 0, and every write only looks at the bits it
//! owns, so a program can set the whole range without clobbering the rest.

use crate::state::{Reader, StateError, StateValue, Writer};

#[derive(Clone, Debug, Default)]
pub struct Mbc5 {
    pub ram_enabled: bool,
    rom_bank: u16,
    ram_bank: u8,
}

impl Mbc5 {
    pub fn rom_bank(&self) -> u16 {
        self.rom_bank & 0x1FF
    }

    pub fn ram_bank(&self) -> u8 {
        self.ram_bank & 0x0F
    }

    pub fn write(&mut self, address: u16, value: u8) {
        match address {
            0x0000..=0x1FFF => self.ram_enabled = value & 0x0F == 0x0A,
            0x2000..=0x2FFF => self.rom_bank = (self.rom_bank & 0x100) | value as u16,
            0x3000..=0x3FFF => self.rom_bank = (self.rom_bank & 0x0FF) | ((value as u16 & 1) << 8),
            0x4000..=0x5FFF => self.ram_bank = value & 0x0F,
            _ => {}
        }
    }
}

impl Mbc5 {
    pub const STATE_BYTES: usize = bool::SIZE + u16::SIZE + u8::SIZE;

    /// Writes [`Self::STATE_BYTES`] and returns that size.
    pub fn save(&self, writer: &mut Writer<'_>) -> usize {
        writer.put(self.ram_enabled);
        writer.put(self.rom_bank);
        writer.put(self.ram_bank);
        Self::STATE_BYTES
    }

    pub fn load(&mut self, reader: &mut Reader<'_>) -> Result<(), StateError> {
        self.ram_enabled = reader.get()?;
        self.rom_bank = reader.get()?;
        self.ram_bank = reader.get()?;
        Ok(())
    }
}
