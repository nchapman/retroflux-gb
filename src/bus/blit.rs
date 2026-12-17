// Translated from Gambatte's libgambatte/src/gambatte-memory.cpp at
// c29be25df4e65241cb91830f138e2ef93a4cbdbd. GPL-2.0-only.
//
//   Copyright (C) 2007 by sinamas <sinamas at users.sourceforge.net>
//
//   This program is free software; you can redistribute it and/or modify
//   it under the terms of the GNU General Public License version 2 as
//   published by the Free Software Foundation.
//
//   This program is distributed in the hope that it will be useful,
//   but WITHOUT ANY WARRANTY; without even the implied warranty of
//   MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
//   GNU General Public License version 2 for more details.
//
//   You should have received a copy of the GNU General Public License
//   version 2 along with this program; if not, write to the
//   Free Software Foundation, Inc.,
//   59 Temple Place - Suite 330, Boston, MA  02111-1307, USA.
//

//! Presentation deadlines are separate from STAT and the VBlank interrupt.
//! Gambatte keeps scheduling blits while the LCD is off. Track the absolute
//! next deadline and blanking decision across instructions and snapshots.
use crate::ppu::{DOTS_PER_LINE, VISIBLE_LINES};
use crate::{DOTS_PER_FRAME, Model};

const FRAME: u64 = DOTS_PER_FRAME as u64;
const VISIBLE: u64 = VISIBLE_LINES as u64 * DOTS_PER_LINE as u64;

#[derive(Clone, Debug)]
pub(super) struct BlitClock {
    pub next: u64,
    pub blank: bool,
}

impl BlitClock {
    pub fn post_boot(model: Model, now: u64) -> Self {
        let (line, dot) = crate::post_boot::lcd_position(model);
        let phase = u64::from(line) * u64::from(DOTS_PER_LINE) + u64::from(dot);
        Self {
            next: now + FRAME + VISIBLE - phase,
            blank: false,
        }
    }

    pub fn lcd_changed(&mut self, enabled: bool, write_dot: u64) {
        self.next = write_dot
            + if enabled {
                // A quick off/on skips the first scan. After the off event,
                // the next scan is instead presented as a blank frame.
                VISIBLE + if self.blank { 0 } else { FRAME }
            } else {
                4 * u64::from(DOTS_PER_LINE)
            };
    }

    pub fn speed_changed(&mut self, now: u64, enabled: bool, double_speed: bool) {
        if enabled {
            // STOP selects the next mode-1 edge even if LCDC skipped it.
            let phase = (self.next % FRAME + FRAME - now % FRAME) % FRAME;
            self.next = now + if phase == 0 { FRAME } else { phase };
        } else {
            // Memory::stop adds a frame in old-speed CPU ticks, which
            // elapse at the new speed.
            self.next = now + if double_speed { FRAME / 2 } else { FRAME * 2 };
        }
    }

    pub fn valid_at(&self, now: u64) -> bool {
        self.next > now && self.next - now <= 2 * FRAME
    }

    /// Retire a due event at an instruction boundary. Advance from the
    /// scheduled dot, not from the overshoot at the end of the instruction.
    pub fn take(&mut self, now: u64, ppu: &mut crate::ppu::Ppu) -> bool {
        if now < self.next {
            return false;
        }
        self.next += FRAME;
        let enabled = ppu.lcd_enabled();
        let present = enabled || self.blank;
        if self.blank {
            ppu.blank_frame();
        }
        self.blank = !enabled;
        present
    }
}
