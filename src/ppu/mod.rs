//! LCD controller. [`Ppu::advance`] batches unobserved spans; [`Ppu::tick`]
//! resolves one base-clock dot. Each of the 144 visible lines scans OAM,
//! fetches tiles into FIFOs and mixes sprites over the background.
//!
//! The renderer, the mode reported by STAT and the gates on memory access
//! need not change on the same dot. Keep them separate: a CPU poll or DMA
//! transfer can observe a boundary before the pixel pipeline drains.

pub(crate) mod palette;
mod render;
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
            frame: Box::new([[blank; WIDTH]; HEIGHT]),
            dmg_pixels: (!model.is_cgb()).then(|| Box::new([[0; WIDTH]; HEIGHT])),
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

    // ----- IO -----------------------------------------------------------------

    /// Gambatte's getLyReg leads the line transition by four CPU ticks.
    /// The STAT comparator uses its own timing. In double speed only, LY
    /// stays at 153 for the first eight CPU ticks of the last line.
    pub(crate) fn read_ly(&self, double_speed: bool) -> u8 {
        const LAST_LINE_HOLD_DOTS: u16 = 4;
        if self.line == LINE_COUNT - 1 {
            return if double_speed && self.dot < LAST_LINE_HOLD_DOTS {
                self.line
            } else {
                0
            };
        }
        let lead = CpuTicks::M_CYCLE.dots_ceil(double_speed).0 as u16;
        self.line + u8::from(self.dot >= DOTS_PER_LINE - lead)
    }

    pub fn read_stat(&self, double_speed: bool) -> u8 {
        let mode = if !self.enabled() {
            Mode::Hblank
        } else if self.mode == Mode::Vblank && self.line == LINE_COUNT - 1 {
            // The LCD phase dates from enable, but the read spans one
            // M-cycle at the current speed. KEY1 need not restart the LCD.
            let cycle = if double_speed {
                DOUBLE_IRQ_LEAD_DOTS
            } else {
                NORMAL_IRQ_LEAD_DOTS
            };
            let end = DOTS_PER_LINE - self.irq_lead + cycle;
            if self.dot >= end {
                Mode::OamScan
            } else if !double_speed && self.dot >= end - cycle {
                Mode::Hblank
            } else {
                Mode::Vblank
            }
        } else if self.model.is_cgb()
            && self.mode == Mode::Drawing
            && self.dot >= self.cgb_vram_open_dot() + self.irq_lead
            && !self.window_pending()
        {
            // The bus reads at M-cycle end; Gambatte samples STAT at
            // the start, using the same gate as VRAM writes.
            Mode::Hblank
        } else {
            self.bus_mode()
        };
        (self.stat & 0x78) | 0x80 | if self.visible_coincidence() { 4 } else { 0 } | mode.bits()
    }

    pub fn read(&self, address: u16) -> u8 {
        match address {
            0xFF40 => self.lcdc,
            0xFF41 => self.read_stat(self.irq_lead == DOUBLE_IRQ_LEAD_DOTS),
            0xFF42 => self.scy,
            0xFF43 => self.scx,
            0xFF44 => self.read_ly(false),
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
            0xFF40 => self.write_lcdc(value, interrupts, NORMAL_IRQ_LEAD_DOTS),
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
            0xFF43 => self.write_scx(value),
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

    /// The internal pipeline can still be draining when the CPU sees
    /// mode 0. Don't end the renderer early to change a STAT read.
    fn bus_mode(&self) -> Mode {
        if self.model.is_cgb() {
            return self.mode;
        }
        match self.mode {
            Mode::OamScan if self.dot == OAM_SCAN_DOTS => Mode::Drawing,
            // As on CGB, the mode follows the request by one dot.
            // SCX 0..=3 all reach mode 0 by the CPU read at dot 252.
            Mode::Drawing if self.dot > self.hblank_irq_dot() && !self.window_pending() => {
                Mode::Hblank
            }
            _ => self.mode,
        }
    }

    fn in_line_lead(&self) -> bool {
        self.dot >= DOTS_PER_LINE - self.irq_lead
    }

    // The coincidence source can already have raised STAT during the
    // one-cycle gap in bit 2. Line 153 compares as zero through the wrap.
    fn visible_coincidence(&self) -> bool {
        let gap = if self.line == LINE_COUNT - 1 {
            (self.lyc_zero_dot()..LINE_153_LYC_RESET_DOT).contains(&self.dot)
        } else {
            self.in_line_lead()
        };
        self.lyc_match && (self.model.is_cgb() || !gap)
    }

    // Mooneye lcdon_timing-GS and lcdon_write_timing-GS distinguish
    // reads from writes during the last DMG cycle of the OAM scan.
    fn last_scan_cycle(&self) -> bool {
        !self.model.is_cgb()
            && self.mode == Mode::OamScan
            && (OAM_SCAN_DOTS - NORMAL_IRQ_LEAD_DOTS..OAM_SCAN_DOTS).contains(&self.dot)
    }

    pub fn vram_blocked(&self) -> bool {
        self.enabled() && self.bus_mode() == Mode::Drawing
    }

    pub fn oam_blocked(&self) -> bool {
        self.enabled() && matches!(self.bus_mode(), Mode::OamScan | Mode::Drawing)
    }

    pub fn read_vram(&self, address: u16) -> u8 {
        if self.vram_blocked() || self.last_scan_cycle() {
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
        let scan_pending =
            !self.model.is_cgb() && self.line < VISIBLE_LINES - 1 && self.in_line_lead();
        if self.oam_blocked() || scan_pending {
            0xFF
        } else {
            self.oam[(address & 0xFF) as usize]
        }
    }

    /// Write one OAM byte directly (DMA or contended bus write).
    #[inline]
    pub(crate) fn write_oam_byte(&mut self, index: usize, value: u8) {
        self.oam[index] = value;
        if index & 3 == 0 {
            self.oam_mask_dirty = true;
        }
    }

    pub fn write_oam(&mut self, address: u16, value: u8) {
        if !self.oam_blocked() || self.last_scan_cycle() {
            self.write_oam_byte((address & 0xFF) as usize, value);
        }
    }

    fn write_scx(&mut self, value: u8) {
        self.scx = value;
        if self.mode != Mode::Drawing || self.window_active {
            return;
        }
        // A tile push already put the next map address in the fetcher.
        // Rebase the column counter, not that address or the queued pixels.
        // At a tile boundary the map lookup includes the left-edge discard;
        // DMG samples one pixel ahead of CGB (Gambatte Tile::f0).
        let tile_x = self.tiles_pushed * TILE_PIXELS as u8;
        let mut map_x = tile_x.wrapping_add(self.scx);
        if self.pixel_x != 0 {
            map_x = map_x
                .wrapping_sub(self.discarded)
                .wrapping_add(u8::from(!self.model.is_cgb()));
        }
        self.fetch_column = map_x / TILE_PIXELS as u8;
    }

    pub(crate) fn write_lcdc(&mut self, value: u8, interrupts: &mut Interrupts, cycle_dots: u16) {
        let was_enabled = self.enabled();
        self.lcdc = value;
        match (was_enabled, self.enabled()) {
            (true, false) => self.turn_off(),
            (false, true) => {
                self.irq_lead = cycle_dots;
                self.line = 0;
                self.dot = 0;
                self.ly = 0;
                self.window_line = 0;
                self.stat_line = false;
                // The comparison clock restarts against line 0.
                self.compare_lyc(interrupts);
                // Line zero starts in mode 0 instead of scanning OAM.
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
        self.cgb_obj_synced = 0;
        self.blank_frame();
    }

    pub(crate) fn blank_frame(&mut self) {
        let blank = if let Some(indices) = &mut self.dmg_pixels {
            indices.fill([0; WIDTH]);
            self.dmg_palette[0][0]
        } else {
            cgb_to_rgb565(CGB_WHITE)
        };
        self.frame.fill([blank; WIDTH]);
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

    #[inline]
    fn tick_pixel_output(&mut self) {
        // Don't emit a column until all objects covering it have arrived.
        let fetched = self.obj_fifo.len() / TILE_PIXELS;
        if fetched < self.sprite_count
            && self.sprites[fetched].x <= self.pixel_x + OAM_X_OFFSET as u8
        {
            return;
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
            self.window_active = true;
            self.discarded = WX_OFFSET.saturating_sub(self.wx);
            self.hblank_dot += WINDOW_FETCH_DOTS + u16::from(self.discarded);
            self.bg_fifo.clear();
            self.tiles_pushed = self.pixel_x / TILE_PIXELS as u8;
            self.fetch_column = 0;
            self.fetcher.restart(0);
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

impl PaletteRam {
    const STATE_BYTES: usize = PALETTE_ENTRIES * u16::SIZE + u8::SIZE;

    fn save(&self, writer: &mut Writer<'_>) {
        writer.put(self.colors);
        writer.put(self.index);
    }

    fn load(&mut self, reader: &mut Reader<'_>) -> Result<(), StateError> {
        self.colors = reader.get()?;
        for (slot, rgb) in self.rgb565.iter_mut().enumerate() {
            *rgb = cgb_to_rgb565(self.colors[2 * slot]);
        }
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
        + bool::SIZE
        + 13 * u8::SIZE
        + 2 * u16::SIZE
        + Mode::SIZE
        + u8::SIZE
        + 5 * bool::SIZE
        + u16::SIZE
        + MAX_SPRITES * Sprite::SIZE
        + 2 * u8::SIZE
        + SpriteFetcher::STATE_BYTES
        + Fetcher::STATE_BYTES
        + 4 * u8::SIZE
        + u16::SIZE
        + Fifo::<render::BgPixel>::STATE_BYTES
        + Fifo::<SpritePixel, { MAX_SPRITES * TILE_PIXELS }>::STATE_BYTES;

    pub fn save(&self, writer: &mut Writer<'_>) {
        writer.put_slice(&self.vram[..]);
        writer.put_slice(&self.oam);
        writer.put(self.model);
        // One word per pixel on both models. Store DMG indices instead of
        // host colors so loading a state retains the current preference.
        if let Some(indices) = &self.dmg_pixels {
            for &index in indices.as_flattened() {
                writer.put(u16::from(index));
            }
        } else {
            for &pixel in self.frame.as_flattened() {
                writer.put(pixel);
            }
        }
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
        writer.put(self.irq_lead);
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
        self.oam_mask_dirty = true;
        self.cgb_obj_synced = 0;
        if reader.get::<Model>()? != self.model {
            return Err(StateError::DifferentModel);
        }
        if let Some(indices) = &mut self.dmg_pixels {
            for (rgb, index) in self
                .frame
                .as_flattened_mut()
                .iter_mut()
                .zip(indices.as_flattened_mut())
            {
                let stored = reader.get::<u16>()?;
                *rgb = *self
                    .dmg_palette
                    .as_flattened()
                    .get(usize::from(stored))
                    .ok_or(StateError::Corrupt)?;
                *index = stored as u8;
            }
        } else {
            for pixel in self.frame.as_flattened_mut() {
                *pixel = reader.get()?;
            }
        }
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
        self.irq_lead = reader.get()?;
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
        self.fetcher.load(reader, self.model.is_cgb())?;
        self.fetch_column = reader.get()?;
        self.tiles_pushed = reader.get()?;
        self.pixel_x = reader.get()?;
        self.discarded = reader.get()?;
        self.fetch_delay = reader.get()?;
        self.bg_fifo.load(reader)?;
        self.obj_fifo.load(reader)?;
        if self.vram_bank > u8::from(self.model.is_cgb())
            || self.line >= LINE_COUNT
            || self.ly >= LINE_COUNT
            || self.dot >= DOTS_PER_LINE
            || !(self.irq_lead == NORMAL_IRQ_LEAD_DOTS
                || (self.model.is_cgb() && self.irq_lead == DOUBLE_IRQ_LEAD_DOTS))
            || self.hblank_dot >= DOTS_PER_LINE
            || self.window_line > VISIBLE_LINES
            || sprite_count > MAX_SPRITES
            || next_sprite > sprite_count
            || self.fetch_column >= MAP_COLUMNS
            || self.tiles_pushed > LINE_TILES
            || self.pixel_x as usize > WIDTH
            || (self.pixel_x as usize == WIDTH && !self.bg_fifo.is_empty())
            || self.discarded > 7
            || self.fetch_delay > self.draw_start_delay()
            || (!self.model.is_cgb() && !self.sprite_fetcher.valid_for_dmg(&self.obj_fifo))
        {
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

    fn snapshot(ppu: &Ppu) -> Vec<u8> {
        let mut bytes = vec![0; Ppu::STATE_BYTES];
        let mut writer = Writer::new(&mut bytes);
        ppu.save(&mut writer);
        assert_eq!(writer.position(), Ppu::STATE_BYTES);
        bytes
    }

    mod raster;
    mod timing;

    #[test]
    fn double_speed_lcd_enable_retains_its_interrupt_phase_on_restore() {
        let mut ppu = Ppu::new(Model::Cgb);
        let mut interrupts = Interrupts::default();
        ppu.write_lcdc(0, &mut interrupts, 2);
        ppu.write_lcdc(0x91, &mut interrupts, 2);
        let mut restored = Ppu::new(Model::Cgb);
        restored.load(&mut Reader::new(&snapshot(&ppu))).unwrap();
        for _ in 0..u32::from(VISIBLE_LINES) * u32::from(DOTS_PER_LINE) - 3 {
            restored.tick(&mut interrupts);
        }
        assert_eq!(interrupts.flagged & VBLANK, 0);
        restored.tick(&mut interrupts);
        assert_eq!(interrupts.flagged & VBLANK, VBLANK);
    }

    #[test]
    fn mid_line_snapshot_matches_wire_size_and_resumes() {
        for model in [Model::Dmg, Model::Cgb] {
            let mut ppu = Ppu::new(model);
            ppu.scx = 0xff;
            ppu.vram[0] = 0xaa;
            for _ in 0..106 {
                ppu.tick(&mut Interrupts::default());
            }
            let bytes = snapshot(&ppu);
            assert_eq!(bytes.len(), 63_440);
            let mut restored = Ppu::new(model);
            let mut reader = Reader::new(&bytes);
            restored.load(&mut reader).unwrap();
            assert_eq!(reader.position(), bytes.len());
            for _ in 106..DOTS_PER_LINE {
                ppu.tick(&mut Interrupts::default());
                restored.tick(&mut Interrupts::default());
            }
            assert_eq!(snapshot(&ppu), snapshot(&restored));
        }
    }

    #[test]
    fn rejects_wrong_model_and_invalid_render_state() {
        let ppu = Ppu::new(Model::Dmg);
        let bytes = snapshot(&ppu);
        assert_eq!(
            Ppu::new(Model::Cgb).load(&mut Reader::new(&bytes)),
            Err(StateError::DifferentModel)
        );
        let corruptions: &[fn(&mut Ppu)] = &[
            |p| p.dmg_pixels.as_mut().unwrap()[0][0] = 12,
            |p| p.vram_bank = 1,
            |p| p.vram_bank = 2,
            |p| p.line = LINE_COUNT,
            |p| p.ly = LINE_COUNT,
            |p| p.dot = DOTS_PER_LINE,
            |p| p.irq_lead = 0,
            |p| p.irq_lead = 2,
            |p| p.hblank_dot = u16::MAX,
            |p| p.window_line = VISIBLE_LINES + 1,
            |p| p.sprite_count = MAX_SPRITES + 1,
            |p| p.next_sprite = 1,
            |p| p.sprites[0].index = 40,
            |p| p.sprites[0].row = 16,
            |p| p.fetch_column = 32,
            |p| p.tiles_pushed = LINE_TILES + 1,
            |p| p.pixel_x = WIDTH as u8 + 1,
            |p| {
                p.pixel_x = WIDTH as u8;
                p.bg_fifo.push(render::BgPixel::default());
            },
            |p| p.discarded = 8,
            |p| p.fetch_delay = p.draw_start_delay() + 1,
            |p| {
                p.bg_fifo.push(render::BgPixel {
                    shade: 4,
                    ..Default::default()
                })
            },
            |p| {
                p.obj_fifo.push(SpritePixel {
                    shade: 4,
                    ..Default::default()
                })
            },
            |p| {
                p.obj_fifo.push(SpritePixel {
                    palette: 2,
                    ..Default::default()
                })
            },
            |p| p.sprite_fetcher.start(Sprite::default(), true),
        ];
        for (i, corrupt) in corruptions.iter().enumerate() {
            let mut invalid = ppu.clone();
            corrupt(&mut invalid);
            assert_eq!(
                Ppu::new(Model::Dmg).load(&mut Reader::new(&snapshot(&invalid))),
                Err(StateError::Corrupt),
                "case {i}"
            );
        }
    }

    #[test]
    fn a_window_line_is_complete_before_hblank_palette_writes() {
        for wx in [1, 6, 7, 10, 87, 166] {
            let mut ppu = Ppu::new(Model::Dmg);
            ppu.lcdc |= LCDC_WIN_ENABLE | LCDC_WIN_MAP;
            ppu.wx = wx;
            ppu.bgp = 0xe4;
            ppu.vram[0] = 0xff;
            let mut interrupts = Interrupts::default();
            for _ in 0..DOTS_PER_LINE {
                ppu.tick(&mut interrupts);
                if ppu.mode == Mode::Hblank {
                    ppu.write(0xff47, 0, &mut interrupts);
                    break;
                }
            }
            assert_eq!(
                ppu.dot,
                253 + 6 + u16::from(7u8.saturating_sub(wx)),
                "wx={wx}"
            );
            while ppu.line == 0 {
                ppu.tick(&mut interrupts);
            }
            assert_eq!(ppu.frame[0][WIDTH - 1], DMG_SHADES[1], "wx={wx}");
        }
    }

    #[test]
    fn window_starts_at_wx_minus_seven_independent_of_fine_scroll() {
        for wx in (1..=14).chain([87, 166, 167]) {
            for scx in 0..8 {
                let mut ppu = Ppu::new(Model::Dmg);
                ppu.lcdc |= LCDC_WIN_ENABLE | LCDC_WIN_MAP;
                ppu.wx = wx;
                ppu.scx = scx;
                ppu.bgp = 0xe4;
                ppu.vram[0] = 0xff; // background shade 1
                ppu.vram[0x1c00..0x1c20].fill(1);
                ppu.vram[16] = 0x80; // window shade 3 then seven shade 2
                ppu.vram[17] = 0xff;
                for _ in 0..DOTS_PER_LINE {
                    ppu.tick(&mut Interrupts::default());
                }
                let start = usize::from(wx);
                for (x, &pixel) in ppu.frame[0].iter().enumerate() {
                    let shade = if x + 7 < start {
                        1
                    } else if (x + 7 - start).is_multiple_of(8) {
                        3
                    } else {
                        2
                    };
                    assert_eq!(pixel, DMG_SHADES[shade], "wx={wx} scx={scx} x={x}");
                }
            }
        }
    }

    #[test]
    fn raw_rgb565_matches_gambattes_internal_dmg_and_uncorrected_cgb() {
        assert_eq!(DMG_SHADES, [0x5C00, 0x3380, 0x0284, 0x0201]);
        assert_eq!(cgb_to_rgb565(0x7FFF), 0xFFDF);
    }

    #[test]
    fn palette_byte_addresses_select_the_same_colors_as_the_pixel_mixer() {
        let mut ppu = Ppu::new(Model::Cgb);
        let mut interrupts = Interrupts::default();
        ppu.write(0xFF68, 0x80, &mut interrupts);
        for color in 0..32u16 {
            for byte in (color * 0x101).to_le_bytes() {
                ppu.write(0xFF69, byte, &mut interrupts);
            }
        }
        // On CGB, LCDC.0 controls priority, not visibility of the background.
        ppu.lcdc &= !LCDC_BG_ENABLE;
        for i in 0..32u8 {
            let pixel = render::BgPixel {
                palette: i / 4,
                shade: i % 4,
                priority: false,
            };
            assert_eq!(
                ppu.cgb_color(pixel, None),
                cgb_to_rgb565(u16::from(i) * 0x101)
            );
        }
    }

    #[test]
    fn window_resumes_after_being_hidden_and_restarts_each_frame() {
        let mut ppu = Ppu::new(Model::Dmg);
        let mut interrupts = Interrupts::default();
        ppu.lcdc |= LCDC_WIN_ENABLE | LCDC_WIN_MAP;
        ppu.wx = 7;
        ppu.bgp = 0xE4;
        ppu.vram[0x1C00] = 1;
        ppu.vram[16] = 0xFF;
        ppu.vram[19] = 0xFF;
        for line in 0..=LINE_COUNT {
            if line == 1 {
                ppu.lcdc &= !LCDC_WIN_ENABLE;
            } else if line == 2 {
                ppu.lcdc |= LCDC_WIN_ENABLE;
            }
            for _ in 0..DOTS_PER_LINE {
                ppu.tick(&mut interrupts);
            }
        }
        assert_eq!(ppu.frame[0][0], DMG_SHADES[1]);
        assert_eq!(ppu.frame[1][0], DMG_SHADES[0]);
        assert_eq!(ppu.frame[2][0], DMG_SHADES[2]);
    }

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
    fn vblank_request_leads_the_mode_register_by_the_lcdc_write_cycle() {
        let mut ppu = Ppu::new(Model::Dmg);
        let mut interrupts = Interrupts::default();
        // Walk to one dot before the line-144 request.
        for _ in 0..144 * DOTS_PER_LINE as u32 - 4 - 1 {
            ppu.tick(&mut interrupts);
        }
        assert_eq!(interrupts.flagged & VBLANK, 0);
        ppu.tick(&mut interrupts);
        assert_eq!(interrupts.flagged & VBLANK, VBLANK, "at the line boundary");
        assert_eq!(ppu.read(0xFF44), 144);
        assert_eq!(ppu.read(0xff41) & 3, 0);
        interrupts.flagged = 0;
        for _ in 0..4 {
            ppu.tick(&mut interrupts);
        }
        assert_eq!(ppu.read(0xff41) & 3, 1);
        assert_eq!(interrupts.flagged & VBLANK, 0);
        for _ in 0..LY_UPDATE_DOT {
            ppu.tick(&mut interrupts);
        }
        assert_eq!(ppu.read(0xFF44), 144);
    }

    #[test]
    fn cgb_mode_interrupts_are_requested_at_their_transitions() {
        let mut ppu = Ppu::new(Model::Cgb);
        ppu.stat = 0x28; // HBlank and OAM interrupts
        let mut interrupts = Interrupts::default();
        for _ in 0..DOTS_PER_LINE {
            ppu.tick(&mut interrupts);
        }
        // Line 1 begins after exactly one line of dots: OAM interrupt.
        assert_eq!(ppu.read(0xFF44), 1);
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
        assert_eq!(ppu.read(0xFF41) & 0x03, 0, "STAT already reports HBlank");
        assert!(ppu.vram_blocked());
        ppu.tick(&mut interrupts);
        assert_eq!(ppu.read(0xFF41) & 0x03, 0, "mode 0 from dot 253");
        assert!(!ppu.vram_blocked());
        assert!(!ppu.oam_blocked());
    }

    #[test]
    fn cgb_fine_scroll_rounds_the_hblank_delay_up_to_four_dots() {
        let mut ppu = Ppu::new(Model::Cgb);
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
        assert_eq!(ppu.read(0xFF41) & 0x03, 0, "STAT precedes the interrupt");
    }

    #[test]
    fn sprite_fetches_delay_hblank_by_whole_m_cycles() {
        // Mooneye intr_2_mode0_timing_sprites: X is the raw OAM coordinate.
        for model in [Model::Dmg, Model::Cgb] {
            for (xs, delay) in [
                (&[0][..], 8),
                (&[167], 4),
                (&[168], 0),
                (&[12, 8], 16), // The leftmost sprite in a tile need not come first.
                (&[0; 10], 64),
                (&[72, 64, 56, 48, 40, 32, 24, 16, 8, 0], 108),
            ] {
                let mut ppu = Ppu::new(model);
                ppu.lcdc |= LCDC_OBJ_ENABLE;
                ppu.stat = STAT_HBLANK_INT;
                for (entry, &x) in ppu.oam.as_chunks_mut::<4>().0.iter_mut().zip(xs) {
                    entry[0] = 16;
                    entry[1] = x;
                }
                let mut interrupts = Interrupts::default();
                let irq_dot = if model.is_cgb() { 252 } else { 248 };
                for _ in 0..irq_dot + delay - 1 {
                    ppu.tick(&mut interrupts);
                }
                assert_eq!(interrupts.flagged & STAT, 0, "{model:?} {xs:?}");
                ppu.tick(&mut interrupts);
                assert_eq!(interrupts.flagged & STAT, STAT, "{model:?} {xs:?}");
                assert!(ppu.vram_blocked());
                ppu.tick(&mut interrupts);
                assert!(!ppu.vram_blocked());
            }
        }
    }

    #[test]
    fn enabling_the_lcd_skips_oam_scan_but_draws_line_zero() {
        let mut ppu = Ppu::new(Model::Dmg);
        let mut interrupts = Interrupts::default();
        ppu.write(0xFF40, 0x80, &mut Interrupts::default());
        ppu.write(0xFF40, 0x00, &mut interrupts);
        ppu.stat = 0x20;
        interrupts.flagged = 0;
        ppu.write(0xFF40, 0x80, &mut interrupts);
        assert_eq!(ppu.read(0xFF41) & 0x03, 0, "mode 0 first");
        for dot in 1..=DOTS_PER_LINE {
            ppu.tick(&mut interrupts);
            match dot {
                76 => assert_eq!(ppu.read(0xFF41) & 3, 0),
                80 => assert_eq!(ppu.read(0xFF41) & 3, 3),
                252 => assert_eq!(ppu.read(0xFF41) & 3, 0),
                // Blargg oam_bug/1-lcd_sync reads LY one M-cycle apart.
                448 => assert_eq!(ppu.read(0xFF44), 0),
                452 => assert_eq!(ppu.read(0xFF44), 1),
                _ => {}
            }
            assert_eq!(interrupts.flagged & STAT != 0, dot >= 452, "dot {dot}");
        }
        assert_eq!(interrupts.flagged & STAT, STAT);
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
    fn coincidence_blocks_the_next_oam_interrupt_but_not_the_one_after() {
        for model in [Model::Dmg, Model::Cgb] {
            let mut ppu = Ppu::new(model);
            let mut interrupts = Interrupts::default();
            ppu.write(0xff45, 1, &mut interrupts);
            ppu.write(0xff41, STAT_OAM_INT | STAT_LYC_INT, &mut interrupts);
            for _ in 0..DOTS_PER_LINE + 200 {
                ppu.tick(&mut interrupts);
            }
            assert_eq!(interrupts.flagged & STAT, STAT);
            interrupts.flagged = 0;
            for _ in 0..DOTS_PER_LINE {
                ppu.tick(&mut interrupts);
            }
            assert_eq!(interrupts.flagged & STAT, 0, "{model:?}: blocked line 2");
            for _ in 0..DOTS_PER_LINE {
                ppu.tick(&mut interrupts);
            }
            assert_eq!(interrupts.flagged & STAT, STAT, "{model:?}: line 3");
        }
    }

    #[test]
    fn line_153_coincidence_changes_to_zero_before_the_frame_wraps() {
        for lead in [2, 4] {
            let mut ppu = Ppu::new(Model::Cgb);
            let mut interrupts = Interrupts::default();
            ppu.irq_lead = lead;
            ppu.line = 152;
            ppu.dot = DOTS_PER_LINE - lead - 1;
            ppu.mode = Mode::Vblank;
            ppu.write(0xff45, 153, &mut interrupts);
            ppu.write(0xff41, STAT_LYC_INT, &mut interrupts);
            ppu.tick(&mut interrupts);
            assert_eq!(interrupts.flagged & STAT, STAT);
            interrupts.flagged = 0;
            ppu.write(0xff45, 0, &mut interrupts);
            for _ in 0..7 {
                ppu.tick(&mut interrupts);
            }
            assert_eq!(interrupts.flagged & STAT, 0);
            ppu.tick(&mut interrupts);
            assert_eq!(interrupts.flagged & STAT, STAT);
            interrupts.flagged = 0;
            for _ in 0..DOTS_PER_LINE {
                ppu.tick(&mut interrupts);
            }
            assert_eq!(interrupts.flagged & STAT, 0, "no second edge on line 0");
        }
    }

    #[test]
    fn a_stat_line_that_stays_high_blocks_further_interrupts() {
        // All sources on during VBlank: the line stays high, so the line-0 OAM
        // interrupt that would otherwise follow is blocked.
        let mut ppu = Ppu::new(Model::Dmg);
        ppu.stat = STAT_VBLANK_INT | STAT_OAM_INT;
        let mut interrupts = Interrupts::default();
        for _ in 0..DOTS_PER_LINE as u32 * VISIBLE_LINES as u32 - 4 - 1 {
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
        for _ in 0..DOTS_PER_LINE as u32 * 10 + 4 {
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
    fn sprites_are_fetched_left_to_right_but_cgb_priority_uses_oam_order() {
        for model in [Model::Dmg, Model::Cgb] {
            let mut ppu = Ppu::new(model);
            ppu.lcdc |= LCDC_OBJ_ENABLE;
            ppu.obp[0] = 0xE4;
            ppu.obj_palette.set_color(1, 0x56B5);
            ppu.obj_palette.set_color(2, 0x2D6B);
            // Rightmost first. The third overlaps the second on its left.
            ppu.oam[..12].copy_from_slice(&[16, 120, 1, 0, 16, 24, 1, 0, 16, 20, 2, 0]);
            ppu.vram[16] = 0xFF;
            ppu.vram[33] = 0xFF;
            for _ in 0..DOTS_PER_LINE {
                ppu.tick(&mut Interrupts::default());
            }
            let colors = if model.is_cgb() {
                [cgb_to_rgb565(0x56B5), cgb_to_rgb565(0x2D6B)]
            } else {
                [DMG_SHADES[1], DMG_SHADES[2]]
            };
            assert_eq!(ppu.frame[0][12], colors[1]);
            assert_eq!(ppu.frame[0][16], colors[usize::from(!model.is_cgb())]);
            assert_eq!(ppu.frame[0][20], colors[0]);
        }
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
