//! joypad ($FF00). Two 4-bit rows share one register: the low two bits select
//! which of the action buttons and the direction pad is driven onto the low
//! nibble, and an unconnected line reads as 1. A 1-to-0 transition on any
//! input line requests the joypad interrupt.

use crate::interrupt::{Interrupts, JOYPAD};
use crate::state::{Reader, StateError, StateValue, Writer};

/// Button identifiers are the four low bits, ordered to match the register.
pub const A: u8 = 1 << 0;
pub const B: u8 = 1 << 1;
pub const SELECT: u8 = 1 << 2;
pub const START: u8 = 1 << 3;
pub const RIGHT: u8 = 1 << 0;
pub const LEFT: u8 = 1 << 1;
pub const UP: u8 = 1 << 2;
pub const DOWN: u8 = 1 << 3;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Buttons {
    /// Action row: A, B, Select, Start.
    pub actions: u8,
    /// Direction row: Right, Left, Up, Down.
    pub directions: u8,
}

impl Buttons {
    pub const EMPTY: Self = Self {
        actions: 0,
        directions: 0,
    };

    fn row(&self, select_directions: bool) -> u8 {
        if select_directions {
            self.directions
        } else {
            self.actions
        }
    }
}

#[derive(Clone, Debug)]
pub struct Joypad {
    /// Bits as last written to $FF00.
    select: u8,
    pub buttons: Buttons,
}

impl Default for Joypad {
    /// The register powers up with both rows selected, so `$FF00` reads
    /// `$CF` until software picks a row.
    fn default() -> Self {
        Self {
            select: 0x00,
            buttons: Buttons::EMPTY,
        }
    }
}

impl Joypad {
    pub fn read(&self) -> u8 {
        let p14 = self.select & 0x10 != 0;
        let p15 = self.select & 0x20 != 0;
        let mut value = 0xC0 | (self.select & 0x30) | 0x0F;
        if !p14 {
            value &= !self.buttons.row(false);
        }
        if !p15 {
            value &= !self.buttons.row(true);
        }
        value
    }

    pub fn write(&mut self, value: u8) {
        self.select = value & 0x30;
    }

    /// Present a new button state, requesting the interrupt on a press.
    pub fn set_buttons(&mut self, buttons: Buttons, interrupts: &mut Interrupts) {
        let new_actions = buttons.actions & !self.buttons.actions;
        let new_directions = buttons.directions & !self.buttons.directions;
        // Only a selected row (bit low) drives its input line low.
        if (new_actions != 0 && self.select & 0x10 == 0)
            || (new_directions != 0 && self.select & 0x20 == 0)
        {
            interrupts.request(JOYPAD);
        }
        self.buttons = buttons;
    }
}

impl Joypad {
    pub const STATE_BYTES: usize = 3 * u8::SIZE;

    pub fn save(&self, writer: &mut Writer<'_>) {
        writer.put(self.select);
        writer.put(self.buttons.actions);
        writer.put(self.buttons.directions);
    }

    pub fn load(&mut self, reader: &mut Reader<'_>) -> Result<(), StateError> {
        self.select = reader.get()?;
        self.buttons.actions = reader.get()?;
        self.buttons.directions = reader.get()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unselected_rows_read_as_one_and_selected_buttons_drive_zero() {
        let mut joypad = Joypad {
            buttons: Buttons {
                actions: A | START,
                directions: RIGHT | DOWN,
            },
            ..Joypad::default()
        };
        joypad.write(0x10); // action row
        assert_eq!(joypad.read() & 0x0F, 0x0F & !(A | START));
        joypad.write(0x20); // direction row
        assert_eq!(joypad.read() & 0x0F, 0x0F & !(RIGHT | DOWN));
        joypad.write(0x30); // neither
        assert_eq!(joypad.read() & 0x0F, 0x0F);
    }

    #[test]
    fn pressing_a_button_requests_the_interrupt_once() {
        let mut joypad = Joypad::default();
        assert_eq!(joypad.read(), 0xCF, "both rows selected at power-up");
        joypad.write(0x30);
        // Neither row selected: a press drives no line and raises no interrupt.
        let mut unselected = Interrupts::default();
        joypad.set_buttons(
            Buttons {
                actions: B,
                directions: 0,
            },
            &mut unselected,
        );
        assert_eq!(unselected.flagged & JOYPAD, 0);
        joypad.write(0x20); // P14 low selects the button row
        let mut released = Interrupts::default();
        joypad.set_buttons(Buttons::default(), &mut released);
        let mut interrupts = Interrupts::default();
        joypad.set_buttons(
            Buttons {
                actions: B,
                directions: 0,
            },
            &mut interrupts,
        );
        assert_eq!(interrupts.flagged & JOYPAD, JOYPAD);
        let mut again = Interrupts::default();
        joypad.set_buttons(
            Buttons {
                actions: B,
                directions: 0,
            },
            &mut again,
        );
        assert_eq!(again.flagged & JOYPAD, 0, "holding is not a new press");
    }
}
