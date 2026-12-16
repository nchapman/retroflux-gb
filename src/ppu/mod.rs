//! LCD controller. One [`Ppu::tick`] is one T-cycle (dot); the controller walks
//! 154 lines of 456 dots, scans OAM, fetches tiles into FIFOs and mixes
//! sprites over the background one pixel per dot.
//!
//! Timing constants are named so they can be checked against Mooneye's
//! `ppu/*timing*` tests rather than buried in the loop.

mod render;

use crate::interrupt::{Interrupts, STAT, VBLANK};
use crate::model::Model;
use render::{Fetcher, Fifo, Sprite, SpriteFetcher, SpritePixel, TileLayout};

pub const WIDTH: usize = 160;
pub const HEIGHT: usize = 144;
pub const DOTS_PER_LINE: u16 = 456;
pub const VISIBLE_LINES: u8 = 144;
pub const LINE_COUNT: u8 = 154;
const DOTS_PER_FRAME: u32 = DOTS_PER_LINE as u32 * LINE_COUNT as u32;

/// Dots of OAM scan at the start of every visible line.
const OAM_SCAN_DOTS: u16 = 80;
/// The background fetcher waits this many dots once drawing begins.
const DRAW_START_DELAY: u16 = 6;
/// Tiles fetched per line: 20 visible plus the partial first and last.
const LINE_TILES: u8 = 21;
/// The dot at which LY, the LYC flag and the line's interrupts update.
const LY_UPDATE_DOT: u16 = 4;
/// Sprites that may be drawn on one line.
const MAX_SPRITES: usize = 10;
/// Start fetching a sprite this many columns before its left edge appears.
const SPRITE_LOOKAHEAD: i16 = 8;

const LCDC_LCD_ENABLE: u8 = 0x80;
const LCDC_WIN_MAP: u8 = 0x40;
const LCDC_WIN_ENABLE: u8 = 0x20;
const LCDC_BG_MAP: u8 = 0x08;
const LCDC_BG_UNSIGNED: u8 = 0x10;
const LCDC_OBJ_8X16: u8 = 0x04;
const LCDC_OBJ_ENABLE: u8 = 0x02;
const LCDC_BG_ENABLE: u8 = 0x01;

const STAT_HBLANK_INT: u8 = 0x08;
const STAT_VBLANK_INT: u8 = 0x10;
const STAT_OAM_INT: u8 = 0x20;
const STAT_LYC_INT: u8 = 0x40;

/// Four shades the DMG boot ROM programs into BGP, as RGB565.
pub const DMG_SHADES: [u16; 4] = [
    rgb565(155, 188, 15),
    rgb565(139, 172, 15),
    rgb565(42, 94, 45),
    rgb565(15, 56, 15),
];

const fn rgb565(red: u8, green: u8, blue: u8) -> u16 {
    ((red as u16) >> 3 << 11) | ((green as u16) >> 2 << 5) | ((blue as u16) >> 3)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Hblank,
    Vblank,
    OamScan,
    Drawing,
}

impl Mode {
    fn bits(self) -> u8 {
        match self {
            Self::Hblank => 0,
            Self::Vblank => 1,
            Self::OamScan => 2,
            Self::Drawing => 3,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Ppu {
    pub vram: Box<[u8; 0x4000]>,
    pub oam: [u8; 0xA0],
    pub frame: Box<[[u16; WIDTH]; HEIGHT]>,
    model: Model,
    lcdc: u8,
    stat: u8,
    scy: u8,
    scx: u8,
    ly: u8,
    lyc: u8,
    bgp: u8,
    obp: [u8; 2],
    wy: u8,
    wx: u8,
    vram_bank: u8,
    /// Line being produced, 0-153. The LY register shows the previous line
    /// until dot 4 of each one, as hardware does.
    line: u8,
    /// Dots since the line began, 0-455.
    dot: u16,
    mode: Mode,
    /// Rows of the window drawn so far, for the window's own coordinates.
    window_line: u8,
    window_on_line: bool,
    window_active: bool,
    /// True while the STAT interrupt line is asserted, to detect rising edges.
    stat_line: bool,

    sprites: [Sprite; MAX_SPRITES],
    sprite_count: usize,
    next_sprite: usize,
    sprite_fetcher: SpriteFetcher,
    fetcher: Fetcher,
    fetch_column: u8,
    fetch_delay: u16,
    tiles_pushed: u8,
    bg_fifo: Fifo<render::BgPixel>,
    obj_fifo: Fifo<SpritePixel>,
    pixel_x: u8,
    discarded: u8,
}

impl Ppu {
    pub fn new(model: Model) -> Self {
        Self {
            vram: Box::new([0; 0x4000]),
            oam: [0; 0xA0],
            frame: Box::new([[DMG_SHADES[0]; WIDTH]; HEIGHT]),
            model,
            // Post-boot register values; STAT keeps only its writable bits.
            lcdc: 0x91,
            stat: 0x85 & 0x78,
            scy: 0,
            scx: 0,
            ly: 0,
            lyc: 0,
            bgp: 0xFC,
            obp: [0xFF; 2],
            wy: 0,
            wx: 0,
            vram_bank: 0,
            line: 0,
            dot: 0,
            mode: Mode::OamScan,
            window_line: 0,
            window_on_line: false,
            window_active: false,
            stat_line: false,
            sprites: [Sprite::default(); MAX_SPRITES],
            sprite_count: 0,
            next_sprite: 0,
            sprite_fetcher: SpriteFetcher::default(),
            fetcher: Fetcher::default(),
            fetch_column: 0,
            fetch_delay: 0,
            tiles_pushed: 0,
            bg_fifo: Fifo::default(),
            obj_fifo: Fifo::default(),
            pixel_x: 0,
            discarded: 0,
        }
    }

    /// Dots in one LCD frame; the machine runs exactly this many per video frame.
    pub fn dots_per_frame() -> u32 {
        DOTS_PER_FRAME
    }

    pub fn frame(&self) -> &[[u16; WIDTH]; HEIGHT] {
        &self.frame
    }

    /// Reset to the post-boot state, keeping VRAM and OAM as a console reset does.
    pub fn reset(&mut self) {
        self.ly = 0;
        self.line = 0;
        self.dot = 0;
        self.window_line = 0;
        self.stat_line = false;
        self.start_line(&mut Interrupts::default());
    }

    fn enabled(&self) -> bool {
        self.lcdc & LCDC_LCD_ENABLE != 0
    }

    // ----- IO -----------------------------------------------------------------

    pub fn read(&self, address: u16) -> u8 {
        match address {
            0xFF40 => self.lcdc,
            0xFF41 => {
                let mode = if self.enabled() { self.mode.bits() } else { 0 };
                (self.stat & 0x78) | 0x80 | if self.ly == self.lyc { 4 } else { 0 } | mode
            }
            0xFF42 => self.scy,
            0xFF43 => self.scx,
            0xFF44 => self.ly,
            0xFF45 => self.lyc,
            0xFF47 => self.bgp,
            0xFF48 => self.obp[0],
            0xFF49 => self.obp[1],
            0xFF4A => self.wy,
            0xFF4B => self.wx,
            0xFF4F => self.vram_bank | 0xFE,
            _ => 0xFF,
        }
    }

    pub fn write(&mut self, address: u16, value: u8, interrupts: &mut Interrupts) {
        match address {
            0xFF40 => self.write_lcdc(value, interrupts),
            0xFF41 => {
                // Bit 7 reads as 1; the low three bits are read-only.
                self.stat = value & 0x78;
                self.evaluate_stat(interrupts);
            }
            0xFF42 => self.scy = value,
            0xFF43 => self.scx = value,
            0xFF45 => {
                self.lyc = value;
                self.evaluate_stat(interrupts);
            }
            0xFF47 => self.bgp = value,
            0xFF48 => self.obp[0] = value,
            0xFF49 => self.obp[1] = value,
            0xFF4A => {
                self.wy = value;
                // The window trigger is checked continuously, not only at
                // the line start, so a mid-line WY write can open it.
                if self.enabled()
                    && self.lcdc & LCDC_WIN_ENABLE != 0
                    && self.wy == self.ly
                    && !self.window_active
                {
                    self.window_on_line = true;
                }
            }
            0xFF4B => self.wx = value,
            0xFF4F if self.model.is_cgb() => self.vram_bank = value & 1,
            _ => {}
        }
    }

    /// True while the CPU cannot access video RAM (during drawing) or OAM
    /// (during OAM scan and drawing).
    pub fn vram_blocked(&self) -> bool {
        self.enabled() && self.mode == Mode::Drawing
    }

    pub fn oam_blocked(&self) -> bool {
        self.enabled() && matches!(self.mode, Mode::OamScan | Mode::Drawing)
    }

    pub fn read_vram(&self, address: u16) -> u8 {
        if self.vram_blocked() {
            return 0xFF;
        }
        self.vram[((self.vram_bank as usize) * 0x2000) | (address as usize & 0x1FFF)]
    }

    pub fn write_vram(&mut self, address: u16, value: u8) {
        if !self.vram_blocked() {
            let index = ((self.vram_bank as usize) * 0x2000) | (address as usize & 0x1FFF);
            self.vram[index] = value;
        }
    }

    pub fn read_oam(&self, address: u16) -> u8 {
        if self.oam_blocked() {
            0xFF
        } else {
            self.oam[(address & 0xFF) as usize]
        }
    }

    pub fn write_oam(&mut self, address: u16, value: u8) {
        if !self.oam_blocked() {
            self.oam[(address & 0xFF) as usize] = value;
        }
    }

    fn write_lcdc(&mut self, value: u8, interrupts: &mut Interrupts) {
        let was_enabled = self.enabled();
        self.lcdc = value;
        match (was_enabled, self.enabled()) {
            (true, false) => self.turn_off(),
            (false, true) => {
                self.line = 0;
                self.dot = 0;
                self.ly = 0;
                self.window_line = 0;
                self.stat_line = false;
                self.start_line(interrupts);
            }
            _ => {}
        }
    }

    fn turn_off(&mut self) {
        self.line = 0;
        self.dot = 0;
        self.ly = 0;
        self.mode = Mode::Hblank;
        self.window_line = 0;
        self.stat_line = false;
        self.bg_fifo.clear();
        self.obj_fifo.clear();
        self.frame.fill([DMG_SHADES[0]; WIDTH]);
    }

    // ----- Scheduling ---------------------------------------------------------

    fn stat_condition(&self) -> bool {
        let mode_source = match self.mode {
            Mode::Hblank => self.stat & STAT_HBLANK_INT != 0,
            Mode::Vblank => self.stat & STAT_VBLANK_INT != 0,
            Mode::OamScan => self.stat & STAT_OAM_INT != 0,
            Mode::Drawing => false,
        };
        mode_source || (self.ly == self.lyc && self.stat & STAT_LYC_INT != 0)
    }

    /// Request STAT on a rising edge of the interrupt line.
    fn evaluate_stat(&mut self, interrupts: &mut Interrupts) {
        let high = self.enabled() && self.stat_condition();
        if high && !self.stat_line {
            interrupts.request(STAT);
        }
        self.stat_line = high;
    }

    fn start_line(&mut self, interrupts: &mut Interrupts) {
        self.bg_fifo.clear();
        self.obj_fifo.clear();
        self.sprite_count = 0;
        self.next_sprite = 0;
        self.fetch_delay = 0;
        self.tiles_pushed = 0;
        self.pixel_x = 0;
        self.discarded = 0;
        self.window_active = false;
        self.window_on_line = false;
        if self.line < VISIBLE_LINES {
            self.mode = Mode::OamScan;
            self.fetch_column = self.scx >> 3;
            self.fetcher.restart(self.fetch_column);
            self.evaluate_stat(interrupts);
        } else {
            self.mode = Mode::Vblank;
        }
    }

    /// Advance one dot.
    pub fn tick(&mut self, interrupts: &mut Interrupts) {
        if !self.enabled() {
            return;
        }
        self.dot += 1;
        if self.dot == LY_UPDATE_DOT {
            self.ly = self.line;
            if self.lcdc & LCDC_WIN_ENABLE != 0 && self.wy == self.ly {
                self.window_on_line = true;
            }
            if self.line == VISIBLE_LINES {
                interrupts.request(VBLANK);
            }
            self.evaluate_stat(interrupts);
        }
        if self.line < VISIBLE_LINES {
            self.tick_visible();
        }
        if self.dot == DOTS_PER_LINE {
            self.dot = 0;
            self.line = (self.line + 1) % LINE_COUNT;
            self.start_line(interrupts);
        }
    }

    fn tick_visible(&mut self) {
        if self.dot <= OAM_SCAN_DOTS {
            self.tick_oam_scan();
            return;
        }
        if self.mode == Mode::OamScan {
            self.mode = Mode::Drawing;
            self.fetch_delay = DRAW_START_DELAY;
        }
        if self.mode != Mode::Drawing {
            return;
        }
        if self.fetch_delay > 0 {
            self.fetch_delay -= 1;
        } else {
            self.tick_background_fetcher();
        }
        self.tick_sprite_fetcher();
        self.tick_pixel_output();
    }

    fn tick_oam_scan(&mut self) {
        // One OAM entry every two dots.
        if !self.dot.is_multiple_of(2) || self.sprite_count == MAX_SPRITES {
            return;
        }
        let entry = ((self.dot / 2) - 1) as usize;
        let [y, x, tile, attributes] = [
            self.oam[entry * 4],
            self.oam[entry * 4 + 1],
            self.oam[entry * 4 + 2],
            self.oam[entry * 4 + 3],
        ];
        let height = if self.lcdc & LCDC_OBJ_8X16 != 0 {
            16
        } else {
            8
        };
        let top = y.wrapping_sub(16);
        let row = self.line.wrapping_sub(top);
        if row < height && self.lcdc & LCDC_OBJ_ENABLE != 0 {
            let row = if attributes & 0x40 != 0 {
                height - 1 - row
            } else {
                row
            };
            self.sprites[self.sprite_count] = Sprite {
                index: entry as u8,
                x,
                attributes,
                tile,
                row,
            };
            self.sprite_count += 1;
        }
    }

    fn bg_layout(&self) -> TileLayout {
        TileLayout {
            map_base: if self.lcdc & LCDC_BG_MAP != 0 {
                0x9C00
            } else {
                0x9800
            },
            unsigned_tiles: self.lcdc & LCDC_BG_UNSIGNED != 0,
        }
    }

    fn window_layout(&self) -> TileLayout {
        TileLayout {
            map_base: if self.lcdc & LCDC_WIN_MAP != 0 {
                0x9C00
            } else {
                0x9800
            },
            unsigned_tiles: self.lcdc & LCDC_BG_UNSIGNED != 0,
        }
    }

    /// Screen column of the next pixel the fetcher will produce.
    fn fetched_x(&self) -> i16 {
        self.tiles_pushed as i16 * 8 - (self.scx & 7) as i16
    }

    fn tick_background_fetcher(&mut self) {
        if self.tiles_pushed >= LINE_TILES || self.sprite_fetcher.busy() {
            return;
        }
        let window_start = self.wx as i16 - 7;
        if self.window_on_line && !self.window_active && self.fetched_x() >= window_start {
            self.window_active = true;
            self.fetch_column = 0;
            self.fetcher.restart(0);
        }
        let (layout, map_row, tile_row) = if self.window_active {
            (
                self.window_layout(),
                self.window_line >> 3,
                self.window_line & 7,
            )
        } else {
            let line = self.line.wrapping_add(self.scy);
            (self.bg_layout(), line >> 3, line & 7)
        };
        let vram = &self.vram;
        let read =
            |bank: u8, address: u16| vram[((bank as usize) * 0x2000) | (address as usize & 0x1FFF)];
        if let Some(pixels) =
            self.fetcher
                .tick(&read, layout, map_row, tile_row, self.model.is_cgb())
        {
            for pixel in pixels {
                self.bg_fifo.push(pixel);
            }
            self.tiles_pushed += 1;
            self.fetch_column = self.fetch_column.wrapping_add(1);
            if self.tiles_pushed < LINE_TILES {
                self.fetcher.restart(self.fetch_column);
            }
        }
    }

    fn tick_sprite_fetcher(&mut self) {
        if self.sprite_fetcher.busy() {
            let vram = &self.vram;
            let read = |bank: u8, address: u16| {
                vram[((bank as usize) * 0x2000) | (address as usize & 0x1FFF)]
            };
            if let Some((_, pixels)) = self
                .sprite_fetcher
                .tick(&read, self.lcdc & LCDC_OBJ_8X16 != 0)
            {
                for pixel in pixels {
                    self.obj_fifo.push(pixel);
                }
            }
            return;
        }
        let due = self
            .sprites
            .get(self.next_sprite)
            .is_some_and(|sprite| (sprite.x as i16 - 8) <= self.pixel_x as i16 + SPRITE_LOOKAHEAD);
        if due {
            let sprite = self.sprites[self.next_sprite];
            self.next_sprite += 1;
            self.sprite_fetcher.start(sprite, self.model.is_cgb());
        }
    }

    fn tick_pixel_output(&mut self) {
        let last_tile = self.tiles_pushed == LINE_TILES;
        if self.bg_fifo.len() <= 8 && !(last_tile && !self.bg_fifo.is_empty()) {
            return;
        }
        let Some(bg) = self.bg_fifo.pop() else {
            return;
        };
        if self.discarded < self.scx & 7 {
            self.discarded += 1;
            return;
        }
        while self
            .obj_fifo
            .front()
            .is_some_and(|pixel| pixel.x < self.pixel_x as i16)
        {
            self.obj_fifo.pop();
        }
        let sprite = self
            .obj_fifo
            .iter()
            .find(|pixel| pixel.x == self.pixel_x as i16 && pixel.shade != 0)
            .filter(|sprite| self.sprite_wins(sprite, &bg));
        let column = self.pixel_x as usize;
        let line = self.line as usize;
        self.frame[line][column] = match sprite {
            Some(sprite) => self.sprite_color(sprite),
            None => self.background_color(bg),
        };
        self.pixel_x += 1;
        if self.pixel_x == WIDTH as u8 {
            self.mode = Mode::Hblank;
            self.bg_fifo.clear();
            self.obj_fifo.clear();
            if self.window_active {
                self.window_line = self.window_line.wrapping_add(1);
            }
        }
    }

    /// A sprite loses to a non-transparent background pixel only when it asked
    /// to sit behind it (DMG) or the background carries CGB priority.
    fn sprite_wins(&self, sprite: &SpritePixel, bg: &render::BgPixel) -> bool {
        let bg_hidden = self.lcdc & LCDC_BG_ENABLE == 0;
        if bg_hidden || bg.shade == 0 {
            return true;
        }
        !(sprite.behind_background || bg.priority)
    }

    fn background_color(&self, pixel: render::BgPixel) -> u16 {
        let shade = if self.lcdc & LCDC_BG_ENABLE == 0 {
            0
        } else {
            (self.bgp >> (pixel.shade * 2)) & 3
        };
        DMG_SHADES[shade as usize]
    }

    fn sprite_color(&self, pixel: SpritePixel) -> u16 {
        let shade = (self.obp[pixel.palette as usize] >> (pixel.shade * 2)) & 3;
        DMG_SHADES[shade as usize]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stat_read_combines_mode_lyc_and_control_bits() {
        let mut ppu = Ppu::new(Model::Dmg);
        ppu.stat = 0x78;
        ppu.ly = 0x05;
        ppu.lyc = 0x05;
        ppu.mode = Mode::Drawing;
        assert_eq!(ppu.read(0xFF41), 0x80 | 0x78 | 0x04 | 0x03);
        ppu.write(0xFF40, 0x00, &mut Interrupts::default());
        assert_eq!(ppu.read(0xFF41) & 0x03, 0, "mode reads 0 with the LCD off");
    }

    #[test]
    fn vblank_interrupt_fires_on_line_144_at_the_ly_update_dot() {
        let mut ppu = Ppu::new(Model::Dmg);
        let mut interrupts = Interrupts::default();
        // Walk to the end of line 143 in one-dot steps.
        for _ in 0..144 * DOTS_PER_LINE as u32 {
            ppu.tick(&mut interrupts);
        }
        assert_eq!(interrupts.flagged & VBLANK, 0);
        for _ in 0..LY_UPDATE_DOT {
            ppu.tick(&mut interrupts);
        }
        assert_eq!(ppu.read(0xFF44), 144);
        assert_eq!(interrupts.flagged & VBLANK, VBLANK);
    }

    #[test]
    fn turning_the_lcd_off_clears_the_frame_and_parks_ly() {
        let mut ppu = Ppu::new(Model::Dmg);
        let mut interrupts = Interrupts::default();
        ppu.frame[10][10] = 0x1234;
        ppu.line = 50;
        ppu.ly = 50;
        ppu.write(0xFF40, 0x11, &mut interrupts);
        assert_eq!(ppu.read(0xFF44), 0);
        assert_eq!(ppu.frame[10][10], DMG_SHADES[0]);
        assert_eq!(ppu.read(0xFF41) & 0x03, 0);
    }
}
