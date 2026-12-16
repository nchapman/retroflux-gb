//! Cartridge header and mapper dispatch. ROM stays read-only; battery RAM is
//! owned here and exposed to the host through the SDK's save-RAM storage.

mod huc1;
mod huc3;
mod mbc1;
mod mbc2;
mod mbc3;
mod mbc5;

use crate::model::Model;
use crate::state::{Reader, StateError, StateValue, Writer};
use std::fmt;

pub use mbc3::Rtc;

/// Bytes at `$100-$14F`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Header {
    pub title: String,
    /// `$143`: `0x80` CGB-compatible, `0xC0` CGB-only.
    pub cgb_flag: u8,
    /// `$147`.
    pub cart_type: u8,
    pub rom_size_code: u8,
    pub ram_size_code: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HeaderError {
    TooShort,
    Checksum { computed: u8, stored: u8 },
    UnsupportedMapper(u8),
    UnsupportedRomSize(u8),
    UnsupportedRamSize(u8),
}

impl fmt::Display for HeaderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooShort => write!(f, "cartridge is shorter than the 0x150-byte header"),
            Self::Checksum { computed, stored } => write!(
                f,
                "header checksum mismatch (stored {stored:#04x}, computed {computed:#04x})"
            ),
            Self::UnsupportedMapper(kind) => {
                write!(f, "cartridge type {kind:#04x} is not supported")
            }
            Self::UnsupportedRomSize(code) => write!(f, "ROM size code {code:#04x} is invalid"),
            Self::UnsupportedRamSize(code) => write!(f, "RAM size code {code:#04x} is invalid"),
        }
    }
}

impl std::error::Error for HeaderError {}

/// Cartridge types the core implements. Anything else is rejected at load.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MapperKind {
    None,
    Mbc1,
    Mbc2,
    Mbc3,
    Mbc5,
    HuC1,
    HuC3,
}

impl MapperKind {
    fn from_cart_type(cart_type: u8) -> Option<(Self, bool)> {
        Some(match cart_type {
            0x00 => (Self::None, false),
            0x01..=0x03 => (Self::Mbc1, false),
            0x05 | 0x06 => (Self::Mbc2, false),
            0x0F | 0x10 => (Self::Mbc3, true),
            0x11..=0x13 => (Self::Mbc3, false),
            0x19..=0x1E => (Self::Mbc5, false),
            0xFE => (Self::HuC3, false),
            0xFF => (Self::HuC1, false),
            _ => return None,
        })
    }
}

/// Battery RAM size for a header code, in bytes.
fn ram_size_bytes(code: u8) -> Option<usize> {
    Some(match code {
        0x00 => 0,
        0x01 => 2 * 1024,
        0x02 => 8 * 1024,
        0x03 => 32 * 1024,
        0x04 => 128 * 1024,
        0x05 => 64 * 1024,
        _ => return None,
    })
}

/// Validate a ROM size code, returning the size in bytes.
fn rom_size_bytes(code: u8) -> Option<usize> {
    let banks = match code {
        0x00..=0x08 => 32 * (1usize << code),
        0x52 => 72,
        0x53 => 80,
        0x54 => 96,
        _ => return None,
    };
    Some(banks * 1024)
}

/// What the cartridge needs from every mapper to resolve `$4000-$BFFF`.
trait Banking {
    /// ROM bank mapped at `$4000-$7FFF`.
    fn rom_bank_high(&self) -> u16;
    /// Whether `$0000-$3FFF` follows the advanced banking mode (bank 0 otherwise).
    fn rom_bank_low(&self) -> u16 {
        0
    }
    fn ram_enabled(&self) -> bool;
    /// Whether writes to `$A000-$BFFF` reach RAM. HuC1 maps RAM read-only
    /// for some ramflag values; everything else is writable when readable.
    fn ram_writable(&self) -> bool {
        self.ram_enabled()
    }
    /// RAM bank mapped at `$A000-$BFFF`, ignoring RTC register banks.
    fn ram_bank(&self) -> u8;
}

impl Banking for mbc1::Mbc1 {
    fn rom_bank_high(&self) -> u16 {
        mbc1::Mbc1::rom_bank_high(self)
    }
    fn rom_bank_low(&self) -> u16 {
        mbc1::Mbc1::rom_bank_low(self)
    }
    fn ram_enabled(&self) -> bool {
        self.ram_enabled
    }
    fn ram_bank(&self) -> u8 {
        mbc1::Mbc1::ram_bank(self)
    }
}

impl Banking for mbc2::Mbc2 {
    fn rom_bank_high(&self) -> u16 {
        mbc2::Mbc2::rom_bank(self) as u16
    }
    fn ram_enabled(&self) -> bool {
        self.ram_enabled
    }
    fn ram_bank(&self) -> u8 {
        0
    }
}

impl Banking for mbc3::Mbc3 {
    fn rom_bank_high(&self) -> u16 {
        mbc3::Mbc3::rom_bank(self)
    }
    fn ram_enabled(&self) -> bool {
        self.ram_enabled
    }
    fn ram_bank(&self) -> u8 {
        mbc3::Mbc3::ram_bank(self)
    }
}

impl Banking for mbc5::Mbc5 {
    fn rom_bank_high(&self) -> u16 {
        mbc5::Mbc5::rom_bank(self)
    }
    fn ram_enabled(&self) -> bool {
        self.ram_enabled
    }
    fn ram_bank(&self) -> u8 {
        mbc5::Mbc5::ram_bank(self)
    }
}

impl Banking for huc3::Huc3 {
    fn rom_bank_high(&self) -> u16 {
        huc3::Huc3::rom_bank(self)
    }
    fn rom_bank_low(&self) -> u16 {
        0
    }
    fn ram_enabled(&self) -> bool {
        matches!(self.mapping(), huc3::Mapping::Ram { .. })
    }
    fn ram_writable(&self) -> bool {
        self.mapping() == huc3::Mapping::Ram { writable: true }
    }
    fn ram_bank(&self) -> u8 {
        huc3::Huc3::ram_bank(self)
    }
}

impl Banking for huc1::HuC1 {
    fn rom_bank_high(&self) -> u16 {
        huc1::HuC1::rom_bank_high(self)
    }
    fn rom_bank_low(&self) -> u16 {
        huc1::HuC1::rom_bank_low(self)
    }
    fn ram_enabled(&self) -> bool {
        !self.ir_mode
    }
    fn ram_bank(&self) -> u8 {
        huc1::HuC1::ram_bank(self)
    }
}

#[derive(Clone, Debug)]
enum Mapper {
    None,
    Mbc1(mbc1::Mbc1),
    Mbc2(mbc2::Mbc2),
    Mbc3(mbc3::Mbc3),
    Mbc5(mbc5::Mbc5),
    HuC1(huc1::HuC1),
    HuC3(Box<huc3::Huc3>),
}

#[derive(Clone, Debug)]
pub struct Cartridge {
    pub header: Header,
    rom: Box<[u8]>,
    /// Battery-backed RAM. The host supplies power-on contents.
    pub ram: Box<[u8]>,
    mapper: Mapper,
}

impl Cartridge {
    pub fn parse(bytes: &[u8]) -> Result<Self, HeaderError> {
        if bytes.len() < 0x150 {
            return Err(HeaderError::TooShort);
        }
        let cgb_flag = bytes[0x143];
        let title_length = if cgb_flag == 0x80 || cgb_flag == 0xC0 {
            11
        } else {
            16
        };
        let title = String::from_utf8_lossy(&bytes[0x134..0x134 + title_length])
            .trim_end_matches('\0')
            .to_owned();
        let computed = bytes[0x134..=0x14C]
            .iter()
            .fold(0u8, |acc, byte| acc.wrapping_sub(*byte).wrapping_sub(1));
        let stored = bytes[0x14D];
        if computed != stored {
            return Err(HeaderError::Checksum { computed, stored });
        }
        let cart_type = bytes[0x147];
        let (kind, has_rtc) = MapperKind::from_cart_type(cart_type)
            .ok_or(HeaderError::UnsupportedMapper(cart_type))?;
        let rom_size_code = bytes[0x148];
        rom_size_bytes(rom_size_code).ok_or(HeaderError::UnsupportedRomSize(rom_size_code))?;
        let ram_size_code = bytes[0x149];
        let header_ram =
            ram_size_bytes(ram_size_code).ok_or(HeaderError::UnsupportedRamSize(ram_size_code))?;

        // MBC2 carries 512 half-bytes of internal RAM whatever the header says,
        // and a ROM-only cartridge has no RAM to size (some headers mislabel it).
        let ram_bytes = match kind {
            MapperKind::Mbc2 => 512,
            MapperKind::None => 0,
            _ => header_ram,
        };
        let mapper = match kind {
            MapperKind::None => Mapper::None,
            MapperKind::Mbc1 => Mapper::Mbc1(mbc1::Mbc1::default()),
            MapperKind::Mbc2 => Mapper::Mbc2(mbc2::Mbc2::default()),
            MapperKind::Mbc3 => Mapper::Mbc3(mbc3::Mbc3::new(has_rtc)),
            MapperKind::Mbc5 => Mapper::Mbc5(mbc5::Mbc5::default()),
            MapperKind::HuC1 => Mapper::HuC1(huc1::HuC1::default()),
            MapperKind::HuC3 => Mapper::HuC3(Box::default()),
        };
        Ok(Self {
            header: Header {
                title,
                cgb_flag,
                cart_type,
                rom_size_code,
                ram_size_code,
            },
            rom: bytes.to_vec().into_boxed_slice(),
            ram: vec![0u8; ram_bytes].into_boxed_slice(),
            mapper,
        })
    }

    /// The model the cartridge asks for.
    /// Which mapper family the cartridge uses.
    pub fn mapper(&self) -> MapperKind {
        match &self.mapper {
            Mapper::None => MapperKind::None,
            Mapper::Mbc1(_) => MapperKind::Mbc1,
            Mapper::Mbc2(_) => MapperKind::Mbc2,
            Mapper::Mbc3(_) => MapperKind::Mbc3,
            Mapper::Mbc5(_) => MapperKind::Mbc5,
            Mapper::HuC1(_) => MapperKind::HuC1,
            Mapper::HuC3(_) => MapperKind::HuC3,
        }
    }

    pub fn model(&self) -> Model {
        match self.header.cgb_flag {
            0x80 | 0xC0 => Model::Cgb,
            _ => Model::Dmg,
        }
    }

    pub fn rtc(&self) -> Option<&Rtc> {
        match &self.mapper {
            Mapper::Mbc3(mbc) => mbc.rtc.as_ref(),
            _ => None,
        }
    }

    /// True for MBC3 cartridge types that carry a clock.
    /// The HuC3 chip, with its clock, if the cartridge has one.
    pub fn huc3(&self) -> Option<&huc3::Huc3> {
        match &self.mapper {
            Mapper::HuC3(huc3) => Some(huc3),
            _ => None,
        }
    }

    pub fn huc3_mut(&mut self) -> Option<&mut huc3::Huc3> {
        match &mut self.mapper {
            Mapper::HuC3(huc3) => Some(huc3),
            _ => None,
        }
    }

    pub fn has_rtc(&self) -> bool {
        self.rtc().is_some()
    }

    pub fn rtc_mut(&mut self) -> Option<&mut Rtc> {
        match &mut self.mapper {
            Mapper::Mbc3(mbc) => mbc.rtc.as_mut(),
            _ => None,
        }
    }

    /// The cartridge clock in its persistent form, for hosts to store
    /// between sessions: the MBC3 registers or the HuC3 register file.
    pub fn clock_bytes(&self) -> Option<Vec<u8>> {
        match &self.mapper {
            Mapper::Mbc3(mbc) => mbc.rtc.as_ref().map(|rtc| rtc.to_bytes().to_vec()),
            Mapper::HuC3(huc3) => Some(huc3.to_bytes()),
            _ => None,
        }
    }

    /// Reload a clock stored by [`Self::clock_bytes`]; a buffer of another
    /// size is ignored.
    pub fn restore_clock(&mut self, bytes: &[u8]) {
        match &mut self.mapper {
            Mapper::Mbc3(mbc) => {
                if let Some(rtc) = &mut mbc.rtc {
                    rtc.from_bytes(bytes);
                }
            }
            Mapper::HuC3(huc3) => huc3.restore(bytes),
            _ => {}
        }
    }

    fn banking(&self) -> Option<&dyn Banking> {
        match &self.mapper {
            Mapper::Mbc1(mbc) => Some(mbc),
            Mapper::Mbc2(mbc) => Some(mbc),
            Mapper::Mbc3(mbc) => Some(mbc),
            Mapper::Mbc5(mbc) => Some(mbc),
            Mapper::HuC1(mbc) => Some(mbc),
            Mapper::HuC3(mbc) => Some(mbc.as_ref()),
            Mapper::None => None,
        }
    }

    fn rom_banks(&self) -> usize {
        (self.rom.len() / 0x4000).max(1)
    }

    fn rom_offset(&self, bank: u16, address: u16) -> usize {
        ((bank as usize % self.rom_banks()) * 0x4000) | (address as usize & 0x3FFF)
    }

    /// Read from `$0000-$7FFF`.
    pub fn read_rom(&self, address: u16) -> u8 {
        let bank = match (address, self.banking()) {
            (0x0000..=0x3FFF, Some(banking)) => banking.rom_bank_low(),
            (_, Some(banking)) => banking.rom_bank_high(),
            // A ROM-only cartridge is two fixed banks.
            (0x0000..=0x3FFF, None) => 0,
            (_, None) => 1,
        };
        self.rom[self.rom_offset(bank, address)]
    }

    /// Write to `$0000-$7FFF`: mapper control.
    pub fn write_rom(&mut self, address: u16, value: u8) {
        match &mut self.mapper {
            Mapper::None => {}
            Mapper::Mbc1(mbc) => mbc.write(address, value),
            Mapper::Mbc2(mbc) => mbc.write(address, value),
            Mapper::Mbc3(mbc) => mbc.write(address, value),
            Mapper::Mbc5(mbc) => mbc.write(address, value),
            Mapper::HuC1(mbc) => mbc.write(address, value),
            Mapper::HuC3(mbc) => mbc.write(address, value),
        }
    }

    /// Read from `$A000-$BFFF`.
    pub fn read_ram(&self, address: u16) -> u8 {
        let offset = (address & 0x1FFF) as usize;
        let Some(banking) = self.banking() else {
            return 0xFF;
        };
        // The HuC3 chip replaces RAM unless the mode selects RAM.
        if let Mapper::HuC3(huc3) = &self.mapper
            && !matches!(huc3.mapping(), huc3::Mapping::Ram { .. })
        {
            return huc3.read_register();
        }
        // The clock registers sit behind the same gate as the RAM.
        if !banking.ram_enabled() {
            return match &self.mapper {
                Mapper::HuC1(huc1) => huc1.read_ir(),
                _ => 0xFF,
            };
        }
        if let Mapper::Mbc3(mbc) = &self.mapper
            && let Some(byte) = mbc.read_rtc()
        {
            return byte;
        }
        if let Mapper::Mbc2(_) = &self.mapper {
            // The upper nibble of each half-byte is open bus and reads as 1.
            return if offset < self.ram.len() {
                self.ram[offset] | 0xF0
            } else {
                0xFF
            };
        }
        if self.ram.is_empty() {
            return 0xFF;
        }
        let index = (banking.ram_bank() as usize * 0x2000 + offset) % self.ram.len();
        self.ram[index]
    }

    /// Write to `$A000-$BFFF`.
    pub fn write_ram(&mut self, address: u16, value: u8) {
        let offset = (address & 0x1FFF) as usize;
        if let Mapper::Mbc3(mbc) = &mut self.mapper
            && mbc.write_rtc(value)
        {
            return;
        }
        if let Mapper::HuC3(huc3) = &mut self.mapper
            && !matches!(huc3.mapping(), huc3::Mapping::Ram { .. })
        {
            huc3.write_register(value);
            return;
        }
        if !self.banking().is_some_and(|banking| banking.ram_writable()) {
            return;
        }
        if let Mapper::Mbc2(_) = &self.mapper {
            if offset < self.ram.len() {
                self.ram[offset] = value & 0x0F;
            }
            return;
        }
        if self.ram.is_empty() {
            return;
        }
        let bank = self.banking().map_or(0, Banking::ram_bank);
        let index = (bank as usize * 0x2000 + offset) % self.ram.len();
        self.ram[index] = value;
    }

    /// Restore mapper control state to power-on, keeping RAM and clock.
    pub fn reset_mapper(&mut self) {
        if let Mapper::HuC3(huc3) = &mut self.mapper {
            huc3.reset();
            return;
        }
        let fresh = match &self.mapper {
            Mapper::HuC3(_) => unreachable!("reset above"),
            Mapper::None => Mapper::None,
            Mapper::Mbc1(_) => Mapper::Mbc1(mbc1::Mbc1::default()),
            Mapper::Mbc2(_) => Mapper::Mbc2(mbc2::Mbc2::default()),
            Mapper::Mbc3(_) => Mapper::Mbc3(mbc3::Mbc3::new(self.rtc().is_some())),
            Mapper::Mbc5(_) => Mapper::Mbc5(mbc5::Mbc5::default()),
            Mapper::HuC1(_) => Mapper::HuC1(huc1::HuC1::default()),
        };
        self.mapper = fresh;
    }
}

impl Cartridge {
    /// Four header bytes identifying the cartridge a save state belongs to:
    /// header checksum, cartridge type, ROM size code and RAM size code.
    pub fn identity(&self) -> [u8; 4] {
        [
            self.rom[0x14D],
            self.rom[0x147],
            self.rom[0x148],
            self.rom[0x149],
        ]
    }

    /// Mapper control state and chip clocks. Battery RAM is host storage and
    /// is not part of the image; the section is sized for the widest mapper.
    pub const STATE_BYTES: usize = MapperKind::SIZE + huc3::Huc3::STATE_BYTES;

    pub fn save(&self, writer: &mut Writer<'_>) {
        writer.put(self.mapper());
        let start = writer.position();
        let section = match &self.mapper {
            Mapper::None => 0,
            Mapper::Mbc1(mbc) => mbc.save(writer),
            Mapper::Mbc2(mbc) => mbc.save(writer),
            Mapper::Mbc3(mbc) => mbc.save(writer),
            Mapper::Mbc5(mbc) => mbc.save(writer),
            Mapper::HuC1(mbc) => mbc.save(writer),
            Mapper::HuC3(huc3) => huc3.save(writer),
        };
        debug_assert_eq!(
            writer.position() - start,
            section,
            "mapper wrote its declared size"
        );
        while writer.position() - start < huc3::Huc3::STATE_BYTES {
            writer.put(0u8);
        }
    }

    pub fn load(&mut self, reader: &mut Reader<'_>) -> Result<(), StateError> {
        let kind = reader.get::<MapperKind>()?;
        if kind != self.mapper() {
            return Err(StateError::DifferentCartridge);
        }
        let start = reader.position();
        match &mut self.mapper {
            Mapper::None => {}
            Mapper::Mbc1(mbc) => mbc.load(reader)?,
            Mapper::Mbc2(mbc) => mbc.load(reader)?,
            Mapper::Mbc3(mbc) => mbc.load(reader)?,
            Mapper::Mbc5(mbc) => mbc.load(reader)?,
            Mapper::HuC1(mbc) => mbc.load(reader)?,
            Mapper::HuC3(huc3) => huc3.load(reader)?,
        }
        let used = reader.position() - start;
        reader.get_slice(huc3::Huc3::STATE_BYTES - used)?;
        Ok(())
    }
}

impl crate::state::StateValue for MapperKind {
    const SIZE: usize = 1;
    fn write(&self, writer: &mut crate::state::Writer<'_>) {
        writer.put(*self as u8);
    }
    fn read(reader: &mut crate::state::Reader<'_>) -> Result<Self, crate::state::StateError> {
        match reader.get::<u8>()? {
            0 => Ok(Self::None),
            1 => Ok(Self::Mbc1),
            2 => Ok(Self::Mbc2),
            3 => Ok(Self::Mbc3),
            4 => Ok(Self::Mbc5),
            5 => Ok(Self::HuC1),
            6 => Ok(Self::HuC3),
            _ => Err(crate::state::StateError::Corrupt),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(cart_type: u8, ram_size_code: u8) -> Vec<u8> {
        let mut rom = vec![0u8; 32 * 1024];
        rom[0x134..0x13B].copy_from_slice(b"TESTROM");
        rom[0x143] = 0x00;
        rom[0x147] = cart_type;
        rom[0x148] = 0x00;
        rom[0x149] = ram_size_code;
        rom[0x14D] = rom[0x134..=0x14C]
            .iter()
            .fold(0u8, |acc, byte| acc.wrapping_sub(*byte).wrapping_sub(1));
        rom
    }

    #[test]
    fn rejects_bad_checksum_and_unsupported_types() {
        let mut rom = header(0x00, 0x00);
        rom[0x14D] ^= 0xFF;
        assert!(matches!(
            Cartridge::parse(&rom),
            Err(HeaderError::Checksum { .. })
        ));
        assert!(matches!(
            Cartridge::parse(&header(0x20, 0x00)),
            Err(HeaderError::UnsupportedMapper(0x20))
        ));
    }

    #[test]
    fn rom_only_maps_both_halves_to_the_image() {
        let mut rom = header(0x00, 0x00);
        rom[0x4000] = 0xAA;
        let cart = Cartridge::parse(&rom).unwrap();
        assert_eq!(cart.read_rom(0x0000), rom[0]);
        assert_eq!(cart.read_rom(0x4000), 0xAA);
        assert_eq!(cart.read_ram(0xA000), 0xFF, "no RAM reads as open bus");
    }

    #[test]
    fn mbc1_banks_rom_and_ram_and_never_maps_bank_zero_high() {
        let mut rom = header(0x03, 0x03); // MBC1+RAM+BAT, 32 KiB RAM
        rom.resize(128 * 1024, 0);
        rom[0x14D] = rom[0x134..=0x14C]
            .iter()
            .fold(0u8, |acc, byte| acc.wrapping_sub(*byte).wrapping_sub(1));
        rom[3 * 0x4000] = 0x33;
        let mut cart = Cartridge::parse(&rom).unwrap();
        assert_eq!(cart.ram.len(), 32 * 1024);
        assert_eq!(cart.read_rom(0x4000), rom[0x4000], "bank 0 maps as bank 1");
        cart.write_rom(0x2000, 3);
        assert_eq!(cart.read_rom(0x4000), 0x33);
        assert_eq!(cart.read_ram(0xA000), 0xFF, "RAM disabled until enabled");
        cart.write_rom(0x0000, 0x0A);
        cart.write_rom(0x6000, 0x01); // advanced mode: RAM banking
        cart.write_rom(0x4000, 2);
        cart.write_ram(0xA000, 0x5A);
        assert_eq!(cart.read_ram(0xA000), 0x5A);
        cart.write_rom(0x4000, 0);
        assert_eq!(cart.read_ram(0xA000), 0, "bank 2 write stayed in bank 2");
        cart.write_rom(0x4000, 2);
        assert_eq!(cart.read_ram(0xA000), 0x5A);
    }

    #[test]
    fn mbc3_clock_registers_are_visible_only_when_selected() {
        let mut rom = header(0x10, 0x00); // MBC3+RTC+RAM+BAT
        let mut cart = Cartridge::parse(&rom).unwrap();
        assert!(cart.rtc().is_some());
        cart.write_rom(0x0000, 0x0A);
        cart.write_rom(0x4000, 0x08);
        assert_eq!(cart.read_ram(0xA000), 0, "latched seconds");
        cart.rtc_mut().unwrap().tick(4_194_304);
        cart.write_rom(0x6000, 0x00);
        cart.write_rom(0x6000, 0x01);
        assert_eq!(cart.read_ram(0xA000), 1, "latched after one second");
        cart.write_ram(0xA000, 0x10);
        assert_eq!(cart.rtc().unwrap().current_seconds(), 0x10);
        cart.write_rom(0x4000, 0x00);
        assert_eq!(
            cart.read_ram(0xA000),
            0xFF,
            "RAM is absent on this cartridge"
        );
        rom[0x147] = 0x11;
        rom[0x14D] = rom[0x134..=0x14C]
            .iter()
            .fold(0u8, |acc, byte| acc.wrapping_sub(*byte).wrapping_sub(1));
        assert!(
            Cartridge::parse(&rom).unwrap().rtc().is_none(),
            "MBC3 without RTC"
        );
    }
}
