//! Interrupt enable (`IE`, $FFFF) and request (`IF`, $FF0F) registers.

//! Lower bit number is higher priority. Only the low five bits exist.

use crate::state::{Reader, StateError, StateValue, Writer};

pub const VBLANK: u8 = 1 << 0;
pub const STAT: u8 = 1 << 1;
pub const TIMER: u8 = 1 << 2;
pub const SERIAL: u8 = 1 << 3;
pub const JOYPAD: u8 = 1 << 4;

const KNOWN_MASK: u8 = 0x1F;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Interrupts {
    pub enabled: u8,
    pub flagged: u8,
}

impl Interrupts {
    /// Set a request bit. The upper three bits read back as 1 on hardware
    /// and are handled by the bus, not here.
    pub fn request(&mut self, bit: u8) {
        self.flagged |= bit & KNOWN_MASK;
    }

    /// Requests that are both flagged and enabled, lowest bit first.
    pub fn pending(&self) -> u8 {
        self.enabled & self.flagged & KNOWN_MASK
    }

    /// Acknowledge the highest-priority pending request and return its
    /// vector. When dispatch was already scheduled, later events cannot
    /// displace requests in that first group. IME must be set.
    pub fn acknowledge(&mut self, first_pending: u8) -> Option<u16> {
        let mut pending = self.pending();
        if pending & first_pending != 0 {
            pending &= first_pending;
        }
        if pending == 0 {
            return None;
        }
        let bit = pending.trailing_zeros() as u8;
        self.flagged &= !(1 << bit);
        Some(0x0040 | ((bit as u16) << 3))
    }
}

impl Interrupts {
    pub const STATE_BYTES: usize = 2 * u8::SIZE;

    pub fn save(&self, writer: &mut Writer<'_>) {
        writer.put(self.enabled);
        writer.put(self.flagged);
    }

    pub fn load(&mut self, reader: &mut Reader<'_>) -> Result<(), StateError> {
        self.enabled = reader.get()?;
        self.flagged = reader.get()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lowest_bit_wins_and_is_cleared() {
        let mut interrupts = Interrupts {
            enabled: VBLANK | TIMER | SERIAL,
            flagged: TIMER | VBLANK | JOYPAD,
        };
        assert_eq!(interrupts.acknowledge(0), Some(0x40));
        assert_eq!(interrupts.acknowledge(0), Some(0x50), "timer is bit 2");
        assert_eq!(interrupts.acknowledge(0), None);
        assert_eq!(interrupts.flagged & JOYPAD, JOYPAD, "unenabled stays set");
    }

    #[test]
    fn upper_bits_are_ignored() {
        let mut interrupts = Interrupts::default();
        interrupts.request(0xE0 | VBLANK);
        assert_eq!(interrupts.flagged, VBLANK);
        assert_eq!(interrupts.pending(), 0);
    }
}
