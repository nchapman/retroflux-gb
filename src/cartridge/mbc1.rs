//! MBC1: up to 2 MiB ROM and 32 KiB RAM, with an advanced mode that banks
//! `$0000-$3FFF` and is almost only used by multicarts.

use crate::state::{Reader, StateError, StateValue, Writer};

#[derive(Clone, Debug, Default)]
pub struct Mbc1 {
    pub ram_enabled: bool,
    rom_bank_low: u8,
    ram_bank_or_rom_high: u8,
    advanced_mode: bool,
}

impl Mbc1 {
    pub fn rom_bank_high(&self) -> u16 {
        let bank =
            ((self.ram_bank_or_rom_high as u16 & 3) << 5) | (self.rom_bank_low as u16 & 0x1F);
        // Bank 0 is never mapped at $4000.
        if bank & 0x1F == 0 { bank | 1 } else { bank }
    }

    pub fn rom_bank_low(&self) -> u16 {
        if self.advanced_mode {
            (self.ram_bank_or_rom_high as u16 & 3) << 5
        } else {
            0
        }
    }

    pub fn ram_bank(&self) -> u8 {
        if self.advanced_mode {
            self.ram_bank_or_rom_high & 0x03
        } else {
            0
        }
    }

    pub fn write(&mut self, address: u16, value: u8) {
        match address {
            0x0000..=0x1FFF => self.ram_enabled = value & 0x0F == 0x0A,
            0x2000..=0x3FFF => self.rom_bank_low = value & 0x1F,
            0x4000..=0x5FFF => self.ram_bank_or_rom_high = value & 0x03,
            _ => self.advanced_mode = value & 0x01 != 0,
        }
    }
}

impl Mbc1 {
    pub const STATE_BYTES: usize = 2 * bool::SIZE + 2 * u8::SIZE;

    /// Writes [`Self::STATE_BYTES`] and returns that size.
    pub fn save(&self, writer: &mut Writer<'_>) -> usize {
        writer.put(self.ram_enabled);
        writer.put(self.rom_bank_low);
        writer.put(self.ram_bank_or_rom_high);
        writer.put(self.advanced_mode);
        Self::STATE_BYTES
    }

    pub fn load(&mut self, reader: &mut Reader<'_>) -> Result<(), StateError> {
        self.ram_enabled = reader.get()?;
        self.rom_bank_low = reader.get()?;
        self.ram_bank_or_rom_high = reader.get()?;
        self.advanced_mode = reader.get()?;
        if self.rom_bank_low > 0x1F || self.ram_bank_or_rom_high > 3 {
            return Err(StateError::Corrupt);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn programmed(mode: u8, second: u8, first: u8) -> Mbc1 {
        let mut mbc = Mbc1::default();
        mbc.write(0x2000, first);
        mbc.write(0x4000, second);
        mbc.write(0x6000, mode);
        mbc
    }

    #[test]
    fn the_second_register_feeds_both_upper_rom_bits_in_either_mode() {
        // A 1 MiB cartridge selects its upper two ROM bank bits here in both
        // modes; only the fixed $0000 region follows the mode.
        for mode in [0, 1] {
            assert_eq!(programmed(mode, 2, 1).rom_bank_high(), 0x41);
            assert_eq!(programmed(mode, 3, 1).rom_bank_high(), 0x61);
        }
        assert_eq!(programmed(0, 3, 0).rom_bank_high(), 0x61);
        assert_eq!(programmed(0, 3, 0).rom_bank_low(), 0);
        assert_eq!(programmed(1, 3, 0).rom_bank_low(), 0x60);
    }

    #[test]
    fn simple_mode_keeps_ram_on_bank_0_and_bank_zero_fixed() {
        let mut mbc = programmed(0, 3, 5);
        assert_eq!(mbc.ram_bank(), 0);
        assert_eq!(mbc.rom_bank_low(), 0);
        assert_eq!(
            mbc.rom_bank_high(),
            0x65,
            "the upper bits still reach $4000"
        );
        // Switching the mode re-evaluates both regions immediately.
        mbc.write(0x6000, 1);
        assert_eq!(mbc.ram_bank(), 3);
        assert_eq!(mbc.rom_bank_low(), 0x60);
    }

    #[test]
    fn a_zero_rom_bank_reads_as_one() {
        assert_eq!(programmed(0, 0, 0).rom_bank_high(), 1);
        assert_eq!(programmed(1, 0, 0x20 & 0x1F).rom_bank_high(), 1);
    }
}
