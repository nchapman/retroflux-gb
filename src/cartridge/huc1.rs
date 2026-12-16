//! HuC1: MBC1's layout with an infrared transceiver in place of RAM banking.
//! With RAM disabled the IR register reads `$C0` (dark; no remote).

#[derive(Clone, Debug, Default)]
pub struct HuC1 {
    pub ram_enabled: bool,
    rom_bank_low: u8,
    ram_bank: u8,
    advanced_mode: bool,
}

impl HuC1 {
    /// The bank register is six bits wide; outside the advanced mode the
    /// two-bit register supplies the two bits above it.
    pub fn rom_bank_high(&self) -> u16 {
        let low = self.rom_bank_low as u16 & 0x3F;
        let bank = if self.advanced_mode {
            low
        } else {
            ((self.ram_bank as u16 & 3) << 6) | low
        };
        if bank & 0x3F == 0 { bank | 1 } else { bank }
    }

    pub fn rom_bank_low(&self) -> u16 {
        0
    }

    pub fn ram_bank(&self) -> u8 {
        if self.advanced_mode {
            self.ram_bank & 0x03
        } else {
            0
        }
    }

    pub fn write(&mut self, address: u16, value: u8) {
        match address {
            0x0000..=0x1FFF => self.ram_enabled = value & 0x0F == 0x0E,
            0x2000..=0x3FFF => self.rom_bank_low = value & 0x3F,
            0x4000..=0x5FFF => self.ram_bank = value & 0x03,
            _ => self.advanced_mode = value & 0x01 != 0,
        }
    }
}
