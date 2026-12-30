//! Cartridge header and mapper dispatch. ROM stays read-only; battery RAM is
//! owned here and exposed to the host through the SDK's save-RAM storage.

mod huc1;
mod huc3;
mod mbc1;
mod mbc2;
mod mbc3;
mod mbc5;

use crate::state::{Reader, StateError, StateValue, Writer};
use std::fmt;
use std::sync::Arc;

pub use mbc3::Rtc;

pub(crate) const POWER_ON_RAM: u8 = 0xFF;
const ROM_BANK_BYTES: usize = 0x4000;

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

/// Why [`GameBoy::new`](crate::GameBoy::new) rejected the cartridge image.
/// Offsets refer to the uncompressed ROM, not a banked CPU address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HeaderError {
    /// The image is smaller than one 16 KiB ROM bank.
    TooShort,
    /// Unrecognized cartridge type byte at `0x0147`.
    UnsupportedMapper(u8),
}

impl fmt::Display for HeaderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooShort => write!(f, "cartridge is smaller than one 16 KiB ROM bank"),
            Self::UnsupportedMapper(kind) => {
                // See Gambatte c29be25, libgambatte/src/mem/cartridge.cpp.
                let name = match kind {
                    0x0b..=0x0d => "MMM01",
                    0x15..=0x17 => "MBC4",
                    0x20 => "MBC6",
                    0x22 => "MBC7",
                    0xfc => "Pocket Camera",
                    0xfd => "Bandai TAMA5",
                    _ => "unknown mapper",
                };
                write!(
                    f,
                    "cartridge type {kind:#04x} ({name}) at 0x0147 is not supported"
                )
            }
        }
    }
}

impl std::error::Error for HeaderError {}

/// Cartridge types the core implements. Anything else is rejected at load.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MapperKind {
    /// ROM only, with no switchable banks.
    None,
    /// MBC1, with mode-dependent mapping of the lower ROM and RAM windows.
    Mbc1,
    /// MBC2, with 512 four-bit cells of internal RAM.
    Mbc2,
    /// MBC3, with a clock on cartridge types `0x0f` and `0x10` only.
    Mbc3,
    /// MBC5, with a nine-bit ROM bank number.
    Mbc5,
    /// Hudson HuC1, with a shared RAM and infrared window.
    HuC1,
    /// Hudson HuC3, with a command interface to the cartridge clock.
    HuC3,
}

impl MapperKind {
    fn from_cart_type(cart_type: u8) -> Option<(Self, bool)> {
        Some(match cart_type {
            0x00 => (Self::None, false),
            // $EA is an unlicensed MBC1 board (Sonic 3D Blast 5).
            0x01..=0x03 | 0xEA => (Self::Mbc1, false),
            // $08 and $09 are ROM+RAM. Gambatte drives them as an MBC2 with
            // ordinary eight-bit RAM behind its enable register.
            0x05 | 0x06 | 0x08 | 0x09 => (Self::Mbc2, false),
            0x0F | 0x10 => (Self::Mbc3, true),
            0x11..=0x13 => (Self::Mbc3, false),
            0x19..=0x1E => (Self::Mbc5, false),
            0xFE => (Self::HuC3, false),
            0xFF => (Self::HuC1, false),
            _ => return None,
        })
    }
}

/// Battery RAM size for a header code, in bytes. Like Gambatte, give an
/// unknown code the largest size rather than reject the game.
fn ram_size_bytes(code: u8) -> usize {
    match code {
        0x00 => 0,
        // Code 1 nominally means 2 KiB. Gambatte fits a whole bank.
        0x01 | 0x02 => 8 * 1024,
        0x03 => 32 * 1024,
        0x05 => 64 * 1024,
        _ => 128 * 1024,
    }
}

/// Whole banks of `bytes`, padded with erased ROM to a power of two so that
/// bank numbers wrap by masking. A single bank stays alone and mirrors.
fn rom_image(bytes: &[u8]) -> Arc<[u8]> {
    let banks = bytes.len() / ROM_BANK_BYTES;
    let mut rom = bytes[..banks * ROM_BANK_BYTES].to_vec();
    rom.resize(banks.next_power_of_two() * ROM_BANK_BYTES, 0xFF);
    rom.into()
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
    /// Whether writes to `$A000-$BFFF` reach RAM. HuC3 can map RAM read-only;
    /// HuC1 always reads it but gates writes.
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
    fn ram_writable(&self) -> bool {
        huc1::HuC1::ram_writable(self)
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
    rom: Arc<[u8]>,
    rom_digest: [u8; 32],
    /// Derived byte offsets of the two CPU windows, not snapshot state.
    rom_offsets: [usize; 2],
    /// Battery-backed RAM. Initially erased unless replaced by the host.
    pub ram: Box<[u8]>,
    mapper: Mapper,
}

impl Cartridge {
    /// Use the actual number of complete 16 KiB banks, not the header's
    /// nominal capacity. Hacks and overdumps often have a stale checksum,
    /// size code or trailing bytes, none of which stop Gambatte.
    pub fn parse(bytes: &[u8]) -> Result<Self, HeaderError> {
        if bytes.len() < ROM_BANK_BYTES {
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
        let cart_type = bytes[0x147];
        let (kind, has_rtc) = MapperKind::from_cart_type(cart_type)
            .ok_or(HeaderError::UnsupportedMapper(cart_type))?;
        let rom_size_code = bytes[0x148];
        let ram_size_code = bytes[0x149];

        // MBC2 carries 512 half-bytes of internal RAM whatever the header says,
        // and a ROM-only cartridge has no RAM to size (some headers mislabel it).
        let ram_bytes = match kind {
            MapperKind::Mbc2 if matches!(cart_type, 0x05 | 0x06) => 512,
            MapperKind::None => 0,
            // Gambatte gives the unbanked RAM boards a bank whatever the code.
            MapperKind::Mbc2 => 8 * 1024,
            _ => ram_size_bytes(ram_size_code),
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
        let mut cartridge = Self {
            header: Header {
                title,
                cgb_flag,
                cart_type,
                rom_size_code,
                ram_size_code,
            },
            rom: rom_image(bytes),
            rom_digest: *blake3::hash(bytes).as_bytes(),
            rom_offsets: [0; 2],
            ram: vec![POWER_ON_RAM; ram_bytes].into_boxed_slice(),
            mapper,
        };
        cartridge.refresh_rom_windows();
        Ok(cartridge)
    }

    // Gambatte keys colorization on the original 16-byte C string, even
    // when a CGB-capable cartridge is forced into DMG mode. Never read it
    // through a switched ROM bank or the shortened, decoded display title.
    pub(crate) fn internal_title(&self) -> &[u8] {
        let title = &self.rom[0x134..=0x143];
        let end = title
            .iter()
            .position(|&byte| byte == 0)
            .unwrap_or(title.len());
        &title[..end]
    }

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

    #[cfg(test)]
    pub fn rtc(&self) -> Option<&Rtc> {
        match &self.mapper {
            Mapper::Mbc3(mbc) => mbc.rtc.as_ref(),
            _ => None,
        }
    }

    #[cfg(test)]
    pub fn huc3(&self) -> Option<&huc3::Huc3> {
        match &self.mapper {
            Mapper::HuC3(huc3) => Some(huc3),
            _ => None,
        }
    }

    pub fn has_clock(&self) -> bool {
        match &self.mapper {
            Mapper::Mbc3(mbc) => mbc.rtc.is_some(),
            Mapper::HuC3(_) => true,
            _ => false,
        }
    }

    pub fn huc3_mut(&mut self) -> Option<&mut huc3::Huc3> {
        match &mut self.mapper {
            Mapper::HuC3(huc3) => Some(huc3),
            _ => None,
        }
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

    /// Return whether the active clock accepted the entire persistent image.
    pub fn restore_clock(&mut self, bytes: &[u8]) -> bool {
        match &mut self.mapper {
            Mapper::Mbc3(mbc) => mbc.rtc.as_mut().is_some_and(|rtc| rtc.restore(bytes)),
            Mapper::HuC3(huc3) => huc3.restore(bytes),
            _ => false,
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

    /// Resolve bank selection and mirroring when the mapper changes,
    /// rather than on every instruction fetch.
    fn refresh_rom_windows(&mut self) {
        let count = self.rom.len() / ROM_BANK_BYTES;
        let banks = self.banking().map_or([0, 1], |mapper| {
            [mapper.rom_bank_low(), mapper.rom_bank_high()]
        });
        let [low, mut high] = banks.map(|bank| usize::from(bank) % count);
        // These chips turn bank zero into one after the ROM drops high bits.
        if matches!(self.mapper, Mapper::Mbc3(_) | Mapper::HuC3(_)) && count > 1 {
            high = high.max(1);
        }
        self.rom_offsets = [low, high].map(|bank| bank * ROM_BANK_BYTES);
    }

    /// Read from `$0000-$7FFF`.
    #[inline]
    pub fn read_rom(&self, address: u16) -> u8 {
        let address = usize::from(address);
        self.rom[self.rom_offsets[address / ROM_BANK_BYTES] + address % ROM_BANK_BYTES]
    }

    /// Write to `$0000-$7FFF`: mapper control.
    pub fn write_rom(&mut self, address: u16, value: u8) {
        match &mut self.mapper {
            Mapper::None => {}
            Mapper::Mbc1(mbc) => mbc.write(address, value),
            Mapper::Mbc2(mbc) => mbc.write(address, value),
            Mapper::Mbc3(mbc) => mbc.write(address, value),
            // The pinned core uses bit 3 for rumble only in $4000–4FFF.
            // $5000–5FFF still selects all four RAM bank bits.
            Mapper::Mbc5(mbc)
                if matches!(self.header.cart_type, 0x1c..=0x1e)
                    && matches!(address, 0x4000..=0x4fff) =>
            {
                mbc.write_motor(value)
            }
            Mapper::Mbc5(mbc) => mbc.write(address, value),
            Mapper::HuC1(mbc) => mbc.write(address, value),
            Mapper::HuC3(mbc) => mbc.write(address, value),
        }
        self.refresh_rom_windows();
    }

    /// Drain (active writes, total writes) since the last host boundary.
    pub(crate) fn take_motor_samples(&mut self) -> (u32, u32) {
        match &mut self.mapper {
            Mapper::Mbc5(mbc) => mbc.take_motor_samples(),
            _ => (0, 0),
        }
    }

    /// Whether RAM is the four-bit cells inside a real MBC2.
    fn has_half_byte_ram(&self) -> bool {
        matches!(self.header.cart_type, 0x05 | 0x06)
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
        if self.has_half_byte_ram() {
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
        if let Mapper::HuC3(huc3) = &mut self.mapper
            && !matches!(huc3.mapping(), huc3::Mapping::Ram { .. })
        {
            huc3.write_register(value);
            return;
        }
        if !self.banking().is_some_and(|banking| banking.ram_writable()) {
            return;
        }
        if let Mapper::Mbc3(mbc) = &mut self.mapper
            && mbc.write_rtc(value)
        {
            return;
        }
        if self.has_half_byte_ram() {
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
        match &mut self.mapper {
            Mapper::None => {}
            Mapper::Mbc1(mbc) => *mbc = mbc1::Mbc1::default(),
            Mapper::Mbc2(mbc) => *mbc = mbc2::Mbc2::default(),
            Mapper::Mbc3(mbc) => mbc.reset(),
            Mapper::Mbc5(mbc) => *mbc = mbc5::Mbc5::default(),
            Mapper::HuC1(mbc) => *mbc = huc1::HuC1::default(),
            Mapper::HuC3(mbc) => mbc.reset(),
        }
        self.refresh_rom_windows();
    }
}

impl Cartridge {
    /// BLAKE3 digest of the complete ROM, computed once at load time.
    pub fn identity(&self) -> [u8; 32] {
        self.rom_digest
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
        // Decode into a temporary mapper so invalid input cannot leave a
        // partially restored clock or bank selection behind.
        let mut mapper = self.mapper.clone();
        let mut section = Reader::new(reader.get_slice(huc3::Huc3::STATE_BYTES)?);
        match &mut mapper {
            Mapper::None => {}
            Mapper::Mbc1(mbc) => mbc.load(&mut section)?,
            Mapper::Mbc2(mbc) => mbc.load(&mut section)?,
            Mapper::Mbc3(mbc) => mbc.load(&mut section)?,
            Mapper::Mbc5(mbc) => mbc.load(&mut section)?,
            Mapper::HuC1(mbc) => mbc.load(&mut section)?,
            Mapper::HuC3(huc3) => huc3.load(&mut section)?,
        }
        self.mapper = mapper;
        self.refresh_rom_windows();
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
    use crate::clock::Dots;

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

    fn state(cart: &Cartridge) -> [u8; Cartridge::STATE_BYTES] {
        let mut bytes = [0; Cartridge::STATE_BYTES];
        let mut writer = Writer::new(&mut bytes);
        cart.save(&mut writer);
        assert_eq!(writer.position(), Cartridge::STATE_BYTES);
        bytes
    }

    #[test]
    fn a_single_complete_bank_fills_both_windows() {
        let mut rom = header(0, 0);
        rom[0x3FFF] = 0x42;
        let cart = Cartridge::parse(&rom[..0x4000]).unwrap();
        assert_eq!(cart.read_rom(0x7FFF), 0x42, "one complete bank mirrors");
    }

    #[test]
    fn fresh_ram_is_erased_even_without_a_host() {
        for kind in [0x03, 0x06, 0x10, 0x1B, 0xFE, 0xFF] {
            let cart = Cartridge::parse(&header(kind, 2)).unwrap();
            assert!(!cart.ram.is_empty());
            assert!(cart.ram.iter().all(|&byte| byte == 0xFF));
        }
    }

    #[test]
    fn disabled_mbc3_clock_ignores_writes() {
        let mut cart = Cartridge::parse(&header(0x0F, 0)).unwrap();
        cart.write_rom(0x4000, 8);
        cart.write_ram(0xA000, 42);
        assert_eq!(cart.rtc().unwrap().current_seconds(), 0);
        cart.write_rom(0, 0x0A);
        cart.write_ram(0xA000, 23);
        cart.write_rom(0, 0);
        cart.write_ram(0xBFFF, 11);
        assert_eq!(cart.read_ram(0xA000), 0xFF);
        assert_eq!(cart.rtc().unwrap().current_seconds(), 23);
    }

    #[test]
    fn mbc3_reset_preserves_ram_and_the_entire_clock_but_resets_banking() {
        let mut cart = Cartridge::parse(&header(0x10, 2)).unwrap();
        cart.write_rom(0, 0x0A);
        cart.write_ram(0xA000, 12);
        cart.write_rom(0x4000, 8);
        cart.write_ram(0xA000, 32);
        cart.write_rom(0x6000, 1);
        cart.rtc_mut().unwrap().advance(Dots(Dots::PER_SECOND + 1));
        let clock = cart.clock_bytes();
        cart.reset_mapper();
        assert_eq!(cart.clock_bytes(), clock);
        assert_eq!(cart.read_ram(0xA000), 0xFF);
        cart.write_rom(0, 0x0A);
        assert_eq!(cart.read_ram(0xA000), 12);
    }

    #[test]
    fn invalid_clock_state_is_rejected_without_poisoning_the_mapper() {
        for (kind, offset) in [(0x10, 4 + 10), (0xFE, 7 + 256), (0xFE, 8 + 256), (0xFE, 7)] {
            let mut cart = Cartridge::parse(&header(kind, 0)).unwrap();
            let original = state(&cart);
            let mut broken = original;
            broken[1] = 1;
            broken[offset..offset + 4].fill(0xFF);
            assert_eq!(
                cart.load(&mut Reader::new(&broken)),
                Err(StateError::Corrupt)
            );
            assert_eq!(state(&cart), original);
        }
    }

    #[test]
    fn persisted_clock_remainders_are_bounded_before_ticking() {
        let mut cart = Cartridge::parse(&header(0x0F, 0)).unwrap();
        let mut bytes = cart.clock_bytes().unwrap();
        bytes[10..14].fill(0xFF);
        cart.restore_clock(&bytes);
        cart.rtc_mut().unwrap().advance(Dots(1));
        assert_eq!(cart.rtc().unwrap().current_seconds(), 1);
    }

    fn banked_cart(kind: u8, ram_size: u8, banks: usize) -> Cartridge {
        let mut rom = header(kind, ram_size);
        rom.resize(banks * ROM_BANK_BYTES, 0);
        for (bank, data) in rom
            .as_chunks_mut::<ROM_BANK_BYTES>()
            .0
            .iter_mut()
            .enumerate()
        {
            data[..2].copy_from_slice(&(bank as u16).to_le_bytes());
        }
        Cartridge::parse(&rom).unwrap()
    }

    fn round_trip(cart: &mut Cartridge) {
        let saved = state(cart);
        cart.reset_mapper();
        let mut reader = Reader::new(&saved);
        cart.load(&mut reader).unwrap();
        assert_eq!(reader.position(), saved.len());
        assert_eq!(state(cart), saved);
    }

    #[test]
    fn both_mbc1_rom_windows_follow_writes_reset_and_restore_on_odd_bank_counts() {
        let mut cart = banked_cart(0x01, 0, 40);
        let windows = |cart: &Cartridge| [cart.read_rom(0), cart.read_rom(0x4000)];
        assert_eq!(windows(&cart), [0, 1]);
        cart.write_rom(0x2000, 2);
        cart.write_rom(0x4000, 1);
        assert_eq!(windows(&cart), [0, 34]);
        cart.write_rom(0x6000, 1);
        assert_eq!(windows(&cart), [32, 34]);
        let saved = state(&cart);
        cart.reset_mapper();
        assert_eq!(windows(&cart), [0, 1]);
        cart.load(&mut Reader::new(&saved)).unwrap();
        assert_eq!(windows(&cart), [32, 34]);
    }

    #[test]
    fn mbc2_legacy_zero_bank_state_differs_from_an_explicit_zero_write() {
        let mut cart = banked_cart(0x06, 0, 16);
        let mut legacy = [0; Cartridge::STATE_BYTES];
        legacy[0] = MapperKind::Mbc2 as u8; // v8: RAM disabled, zero meant bank 1
        cart.write_rom(0x2100, 0);
        assert_eq!(cart.read_rom(0x4000), 0);
        let selected = state(&cart);
        cart.load(&mut Reader::new(&legacy)).unwrap();
        assert_eq!(cart.read_rom(0x4000), 1);
        cart.load(&mut Reader::new(&selected)).unwrap();
        assert_eq!(cart.read_rom(0x4000), 0);
    }

    #[test]
    fn mbc2_address_line_selects_bank_or_half_byte_ram_enable() {
        let mut cart = banked_cart(0x06, 0, 16);
        assert_eq!(cart.ram.len(), 512);
        assert_eq!(cart.read_rom(0x4000), 1);
        cart.write_rom(0x0100, 0xFE);
        assert_eq!(cart.read_rom(0x4000), 1, "A13 must also select ROM");
        cart.write_rom(0x2100, 0xFE);
        cart.write_ram(0xA1FF, 0x22);
        cart.write_rom(0x2000, 0xFA);
        cart.write_ram(0xA1FF, 0x33);
        cart.write_rom(0x0000, 0xFA);
        assert_eq!(cart.read_ram(0xA1FF), 0xFF, "ignored while disabled");
        cart.write_ram(0xA1FF, 0xA5);
        cart.write_rom(0x4100, 3);
        round_trip(&mut cart);
        assert_eq!(cart.read_rom(0x4000), 14);
        assert_eq!(cart.read_ram(0xA1FF), 0xF5);
        assert_eq!(cart.ram[511], 5);
        cart.write_rom(0x3FFF, 0x10);
        round_trip(&mut cart);
        assert_eq!(cart.read_rom(0x4000), 0);
        cart.write_rom(0, 0);
        assert_eq!(cart.read_ram(0xA1FF), 0xFF);
    }

    #[test]
    fn only_rumble_carts_use_bit_three_as_a_motor_in_the_lower_bank_window() {
        for kind in 0x19..=0x1e {
            let mut cart = banked_cart(kind, 4, 2);
            cart.write_rom(0x0000, 0x0a);
            cart.write_rom(0x5000, 2);
            cart.write_ram(0xa000, 22);
            cart.write_rom(0x5000, 10);
            cart.write_ram(0xa000, 33);
            for address in [0x4000, 0x4fff, 0x5000, 0x5fff] {
                cart.write_rom(address, 10);
                let motor = kind >= 0x1c && address < 0x5000;
                assert_eq!(
                    cart.read_ram(0xa000),
                    if motor { 22 } else { 33 },
                    "{kind:x} at {address:x}"
                );
            }
        }
    }

    #[test]
    fn mbc5_restores_nine_bit_rom_and_independent_ram_bank() {
        let mut cart = banked_cart(0x1B, 4, 512);
        cart.write_rom(0x2000, 0);
        assert_eq!(cart.read_rom(0x4000), 0);
        cart.write_rom(0x3000, 1);
        cart.write_rom(0x2000, 0xAB);
        cart.write_rom(0, 0x0A);
        cart.write_rom(0x4000, 0x0F);
        cart.write_ram(0xBFFF, 0x42);
        round_trip(&mut cart);
        assert_eq!([cart.read_rom(0x4000), cart.read_rom(0x4001)], [0xAB, 1]);
        assert_eq!(cart.read_ram(0xBFFF), 0x42);
        cart.write_rom(0x4000, 0);
        assert_eq!(cart.read_ram(0xBFFF), 0xFF);
    }

    #[test]
    fn huc1_ir_overlays_banked_ram_without_writing_through() {
        let mut cart = banked_cart(0xFF, 3, 4);
        cart.write_rom(0x2000, 3);
        cart.write_rom(0x4000, 2);
        cart.write_rom(0x6000, 1);
        cart.write_rom(0, 0x0A);
        cart.write_ram(0xA012, 0x34);
        cart.write_rom(0, 0x0E);
        cart.write_ram(0xA012, 0);
        round_trip(&mut cart);
        assert_eq!(cart.read_rom(0), 0);
        assert_eq!(cart.read_rom(0x4000), 3);
        assert_eq!(cart.read_ram(0xA012), 0xC0);
        cart.write_rom(0, 0);
        cart.write_ram(0xA012, 0);
        assert_eq!(cart.read_ram(0xA012), 0x34, "readable but not writable");
        cart.write_rom(0x4000, 0);
        assert_eq!(cart.read_ram(0xA012), 0xFF);
    }

    fn huc3_command(cart: &mut Cartridge, command: u8) -> u8 {
        cart.write_rom(0, 0x0B);
        cart.write_ram(0xA000, command);
        cart.write_rom(0, 0x0D);
        cart.write_ram(0xA000, 0);
        cart.write_rom(0, 0x0C);
        cart.read_ram(0xA000)
    }

    #[test]
    fn huc3_commands_and_read_only_mode_do_not_overwrite_banked_ram() {
        let mut cart = banked_cart(0xFE, 3, 4);
        cart.write_rom(0x2000, 2);
        cart.write_rom(0x4000, 3);
        cart.write_rom(0, 0x0A);
        cart.write_ram(0xA000, 0x73);
        // Write the latched minute, then set the clock from the latch.
        huc3_command(&mut cart, 0x50);
        huc3_command(&mut cart, 0x40);
        huc3_command(&mut cart, 0x39);
        huc3_command(&mut cart, 0x61);
        cart.huc3_mut()
            .unwrap()
            .advance(Dots(60 * Dots::PER_SECOND - 1));
        round_trip(&mut cart);
        assert_eq!(cart.read_rom(0x4000), 2);
        assert_eq!(cart.read_ram(0xA000), 0xE1);
        cart.write_rom(0, 0);
        cart.write_ram(0xA000, 0);
        assert_eq!(cart.read_ram(0xA000), 0x73);
        cart.reset_mapper();
        assert_eq!(cart.read_rom(0x4000), 1);
        assert_eq!(cart.read_ram(0xA000), 0xFF);
        cart.huc3_mut().unwrap().advance(Dots(1));
        huc3_command(&mut cart, 0x60);
        assert_eq!(cart.huc3().unwrap().latched_time(), (10, 0));
        assert_eq!(huc3_command(&mut cart, 0x10), 0x9A);
    }

    #[test]
    fn mapper_state_rejects_truncation_wrong_kind_and_impossible_banks() {
        for (kind, bank_index) in [(3, 2), (6, 2), (0x10, 3), (0x1B, 3), (0xFF, 3)] {
            let mut cart = Cartridge::parse(&header(kind, 2)).unwrap();
            let original = state(&cart);
            let mut bytes = original;
            bytes[1] = 1;
            assert_eq!(
                cart.load(&mut Reader::new(&bytes[..bytes.len() - 1])),
                Err(StateError::Corrupt)
            );
            bytes[bank_index] = 0xFF;
            assert_eq!(
                cart.load(&mut Reader::new(&bytes)),
                Err(StateError::Corrupt)
            );
            bytes[0] = 0;
            assert_eq!(
                cart.load(&mut Reader::new(&bytes)),
                Err(StateError::DifferentCartridge)
            );
            bytes[0] = 0xFF;
            assert_eq!(
                cart.load(&mut Reader::new(&bytes)),
                Err(StateError::Corrupt)
            );
            assert_eq!(state(&cart), original);
        }
    }

    #[test]
    fn clocks_accept_full_width_cycle_batches_and_round_trip_persistence() {
        for kind in [0x10, 0xFE] {
            let mut cart = Cartridge::parse(&header(kind, 2)).unwrap();
            if let Some(rtc) = cart.rtc_mut() {
                rtc.advance(Dots(1));
                rtc.advance(Dots(u32::MAX));
                assert_eq!(rtc.current_seconds(), 4); // 1024 seconds
            } else {
                let chip = cart.huc3_mut().unwrap();
                chip.advance(Dots(1));
                chip.advance(Dots(u32::MAX));
                huc3_command(&mut cart, 0x60);
                assert_eq!(cart.huc3().unwrap().latched_time(), (17, 0));
            }
            let bytes = cart.clock_bytes().unwrap();
            let mut restored = Cartridge::parse(&header(kind, 2)).unwrap();
            restored.restore_clock(&bytes);
            restored.restore_clock(&[0; 2]);
            assert_eq!(restored.clock_bytes().unwrap(), bytes);
        }
    }

    #[test]
    fn identity_covers_the_entire_shared_rom_but_not_mutable_ram() {
        let mut rom = header(3, 2);
        let cart = Cartridge::parse(&rom).unwrap();
        let mut cloned = cart.clone();
        assert!(Arc::ptr_eq(&cart.rom, &cloned.rom));
        cloned.ram[0] = 0;
        assert_eq!(cart.ram[0], 0xFF);
        assert_eq!(cloned.identity(), cart.identity());
        rom[0x7FFF] ^= 1;
        let other = Cartridge::parse(&rom).unwrap();
        assert_ne!(cart.identity(), other.identity());
        assert_eq!(other.identity().as_slice(), blake3::hash(&rom).as_bytes());
    }

    #[test]
    fn rejects_images_without_a_bank_and_unsupported_types() {
        let short = &header(0, 0)[..ROM_BANK_BYTES - 1];
        assert_eq!(Cartridge::parse(short).err(), Some(HeaderError::TooShort));
        assert!(matches!(
            Cartridge::parse(&header(0x20, 0x00)),
            Err(HeaderError::UnsupportedMapper(0x20))
        ));
    }

    #[test]
    fn stale_checksums_and_size_codes_do_not_stop_a_game() {
        let mut rom = header(0x1B, 0x77);
        rom[0x148] = 0x99;
        rom[0x14D] ^= 0xFF;
        let cart = Cartridge::parse(&rom).unwrap();
        assert_eq!(cart.ram.len(), 128 * 1024);
        assert_eq!(cart.identity().as_slice(), blake3::hash(&rom).as_bytes());
    }

    #[test]
    fn missing_banks_read_as_erased_rom_and_trailing_bytes_are_dropped() {
        let mut rom = header(0x19, 0);
        rom.resize(3 * ROM_BANK_BYTES, 3);
        rom.push(0x55);
        let mut cart = Cartridge::parse(&rom).unwrap();
        for (bank, expected) in [(2, 3), (3, 0xFF), (4, rom[0]), (6, 3)] {
            cart.write_rom(0x2000, bank);
            assert_eq!(cart.read_rom(0x4000), expected, "bank {bank}");
        }
    }

    #[test]
    fn mbc3_and_huc3_wrap_to_bank_one_but_mbc5_wraps_to_zero() {
        for (kind, expected) in [(0x13, 1), (0xFE, 1), (0x1B, 0)] {
            let mut cart = banked_cart(kind, 2, 4);
            cart.write_rom(0x2000, 4);
            assert_eq!(cart.read_rom(0x4000), expected, "type {kind:#x}");
        }
    }

    #[test]
    fn mbc3_ram_banks_wrap_around_the_clock_registers() {
        for (kind, ram_size, bank, alias) in [
            (0x13, 3, 6, 2),
            (0x13, 3, 9, 1),
            (0x10, 3, 0x0D, 1),
            (0x10, 5, 5, 5),
        ] {
            let mut cart = banked_cart(kind, ram_size, 2);
            cart.write_rom(0, 0x0A);
            cart.write_rom(0x4000, bank);
            cart.write_ram(0xA000, 0x42);
            assert_eq!(cart.ram[alias * 0x2000], 0x42, "bank {bank}");
        }
    }

    #[test]
    fn plain_ram_boards_have_eight_bit_ram_behind_an_enable_register() {
        let mut cart = Cartridge::parse(&header(0x09, 0)).unwrap();
        cart.write_ram(0xBFFF, 0x12);
        assert_eq!(cart.read_ram(0xBFFF), 0xFF);
        cart.write_rom(0, 0x0A);
        cart.write_ram(0xBFFF, 0x12);
        assert_eq!(cart.read_ram(0xBFFF), 0x12);
        assert_eq!(cart.ram.len(), 8 * 1024);
    }

    #[test]
    fn the_unlicensed_ea_board_banks_like_mbc1() {
        assert_eq!(banked_cart(0xEA, 0, 4).mapper(), MapperKind::Mbc1);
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
        round_trip(&mut cart);
        assert_eq!(cart.read_ram(0xA000), 0x5A);
        cart.write_rom(0x4000, 0);
        assert_eq!(cart.read_ram(0xA000), 0xFF, "bank 2 write stayed in bank 2");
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
        cart.rtc_mut().unwrap().advance(Dots(Dots::PER_SECOND));
        cart.write_rom(0x6000, 0x00);
        cart.write_rom(0x6000, 0x01);
        round_trip(&mut cart);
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
