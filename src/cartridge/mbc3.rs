//! MBC3: up to 2 MiB ROM, up to 32 KiB RAM and an optional real-time clock.
//! RAM bank numbers $08-$0C map the clock's registers into `$A000-$BFFF`.
//!
//! The clock advances by emulated time, which keeps tests deterministic. It
//! does not catch up on wall-clock time spent with the console off.

use crate::clock::Dots;

/// Indices into the five-register file: seconds, minutes, hours, day-low,
/// day-high (bit 0 = day bit 8, bit 6 = halted, bit 7 = day overflow).
const SECONDS: usize = 0;
const DAY_HIGH: usize = 4;

use crate::state::{Reader, StateError, StateValue, Writer};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Rtc {
    live: [u8; 5],
    latched: [u8; 5],
    sub_second_dots: u32,
    latch_write: u8,
}

impl Rtc {
    pub fn halted(&self) -> bool {
        self.live[DAY_HIGH] & 0x40 != 0
    }

    /// Live seconds register, for tests.
    #[cfg(test)]
    pub(super) fn current_seconds(&self) -> u8 {
        self.live[SECONDS]
    }

    /// Advance by base-clock dots unless halted.
    pub fn advance(&mut self, Dots(dots): Dots) {
        if self.halted() {
            return;
        }
        let accumulated_dots = u64::from(self.sub_second_dots) + u64::from(dots);
        self.sub_second_dots = (accumulated_dots % u64::from(Dots::PER_SECOND)) as u32;
        for _ in 0..accumulated_dots / u64::from(Dots::PER_SECOND) {
            self.tick_second();
        }
    }

    fn tick_second(&mut self) {
        let regs = &mut self.live;
        let mut days = u32::from(regs[3]) | (u32::from(regs[4] & 1) << 8);
        let mut hours = u32::from(regs[2]);
        let mut minutes = u32::from(regs[1]);
        let mut seconds = u32::from(regs[0]) + 1;
        minutes += seconds / 60;
        seconds %= 60;
        hours += minutes / 60;
        minutes %= 60;
        days += hours / 24;
        hours %= 24;
        if days > 0x1FF {
            regs[4] |= 0x80;
            days &= 0x1FF;
        }
        regs[0] = seconds as u8;
        regs[1] = minutes as u8;
        regs[2] = hours as u8;
        regs[3] = days as u8;
        regs[4] = (regs[4] & !1) | ((days >> 8) as u8 & 1);
    }

    /// Register read for a RAM-bank offset in $08-$0F. Returns `None` for RAM banks.
    pub fn read_register(&self, bank: u8) -> Option<u8> {
        match bank {
            0x08..=0x0C => Some(self.latched[(bank - 8) as usize]),
            0x0D..=0x0F => Some(0xFF),
            _ => None,
        }
    }

    /// Register write for a RAM-bank offset in $08-$0F. Returns `None` for RAM banks.
    pub fn write_register(&mut self, bank: u8, value: u8) -> Option<()> {
        match bank {
            0x08..=0x0C => {
                let index = (bank - 8) as usize;
                self.live[index] = value;
                if index == SECONDS {
                    self.sub_second_dots = 0;
                }
                Some(())
            }
            0x0D..=0x0F => Some(()),
            _ => None,
        }
    }

    /// A write to `$6000-$7FFF`; a `$00 -> $01` sequence latches the live
    /// registers so a program can read a consistent snapshot.
    fn write_latch(&mut self, value: u8) {
        if self.latch_write == 0x00 && value == 0x01 {
            self.latched = self.live;
        }
        self.latch_write = value;
    }

    /// Persistent form for the host: live and latched registers, the
    /// sub-second remainder and the latch state.
    pub fn to_bytes(&self) -> [u8; 16] {
        let mut bytes = [0u8; 16];
        bytes[0..5].copy_from_slice(&self.live);
        bytes[5..10].copy_from_slice(&self.latched);
        bytes[10..14].copy_from_slice(&self.sub_second_dots.to_le_bytes());
        bytes[14] = self.latch_write;
        bytes
    }

    pub fn restore(&mut self, bytes: &[u8]) {
        if bytes.len() != 16 {
            return;
        }
        self.decode(bytes);
        self.sub_second_dots %= Dots::PER_SECOND;
    }

    fn decode(&mut self, bytes: &[u8]) {
        self.live.copy_from_slice(&bytes[0..5]);
        self.latched.copy_from_slice(&bytes[5..10]);
        self.sub_second_dots = u32::from_le_bytes(
            bytes[10..14]
                .try_into()
                .expect("four-byte MBC3 clock phase"),
        );
        self.latch_write = bytes[14];
    }
}

#[derive(Clone, Debug, Default)]
pub struct Mbc3 {
    pub ram_enabled: bool,
    rom_bank: u8,
    ram_bank: u8,
    /// Present for cartridge types `$0F` and `$10`.
    pub rtc: Option<Rtc>,
}

impl Mbc3 {
    pub fn new(has_rtc: bool) -> Self {
        Self {
            rtc: has_rtc.then(Rtc::default),
            ..Self::default()
        }
    }

    pub fn reset(&mut self) {
        *self = Self {
            rtc: self.rtc.take(),
            ..Self::default()
        };
    }

    pub fn rom_bank(&self) -> u16 {
        let bank = self.rom_bank & 0x7F;
        if bank == 0 { 1 } else { bank as u16 }
    }

    /// RAM bank, or an RTC register bank (>= $08).
    pub fn ram_bank(&self) -> u8 {
        if self.ram_bank <= 0x03 {
            self.ram_bank
        } else {
            0
        }
    }

    pub fn read_rtc(&self) -> Option<u8> {
        self.rtc.as_ref()?.read_register(self.ram_bank)
    }

    /// Returns true when the write was consumed by the clock.
    pub fn write_rtc(&mut self, value: u8) -> bool {
        self.rtc
            .as_mut()
            .is_some_and(|rtc| rtc.write_register(self.ram_bank, value).is_some())
    }

    pub fn write(&mut self, address: u16, value: u8) {
        match address {
            0x0000..=0x1FFF => self.ram_enabled = value & 0x0F == 0x0A,
            0x2000..=0x3FFF => self.rom_bank = value & 0x7F,
            0x4000..=0x5FFF => self.ram_bank = value & 0x0F,
            0x6000..=0x7FFF => {
                if let Some(rtc) = self.rtc.as_mut() {
                    rtc.write_latch(value);
                }
            }
            _ => {}
        }
    }
}

impl Mbc3 {
    pub const STATE_BYTES: usize = bool::SIZE + 2 * u8::SIZE + 16;

    /// Writes [`Self::STATE_BYTES`] and returns that size.
    pub fn save(&self, writer: &mut Writer<'_>) -> usize {
        writer.put(self.ram_enabled);
        writer.put(self.rom_bank);
        writer.put(self.ram_bank);
        match &self.rtc {
            Some(rtc) => writer.put_slice(&rtc.to_bytes()),
            None => writer.put_slice(&[0; 16]),
        }
        Self::STATE_BYTES
    }

    pub fn load(&mut self, reader: &mut Reader<'_>) -> Result<(), StateError> {
        self.ram_enabled = reader.get()?;
        self.rom_bank = reader.get()?;
        self.ram_bank = reader.get()?;
        if self.rom_bank > 0x7F || self.ram_bank > 0x0F {
            return Err(StateError::Corrupt);
        }
        let clock = reader.get_slice(16)?;
        if let Some(rtc) = &mut self.rtc {
            rtc.decode(clock);
            if rtc.sub_second_dots >= Dots::PER_SECOND {
                return Err(StateError::Corrupt);
            }
        }
        Ok(())
    }
}
