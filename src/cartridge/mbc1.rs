//! MBC1: up to 2 MiB ROM and 32 KiB RAM, with an advanced mode that banks
//! `$0000-$3FFF` and is almost only used by multicarts.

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
            ((self.ram_bank_or_rom_high as u16 & 1) << 5) | (self.rom_bank_low as u16 & 0x1F);
        // Bank 0 is never mapped at $4000.
        if bank & 0x1F == 0 { bank | 1 } else { bank }
    }

    pub fn rom_bank_low(&self) -> u16 {
        if self.advanced_mode {
            (self.ram_bank_or_rom_high as u16 & 1) << 5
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
