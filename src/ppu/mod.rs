//! LCD controller. [`Ppu::advance`] batches unobserved spans; [`Ppu::tick`]
//! resolves one base-clock dot. Each of the 144 visible lines scans OAM,
//! fetches tiles into FIFOs and mixes sprites over the background.
//!
//! The renderer, the mode reported by STAT and the gates on memory access
//! need not change on the same dot. Keep them separate: a CPU poll or DMA
//! transfer can observe a boundary before the pixel pipeline drains.

pub(crate) mod palette;
mod registers;
mod render;
mod snapshot;
mod timing;

use crate::clock::{CpuTicks, Dots};
use crate::interrupt::{Interrupts, STAT, VBLANK};
use crate::model::Model;
use crate::state::{Reader, StateError, StateValue, Writer};
pub(crate) use render::TILE_PIXELS;
use render::{Fetcher, Fifo, OAM_X_OFFSET, Sprite, SpriteFetcher, SpritePixel, TileLayout};

/// Pixels per row in [`GameBoy::frame`](crate::GameBoy::frame).
pub const WIDTH: usize = 160;
/// Visible rows per frame, excluding the vertical blanking interval.
pub const HEIGHT: usize = 144;
pub const DOTS_PER_LINE: u16 = 456;
pub const VISIBLE_LINES: u8 = 144;
pub const LINE_COUNT: u8 = 154;

/// The last OAM entry is scanned on dot 80. Bus locks can change earlier.
const OAM_SCAN_DOTS: u16 = 80;
const OAM_ENTRY_DOTS: u16 = 2;
const OAM_ENTRY_BYTES: usize = 4;
const OAM_Y_OFFSET: u8 = 16;
const NORMAL_IRQ_LEAD_DOTS: u16 = CpuTicks::M_CYCLE.dots_ceil(false).0 as u16;
const DOUBLE_IRQ_LEAD_DOTS: u16 = CpuTicks::M_CYCLE.dots_ceil(true).0 as u16;
/// Sprite and CGB fine-scroll penalties are quantized in base dots.
const HBLANK_DELAY_QUANTUM: u16 = 4;
const MAX_SPRITE_WAIT_DOTS: u8 = 5;
/// Nominal drawing duration, before scroll, window and sprite stalls.
const DRAW_DOTS: u16 = 172;
const LINE_153_LYC_RESET_DOT: u16 = 8;
/// On DMG the mixer sees pixel zero at dot 92: 80 dots of OAM scan,
/// four startup dots and one eight-dot tile. A BGP write on that dot
/// affects the next pixel (Gambatte M3Start and dmgBgPaletteChange).
const DMG_DRAW_START_DELAY: u16 = 4;
const CGB_DRAW_START_DELAY: u16 = 5;
const MAP_COLUMNS: u8 = 32;
/// The first window tile needs only the three two-dot VRAM reads.
const WINDOW_FETCH_DOTS: u16 = 6;
/// WX encodes the left edge plus seven pixels, unrelated to fine scrolling.
const WX_OFFSET: u8 = 7;
/// Tiles fetched per line: 20 visible plus the partial first and last.
const LINE_TILES: u8 = (WIDTH / TILE_PIXELS + 1) as u8;
/// Dot at which the renderer latches the line for window triggering.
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

/// Gambatte's internal GB - DMG palette (gbcpalettes.h, gbdmg).
pub const DMG_SHADES: [u16; 4] = palette::DEFAULT[0];

/// Byte addresses per CGB palette RAM: eight palettes of four 16-bit words.
const PALETTE_ENTRIES: usize = 64;
/// CGB white, as palette RAM stores it (five bits per channel).
const CGB_WHITE: u16 = 0x7FFF;

/// One of the CGB palette RAMs, addressed through an index register with an
/// optional auto-increment. Each entry is a 15-bit colour written a byte at
/// a time: low byte at even indices, high byte at odd ones. The CPU
/// can read back bit 15 even though the mixer ignores it.
#[derive(Clone, Debug)]
struct PaletteRam {
    colors: [u16; PALETTE_ENTRIES],
    rgb565: [u16; PALETTE_ENTRIES / 2],
    /// Index register ($FF68 / $FF6A): bit 7 auto-increments, bits 5-0 select.
    index: u8,
}

impl PaletteRam {
    fn filled(color: u16) -> Self {
        Self {
            colors: [color; PALETTE_ENTRIES],
            rgb565: [cgb_to_rgb565(color); PALETTE_ENTRIES / 2],
            index: 0,
        }
    }

    fn set_color(&mut self, slot: usize, word: u16) {
        self.colors[2 * slot] = word;
        self.rgb565[slot] = cgb_to_rgb565(word);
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
            (self.colors[index - 1] >> 8) as u8
        }
    }

    fn write_data(&mut self, value: u8) {
        let index = self.index as usize & 0x3F;
        let even = index & !1;
        let word = if index & 1 == 0 {
            (self.colors[even] & 0xFF00) | value as u16
        } else {
            (self.colors[even] & 0x00FF) | (value as u16) << 8
        };
        self.colors[even] = word;
        self.rgb565[even >> 1] = cgb_to_rgb565(word);
        if self.index & 0x80 != 0 {
            self.index = (self.index & 0xC0) | (self.index.wrapping_add(1) & 0x3F);
        }
    }

    #[inline(always)]
    fn rgb565(&self, palette: u8, shade: u8) -> u16 {
        self.rgb565[((palette as usize & 7) << 2) | (shade as usize & 3)]
    }

    #[inline(always)]
    fn rgb565_table(&self) -> &[u16; PALETTE_ENTRIES / 2] {
        &self.rgb565
    }
}

/// Gambatte's uncorrected RGB565 output leaves green's low bit clear.
pub const fn cgb_to_rgb565(color: u16) -> u16 {
    let red = color & 0x1F;
    let green = color >> 5 & 0x1F;
    let blue = color >> 10 & 0x1F;
    red << 11 | green << 6 | blue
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
    #[cfg(feature = "stats")]
    pub(crate) work: crate::stats::LcdWork,
    pub vram: Box<[u8; 0x4000]>,
    pub oam: [u8; 0xA0],
    /// Derived per-scanline bitmask of OAM entries (bits 0..40) overlapping
    /// each visible line. Rebuilt lazily when OAM Y bytes or sprite height change.
    oam_line_mask: Box<[u64; HEIGHT]>,
    oam_mask_dirty: bool,
    oam_mask_8x16: bool,
    /// Derived per-scanline CGB sprite composite cache for already-fetched
    /// sprites in `obj_fifo`: `0` = transparent, else
    /// `(oam_index << 8) | (behind_bg << 7) | ((palette & 7) << 2) | shade`.
    cgb_obj_line: [u16; WIDTH],
    cgb_obj_synced: u8,
    frame: Box<[[u16; WIDTH]; HEIGHT]>,
    /// Preserve the source (BGP, OBP0 or OBP1) and mapped shade of
    /// each DMG pixel. They cannot be recovered from RGB after a swap.
    dmg_pixels: Option<Box<[[u8; WIDTH]; HEIGHT]>>,
    dmg_palette: palette::Palette,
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
    /// The bus applies LCDC at the end of its M-cycle. Line interrupts
    /// see the start of that cycle, even after a later speed switch.
    irq_lead: u16,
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
    /// Nominal end of drawing. The renderer, STAT request and readable
    /// mode use distinct edges relative to this dot.
    hblank_dot: u16,
    /// LCD enable replaces the first OAM scan with mode 0.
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
    obj_fifo: Fifo<SpritePixel, { MAX_SPRITES * TILE_PIXELS }>,
    pixel_x: u8,
    discarded: u8,
}

impl Ppu {
    pub fn new(model: Model) -> Self {
        let blank = if model.is_cgb() {
            cgb_to_rgb565(CGB_WHITE)
        } else {
            DMG_SHADES[0]
        };
        Self {
            #[cfg(feature = "stats")]
            work: Default::default(),
            vram: Box::new([0; 0x4000]),
            oam: [0; 0xA0],
            oam_line_mask: Box::new([0; HEIGHT]),
            oam_mask_dirty: true,
            oam_mask_8x16: false,
            cgb_obj_line: [0; WIDTH],
            cgb_obj_synced: 0,
            frame: crate::boxed_fill([blank; WIDTH]),
            dmg_pixels: (!model.is_cgb()).then(|| crate::boxed_fill([0; WIDTH])),
            dmg_palette: palette::DEFAULT,
            model,
            bg_palette: PaletteRam::filled(CGB_WHITE),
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
            irq_lead: NORMAL_IRQ_LEAD_DOTS,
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

    pub fn frame(&self) -> &[[u16; WIDTH]; HEIGHT] {
        &self.frame
    }

    pub(crate) fn dmg_palette(&self) -> palette::Palette {
        self.dmg_palette
    }

    pub(crate) fn set_dmg_palette(&mut self, palette: palette::Palette) {
        if self.dmg_palette == palette {
            return;
        }
        self.dmg_palette = palette;
        // Include partially drawn and duplicate frames; do not advance the guest.
        if let Some(indices) = &self.dmg_pixels {
            for (rgb, &index) in self
                .frame
                .as_flattened_mut()
                .iter_mut()
                .zip(indices.as_flattened())
            {
                *rgb = palette.as_flattened()[usize::from(index)];
            }
        }
    }

    /// Take the HBlank signal if a visible line has just entered mode 0.
    pub fn take_hdma_request(&mut self) -> bool {
        core::mem::take(&mut self.hdma_request)
    }

    /// A 32-dot DMA block cannot reach drawing on the next line. By the
    /// time it can reach HBlank, drawing timing is latched.
    fn dma_write_blocked(&self, offset: u16) -> bool {
        if !self.enabled() || self.line >= VISIBLE_LINES {
            return false;
        }
        let dot = self.dot + offset;
        if dot < OAM_SCAN_DOTS - self.irq_lead {
            return false;
        }
        if self.mode == Mode::OamScan || self.brief_hblank {
            return true;
        }
        dot < self.cgb_vram_open_dot()
    }

    fn cgb_vram_open_dot(&self) -> u16 {
        // The VRAM gate follows fine scroll, not the rounded STAT deadline.
        let fine = u16::from(self.scx & 7);
        let rounded = fine.next_multiple_of(HBLANK_DELAY_QUANTUM);
        // LCD restart shortens the first line by one dot. DMA samples
        // every two dots. On an empty line Gambatte accepts bytes again
        // at dot 246 (normal) or 250 (double), before the STAT change.
        let lead = if self.irq_lead == NORMAL_IRQ_LEAD_DOTS {
            7
        } else {
            2
        };
        // The interrupt schedule rounds object stalls down. STAT sees
        // their remaining dots combined with the window and scroll delays.
        let remainder = self.sprite_fetch_dots() % HBLANK_DELAY_QUANTUM;
        (self.hblank_dot.next_multiple_of(2) + fine + remainder).saturating_sub(lead + rounded)
    }

    pub fn dma_write_vram(&mut self, address: u16, value: u8, offset: u16) {
        if self.dma_write_blocked(offset) {
            return;
        }
        let index = (self.vram_bank as usize * 0x2000) | (address as usize & 0x1FFF);
        self.vram[index] = value;
    }

    /// True if the LCD is enabled; HDMA only runs HBlank transfers under it.
    pub fn lcd_enabled(&self) -> bool {
        self.enabled()
    }

    /// Gambatte's post-boot LCD phase (initstate.cpp, videoCycles). The
    /// entry point is in VBlank, not at the start of visible line zero.
    pub(crate) fn post_boot(model: Model) -> Self {
        let mut ppu = Self::new(model);
        crate::post_boot::video_ram(&mut ppu.vram, model);
        if model.is_cgb() {
            ppu.obp = [0; 2];
            ppu.bg_palette.write_index(0xc0);
            for (i, pair) in crate::post_boot::CGB_OBJECTS
                .as_chunks::<2>()
                .0
                .iter()
                .enumerate()
            {
                ppu.obj_palette.set_color(i, u16::from_le_bytes(*pair));
            }
            ppu.obj_palette.write_index(0xc1);
        } else {
            ppu.oam = crate::post_boot::DMG_OAM;
        }
        // Gambatte reads at the start of the M-cycle (cpu.cpp READ),
        // our bus advances four dots before the first access instead.
        (ppu.line, ppu.dot) = crate::post_boot::lcd_position(model);
        ppu.dot -= ppu.irq_lead;
        ppu.ly = if ppu.line == LINE_COUNT - 1 {
            0
        } else {
            ppu.line
        };
        ppu.mode = Mode::Vblank;
        ppu.lyc_match = ppu.ly == ppu.lyc;
        ppu
    }

    pub fn reset(&mut self) {
        let palette = self.dmg_palette;
        *self = Self::post_boot(self.model);
        self.set_dmg_palette(palette);
    }

    // On line 153 the comparator sees LY=0 before the line ends.
    fn lyc_zero_dot(&self) -> u16 {
        LINE_153_LYC_RESET_DOT - self.irq_lead
    }

    fn enabled(&self) -> bool {
        self.lcdc & LCDC_LCD_ENABLE != 0
    }

    // ----- Scheduling ---------------------------------------------------------

    /// Refresh the latched LYC comparison, re-evaluating the interrupt line.
    fn compare_lyc(&mut self, interrupts: &mut Interrupts) {
        self.latch_lyc();
        self.evaluate_stat(interrupts);
    }

    fn latch_lyc(&mut self) {
        // The coincidence interrupt follows the line clock, not the
        // renderer's delayed LY latch. Line 153 compares as zero after
        // eight dots. Adapted from Gambatte video/lyc_irq.cpp,
        // Copyright (C) 2007 by sinamas, GPL-2.0-only.
        let next_line = self.in_line_lead();
        let line = if self.line == LINE_COUNT - 1 && self.dot >= self.lyc_zero_dot() {
            0
        } else {
            self.line + u8::from(next_line)
        };
        self.lyc_match = self.lyc == line;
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
        // A register write in the lead interval must not drop an
        // already-high source and synthesize another rising edge.
        let source = if self.in_line_lead() {
            if self.line < VISIBLE_LINES - 1 || self.line == LINE_COUNT - 1 {
                Mode::OamScan
            } else {
                Mode::Vblank
            }
        } else if self.mode == Mode::Drawing
            && self.dot >= self.hblank_irq_dot()
            && !self.window_pending()
        {
            Mode::Hblank
        } else {
            self.mode
        };
        self.evaluate_line_as(source, interrupts);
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
        self.cgb_obj_synced = 0;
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
            self.evaluate_stat(interrupts);
        } else if self.line == VISIBLE_LINES {
            self.mode = Mode::Vblank;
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
        }
        if self.line == LINE_COUNT - 1 && self.dot == self.lyc_zero_dot() {
            self.compare_lyc(interrupts);
        }
        // Both ends of VBlank lead the readable mode by the LCDC
        // write cycle. Keep the line-144 OAM pulse with mode 1 and
        // VBlank (Mooneye vblank_stat_intr-GS and intr_1_2_timing-GS).
        if self.dot == DOTS_PER_LINE - self.irq_lead {
            self.latch_lyc();
            // A new match can raise STAT now. When a match ends, let
            // the incoming mode evaluate the combined line: coincidence
            // blocks an adjacent OAM interrupt (video.cpp doMode2IrqEvent).
            // Within VBlank there is no mode change to do that for us.
            if self.lyc_match || self.line >= VISIBLE_LINES {
                self.evaluate_stat(interrupts);
            }
            if self.line == VISIBLE_LINES - 1 {
                if self.stat & STAT_OAM_INT != 0 {
                    self.evaluate_line_as(Mode::OamScan, interrupts);
                }
                interrupts.request(VBLANK);
                self.evaluate_line_as(Mode::Vblank, interrupts);
            } else if self.line == LINE_COUNT - 1 || self.line < VISIBLE_LINES {
                // The OAM source leads the readable mode on both models.
                // Only CGB spends an extra M-cycle waking from HALT.
                self.evaluate_line_as(Mode::OamScan, interrupts);
            }
        }
        if self.line < VISIBLE_LINES {
            self.tick_visible(interrupts);
        }
        if self.dot == DOTS_PER_LINE {
            self.dot = 0;
            self.line = (self.line + 1) % LINE_COUNT;
            if self.line == 0 {
                self.window_line = 0;
                self.window_triggered = false;
            }
            self.start_line(interrupts);
        }
    }

    fn hblank_irq_dot(&self) -> u16 {
        if self.model.is_cgb() {
            self.hblank_dot
        } else {
            self.hblank_dot.saturating_sub(self.irq_lead)
        }
    }

    fn draw_start_delay(&self) -> u16 {
        if self.model.is_cgb() {
            CGB_DRAW_START_DELAY
        } else {
            DMG_DRAW_START_DELAY
        }
    }

    #[inline]
    fn tick_visible(&mut self, interrupts: &mut Interrupts) {
        if self.brief_hblank {
            if self.dot < OAM_SCAN_DOTS {
                return;
            }
        } else if self.dot <= OAM_SCAN_DOTS {
            self.tick_oam_scan();
            return;
        }
        if self.mode == Mode::OamScan || self.brief_hblank {
            let first_line = self.brief_hblank;
            self.brief_hblank = false;
            self.mode = Mode::Drawing;
            self.evaluate_stat(interrupts);
            self.fetch_column = self.scx / TILE_PIXELS as u8;
            self.fetcher.restart(self.fetch_column);
            self.fetch_delay = self.draw_start_delay();
            // Selection is in OAM order; fetches are in screen order.
            self.sprites[..self.sprite_count].sort_unstable_by_key(|s| (s.x, s.index));
            // Keep DMG fine scroll in dots: quantizing before applying
            // the STAT lead moves polling loops by an entire M-cycle.
            let fine_scroll = u16::from(self.scx % TILE_PIXELS as u8);
            let scroll_delay = if self.model.is_cgb() {
                fine_scroll.next_multiple_of(HBLANK_DELAY_QUANTUM)
            } else {
                fine_scroll
            };
            self.hblank_dot = OAM_SCAN_DOTS + DRAW_DOTS + scroll_delay + self.sprite_delay()
                - u16::from(self.model.is_cgb() && first_line);
        }
        if self.dot == self.hblank_irq_dot() && !self.window_pending() {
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
            self.fetch_background(false);
        }
        self.tick_sprite_fetcher();
        self.tick_pixel_output();
    }

    /// Like Gambatte's addSpriteCycles, charge six dots per fetch plus a
    /// wait for the background fetcher once per tile. The leftmost sprite
    /// has the longest wait, regardless of OAM order. X=0 still fetches.
    fn sprite_delay(&self) -> u16 {
        let dots = self.sprite_fetch_dots();
        dots - dots % HBLANK_DELAY_QUANTUM
    }

    fn sprite_fetch_dots(&self) -> u16 {
        if self.sprite_count == 0 {
            return 0;
        }
        let mut waits = [0; LINE_TILES as usize + 1];
        let mut dots = 0;
        for sprite in &self.sprites[..self.sprite_count] {
            if sprite.x as usize >= WIDTH + OAM_X_OFFSET as usize {
                continue;
            }
            let x = sprite.x + (self.scx % TILE_PIXELS as u8);
            let wait = &mut waits[usize::from(x) / TILE_PIXELS];
            *wait = (*wait).max(MAX_SPRITE_WAIT_DOTS.saturating_sub(x % TILE_PIXELS as u8));
            dots += u16::from(render::SPRITE_FETCH_DOTS);
        }
        dots + waits.into_iter().map(u16::from).sum::<u16>()
    }

    fn tick_oam_scan(&mut self) {
        // One OAM entry every two dots.
        if !self.dot.is_multiple_of(OAM_ENTRY_DOTS) || self.sprite_count == MAX_SPRITES {
            return;
        }
        self.scan_sprite(usize::from(self.dot / OAM_ENTRY_DOTS - 1));
    }

    // Gambatte's CGB fetches objects even when LCDC hides their pixels.
    fn fetches_objects(&self) -> bool {
        self.model.is_cgb() || self.lcdc & LCDC_OBJ_ENABLE != 0
    }

    fn scan_sprite(&mut self, entry: usize) {
        let [y, x, tile, attributes] = self.oam.as_chunks::<OAM_ENTRY_BYTES>().0[entry];
        let height = if self.lcdc & LCDC_OBJ_8X16 != 0 {
            16
        } else {
            8
        };
        let top = y.wrapping_sub(OAM_Y_OFFSET);
        let row = self.line.wrapping_sub(top);
        if row < height && self.fetches_objects() {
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

    #[inline(always)]
    fn fetch_background(&mut self, whole_tile: bool) {
        if self.pixel_x as usize == WIDTH {
            return;
        }
        if self.tiles_pushed >= LINE_TILES || self.sprite_fetcher.busy() {
            return;
        }
        if !whole_tile && self.fetcher.try_tick_wait(self.model.is_cgb()) {
            return;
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
        let mut tile = if whole_tile {
            Some(
                self.fetcher
                    .fetch_tile(&read, layout, map_row, tile_row, self.model.is_cgb()),
            )
        } else {
            self.fetcher
                .tick(&read, layout, map_row, tile_row, self.model.is_cgb())
        };
        if self.window_active && self.fetch_column == 0 && tile.is_none() {
            tile = self.fetcher.push_ready();
        }
        if let Some(pixels) = tile {
            self.bg_fifo.push_tile(pixels);
            self.tiles_pushed += 1;
            self.fetch_column = (self.fetch_column + 1) % MAP_COLUMNS;
            if self.tiles_pushed < LINE_TILES {
                self.fetcher.restart(self.fetch_column);
            }
        }
    }

    #[inline]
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
                self.obj_fifo.push_tile(pixels);
            }
            return;
        }
        if self.next_sprite >= self.sprite_count {
            return;
        }
        let due = (i16::from(self.sprites[self.next_sprite].x) - OAM_X_OFFSET)
            <= self.pixel_x as i16 + SPRITE_LOOKAHEAD;
        if due {
            let sprite = self.sprites[self.next_sprite];
            self.next_sprite += 1;
            self.sprite_fetcher.start(sprite, self.model.is_cgb());
        }
    }

    #[inline]
    fn sprite_at_column(&self) -> Option<SpritePixel> {
        let fetched = self.obj_fifo.len() / TILE_PIXELS;
        if fetched == 0
            || self.lcdc & LCDC_OBJ_ENABLE == 0
            || self.sprites[fetched - 1].x <= self.pixel_x
        {
            return None;
        }
        // Every completed fetch appends eight pixels, including transparent
        // ones. `sprites` is sorted ascending by X, so scanning backwards
        // stops as soon as `sprite.x <= pixel_x`.
        let screen_x = self.pixel_x + OAM_X_OFFSET as u8;
        let is_cgb = self.model.is_cgb();
        let mut best: Option<(u8, SpritePixel)> = None;
        let mut i = fetched;
        while i > 0 {
            i -= 1;
            let sprite = self.sprites[i];
            if sprite.x <= self.pixel_x {
                break;
            }
            if sprite.x > screen_x {
                continue;
            }
            let offset = usize::from(screen_x - sprite.x);
            let Some(pixel) = self.obj_fifo.get(TILE_PIXELS * i + offset) else {
                continue;
            };
            if pixel.shade == 0 {
                continue;
            }
            if !is_cgb {
                best = Some((0, pixel));
            } else if best.is_none_or(|(idx, _)| sprite.index < idx) {
                best = Some((sprite.index, pixel));
            }
        }
        best.map(|(_, pixel)| pixel)
    }

    fn discarding_fine_scroll(&self) -> bool {
        // Changing SCX after the left edge cannot discard pixels again.
        self.pixel_x == 0 && self.discarded < self.scx % TILE_PIXELS as u8
    }

    // The DMG HBlank edges can precede the last pixel. A window still
    // ahead of the beam will move both edges when the fetcher restarts.
    fn window_pending(&self) -> bool {
        !self.window_active && self.window_starts_in(self.pixel_x..=WIDTH as u8 - 1)
    }

    fn window_starts_in(&self, columns: std::ops::RangeInclusive<u8>) -> bool {
        // Moving WX behind the beam misses this line and does not advance
        // the window's row. A clipped window still starts at column zero.
        self.window_triggered
            && self.lcdc & LCDC_WIN_ENABLE != 0
            && columns.contains(&self.wx.saturating_sub(WX_OFFSET))
    }

    fn start_window(&mut self, lead: u8) {
        self.window_active = true;
        self.discarded = WX_OFFSET.saturating_sub(self.wx);
        self.hblank_dot += WINDOW_FETCH_DOTS + u16::from(self.discarded - lead);
        self.bg_fifo.clear();
        self.tiles_pushed = self.pixel_x / TILE_PIXELS as u8;
        self.fetch_column = 0;
        self.fetcher.restart(0);
    }

    #[inline]
    fn tick_pixel_output(&mut self) {
        // Don't emit a column until all objects covering it have arrived.
        let fetched = self.obj_fifo.len() / TILE_PIXELS;
        if fetched < self.sprite_count
            && self.sprites[fetched].x <= self.pixel_x + OAM_X_OFFSET as u8
        {
            return;
        }
        // Gambatte compares WX before the visible part of the line. On DMG
        // a clipped window restarts during the first fetch or fine scroll;
        // its hidden pixels consume that lead, not extra mode 3 dots.
        if self.pixel_x == 0
            && !self.window_active
            && self.wx < WX_OFFSET
            && !self.model.is_cgb()
            && self.window_starts_in(0..=0)
        {
            let mut lead = (self.scx % TILE_PIXELS as u8).saturating_sub(self.discarded);
            if self.tiles_pushed == 0 {
                lead += self.fetcher.dots_to_push();
            }
            if lead == WX_OFFSET - self.wx {
                self.start_window(lead);
                return;
            }
        }
        let Some(bg) = self.bg_fifo.pop() else {
            return;
        };
        if self.window_active {
            // Discard the clipped part of the window, independent of SCX.
            if self.discarded > 0 {
                self.discarded -= 1;
                return;
            }
        } else if self.discarding_fine_scroll() {
            self.discarded += 1;
            return;
        } else if self.window_starts_in(self.pixel_x..=self.pixel_x) {
            self.start_window(0);
            return;
        }
        let sprite = self
            .sprite_at_column()
            .filter(|sprite| self.sprite_wins(sprite, &bg));
        #[cfg(feature = "stats")]
        {
            self.work.detailed_pixels += 1;
            self.work.pixels_after_sprite_start += u64::from(self.next_sprite != 0);
        }
        self.emit_pixel(bg, sprite);
    }

    #[inline]
    fn emit_pixel(&mut self, bg: render::BgPixel, sprite: Option<SpritePixel>) {
        let column = self.pixel_x as usize;
        let line = self.line as usize;
        self.frame[line][column] = if let Some(indices) = &mut self.dmg_pixels {
            let (source, shade) = match sprite {
                Some(obj) => (
                    1 + obj.palette,
                    (self.obp[usize::from(obj.palette)] >> (obj.shade * 2)) & 3,
                ),
                None if self.lcdc & LCDC_BG_ENABLE == 0 => (0, 0),
                None => (0, (self.bgp >> (bg.shade * 2)) & 3),
            };
            let index = source * 4 + shade;
            indices[line][column] = index;
            self.dmg_palette.as_flattened()[usize::from(index)]
        } else {
            self.cgb_color(bg, sprite)
        };
        self.advance_output(1);
    }

    #[inline]
    fn advance_output(&mut self, pixels: u8) {
        self.pixel_x += pixels;
        if self.pixel_x == WIDTH as u8 {
            self.bg_fifo.clear();
            self.obj_fifo.clear();
            self.cgb_obj_synced = 0;
            if self.window_active {
                self.window_line = self.window_line.wrapping_add(1);
            }
        }
    }

    /// A sprite loses to a non-transparent background pixel only when it asked
    /// to sit behind it (DMG) or the background carries CGB priority.
    #[inline(always)]
    fn sprite_wins(&self, sprite: &SpritePixel, bg: &render::BgPixel) -> bool {
        let bg_hidden = self.lcdc & LCDC_BG_ENABLE == 0;
        if bg_hidden || bg.shade == 0 {
            return true;
        }
        !(sprite.behind_background || bg.priority)
    }

    #[inline(always)]
    fn cgb_color(&self, bg: render::BgPixel, sprite: Option<SpritePixel>) -> u16 {
        // LCDC.0 disables priority on CGB, not the background itself.
        match sprite {
            Some(obj) => self.obj_palette.rgb565(obj.palette, obj.shade),
            None => self.bg_palette.rgb565(bg.palette, bg.shade),
        }
    }
}

#[cfg(test)]
mod tests;
