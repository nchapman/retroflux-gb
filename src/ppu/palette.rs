//! GB, GBC, SGB and Special presets from Gambatte's libgambatte/libretro/
//! gbcpalettes.h at c29be25df4e65241cb91830f138e2ef93a4cbdbd. GPL-2.0-only.
//! Listed in the frontend's libretro_core_options.h order.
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

mod title;

use super::cgb_to_rgb565;
pub(crate) use title::Colorization;

/// Four RGB565 shades each for BGP, OBP0 and OBP1.
pub(crate) type Palette = [[u16; 4]; 3];

/// Manual mode's initial palette.
pub(crate) const DEFAULT: Palette = PRESETS[0].1;
/// Shades without colorization. The same as GBC - Grayscale, except that
/// color correction for GBC palettes does not apply.
pub(crate) const GRAYSCALE: Palette = title::P016;
pub(crate) const NAMES: [&str; PRESETS.len()] = {
    let mut names = [""; PRESETS.len()];
    let mut i = 0;
    while i < names.len() {
        names[i] = PRESETS[i].0;
        i += 1;
    }
    names
};

pub(crate) fn find(name: &str) -> Option<Palette> {
    PRESETS
        .iter()
        .find(|(key, _)| *key == name)
        .map(|&(_, colors)| colors)
}

/// All non-GBC palettes resolve to named presets, including SGB title
/// matches. Only the GBC title table also supplies unnamed palettes.
pub(crate) fn is_gbc(palette: &Palette) -> bool {
    PRESETS
        .iter()
        .find(|(_, colors)| colors == palette)
        .is_none_or(|(name, _)| name.starts_with("GBC"))
}

// Gambatte's PACK15_1 rounds rather than truncating each RGB888 component.
const fn color(rgb: u32) -> u16 {
    const fn five(c: u32) -> u16 {
        (((c & 255) * 62 + 255) / 510) as u16
    }
    cgb_to_rgb565(five(rgb >> 16) | five(rgb >> 8) << 5 | five(rgb) << 10)
}

const fn shades([a, b, c, d]: [u32; 4]) -> [u16; 4] {
    [color(a), color(b), color(c), color(d)]
}

const fn uniform(colors: [u32; 4]) -> Palette {
    [shades(colors); 3]
}

const fn split(bg: [u32; 4], obj0: [u32; 4], obj1: [u32; 4]) -> Palette {
    [shades(bg), shades(obj0), shades(obj1)]
}

#[rustfmt::skip]
const PRESETS: [(&str, Palette); 51] = [
    ("GB - DMG", uniform([0x578200, 0x317400, 0x005121, 0x00420C])),
    ("GB - Pocket", uniform([0xA7B19A, 0x86927C, 0x535F49, 0x2A3325])),
    ("GB - Light", uniform([0x01CBDF, 0x01B6D5, 0x269BAD, 0x00778D])),

    ("GBC - Blue", split(
        [0xFFFFFF, 0x63A5FF, 0x0000FF, 0x000000],
        [0xFFFFFF, 0xFF8484, 0x943A3A, 0x000000],
        [0xFFFFFF, 0x7BFF31, 0x008400, 0x000000],
    )),
    ("GBC - Brown", title::P012),
    ("GBC - Dark Blue", title::P50D),
    ("GBC - Dark Brown", split(
        [0xFFE6C5, 0xCE9C84, 0x846B29, 0x5A3108],
        [0xFFFFFF, 0xFFAD63, 0x843100, 0x000000],
        [0xFFFFFF, 0xFFAD63, 0x843100, 0x000000],
    )),
    ("GBC - Dark Green", title::P31C),
    ("GBC - Grayscale", title::P016),
    ("GBC - Green", uniform([0xFFFFFF, 0x52FF00, 0xFF4200, 0x000000])),
    ("GBC - Inverted", title::P013),
    ("GBC - Orange", title::P007),
    ("GBC - Pastel Mix", uniform([0xFFFFA5, 0xFF9494, 0x9494FF, 0x000000])),
    ("GBC - Red", split(
        [0xFFFFFF, 0xFF8484, 0x943A3A, 0x000000],
        [0xFFFFFF, 0x7BFF31, 0x008400, 0x000000],
        [0xFFFFFF, 0x63A5FF, 0x0000FF, 0x000000],
    )),
    ("GBC - Yellow", split(
        [0xFFFFFF, 0xFFFF00, 0x7B4A00, 0x000000],
        [0xFFFFFF, 0x63A5FF, 0x0000FF, 0x000000],
        [0xFFFFFF, 0x7BFF31, 0x008400, 0x000000],
    )),

    ("SGB - 1A", uniform([0xF8E8C8, 0xD89048, 0xA82820, 0x301850])),
    ("SGB - 1B", uniform([0xD8D8C0, 0xC8B070, 0xB05010, 0x000000])),
    ("SGB - 1C", uniform([0xF8C0F8, 0xE89850, 0x983860, 0x383898])),
    ("SGB - 1D", uniform([0xF8F8A8, 0xC08048, 0xF80000, 0x501800])),
    ("SGB - 1E", uniform([0xF8D8B0, 0x78C078, 0x688840, 0x583820])),
    ("SGB - 1F", uniform([0xD8E8F8, 0xE08850, 0xA80000, 0x004010])),
    ("SGB - 1G", uniform([0x000050, 0x00A0E8, 0x787800, 0xF8F858])),
    ("SGB - 1H", uniform([0xF8E8E0, 0xF8B888, 0x804000, 0x301800])),
    ("SGB - 2A", uniform([0xF0C8A0, 0xC08848, 0x287800, 0x000000])),
    ("SGB - 2B", uniform([0xF8F8F8, 0xF8E850, 0xF83000, 0x500058])),
    ("SGB - 2C", uniform([0xF8C0F8, 0xE88888, 0x7830E8, 0x282898])),
    ("SGB - 2D", uniform([0xF8F8A0, 0x00F800, 0xF83000, 0x000050])),
    ("SGB - 2E", uniform([0xF8C880, 0x90B0E0, 0x281060, 0x100810])),
    ("SGB - 2F", uniform([0xD0F8F8, 0xF89050, 0xA00000, 0x180000])),
    ("SGB - 2G", uniform([0x68B838, 0xE05040, 0xE0B880, 0x001800])),
    ("SGB - 2H", uniform([0xF8F8F8, 0xB8B8B8, 0x707070, 0x000000])),
    ("SGB - 3A", uniform([0xF8D098, 0x70C0C0, 0xF86028, 0x304860])),
    ("SGB - 3B", uniform([0xD8D8C0, 0xE08020, 0x005000, 0x001010])),
    ("SGB - 3C", uniform([0xE0A8C8, 0xF8F878, 0x00B8F8, 0x202058])),
    ("SGB - 3D", uniform([0xF0F8B8, 0xE0A878, 0x08C800, 0x000000])),
    ("SGB - 3E", uniform([0xF8F8C0, 0xE0B068, 0xB07820, 0x504870])),
    ("SGB - 3F", uniform([0x7878C8, 0xF868F8, 0xF8D000, 0x404040])),
    ("SGB - 3G", uniform([0x60D850, 0xF8F8F8, 0xC83038, 0x380000])),
    ("SGB - 3H", uniform([0xE0F8A0, 0x78C838, 0x488818, 0x081800])),
    ("SGB - 4A", uniform([0xF0A868, 0x78A8F8, 0xD000D0, 0x000078])),
    ("SGB - 4B", uniform([0xF0E8F0, 0xE8A060, 0x407838, 0x180808])),
    ("SGB - 4C", uniform([0xF8E0E0, 0xD8A0D0, 0x98A0E0, 0x080000])),
    ("SGB - 4D", uniform([0xF8F8B8, 0x90C8C8, 0x486878, 0x082048])),
    ("SGB - 4E", uniform([0xF8D8A8, 0xE0A878, 0x785888, 0x002030])),
    ("SGB - 4F", uniform([0xB8D0D0, 0xD880D8, 0x8000A0, 0x380000])),
    ("SGB - 4G", uniform([0xB0E018, 0xB82058, 0x281000, 0x008060])),
    ("SGB - 4H", uniform([0xF8F8C8, 0xB8C058, 0x808840, 0x405028])),

    ("Special 1", uniform([0xE5EA93, 0xC4C641, 0x5E7C39, 0x21442A])),
    ("Special 2", split(
        [0xF8F8F8, 0x83C656, 0x187890, 0x000000],
        [0xF8F8F8, 0xE18096, 0x7F3848, 0x000000],
        [0xF8F8F8, 0xFFDA03, 0x958401, 0x000000],
    )),
    ("Special 3", split(
        [0xF8F8F8, 0xA59E8C, 0x49726C, 0x000000],
        [0xF8F8F8, 0xE49685, 0x6E241E, 0x000000],
        [0xF8F8F8, 0xD7543C, 0x7D3023, 0x000000],
    )),
    ("Special 4 (TI-83 Legacy)", uniform([0x9CA684, 0x727C5A, 0x464A35, 0x181810])),
];

#[cfg(test)]
mod tests;

#[test]
fn gbc_detection_follows_the_resolved_palette() {
    for (name, colors) in PRESETS {
        assert_eq!(is_gbc(&colors), name.starts_with("GBC"), "{name}");
    }
    let auto = |title: &[u8]| Colorization::Auto.resolve(title, DEFAULT);
    assert!(is_gbc(&auto(b"BALLOON KID")));
    assert!(!is_gbc(&auto(b"KIRBY DREAM LAND")));
    assert!(!is_gbc(&auto(b"")));
    assert!(is_gbc(&Colorization::Auto.resolve(b"", title::P012)));
}
