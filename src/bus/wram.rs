// Translated from Gambatte's libgambatte/src/initstate.cpp at
// c29be25df4e65241cb91830f138e2ef93a4cbdbd. GPL-2.0-only.
//
//   Copyright (C) 2008 by sinamas <sinamas at users.sourceforge.net>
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

//! Power-on data for physical work RAM banks. Build the repeated patterns
//! first, then patch individual bytes by physical offset. CPU bank selection
//! and echo addresses belong to the bus, not this initialization pass.

mod corrections;

use super::{WRAM_BANK_SIZE, WRAM_BANKS};
use crate::model::Model;

/// Rebuild all physical banks before applying the exceptions. Bank zero
/// has its own exceptions, which must not propagate to the other banks.
pub(super) fn initialize(ram: &mut [u8; WRAM_BANK_SIZE * WRAM_BANKS], model: Model) {
    let (first, rest) = ram.split_at_mut(WRAM_BANK_SIZE);
    let corrections = match model {
        Model::Dmg => {
            // Alternate 256-byte pages, inverting the pattern halfway through.
            for (index, page) in first.as_chunks_mut::<0x100>().0.iter_mut().enumerate() {
                let high = (index % 2 == 1) ^ (index >= 8);
                page.fill(if high { 0xff } else { 0 });
            }
            rest[..WRAM_BANK_SIZE].copy_from_slice(first);
            corrections::DMG
        }
        Model::Cgb => {
            for (index, row) in first.as_chunks_mut::<16>().0.iter_mut().enumerate() {
                let start = if index < 0x80 { 0xff } else { 0 };
                row[..8].fill(start);
                row[8..].fill(!start);
                if index >= 0xe0 {
                    row[2] = 0xff;
                    row[10] = 0;
                }
            }
            for (number, bank) in (1..).zip(rest.as_chunks_mut::<WRAM_BANK_SIZE>().0) {
                if number == 2 {
                    bank.fill(0);
                } else {
                    bank.copy_from_slice(first);
                }
            }
            corrections::CGB
        }
    };
    for &(offset, value) in corrections {
        ram[usize::from(offset)] = value;
    }
}
