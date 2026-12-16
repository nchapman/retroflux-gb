//! LCD controller. One [`Ppu::tick`] is one T-cycle (dot); the controller walks
//! 154 lines of 456 dots, scans OAM, fetches tiles into FIFOs and mixes
//! sprites over the background one pixel per dot.
//!
//! Timing constants are named so they can be checked against Mooneye's
//! `ppu/*timing*` tests rather than buried in the loop.

mod render;

use crate::interrupt::{Interrupts, STAT, VBLANK};
use crate::model::Model;
use crate::state::{Reader, StateError, StateValue, Writer};
use render::{Fetcher, Fifo, Sprite, SpriteFetcher, SpritePixel, TileLayout};

pub const WIDTH: usize = 160;
pub const HEIGHT: usize = 144;
pub const DOTS_PER_LINE: u16 = 456;
pub const VISIBLE_LINES: u8 = 144;
pub const LINE_COUNT: u8 = 154;
const DOTS_PER_FRAME: u32 = DOTS_PER_LINE as u32 * LINE_COUNT as u32;

/// Dots of OAM scan at the start of every visible line: the CPU reads mode 2
/// through dot 80 and mode 3 from dot 81. OAM is inaccessible meanwhile.
const OAM_SCAN_DOTS: u16 = 80;
/// Dots from the start of mode 3 to the HBlank interrupt request, which the
/// CPU sees at dot 252; the mode register reads 0 from dot 253.
const DRAW_DOTS: u16 = 172;
/// The background fetcher waits this many dots once drawing begins.
const DRAW_START_DELAY: u16 = 2;
/// Tiles fetched per line: 20 visible plus the partial first and last.
const LINE_TILES: u8 = 21;
/// The dot at which LY and the LYC flag update.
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

/// Entries in each of the two CGB palette RAMs: eight palettes of four.
const PALETTE_ENTRIES: usize = 64;
/// CGB white, as palette RAM stores it (five bits per channel).
const CGB_WHITE: u16 = 0x7FFF;

/// One of the CGB palette RAMs, addressed through an index register with an
/// optional auto-increment. Each entry is a 15-bit colour written a byte at
/// a time: low byte at even indices, high byte at odd ones.
#[derive(Clone, Debug)]
struct PaletteRam {
    colors: [u16; PALETTE_ENTRIES],
    /// Index register ($FF68 / $FF6A): bit 7 auto-increments, bits 5-0 select.
    index: u8,
}

impl PaletteRam {
    fn filled(color: u16) -> Self {
        Self {
            colors: [color; PALETTE_ENTRIES],
            index: 0,
        }
    }

    fn read_index(&self) -> u8 {
        self.index | 0x40
    }

    fn write_index(&mut self, value: u8) {
        self.index = value | 0x40;
    }

    fn read_data(&self) -> u8 {
        let index = self.index as usize & 0x3F;
        if index & 1 == 0 {
            self.colors[index] as u8
        } else {
            (self.colors[index - 1] >> 8) as u8 & 0x7F
        }
    }

    fn write_data(&mut self, value: u8) {
        let index = self.index as usize & 0x3F;
        if index & 1 == 0 {
            self.colors[index] = (self.colors[index] & 0x7F00) | value as u16;
        } else {
            self.colors[index - 1] = (self.colors[index - 1] & 0x00FF) | (value as u16 & 0x7F) << 8;
        }
        if self.index & 0x80 != 0 {
            self.index = (self.index & 0xC0) | ((self.index + 1) & 0x3F);
        }
    }

    fn color(&self, palette: u8, shade: u8) -> u16 {
        self.colors[(palette as usize & 7) * 4 + (shade as usize & 3)]
    }
}

/// Expand a palette RAM colour to RGB565: the green channel gains a bit.
pub const fn cgb_to_rgb565(color: u16) -> u16 {
    let red = color & 0x1F;
    let green = color >> 5 & 0x1F;
    let blue = color >> 10 & 0x1F;
    red << 11 | (green << 1 | green >> 4) << 5 | blue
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
    /// Background and object palette RAM of the CGB; unused on DMG.
    bg_palette: PaletteRam,
    obj_palette: PaletteRam,
    /// Set when a visible line enters HBlank, for the bus to run HDMA.
    hdma_request: bool,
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
    window_triggered: bool,
    window_active: bool,
    /// Latched LYC == LY comparison, updated when the line counter advances
    /// and frozen while the LCD is off.
    lyc_match: bool,
    /// True while the STAT interrupt line is asserted; the interrupt is
    /// requested on its rising edges only, so a source that stays active
    /// blocks the next one until the line has gone low.
    stat_line: bool,
    /// Dot at which the current line requests its HBlank interrupt and turns
    /// to mode 0 one dot later.
    hblank_dot: u16,
    /// The first line after the LCD is enabled is 84 dots of mode 0.
    brief_hblank: bool,

    sprites: [Sprite; MAX_SPRITES],
    sprite_count: usize,
    next_sprite: usize,
    sprite_fetcher: SpriteFetcher,
    fetcher: Fetcher,
    fetch_column: u8,
    fetch_delay: u16,
    tiles_pushed: u8,
    bg_fifo: Fifo<render::BgPixel>,
    obj_fifo: Fifo<SpritePixel, { MAX_SPRITES * 8 }>,
    pixel_x: u8,
    discarded: u8,
}

impl Ppu {
    pub fn new(model: Model) -> Self {
        let mut bg_palette = PaletteRam::filled(CGB_WHITE);
        // The CGB boot ROM programs background palette 0 to a grey ramp so
        // the logo it drew stays visible; games that care set their own.
        for (shade, color) in [0x7FFF, 0x56B5, 0x2D6B, 0x0000].into_iter().enumerate() {
            bg_palette.colors[shade] = color;
        }
        Self {
            vram: Box::new([0; 0x4000]),
            oam: [0; 0xA0],
            frame: Box::new([[Self::blank_color(model); WIDTH]; HEIGHT]),
            model,
            bg_palette,
            obj_palette: PaletteRam::filled(CGB_WHITE),
            hdma_request: false,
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
            window_triggered: false,
            window_active: false,
            lyc_match: true,
            stat_line: false,
            hblank_dot: OAM_SCAN_DOTS + DRAW_DOTS,
            brief_hblank: false,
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

    /// The colour of a pixel nothing is drawn over: the lightest DMG shade,
    /// white in CGB mode.
    fn blank_color(model: Model) -> u16 {
        if model.is_cgb() {
            cgb_to_rgb565(CGB_WHITE)
        } else {
            DMG_SHADES[0]
        }
    }

    /// Take the HBlank signal if a visible line has just entered mode 0.
    pub fn take_hdma_request(&mut self) -> bool {
        core::mem::take(&mut self.hdma_request)
    }

    /// Write VRAM for a DMA engine, which is not blocked by drawing.
    pub fn dma_write_vram(&mut self, address: u16, value: u8) {
        let index = (self.vram_bank as usize * 0x2000) | (address as usize & 0x1FFF);
        self.vram[index] = value;
    }

    /// Current VRAM bank, so a DMA destination can be resolved the same way.
    pub fn vram_bank(&self) -> u8 {
        self.vram_bank
    }

    /// True if the LCD is enabled; HDMA only runs HBlank transfers under it.
    pub fn lcd_enabled(&self) -> bool {
        self.enabled()
    }

    /// Reset to the post-boot state, keeping VRAM and OAM as a console reset does.
    pub fn reset(&mut self) {
        self.ly = 0;
        self.line = 0;
        self.dot = 0;
        self.window_line = 0;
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
                (self.stat & 0x78) | 0x80 | if self.lyc_match { 4 } else { 0 } | mode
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
            0xFF68 => self.bg_palette.read_index(),
            0xFF69 => self.bg_palette.read_data(),
            0xFF6A => self.obj_palette.read_index(),
            0xFF6B => self.obj_palette.read_data(),
            _ => 0xFF,
        }
    }

    pub fn write(&mut self, address: u16, value: u8, interrupts: &mut Interrupts) {
        match address {
            0xFF40 => self.write_lcdc(value, interrupts),
            0xFF41 => {
                // Bit 7 reads as 1; the low three bits are read-only.
                // DMG quirk: the write acts as $FF for one M-cycle first, so
                // any enabled-by-$FF source can raise the interrupt line.
                if !self.model.is_cgb() && self.enabled() {
                    self.stat = 0x78;
                    self.evaluate_stat(interrupts);
                }
                self.stat = value & 0x78;
                self.evaluate_stat(interrupts);
            }
            0xFF42 => self.scy = value,
            0xFF43 => self.scx = value,
            0xFF45 => {
                self.lyc = value;
                if self.enabled() {
                    self.compare_lyc(interrupts);
                }
            }
            0xFF47 => self.bgp = value,
            0xFF48 => self.obp[0] = value,
            0xFF49 => self.obp[1] = value,
            0xFF4A => {
                self.wy = value;
                // The window trigger is checked continuously, not only at
                // the line start, so a mid-line WY write can open it.
                if self.enabled() && self.lcdc & LCDC_WIN_ENABLE != 0 && self.wy == self.ly {
                    self.window_triggered = true;
                }
            }
            0xFF4B => self.wx = value,
            0xFF4F if self.model.is_cgb() => self.vram_bank = value & 1,
            0xFF68 if self.model.is_cgb() => self.bg_palette.write_index(value),
            0xFF69 if self.model.is_cgb() => self.bg_palette.write_data(value),
            0xFF6A if self.model.is_cgb() => self.obj_palette.write_index(value),
            0xFF6B if self.model.is_cgb() => self.obj_palette.write_data(value),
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
                // The comparison clock restarts against line 0.
                self.compare_lyc(interrupts);
                // The first line is cut short: 80 dots of mode 0, then line 1.
                self.reset_line();
                self.mode = Mode::Hblank;
                self.evaluate_stat(interrupts);
                self.brief_hblank = true;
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
        self.window_triggered = false;
        self.stat_line = false;
        self.brief_hblank = false;
        self.bg_fifo.clear();
        self.obj_fifo.clear();
        self.frame.fill([Self::blank_color(self.model); WIDTH]);
    }

    // ----- Scheduling ---------------------------------------------------------

    /// Refresh the latched LYC comparison, re-evaluating the interrupt line.
    fn compare_lyc(&mut self, interrupts: &mut Interrupts) {
        self.lyc_match = self.lyc == self.ly;
        self.evaluate_stat(interrupts);
    }

    /// Whether the STAT interrupt line is asserted in `mode` with the enable
    /// bits in `stat`.
    fn line_high(&self, mode: Mode, stat: u8) -> bool {
        let mode_source = match mode {
            Mode::Hblank => stat & STAT_HBLANK_INT != 0,
            Mode::Vblank => stat & STAT_VBLANK_INT != 0,
            Mode::OamScan => stat & STAT_OAM_INT != 0,
            Mode::Drawing => false,
        };
        mode_source || (self.lyc_match && stat & STAT_LYC_INT != 0)
    }

    /// Track the STAT interrupt line, requesting the interrupt on a rising edge.
    fn evaluate_stat(&mut self, interrupts: &mut Interrupts) {
        let mode = self.mode;
        self.evaluate_line_as(mode, interrupts);
    }

    fn evaluate_line_as(&mut self, mode: Mode, interrupts: &mut Interrupts) {
        let high = self.enabled() && self.line_high(mode, self.stat);
        if high && !self.stat_line {
            interrupts.request(STAT);
        }
        self.stat_line = high;
    }

    /// Clear the per-line fetch state; the window's own line counter carries on.
    fn reset_line(&mut self) {
        self.bg_fifo.clear();
        self.obj_fifo.clear();
        self.sprite_count = 0;
        self.next_sprite = 0;
        self.fetch_delay = 0;
        self.tiles_pushed = 0;
        self.pixel_x = 0;
        self.discarded = 0;
        self.window_active = false;
    }

    /// Begin the line `self.line` has just become, requesting its interrupts.
    fn start_line(&mut self, interrupts: &mut Interrupts) {
        self.reset_line();
        if self.line < VISIBLE_LINES {
            self.mode = Mode::OamScan;
            self.fetch_column = self.scx >> 3;
            self.fetcher.restart(self.fetch_column);
            self.evaluate_stat(interrupts);
        } else if self.line == VISIBLE_LINES {
            // The scan for line 144 begins before the PPU notices it is in
            // VBlank, so the OAM interrupt source is asserted for a moment.
            self.mode = Mode::OamScan;
            self.evaluate_stat(interrupts);
            self.mode = Mode::Vblank;
            interrupts.request(VBLANK);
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
                self.window_triggered = true;
            }
            self.compare_lyc(interrupts);
        }
        if self.line < VISIBLE_LINES {
            self.tick_visible(interrupts);
        }
        if self.dot == DOTS_PER_LINE {
            self.dot = 0;
            self.line = (self.line + 1) % LINE_COUNT;
            if self.line == 0 {
                self.window_triggered = false;
            }
            self.start_line(interrupts);
        }
    }

    fn tick_visible(&mut self, interrupts: &mut Interrupts) {
        if self.brief_hblank {
            if self.dot == OAM_SCAN_DOTS {
                self.brief_hblank = false;
                self.dot = 0;
                self.line = 1;
                self.start_line(interrupts);
            }
            return;
        }
        if self.dot <= OAM_SCAN_DOTS {
            self.tick_oam_scan();
            return;
        }
        if self.mode == Mode::OamScan {
            // Pixel fetching begins. Lines with a scrolled tile boundary take
            // one or two M-cycles longer to draw, taken out of HBlank.
            self.mode = Mode::Drawing;
            self.evaluate_stat(interrupts);
            self.fetch_delay = DRAW_START_DELAY;
            self.hblank_dot = OAM_SCAN_DOTS
                + DRAW_DOTS
                + 4 * match self.scx % 8 {
                    5..=7 => 2,
                    1..=4 => 1,
                    _ => 0,
                };
        }
        if self.dot == self.hblank_dot {
            // The interrupt line follows the mode change one M-cycle before
            // the mode register does.
            self.evaluate_line_as(Mode::Hblank, interrupts);
        }
        if self.dot == self.hblank_dot + 1 {
            self.mode = Mode::Hblank;
            self.evaluate_stat(interrupts);
            self.hdma_request = true;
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
        if entry >= self.oam.len() / 4 {
            return;
        }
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
        if self.window_triggered && !self.window_active && self.fetched_x() >= window_start {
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
        if self.next_sprite >= self.sprite_count {
            return;
        }
        let due =
            (self.sprites[self.next_sprite].x as i16 - 8) <= self.pixel_x as i16 + SPRITE_LOOKAHEAD;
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
        if self.model.is_cgb() {
            let shade = if self.lcdc & LCDC_BG_ENABLE == 0 {
                0
            } else {
                pixel.shade
            };
            return cgb_to_rgb565(self.bg_palette.color(pixel.palette, shade));
        }
        let shade = if self.lcdc & LCDC_BG_ENABLE == 0 {
            0
        } else {
            (self.bgp >> (pixel.shade * 2)) & 3
        };
        DMG_SHADES[shade as usize]
    }

    fn sprite_color(&self, pixel: SpritePixel) -> u16 {
        if self.model.is_cgb() {
            return cgb_to_rgb565(self.obj_palette.color(pixel.palette, pixel.shade));
        }
        let shade = (self.obp[pixel.palette as usize] >> (pixel.shade * 2)) & 3;
        DMG_SHADES[shade as usize]
    }
}

impl PaletteRam {
    const STATE_BYTES: usize = PALETTE_ENTRIES * u16::SIZE + u8::SIZE;

    fn save(&self, writer: &mut Writer<'_>) {
        writer.put(self.colors);
        writer.put(self.index);
    }

    fn load(&mut self, reader: &mut Reader<'_>) -> Result<(), StateError> {
        self.colors = reader.get()?;
        self.index = reader.get()?;
        Ok(())
    }
}

impl Ppu {
    /// Fixed size of the save-state section: memories, registers, and the
    /// in-flight line (fetchers, FIFOs, sprite list).
    pub const STATE_BYTES: usize = 0x4000
        + 0xA0
        + WIDTH * HEIGHT * u16::SIZE
        + Model::SIZE
        + 2 * PaletteRam::STATE_BYTES
        + 13 * u8::SIZE
        + u16::SIZE
        + Mode::SIZE
        + 7 * u8::SIZE
        + u16::SIZE
        + MAX_SPRITES * Sprite::SIZE
        + 2 * u8::SIZE
        + SpriteFetcher::STATE_BYTES
        + Fetcher::STATE_BYTES
        + 4 * u8::SIZE
        + u16::SIZE
        + Fifo::<render::BgPixel>::STATE_BYTES
        + Fifo::<SpritePixel, { MAX_SPRITES * 8 }>::STATE_BYTES
        + 2 * u8::SIZE;

    pub fn save(&self, writer: &mut Writer<'_>) {
        writer.put_slice(&self.vram[..]);
        writer.put_slice(&self.oam);
        for row in &self.frame[..] {
            for pixel in row {
                writer.put(*pixel);
            }
        }
        writer.put(self.model);
        self.bg_palette.save(writer);
        self.obj_palette.save(writer);
        writer.put(self.hdma_request);
        for register in [
            self.lcdc,
            self.stat,
            self.scy,
            self.scx,
            self.ly,
            self.lyc,
            self.bgp,
            self.obp[0],
            self.obp[1],
            self.wy,
            self.wx,
            self.vram_bank,
            self.line,
        ] {
            writer.put(register);
        }
        writer.put(self.dot);
        writer.put(self.mode);
        writer.put(self.window_line);
        for flag in [
            self.window_triggered,
            self.window_active,
            self.lyc_match,
            self.stat_line,
            self.brief_hblank,
        ] {
            writer.put(flag);
        }
        writer.put(self.hblank_dot);
        for sprite in &self.sprites {
            writer.put(*sprite);
        }
        writer.put(self.sprite_count as u8);
        writer.put(self.next_sprite as u8);
        self.sprite_fetcher.save(writer);
        self.fetcher.save(writer);
        for byte in [
            self.fetch_column,
            self.tiles_pushed,
            self.pixel_x,
            self.discarded,
        ] {
            writer.put(byte);
        }
        writer.put(self.fetch_delay);
        self.bg_fifo.save(writer);
        self.obj_fifo.save(writer);
    }

    pub fn load(&mut self, reader: &mut Reader<'_>) -> Result<(), StateError> {
        self.vram.copy_from_slice(reader.get_slice(0x4000)?);
        self.oam.copy_from_slice(reader.get_slice(0xA0)?);
        for row in &mut self.frame[..] {
            for pixel in row {
                *pixel = reader.get()?;
            }
        }
        self.model = reader.get()?;
        self.bg_palette.load(reader)?;
        self.obj_palette.load(reader)?;
        self.hdma_request = reader.get()?;
        self.lcdc = reader.get()?;
        self.stat = reader.get()?;
        self.scy = reader.get()?;
        self.scx = reader.get()?;
        self.ly = reader.get()?;
        self.lyc = reader.get()?;
        self.bgp = reader.get()?;
        self.obp[0] = reader.get()?;
        self.obp[1] = reader.get()?;
        self.wy = reader.get()?;
        self.wx = reader.get()?;
        self.vram_bank = reader.get()?;
        self.line = reader.get()?;
        self.dot = reader.get()?;
        self.mode = reader.get()?;
        self.window_line = reader.get()?;
        self.window_triggered = reader.get()?;
        self.window_active = reader.get()?;
        self.lyc_match = reader.get()?;
        self.stat_line = reader.get()?;
        self.brief_hblank = reader.get()?;
        self.hblank_dot = reader.get()?;
        for sprite in &mut self.sprites {
            *sprite = reader.get()?;
        }
        let sprite_count = reader.get::<u8>()? as usize;
        let next_sprite = reader.get::<u8>()? as usize;
        self.sprite_fetcher.load(reader)?;
        self.fetcher.load(reader)?;
        self.fetch_column = reader.get()?;
        self.tiles_pushed = reader.get()?;
        self.pixel_x = reader.get()?;
        self.discarded = reader.get()?;
        self.fetch_delay = reader.get()?;
        self.bg_fifo.load(reader)?;
        self.obj_fifo.load(reader)?;
        if sprite_count > MAX_SPRITES || next_sprite > MAX_SPRITES {
            return Err(StateError::Corrupt);
        }
        self.sprite_count = sprite_count;
        self.next_sprite = next_sprite;
        Ok(())
    }
}

impl crate::state::StateValue for Mode {
    const SIZE: usize = 1;
    fn write(&self, writer: &mut crate::state::Writer<'_>) {
        writer.put(self.bits());
    }
    fn read(reader: &mut crate::state::Reader<'_>) -> Result<Self, crate::state::StateError> {
        match reader.get::<u8>()? {
            0 => Ok(Self::Hblank),
            1 => Ok(Self::Vblank),
            2 => Ok(Self::OamScan),
            3 => Ok(Self::Drawing),
            _ => Err(crate::state::StateError::Corrupt),
        }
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
        ppu.lyc_match = true;
        ppu.mode = Mode::Drawing;
        assert_eq!(ppu.read(0xFF41), 0x80 | 0x78 | 0x04 | 0x03);
        ppu.write(0xFF40, 0x00, &mut Interrupts::default());
        assert_eq!(ppu.read(0xFF41) & 0x03, 0, "mode reads 0 with the LCD off");
        assert_eq!(
            ppu.read(0xFF41) & 0x04,
            0x04,
            "the LYC flag is frozen, not recomputed"
        );
    }

    #[test]
    fn vblank_interrupt_is_requested_as_line_144_begins() {
        let mut ppu = Ppu::new(Model::Dmg);
        let mut interrupts = Interrupts::default();
        // Walk to the end of line 143 in one-dot steps.
        for _ in 0..144 * DOTS_PER_LINE as u32 - 1 {
            ppu.tick(&mut interrupts);
        }
        assert_eq!(interrupts.flagged & VBLANK, 0);
        ppu.tick(&mut interrupts);
        assert_eq!(interrupts.flagged & VBLANK, VBLANK, "at the line boundary");
        assert_eq!(
            ppu.read(0xFF44),
            143,
            "LY still shows the old line until dot 4"
        );
        for _ in 0..LY_UPDATE_DOT {
            ppu.tick(&mut interrupts);
        }
        assert_eq!(ppu.read(0xFF44), 144);
    }

    #[test]
    fn mode_interrupts_are_requested_at_their_transitions() {
        let mut ppu = Ppu::new(Model::Dmg);
        ppu.stat = 0x28; // HBlank and OAM interrupts
        let mut interrupts = Interrupts::default();
        for _ in 0..DOTS_PER_LINE {
            ppu.tick(&mut interrupts);
        }
        // Line 1 begins after exactly one line of dots: OAM interrupt.
        assert_eq!(ppu.read(0xFF44), 0, "LY lags the line counter by 4 dots");
        assert_eq!(ppu.read(0xFF41) & 0x03, 2);
        assert_eq!(
            interrupts.flagged & STAT,
            STAT,
            "OAM interrupt at the line start"
        );

        interrupts.flagged = 0;
        for _ in 0..OAM_SCAN_DOTS {
            ppu.tick(&mut interrupts);
        }
        assert_eq!(
            ppu.read(0xFF41) & 0x03,
            2,
            "mode 2 is readable through dot 80"
        );
        assert!(ppu.oam_blocked());
        ppu.tick(&mut interrupts);
        assert_eq!(ppu.read(0xFF41) & 0x03, 3, "mode 3 from dot 81");
        assert!(ppu.vram_blocked());
        assert_eq!(interrupts.flagged & STAT, 0);

        for _ in 0..DRAW_DOTS - 1 {
            ppu.tick(&mut interrupts);
        }
        assert_eq!(
            interrupts.flagged & STAT,
            STAT,
            "HBlank interrupt requested at dot 252"
        );
        assert_eq!(ppu.read(0xFF41) & 0x03, 3, "but mode 3 is still readable");
        assert!(ppu.vram_blocked());
        ppu.tick(&mut interrupts);
        assert_eq!(ppu.read(0xFF41) & 0x03, 0, "mode 0 from dot 253");
        assert!(!ppu.vram_blocked());
        assert!(!ppu.oam_blocked());
    }

    #[test]
    fn a_scrolled_tile_boundary_lengthens_mode_3() {
        let mut ppu = Ppu::new(Model::Dmg);
        ppu.scx = 5;
        ppu.stat = STAT_HBLANK_INT;
        let mut interrupts = Interrupts::default();
        for _ in 0..DOTS_PER_LINE {
            ppu.tick(&mut interrupts);
        }
        interrupts.flagged = 0;
        for _ in 0..OAM_SCAN_DOTS + DRAW_DOTS {
            ppu.tick(&mut interrupts);
        }
        assert_eq!(ppu.read(0xFF41) & 0x03, 3, "still drawing at dot 252");
        assert_eq!(interrupts.flagged & STAT, 0, "not requested at dot 252");
        for _ in 0..8 {
            ppu.tick(&mut interrupts);
        }
        assert_eq!(
            interrupts.flagged & STAT,
            STAT,
            "requested at dot 260 instead"
        );
        assert_eq!(ppu.read(0xFF41) & 0x03, 3);
        ppu.tick(&mut interrupts);
        assert_eq!(ppu.read(0xFF41) & 0x03, 0, "mode 0 from dot 261");
    }

    #[test]
    fn enabling_the_lcd_runs_a_short_mode_0_before_line_1() {
        let mut ppu = Ppu::new(Model::Dmg);
        let mut interrupts = Interrupts::default();
        ppu.write(0xFF40, 0x80, &mut Interrupts::default());
        ppu.write(0xFF40, 0x00, &mut interrupts);
        ppu.stat = 0x20;
        interrupts.flagged = 0;
        ppu.write(0xFF40, 0x80, &mut interrupts);
        assert_eq!(ppu.read(0xFF41) & 0x03, 0, "mode 0 first");
        for _ in 0..OAM_SCAN_DOTS - 1 {
            ppu.tick(&mut interrupts);
        }
        assert_eq!(
            interrupts.flagged & STAT,
            0,
            "no OAM interrupt when the LCD turns on"
        );
        assert_eq!(ppu.read(0xFF41) & 0x03, 0);
        ppu.tick(&mut interrupts);
        assert_eq!(
            interrupts.flagged & STAT,
            STAT,
            "line 1's OAM scan starts at dot 80"
        );
        assert_eq!(ppu.line, 1);
        assert_eq!(ppu.read(0xFF41) & 0x03, 2);
    }

    #[test]
    fn stat_interrupts_are_counted_per_frame_by_source() {
        // The OAM source also fires once at the start of VBlank.
        for (stat, expected) in [
            (STAT_OAM_INT, 145),
            (STAT_HBLANK_INT, 144),
            (STAT_VBLANK_INT, 1),
        ] {
            let mut ppu = Ppu::new(Model::Dmg);
            ppu.stat = stat;
            let mut interrupts = Interrupts::default();
            let frame = DOTS_PER_LINE as u32 * LINE_COUNT as u32;
            // Stop one dot short of line 0 so the counted frame opens with it.
            for _ in 0..frame - 1 {
                ppu.tick(&mut interrupts);
            }
            interrupts.flagged = 0;
            let mut requests = 0;
            for _ in 0..frame {
                ppu.tick(&mut interrupts);
                if interrupts.flagged & STAT != 0 {
                    requests += 1;
                    interrupts.flagged &= !STAT;
                }
            }
            assert_eq!(
                requests, expected,
                "one request per edge for source {stat:#04x}"
            );
        }
    }

    #[test]
    fn a_stat_line_that_stays_high_blocks_further_interrupts() {
        // All sources on during VBlank: the line stays high, so the line-0 OAM
        // interrupt that would otherwise follow is blocked.
        let mut ppu = Ppu::new(Model::Dmg);
        ppu.stat = STAT_VBLANK_INT | STAT_OAM_INT;
        let mut interrupts = Interrupts::default();
        for _ in 0..DOTS_PER_LINE as u32 * VISIBLE_LINES as u32 - 1 {
            ppu.tick(&mut interrupts);
        }
        interrupts.flagged = 0;
        ppu.tick(&mut interrupts);
        assert_eq!(
            interrupts.flagged & STAT,
            STAT,
            "one request as line 144 begins"
        );
        interrupts.flagged = 0;
        for _ in 0..DOTS_PER_LINE as u32 * 10 {
            ppu.tick(&mut interrupts);
        }
        assert_eq!(ppu.line, 0);
        assert_eq!(interrupts.flagged & STAT, 0, "no new edge at line 0");
    }

    #[test]
    fn a_stat_write_during_vblank_raises_the_line_once() {
        let mut ppu = Ppu::new(Model::Dmg);
        let mut interrupts = Interrupts::default();
        for _ in 0..DOTS_PER_LINE as u32 * 146 {
            ppu.tick(&mut interrupts);
        }
        ppu.write(0xFF41, 0x10, &mut interrupts);
        assert_eq!(
            interrupts.flagged & STAT,
            STAT,
            "enabling the VBlank source in VBlank"
        );
        interrupts.flagged = 0;
        ppu.write(0xFF41, 0x78, &mut interrupts);
        assert_eq!(interrupts.flagged & STAT, 0, "the line was already high");
    }

    #[test]
    fn a_sprite_is_drawn_only_on_the_lines_it_covers() {
        let mut ppu = Ppu::new(Model::Dmg);
        ppu.write(0xFF40, 0x93, &mut Interrupts::default());
        ppu.oam[0..4].copy_from_slice(&[21, 24, 1, 0]); // lines 5-12, x = 16
        ppu.vram[0x10..0x20].fill(0xFF); // tile 1: colour 3 everywhere
        let mut interrupts = Interrupts::default();
        for _ in 0..DOTS_PER_LINE as u32 * 14 {
            ppu.tick(&mut interrupts);
        }
        for line in 0..14 {
            let drawn = ppu.frame[line][16..24].iter().all(|&c| c == DMG_SHADES[3]);
            assert_eq!(drawn, (5..=12).contains(&line), "line {line}");
            assert!(
                ppu.frame[line][..16].iter().all(|&c| c == DMG_SHADES[0]),
                "background is untouched on line {line}"
            );
        }
    }

    #[test]
    fn the_window_stays_open_from_wy_to_the_end_of_the_frame() {
        let mut ppu = Ppu::new(Model::Dmg);
        ppu.write(0xFF40, 0xF1, &mut Interrupts::default()); // window on, map at $9C00
        ppu.write(0xFF4A, 3, &mut Interrupts::default()); // WY = 3
        ppu.write(0xFF4B, 7, &mut Interrupts::default()); // WX = 7: column 0
        ppu.vram[0x10..0x20].fill(0xFF); // tile 1: colour 3 everywhere
        ppu.vram[0x1C00..0x2000].fill(1); // the whole window map is tile 1
        let mut interrupts = Interrupts::default();
        for _ in 0..DOTS_PER_LINE as u32 * VISIBLE_LINES as u32 {
            ppu.tick(&mut interrupts);
        }
        for line in 0..VISIBLE_LINES as usize {
            let expected = if line >= 3 {
                DMG_SHADES[3]
            } else {
                DMG_SHADES[0]
            };
            assert_eq!(ppu.frame[line][0], expected, "line {line}");
            assert_eq!(ppu.frame[line][159], expected, "line {line}, last column");
        }
    }

    #[test]
    fn turning_the_lcd_off_clears_the_frame_and_parks_ly() {
        let mut ppu = Ppu::new(Model::Dmg);
        let mut interrupts = Interrupts::default();
        ppu.frame[10][10] = 0x1234;
        ppu.line = 50;
        ppu.ly = 50;
        ppu.lyc_match = true;
        ppu.write(0xFF40, 0x11, &mut interrupts);
        assert_eq!(ppu.read(0xFF44), 0);
        assert_eq!(ppu.frame[10][10], DMG_SHADES[0]);
        assert_eq!(ppu.read(0xFF41) & 0x03, 0);
    }
}
