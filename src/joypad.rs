//! Joypad ($FF00). Two 4-bit rows share one register: bits 4 and 5 select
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

/// Two active-high masks. Bits 0 through 3 in each row follow the order
/// listed on that field. The upper four bits are ignored. Unlike the
/// active-low guest register, a set bit here means pressed.
///
/// ```
/// use retroflux_gb::Buttons;
///
/// let start_and_right = Buttons { actions: 1 << 3, directions: 1 << 0 };
/// # assert_ne!(start_and_right, Buttons::EMPTY);
/// ```
///
/// Use [`Buttons::EMPTY`] to release every button.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Buttons {
    /// Action row: A, B, Select, Start.
    pub actions: u8,
    /// Direction row: Right, Left, Up, Down.
    pub directions: u8,
}

impl Buttons {
    /// All actions and directions released.
    pub const EMPTY: Self = Self {
        actions: 0,
        directions: 0,
    };
}

#[derive(Clone, Debug)]
pub struct Joypad {
    /// Bits as last written to $FF00.
    select: u8,
    pub buttons: Buttons,
    pub(crate) input: crate::sdk::Input,
}

impl Default for Joypad {
    /// The register powers up with both rows selected, so `$FF00` reads
    /// `$CF` until software picks a row.
    fn default() -> Self {
        Self {
            select: 0x00,
            input: crate::sdk::Input::default(),
            buttons: Buttons::EMPTY,
        }
    }
}

impl Joypad {
    pub(crate) fn reset(&mut self) {
        self.select = 0;
        self.buttons = Buttons::EMPTY;
        self.input.reset();
    }

    pub fn read(&self) -> u8 {
        let p14 = self.select & 0x10 != 0;
        let p15 = self.select & 0x20 != 0;
        let mut value = 0xC0 | (self.select & 0x30) | 0x0F;
        if !p14 {
            value &= !self.buttons.directions;
        }
        if !p15 {
            value &= !self.buttons.actions;
        }
        value
    }

    pub fn write(&mut self, value: u8, interrupts: &mut Interrupts) {
        let old = self.read();
        self.select = value & 0x30;
        self.check_press(old, interrupts);
    }

    /// Present a new button state, requesting the interrupt on a press.
    pub fn set_buttons(&mut self, buttons: Buttons, interrupts: &mut Interrupts) {
        let old = self.read();
        self.buttons = Buttons {
            actions: buttons.actions & 0x0f,
            directions: buttons.directions & 0x0f,
        };
        self.check_press(old, interrupts);
    }

    // Gambatte Memory::updateInput samples the shared lines on both row
    // selection and input updates. A second low line isn't a new press.
    fn check_press(&self, old: u8, interrupts: &mut Interrupts) {
        if old & 0x0F == 0x0F && self.read() & 0x0F != 0x0F {
            interrupts.request(JOYPAD);
        }
    }
}

impl Joypad {
    pub const STATE_BYTES: usize = 3 * u8::SIZE;

    pub fn save(&self, writer: &mut Writer<'_>) {
        // v8 reserves six bits around P14/P15 and four above each row.
        // Store the two seven-bit repeat phases without growing the image.
        let [a, b] = self.input.phases();
        writer.put(self.select | (a >> 4) | ((b & 0x10) >> 1) | ((b & 0x60) << 1));
        writer.put((self.buttons.actions & 15) | (a << 4));
        writer.put((self.buttons.directions & 15) | (b << 4));
    }

    pub fn load(&mut self, reader: &mut Reader<'_>) -> Result<(), StateError> {
        let select = reader.get::<u8>()?;
        let actions = reader.get::<u8>()?;
        let directions = reader.get::<u8>()?;
        self.select = select & 0x30;
        self.buttons.actions = actions & 15;
        self.buttons.directions = directions & 15;
        let a = (actions >> 4) | ((select & 7) << 4);
        let b = (directions >> 4) | ((select & 8) << 1) | ((select & 0xc0) >> 1);
        self.input.restore_phases(a, b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v8_preserves_both_long_turbo_phases_and_the_guest_rows() {
        use crate::TURBO_PERIOD_OPTION;
        let mut pad = Joypad::default();
        pad.input.set(TURBO_PERIOD_OPTION, "120");
        pad.select = 0x20;
        pad.buttons = Buttons {
            actions: 7,
            directions: 11,
        };
        for (a, b) in [(0, 0), (1, 119), (119, 0), (97, 82), (47, 63)] {
            pad.input.restore_phases(a, b).unwrap();
            let mut bytes = [0; Joypad::STATE_BYTES];
            pad.save(&mut Writer::new(&mut bytes));
            if a == 0 && b == 0 {
                assert_eq!(bytes, [0x20, 7, 11]);
            }
            let mut restored = Joypad::default();
            restored.input.set(TURBO_PERIOD_OPTION, "120");
            restored.load(&mut Reader::new(&bytes)).unwrap();
            assert_eq!(restored.input.phases(), [a, b]);
            assert_eq!(restored.buttons, pad.buttons);
            assert_eq!(restored.read(), pad.read());
        }
    }

    #[test]
    fn unselected_rows_read_as_one_and_selected_buttons_drive_zero() {
        let mut joypad = Joypad {
            buttons: Buttons {
                actions: A | START,
                directions: LEFT | UP,
            },
            ..Joypad::default()
        };
        joypad.write(0x10, &mut Interrupts::default()); // action row
        assert_eq!(joypad.read() & 0x0F, 0x0F & !(A | START));
        joypad.write(0x20, &mut Interrupts::default()); // direction row
        assert_eq!(joypad.read() & 0x0F, 0x0F & !(LEFT | UP));
        joypad.write(0x30, &mut Interrupts::default()); // neither
        assert_eq!(joypad.read() & 0x0F, 0x0F);
    }

    #[test]
    fn selecting_a_held_button_requests_an_interrupt_only_from_an_idle_row() {
        let mut pad = Joypad::default();
        let mut irq = Interrupts::default();
        pad.write(0x30, &mut irq);
        pad.set_buttons(
            Buttons {
                actions: A,
                directions: LEFT,
            },
            &mut irq,
        );
        assert_eq!(irq.flagged & JOYPAD, 0);
        pad.write(0x10, &mut irq);
        assert_eq!(irq.flagged & JOYPAD, JOYPAD);
        irq.flagged = 0;
        pad.write(0x20, &mut irq);
        pad.set_buttons(
            Buttons {
                actions: A,
                directions: UP,
            },
            &mut irq,
        );
        assert_eq!(irq.flagged & JOYPAD, 0);
    }

    #[test]
    fn pressing_a_button_requests_the_interrupt_once() {
        let mut joypad = Joypad::default();
        assert_eq!(joypad.read(), 0xCF, "both rows selected at power-up");
        joypad.write(0x30, &mut Interrupts::default());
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
        joypad.write(0x10, &mut Interrupts::default()); // P15 low selects the action row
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
