//! MBC5: up to 8 MiB ROM with a 9-bit bank number and up to 128 KiB RAM.
//! Unlike MBC1 it accepts bank 0, and every write only looks at the bits it
//! owns, so a program can set the whole range without clobbering the rest.

use crate::state::{Reader, StateError, StateValue, Writer};

#[derive(Clone, Debug)]
pub struct Mbc5 {
    pub ram_enabled: bool,
    rom_bank: u16,
    ram_bank: u8,
    // Motor samples belong to one host step, not to saved mapper state.
    motor_on: u32,
    motor_writes: u32,
}

impl Default for Mbc5 {
    /// Power-on: bank 1 at $4000, as on the chip. Unlike the other mappers,
    /// MBC5 accepts bank 0, so nothing hides a wrong default.
    fn default() -> Self {
        Self {
            ram_enabled: false,
            rom_bank: 1,
            ram_bank: 0,
            motor_on: 0,
            motor_writes: 0,
        }
    }
}

impl Mbc5 {
    pub fn rom_bank(&self) -> u16 {
        self.rom_bank & 0x1FF
    }

    pub fn ram_bank(&self) -> u8 {
        self.ram_bank & 0x0F
    }

    pub fn write_motor(&mut self, value: u8) {
        self.ram_bank = value & 7;
        self.motor_writes = self.motor_writes.saturating_add(1);
        self.motor_on = self.motor_on.saturating_add(u32::from(value & 8 != 0));
    }

    pub fn take_motor_samples(&mut self) -> (u32, u32) {
        (
            std::mem::take(&mut self.motor_on),
            std::mem::take(&mut self.motor_writes),
        )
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
        if self.rom_bank > 0x1FF || self.ram_bank > 0x0F {
            return Err(StateError::Corrupt);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn power_on_maps_bank_one_and_every_bit_is_writable() {
        let mut mbc = Mbc5::default();
        assert_eq!((mbc.rom_bank(), mbc.ram_bank()), (1, 0));
        mbc.write(0x2000, 0x00);
        assert_eq!(mbc.rom_bank(), 0, "MBC5 accepts bank 0");
        mbc.write(0x2000, 0xFF);
        mbc.write(0x3000, 0x01);
        assert_eq!(mbc.rom_bank(), 0x1FF);
        mbc.write(0x2000, 0x5A);
        assert_eq!(mbc.rom_bank(), 0x15A, "the high bit survives a low write");
        mbc.write(0x4000, 0x1F);
        assert_eq!(mbc.ram_bank(), 0x0F);
        mbc.write(0x0000, 0x0A);
        assert!(mbc.ram_enabled);
        mbc.write(0x1FFF, 0x0B);
        assert!(!mbc.ram_enabled);
    }
}
