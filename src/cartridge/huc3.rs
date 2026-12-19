//! HuC3: Hudson's controller with ROM banking, RAM banking and a chip that
//! holds a real-time clock, a melody generator and an infrared port.
//!
//! The last write to `$0000-$1FFF` selects what `$A000-$BFFF` maps:
//! `$00-$09` RAM read-only, `$0A` and `$0F-$FF` RAM read/write, `$0B` the
//! command register (command in bits 6-4, operand in bits 3-0), `$0C` the
//! same register with the response in bits 3-0, `$0D` status, and `$0E`
//! infrared. Status reads `$01` (ready); writing it with bit 0 clear
//! executes the command. The chip's registers are a file of nibbles:
//! `$10-$15` hold the live clock (minutes of the day, then day number,
//! 12 bits each), `$00-$05` a latched copy.

use crate::clock::Dots;
use crate::state::{Reader, StateError, StateValue, Writer};

/// Register file: live minutes and days, latched minutes and days.
const LIVE: usize = 0x10;
const LATCHED: usize = 0x00;
/// Registers holding the event time, which a clock write shifts along.
const EVENT: usize = 0x58;

/// What `$A000-$BFFF` maps, chosen by the full mode byte.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mapping {
    Ram { writable: bool },
    Command,
    Response,
    Status,
    Infrared,
}

impl Mapping {
    fn from_mode(mode: u8) -> Self {
        // Gambatte HuC3::setRambank does not mirror the chip at $1B-$1E, etc.
        match mode {
            0x00..=0x09 => Self::Ram { writable: false },
            0x0A | 0x0F..=0xFF => Self::Ram { writable: true },
            0xB => Self::Command,
            0xC => Self::Response,
            0xD => Self::Status,
            0xE => Self::Infrared,
        }
    }
}

/// The clock's live counters live in the register file; this tracks the
/// time below one minute.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Huc3Clock {
    seconds: u8,
    sub_second_dots: u32,
}

/// Infrared register as read with no light on the receiver.
const IR_DARK: u8 = 0xC0;

#[derive(Clone, Debug)]
pub struct Huc3 {
    /// Last write to `$0000-$1FFF`; it selects the mapping.
    pub mode: u8,
    rom_bank: u8,
    ram_bank: u8,
    /// Command (bits 6-4 of the last command write) and operand (bits 3-0).
    command: u8,
    data: u8,
    /// Register address the read/write commands act on.
    address: u8,
    /// The chip's register file, one nibble per entry.
    registers: [u8; 0x100],
    clock: Huc3Clock,
}

impl Default for Huc3 {
    fn default() -> Self {
        Self {
            mode: 0,
            rom_bank: 0,
            ram_bank: 0,
            command: 0,
            data: 0,
            address: 0,
            registers: [0; 0x100],
            clock: Huc3Clock::default(),
        }
    }
}

impl Huc3 {
    /// Back to power-on control state, keeping the clock and register file
    /// as a console reset does.
    pub fn reset(&mut self) {
        self.mode = 0;
        self.rom_bank = 0;
        self.ram_bank = 0;
        self.command = 0;
        self.data = 0;
        self.address = 0;
    }

    pub fn mapping(&self) -> Mapping {
        Mapping::from_mode(self.mode)
    }

    /// The bank register is seven bits wide; bank 0 reads bank 1.
    pub fn rom_bank(&self) -> u16 {
        (self.rom_bank & 0x7F).max(1) as u16
    }

    pub fn ram_bank(&self) -> u8 {
        self.ram_bank
    }

    /// Read the chip's registers while it is mapped over `$A000-$BFFF`.
    pub fn read_register(&self) -> u8 {
        match self.mapping() {
            Mapping::Command | Mapping::Response => 0x80 | self.command << 4 | self.data,
            Mapping::Status => 0x01,
            Mapping::Infrared => IR_DARK,
            Mapping::Ram { .. } => 0xFF,
        }
    }

    /// Write the chip's registers while it is mapped over `$A000-$BFFF`.
    pub fn write_register(&mut self, value: u8) {
        match self.mapping() {
            Mapping::Command => {
                self.command = value >> 4 & 0x07;
                self.data = value & 0x0F;
            }
            Mapping::Status if value & 1 == 0 => self.execute(),
            _ => {}
        }
    }

    /// Advance the clock, bumping the live counters at each minute.
    pub fn advance(&mut self, Dots(dots): Dots) {
        let accumulated_dots = u64::from(self.clock.sub_second_dots) + u64::from(dots);
        self.clock.sub_second_dots = (accumulated_dots % u64::from(Dots::PER_SECOND)) as u32;
        self.advance_seconds(accumulated_dots / u64::from(Dots::PER_SECOND));
    }

    /// Advance live time without changing the latch, event or sub-second phase.
    pub(crate) fn advance_seconds(&mut self, seconds: u64) {
        if seconds == 0 {
            return;
        }
        // Split before adding so even u64::MAX can carry into minutes.
        let seconds_in_minute = u64::from(self.clock.seconds) + seconds % 60;
        self.clock.seconds = (seconds_in_minute % 60) as u8;
        let elapsed_minutes = seconds / 60 + seconds_in_minute / 60;
        if elapsed_minutes == 0 {
            return;
        }

        // An out-of-range register write rolls to midnight on the next tick.
        let minutes = u64::from(self.read_12bit(LIVE).min(1439)) + elapsed_minutes;
        let days = u64::from(self.read_12bit(LIVE + 3)) + minutes / 1440;
        self.write_12bit(LIVE, (minutes % 1440) as u16);
        self.write_12bit(LIVE + 3, (days & 0xFFF) as u16);
    }

    /// The latched clock: minutes of the day and day number.
    #[cfg(test)]
    pub(super) fn latched_time(&self) -> (u16, u16) {
        (self.read_12bit(LATCHED), self.read_12bit(LATCHED + 3))
    }

    fn execute(&mut self) {
        match self.command {
            0x1 => {
                self.data = self.registers[self.address as usize] & 0x0F;
                self.address = self.address.wrapping_add(1);
            }
            0x3 => {
                self.registers[self.address as usize] = self.data;
                self.address = self.address.wrapping_add(1);
            }
            0x4 => self.address = self.address & 0xF0 | self.data,
            0x5 => self.address = self.address & 0x0F | self.data << 4,
            0x6 => self.extended_command(),
            _ => {}
        }
    }

    /// Command 6: the operand selects the operation.
    fn extended_command(&mut self) {
        match self.data {
            // Latch: copy the live clock into the readable registers.
            0x0 => self.latch_live_clock(),
            // Set the clock from the writable registers, keeping the event
            // time the same distance ahead.
            0x1 => {
                let (minutes, days) = (self.read_12bit(LATCHED), self.read_12bit(LATCHED + 3));
                let (old_minutes, old_days) = (self.read_12bit(LIVE), self.read_12bit(LIVE + 3));
                self.write_12bit(LIVE, minutes);
                self.write_12bit(LIVE + 3, days);
                let event_minutes = self
                    .read_12bit(EVENT)
                    .wrapping_add(minutes.wrapping_sub(old_minutes));
                let event_days = self
                    .read_12bit(EVENT + 3)
                    .wrapping_add(days.wrapping_sub(old_days));
                self.write_12bit(EVENT, event_minutes & 0xFFF);
                self.write_12bit(EVENT + 3, event_days & 0xFFF);
                self.latch_live_clock();
            }
            // Handshake: the chip answers that it is present.
            0x2 => self.data = 0x1,
            // 0xE drives the melody generator; nothing to play here.
            _ => {}
        }
    }

    fn latch_live_clock(&mut self) {
        self.registers.copy_within(LIVE..LIVE + 6, LATCHED);
    }

    fn read_12bit(&self, offset: usize) -> u16 {
        u16::from(self.registers[offset])
            | u16::from(self.registers[offset + 1]) << 4
            | u16::from(self.registers[offset + 2]) << 8
    }

    fn write_12bit(&mut self, offset: usize, value: u16) {
        for (i, register) in self.registers[offset..offset + 3].iter_mut().enumerate() {
            *register = (value >> (i * 4)) as u8 & 0x0F;
        }
    }

    pub fn write(&mut self, address: u16, value: u8) {
        match address {
            0x0000..=0x1FFF => self.mode = value,
            0x2000..=0x3FFF => self.rom_bank = value,
            0x4000..=0x5FFF => self.ram_bank = value,
            _ => {}
        }
    }

    /// Persistent form for the host: register file, clock and command state.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(0x100 + 8);
        bytes.extend_from_slice(&self.registers);
        bytes.push(self.clock.seconds);
        bytes.extend_from_slice(&self.clock.sub_second_dots.to_le_bytes());
        bytes.extend_from_slice(&[self.command, self.data, self.address]);
        bytes
    }

    /// Restore from [`Self::to_bytes`], ignoring a buffer of the wrong size.
    pub fn restore(&mut self, bytes: &[u8]) -> bool {
        if bytes.len() != 0x100 + 8 {
            return false;
        }
        self.registers.copy_from_slice(&bytes[0..0x100]);
        for register in &mut self.registers {
            *register &= 0x0F;
        }
        self.clock.seconds = bytes[0x100] % 60;
        self.clock.sub_second_dots = u32::from_le_bytes(
            bytes[0x101..0x105]
                .try_into()
                .expect("four-byte HuC3 clock phase"),
        ) % Dots::PER_SECOND;
        self.command = bytes[0x105] & 7;
        self.data = bytes[0x106] & 0x0F;
        self.address = bytes[0x107];
        true
    }
}

impl Huc3 {
    /// Registers and clock, the widest mapper section.
    pub const STATE_BYTES: usize = 6 * u8::SIZE + 0x100 + u8::SIZE + u32::SIZE;

    /// Writes [`Self::STATE_BYTES`] and returns that size.
    pub fn save(&self, writer: &mut Writer<'_>) -> usize {
        for byte in [
            self.mode,
            self.rom_bank,
            self.ram_bank,
            self.command,
            self.data,
            self.address,
        ] {
            writer.put(byte);
        }
        writer.put_slice(&self.registers);
        writer.put(self.clock.seconds);
        writer.put(self.clock.sub_second_dots);
        Self::STATE_BYTES
    }

    pub fn load(&mut self, reader: &mut Reader<'_>) -> Result<(), StateError> {
        self.mode = reader.get()?;
        self.rom_bank = reader.get()?;
        self.ram_bank = reader.get()?;
        self.command = reader.get()?;
        self.data = reader.get()?;
        self.address = reader.get()?;
        self.registers = reader.get()?;
        self.clock.seconds = reader.get()?;
        self.clock.sub_second_dots = reader.get()?;
        if self.command > 7
            || self.data > 0x0F
            || self.registers.iter().any(|&value| value > 0x0F)
            || self.clock.seconds >= 60
            || self.clock.sub_second_dots >= Dots::PER_SECOND
        {
            return Err(StateError::Corrupt);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chip(mode: u8) -> Huc3 {
        Huc3 {
            mode,
            ..Huc3::default()
        }
    }

    #[test]
    fn the_mode_selects_ram_or_a_chip_register() {
        for (mode, mapping) in [
            (0x00, Mapping::Ram { writable: false }),
            (0x07, Mapping::Ram { writable: false }),
            (0x0A, Mapping::Ram { writable: true }),
            (0x0B, Mapping::Command),
            (0x0C, Mapping::Response),
            (0x0D, Mapping::Status),
            (0x0E, Mapping::Infrared),
            (0x0F, Mapping::Ram { writable: true }),
            (0x1B, Mapping::Ram { writable: true }),
            (0x2C, Mapping::Ram { writable: true }),
            (0x1D, Mapping::Ram { writable: true }),
        ] {
            assert_eq!(Mapping::from_mode(mode), mapping, "mode {mode:02x}");
        }
    }

    #[test]
    fn status_reads_ready_and_ir_reads_dark() {
        assert_eq!(chip(0x0D).read_register(), 0x01);
        assert_eq!(chip(0x0E).read_register(), 0xC0);
    }

    #[test]
    fn handshake_command_answers_one() {
        let mut huc3 = chip(0x0B);
        huc3.write_register(0x62);
        huc3.mode = 0x0D;
        huc3.write_register(0xFE);
        assert_eq!(huc3.read_register(), 0x01);
        huc3.mode = 0x0C;
        assert_eq!(huc3.read_register() & 0x0F, 0x1, "the response nibble");
        assert_eq!(huc3.read_register() & 0x70, 0x60, "the command echoes back");
    }

    #[test]
    fn clock_counts_minutes_and_days_and_latches_on_command() {
        let mut huc3 = Huc3::default();
        // 10:01 on day 3.
        for _ in 0..3 * 86_400 + 601 * 60 {
            huc3.advance(Dots(Dots::PER_SECOND));
        }
        assert_eq!((huc3.read_12bit(LIVE), huc3.read_12bit(LIVE + 3)), (601, 3));
        assert_eq!(huc3.latched_time(), (0, 0), "nothing latched yet");

        // Address $00, latch, then read six nibbles.
        huc3.mode = 0x0B;
        huc3.write_register(0x40);
        huc3.mode = 0x0D;
        huc3.write_register(0xFE);
        huc3.mode = 0x0B;
        huc3.write_register(0x60);
        huc3.mode = 0x0D;
        huc3.write_register(0xFE);
        assert_eq!(huc3.latched_time(), (601, 3));
        let read = |huc3: &mut Huc3| {
            huc3.mode = 0x0B;
            huc3.write_register(0x10);
            huc3.mode = 0x0D;
            huc3.write_register(0xFE);
            huc3.mode = 0x0C;
            huc3.read_register() & 0x0F
        };
        for nibble in 0..6 {
            let expected = [0x9, 0x5, 0x2, 0x3, 0x0, 0x0][nibble];
            assert_eq!(read(&mut huc3), expected, "nibble {nibble}");
        }
    }

    #[test]
    fn chip_round_trips_through_bytes() {
        let mut huc3 = chip(0x0B);
        huc3.write_register(0x43);
        huc3.advance(Dots(Dots::PER_SECOND * 61));
        let mut restored = Huc3::default();
        restored.restore(&huc3.to_bytes());
        assert_eq!(restored.to_bytes(), huc3.to_bytes());
    }

    #[test]
    fn elapsed_seconds_wrap_only_live_time_at_the_next_minute() {
        for minutes in [1439, 1440, 0xFFF] {
            let mut huc3 = Huc3::default();
            huc3.write_12bit(LIVE, minutes);
            huc3.write_12bit(LIVE + 3, 0xFFF);
            huc3.write_12bit(EVENT, 123);
            huc3.latch_live_clock();
            huc3.advance(Dots(Dots::PER_SECOND - 1));
            huc3.advance_seconds(59);
            assert_eq!(huc3.read_12bit(LIVE), minutes);
            huc3.advance_seconds(1);
            assert_eq!(huc3.read_12bit(LIVE), 0);
            assert_eq!(huc3.read_12bit(LIVE + 3), 0);
            assert_eq!(huc3.latched_time(), (minutes, 0xFFF));
            assert_eq!(huc3.read_12bit(EVENT), 123);
            huc3.advance(Dots(1));
            assert_eq!(huc3.clock.seconds, 1);
        }
    }

    #[test]
    fn elapsed_seconds_can_span_many_day_counter_cycles() {
        let mut huc3 = Huc3::default();
        huc3.advance(Dots(59 * Dots::PER_SECOND));
        huc3.advance_seconds(u64::MAX);
        huc3.latch_live_clock();
        assert_eq!(huc3.latched_time(), (421, 649));
        assert_eq!(huc3.clock.seconds, 14);
    }
}
