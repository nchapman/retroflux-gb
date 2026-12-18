//! Title palettes from Gambatte's gbcpalettes.h and Auto selection from
//! libretro.cpp at c29be25df4e65241cb91830f138e2ef93a4cbdbd. GPL-2.0-only.
/***************************************************************************
 *   Copyright (C) 2007 by Sindre Aamås                                    *
 *   sinamas@users.sourceforge.net                                         *
 *                                                                         *
 *   This program is free software; you can redistribute it and/or modify  *
 *   it under the terms of the GNU General Public License version 2 as     *
 *   published by the Free Software Foundation.                            *
 *                                                                         *
 *   This program is distributed in the hope that it will be useful,       *
 *   but WITHOUT ANY WARRANTY; without even the implied warranty of        *
 *   MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the         *
 *   GNU General Public License version 2 for more details.                *
 *                                                                         *
 *   You should have received a copy of the GNU General Public License     *
 *   version 2 along with this program; if not, write to the               *
 *   Free Software Foundation, Inc.,                                       *
 *   59 Temple Place - Suite 330, Boston, MA  02111-1307, USA.             *
 ***************************************************************************/

use super::{Palette, find, shades};

#[derive(Clone, Copy, Debug)]
pub(crate) enum Colorization {
    Manual,
    Disabled,
    Auto,
    Gbc,
    Sgb,
}

impl Colorization {
    pub(crate) const CHOICES: &'static [&'static str] =
        &["Manual", "Auto", "GBC", "SGB", "Disabled"];

    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value {
            "Manual" => Some(Self::Manual),
            "Disabled" => Some(Self::Disabled),
            "Auto" => Some(Self::Auto),
            "GBC" => Some(Self::Gbc),
            "SGB" => Some(Self::Sgb),
            _ => None,
        }
    }

    pub(crate) fn resolve(self, title: &[u8], manual: Palette) -> Palette {
        match self {
            Self::Manual => manual,
            Self::Disabled => P016, // Same shades as GBC - Grayscale, but no GBC correction.
            Self::Gbc => gbc(title).unwrap_or(P31C), // GBC - Dark Green
            Self::Sgb => sgb(title).unwrap_or_else(|| find("SGB - 1A").expect("SGB default")),
            Self::Auto => match (gbc(title), sgb(title)) {
                // Of Gambatte's preferred GBC palettes, these six occur in
                // the title table. For other dual matches prefer SGB.
                (Some(p @ (P006 | P007 | P008 | P012 | P013 | P016)), _) => p,
                (_, Some(p)) | (Some(p), None) => p,
                (None, None) => manual,
            },
        }
    }
}

// Keep upstream's palette IDs and exact cartridge title bytes, including
// regional aliases, case differences and trailing spaces.
fn gbc(title: &[u8]) -> Option<Palette> {
    Some(match title {
        b"BALLOON KID" | b"SUPER BOMBLISS  " | b"TETRIS BLAST" => P006,
        b"POKEMON YELLOW" | b"TETRIS" => P007,
        b"ALLEY WAY" => P008,
        b"F1RACE" | b"GAME&WATCH" | b"KIRAKIRA KIDS" | b"MANSELL" | b"MARIO'S PICROSS"
        | b"PICROSS 2" | b"STAR STACKER" | b"YAKUMAN" => P012,
        b"GALAGA&GALAXIAN" | b"SOLARSTRIKER" | b"SPACE INVADERS" => P013,
        b"X" => P016,
        b"RADARMISSION" => P100,
        b"POKEMON BLUE" => P10B,
        b"KAERUNOTAMENI" => P10D,
        b"POKEMON RED" => P110,
        b"JAMES  BOND  007" | b"POKEMON GREEN" => P11C,
        b"DR.MARIO" => P20B,
        b"PINOCCHIO" => P20C,
        b"MOGURANYA" => P300,
        b"G&W GALLERY" | b"Game and Watch 2" | b"GAMEBOY GALLERY" | b"GAMEBOY GALLERY2" => P304,
        b"MARIO & YOSHI" | b"YOSSY NO TAMAGO" => P305,
        b"DONKEY KONG" => P306,
        b"KIRBY'S PINBALL" => P308,
        b"SUPER MARIOLAND" => P30A,
        b"POKEBOM" => P30C,
        b"KID ICARUS" => P30D,
        b"ASTEROIDS" | b"ASTEROIDS/MISCMD" | b"DMG FOOTBALL" | b"GOLF" | b"MISSILE COMMAND"
        | b"TOY STORY" | b"WORLD CUP" => P30E,
        b"ATOMIC PUNK" | b"DYNABLASTER" | b"KINGOFTHEZOO" | b"NEW CHESSMASTER"
        | b"PENGUIN WARS" | b"PENGUINKUNWARSVS" | b"THE CHESSMASTER" => P30F,
        b"BATTLETOADS" | b"BT2RAGNAROKWORLD" => P312,
        b"BOMBER MAN GB" | b"CENTIPEDE" | b"KEN GRIFFEY JR" | b"MILLI/CENTI/PEDE"
        | b"TETRIS PLUS" | b"WARIO BLAST" => P31C,
        b"TETRIS ATTACK" | b"YOSSY NO PANEPON" => P405,
        b"YOSHI'S COOKIE" | b"YOSSY NO COOKIE" => P406,
        b"QIX" | b"TETRIS FLASH" | b"TETRIS2" => P407,
        b"GBWARS" | b"GBWARST" | b"SUPERMARIOLAND3" => P500,
        b"DONKEYKONGLAND95" | b"SUPERDONKEYKONG" => P501,
        b"FOOTBALL INT'L" | b"SOCCER" | b"TENNIS" | b"TOPRANKINGTENNIS" | b"TOPRANKTENNIS" => P502,
        b"BASEBALL" => P503,
        b"HOSHINOKA-BI" | b"KIRBY BLOCKBALL" | b"KIRBY DREAM LAND" | b"KIRBY2" => P508,
        b"MARIOLAND2" => P509,
        b"WAVERACE" => P50B,
        b"DONKEYKONGLAND" | b"DONKEYKONGLAND 2" | b"DONKEYKONGLAND 3" => P50C,
        b"KILLERINSTINCT95" => P50D,
        b"MAGNETIC SOCCER" | b"MYSTIC QUEST" | b"OTHELLO" | b"SEIKEN DENSETSU"
        | b"VEGAS STAKES" => P50E,
        b"BA.TOSHINDEN" | b"DEFENDER/JOUST" | b"LOLO" | b"LOLO2" | b"MEGA MAN 2" | b"MEGAMAN"
        | b"MEGAMAN3" | b"MEGAMAN4" | b"MEGAMAN5" | b"NETTOU KOF 95" | b"NETTOU KOF 96"
        | b"NETTOU TOSHINDEN" | b"ROCKMAN WORLD" | b"ROCKMAN WORLD2" | b"ROCKMANWORLD3"
        | b"ROCKMANWORLD4" | b"ROCKMANWORLD5" | b"STREET FIGHTER 2" | b"SUPER RC PRO-AM" => P50F,
        b"ZELDA" => P511,
        b"BOY AND BLOB GB1" | b"BOY AND BLOB GB2" | b"EMPIRE STRIKES" | b"STAR WARS"
        | b"STAR WARS-NOA" => P512,
        b"METROID2" => P514,
        b"WARIOLAND2" => P515,
        b"PAC-IN-TIME" => P51C,
        _ => return None,
    })
}

fn sgb(title: &[u8]) -> Option<Palette> {
    let name = match title {
        // Upstream's other Balloon Kid alias is 17 bytes and can't match.
        b"BALLOON KID" | b"CASINO FUNPAK" | b"TAZ-MANIA" => "SGB - 1A",
        b"FRANK THOMAS BB" | b"MORTAL KOMBAT 3" | b"SUPERMARIOLAND3" | b"THE GETAWAY     " => {
            "SGB - 1B"
        }
        b"KIRBY'S PINBALL" => "SGB - 1C",
        b"YOSHI'S COOKIE" | b"YOSSY NO COOKIE" => "SGB - 1D",
        b"ZELDA" => "SGB - 1E",
        b"CONTRA ALIEN WAR" | b"CONTRA SPIRITS" | b"PROBOTECTOR 2" | b"SUPER MARIOLAND" => {
            "SGB - 1F"
        }
        b"SOLARSTRIKER" => "SGB - 1G",
        b"KAERUNOTAMENI" | b"TARZAN" => "SGB - 2A",
        b"TETRIS FLASH" | b"TETRIS2" => "SGB - 2B",
        b"HOSHINOKA-BI" | b"KIRBY DREAM LAND" => "SGB - 2C",
        b"MARIO & YOSHI" | b"YOSSY NO TAMAGO" => "SGB - 2D",
        b"JEOPARDY" | b"JEOPARDY SPORTS" | b"KID ICARUS" | b"NBA JAM" | b"NBA JAM TE"
        | b"PLAT JEOPARDY!" | b"TEEN JEOPARDY!" => "SGB - 2F",
        b"BASEBALL" => "SGB - 2G",
        b"TETRIS" => "SGB - 3A",
        b"DR.MARIO" | b"YOGIS GOLDRUSH" => "SGB - 3B",
        b"YAKUMAN" => "SGB - 3C",
        b"MARIOLAND2" => "SGB - 3D",
        b"CUTTHROAT ISLAND" | b"GBWARS" | b"GBWARST" => "SGB - 3E",
        b"ALLEY WAY" => "SGB - 3F",
        b"TENNIS" => "SGB - 3G",
        b"GOLF" => "SGB - 3H",
        b"QIX" => "SGB - 4A",
        b"DMG FOOTBALL" | b"F1RACE" | b"ITCHY & SCRATCHY" | b"JUNGLE BOOK" | b"RADARMISSION"
        | b"RVT             " | b"TOPRANKINGTENNIS" | b"TOPRANKTENNIS" => "SGB - 4B",
        b"WAVERACE" => "SGB - 4C",
        b"KIRBY BLOCKBALL" | b"MORTAL KOMBAT" | b"MORTAL KOMBAT II" | b"MORTALKOMBAT DUO"
        | b"MORTALKOMBATI&II" | b"POCAHONTAS" | b"SPACE INVADERS" | b"X" => "SGB - 4D",
        b"METROID2" => "SGB - 4G",
        b"WORLD CUP" => "SGB - 4H",
        _ => return None,
    };
    find(name)
}

// The 44 GBC palettes use just 29 distinct four-color rows. Each triple
// below is ordered BGP, OBP0, OBP1, as in gbcpalettes.h.
const R00: [u16; 4] = shades([0xFFFFFF, 0xFF9C00, 0xFF0000, 0x000000]);
const R01: [u16; 4] = shades([0xFFFFFF, 0xFFFF00, 0xFF0000, 0x000000]);
const R02: [u16; 4] = shades([0xA59CFF, 0xFFFF00, 0x006300, 0x000000]);
const R03: [u16; 4] = shades([0xFFFFFF, 0xFFAD63, 0x843100, 0x000000]);
const R04: [u16; 4] = shades([0x000000, 0x008484, 0xFFDE00, 0xFFFFFF]);
const R05: [u16; 4] = shades([0xFFFFFF, 0xA5A5A5, 0x525252, 0x000000]);
const R06: [u16; 4] = shades([0xFFFFFF, 0xADAD84, 0x42737B, 0x000000]);
const R07: [u16; 4] = shades([0xFFFFFF, 0xFF7300, 0x944200, 0x000000]);
const R08: [u16; 4] = shades([0xFFFFFF, 0x63A5FF, 0x0000FF, 0x000000]);
const R09: [u16; 4] = shades([0xFFFFFF, 0xFF8484, 0x943A3A, 0x000000]);
const R10: [u16; 4] = shades([0xFFFFFF, 0x8C8CDE, 0x52528C, 0x000000]);
const R11: [u16; 4] = shades([0xFFFFFF, 0x7BFF31, 0x008400, 0x000000]);
const R12: [u16; 4] = shades([0xFFFFFF, 0x7BFF31, 0x0063C5, 0x000000]);
const R13: [u16; 4] = shades([0xFFC542, 0xFFD600, 0x943A00, 0x4A0000]);
const R14: [u16; 4] = shades([0xFFFFFF, 0x7BFF00, 0xB57300, 0x000000]);
const R15: [u16; 4] = shades([0xFFFFFF, 0x52FF00, 0xFF4200, 0x000000]);
const R16: [u16; 4] = shades([0xFF6352, 0xD60000, 0x630000, 0x000000]);
const R17: [u16; 4] = shades([0xB5B5FF, 0xFFFF94, 0xAD5A42, 0x000000]);
const R18: [u16; 4] = shades([0x000000, 0xFFFFFF, 0xFF8484, 0x943A3A]);
const R19: [u16; 4] = shades([0xFFFFFF, 0x5ABDFF, 0xFF0000, 0x0000FF]);
const R20: [u16; 4] = shades([0xFFFF9C, 0x94B5FF, 0x639473, 0x003A3A]);
const R21: [u16; 4] = shades([0x6BFF00, 0xFFFFFF, 0xFF524A, 0x000000]);
const R22: [u16; 4] = shades([0xFFFFFF, 0xFFFFFF, 0x63A5FF, 0x0000FF]);
const R23: [u16; 4] = shades([0x52DE00, 0xFF8400, 0xFFFF00, 0xFFFFFF]);
const R24: [u16; 4] = shades([0x0000FF, 0xFFFFFF, 0xFFFF7B, 0x0084FF]);
const R25: [u16; 4] = shades([0xFFFFCE, 0x63EFEF, 0x9C8431, 0x5A5A5A]);
const R26: [u16; 4] = shades([0xFFFFFF, 0xFFFF7B, 0x0084FF, 0xFF0000]);
const R27: [u16; 4] = shades([0xFFFFFF, 0x00FF00, 0x318400, 0x004A00]);
const R28: [u16; 4] = shades([0xFFFF00, 0xFF0000, 0x630000, 0x000000]);

const P006: Palette = [R00; 3];
pub(super) const P007: Palette = [R01; 3];
const P008: Palette = [R02; 3];
pub(super) const P012: Palette = [R03; 3];
pub(super) const P013: Palette = [R04; 3];
pub(super) const P016: Palette = [R05; 3];
const P100: Palette = [R06, R07, R06];
const P10B: Palette = [R08, R09, R08];
const P10D: Palette = [R10, R09, R10];
const P110: Palette = [R09, R11, R09];
const P11C: Palette = [R12, R09, R12];
const P20B: Palette = [R08, R08, R09];
const P20C: Palette = [R10, R10, R13];
const P300: Palette = [R06, R07, R07];
const P304: Palette = [R14, R09, R09];
const P305: Palette = [R15, R09, R09];
const P306: Palette = [R00, R09, R09];
const P308: Palette = [R02, R16, R16];
const P30A: Palette = [R17, R18, R18];
const P30C: Palette = [R10, R13, R13];
const P30D: Palette = [R10, R09, R09];
const P30E: Palette = [R11, R09, R09];
const P30F: Palette = [R03, R08, R08];
const P312: Palette = [R03, R11, R11];
pub(super) const P31C: Palette = [R12, R09, R09];
const P405: Palette = [R15, R15, R19];
const P406: Palette = [R00, R00, R19];
const P407: Palette = [R01, R01, R19];
const P500: Palette = [R06, R07, R19];
const P501: Palette = [R20, R13, R09];
const P502: Palette = [R21, R22, R03];
const P503: Palette = [R23, R22, R09];
const P508: Palette = [R02, R16, R24];
const P509: Palette = [R25, R07, R08];
const P50B: Palette = [R08, R09, R26];
const P50C: Palette = [R10, R13, R19];
pub(super) const P50D: Palette = [R10, R09, R03];
const P50E: Palette = [R11, R09, R08];
const P50F: Palette = [R03, R08, R11];
const P511: Palette = [R09, R27, R08];
const P512: Palette = [R03, R11, R08];
const P514: Palette = [R08, R28, R11];
const P515: Palette = [R06, R03, R08];
const P51C: Palette = [R12, R09, R08];
