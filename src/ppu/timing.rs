//! LCD-local scheduling. Advance only to the bus horizon. Within that
//! span choose the largest safe unit (line, quiet interval, scan, tile or
//! dot) without changing the state visible at the next access.
//!
//! A whole-line path resumes at the start of the next line, including the
//! updated interrupt and window latches. A partial-line path can resume
//! in the middle of drawing: it must also leave the fetchers and pixel
//! queues ready for a single dot, a register write or a snapshot.

mod batching;
mod drawing;

pub(super) use batching::BackgroundCache;

use super::render::{
    ATTR_BANK, ATTR_DMG_PALETTE, ATTR_FLIP_X, ATTR_FLIP_Y, ATTR_PALETTE, ATTR_PRIORITY, Fetcher,
    OAM_X_OFFSET, Sprite, TILE_FETCH_DOTS, TILE_PIXELS,
};
use super::{
    DOTS_PER_LINE, DRAW_DOTS, Dots, Interrupts, LAST_WX, LCDC_BG_ENABLE, LCDC_BG_MAP,
    LCDC_BG_UNSIGNED, LCDC_OBJ_8X16, LCDC_OBJ_ENABLE, LCDC_WIN_ENABLE, LCDC_WIN_MAP, LINE_COUNT,
    LINE_TILES, LY_UPDATE_DOT, MAP_COLUMNS, MAX_SPRITES, Mode, OAM_ENTRY_BYTES, OAM_ENTRY_DOTS,
    OAM_SCAN_DOTS, OAM_Y_OFFSET, Ppu, STAT_HBLANK_INT, STAT_LYC_INT, STAT_OAM_INT, STAT_VBLANK_INT,
    VISIBLE_LINES, WIDTH, WX_OFFSET,
};

const TILE_MAP_LOW: usize = 0x1800;
const TILE_MAP_HIGH: usize = 0x1C00;
const VRAM_BANK_BYTES: usize = 0x2000;
const SIGNED_TILE_BASE: i32 = 0x1000;
const TILE_BYTES: usize = 16;
const TILE_ROW_BYTES: usize = 2;

/// Packed layout of each entry in `Ppu::cgb_obj_line`:
/// - `0` means no opaque sprite pixel has been stamped at this column yet.
/// - Bits 15..8: winning OAM index (lower wins on CGB).
/// - Bit 7: OBJ-to-BG priority (`ATTR_PRIORITY`).
/// - Bits 4..0: `(palette & 7) << 2 | (shade & 3)` index into `obj_palette.rgb565_table()`.
const CGB_OBJ_OAM_SHIFT: u32 = 8;
const CGB_OBJ_BEHIND_BG: u16 = 0x80;
const CGB_OBJ_COLOR_MASK: u16 = 0x1F;

#[inline(always)]
fn read_vram_bank(vram: &[u8; 0x4000], bank: u8, address: u16) -> u8 {
    vram[((bank as usize) * VRAM_BANK_BYTES) | (address as usize & 0x1FFF)]
}

#[inline(always)]
fn add_cgb_sprite_penalty(
    x: u8,
    fine_scroll: u8,
    waits: &mut [u8; LINE_TILES as usize + 1],
    sprite_dots: &mut u16,
) {
    // Mode 0 is predicted at X=166. Do not count a last-pixel sprite.
    if (x as usize) < WIDTH + OAM_X_OFFSET as usize - 1 {
        let sx = x + fine_scroll;
        let wait = &mut waits[usize::from(sx) / TILE_PIXELS];
        *wait = (*wait).max(super::MAX_SPRITE_WAIT_DOTS.saturating_sub(sx % TILE_PIXELS as u8));
        *sprite_dots += u16::from(super::render::SPRITE_FETCH_DOTS);
    }
}

#[inline(always)]
fn stamp_cgb_obj_pixel(line: &mut [u16; WIDTH], oam_index: u8, pixel: super::render::SpritePixel) {
    if pixel.shade != 0 && (0..WIDTH as i16).contains(&pixel.x) {
        let col = pixel.x as usize;
        let cur = line[col];
        if cur == 0 || oam_index < (cur >> CGB_OBJ_OAM_SHIFT) as u8 {
            line[col] = (u16::from(oam_index) << CGB_OBJ_OAM_SHIFT)
                | (u16::from(pixel.behind_background) << 7)
                | ((u16::from(pixel.palette) & 7) << 2)
                | (u16::from(pixel.shade) & 3);
        }
    }
}

/// Composite one CGB pixel against a packed `cgb_obj_line` entry.
#[inline(always)]
fn mix_cgb_pixel(
    obj: u16,
    bg_shade: u8,
    bg_priority: bool,
    bg_color: u16,
    bg_priority_master: bool,
    obj_rgb565: &[u16; 32],
) -> u16 {
    if obj != 0
        && (!bg_priority_master || bg_shade == 0 || (!bg_priority && obj & CGB_OBJ_BEHIND_BG == 0))
    {
        obj_rgb565[(obj & CGB_OBJ_COLOR_MASK) as usize]
    } else {
        bg_color
    }
}

#[inline(always)]
fn tile_address(tile_id: u8, tile_row_offset: usize, unsigned_tiles: bool) -> usize {
    if unsigned_tiles {
        usize::from(tile_id) * TILE_BYTES + tile_row_offset
    } else {
        (SIGNED_TILE_BASE + i32::from(tile_id as i8) * TILE_BYTES as i32) as usize + tile_row_offset
    }
}

#[inline(always)]
fn dmg_palette_lut(bgp: u8, palette: [u16; 4]) -> ([u8; 4], [u16; 4]) {
    let shades = [bgp & 3, (bgp >> 2) & 3, (bgp >> 4) & 3, (bgp >> 6) & 3];
    let colors = shades.map(|shade| palette[usize::from(shade)]);
    (shades, colors)
}

impl Ppu {
    // LCD enable skips the scan and starts drawing one dot early.
    fn last_pre_draw_dot(&self) -> u16 {
        OAM_SCAN_DOTS - u16::from(self.brief_hblank)
    }

    /// Positive lower bound on dots to the next STAT, VBlank or HBlank DMA
    /// request, assuming no intervening writes. Recheck at the deadline:
    /// sources can be masked or blocked, and the window can delay HBlank.
    pub fn dots_to_event(&self) -> u32 {
        if !self.enabled() {
            return u32::MAX;
        }
        let line_irq_dot = DOTS_PER_LINE - self.irq_lead;
        let deadline_dot = if self.dot >= line_irq_dot {
            DOTS_PER_LINE // start_line evaluates STAT again
        } else if self.line == LINE_COUNT - 1 && self.dot < self.lyc_zero_dot() {
            self.lyc_zero_dot()
        } else if self.line >= VISIBLE_LINES {
            line_irq_dot
        } else if self.mode == Mode::OamScan || self.brief_hblank {
            // HBlank timing isn't latched until drawing starts.
            self.last_pre_draw_dot() + 1
        } else if self.dot < self.hblank_irq_dot() {
            self.hblank_irq_dot().min(line_irq_dot)
        } else if self.dot < self.hdma_dot() && self.hdma_dot() < self.hblank_dot {
            self.hdma_dot().min(line_irq_dot)
        } else if self.dot < self.hblank_dot {
            self.hblank_dot.min(line_irq_dot)
        } else if self.dot == self.hblank_dot || self.pixel_x < WIDTH as u8 {
            // On CGB, HDMA follows STAT by one dot. A late window
            // trigger can still change hblank_dot until output finishes.
            self.dot + 1
        } else {
            line_irq_dot
        };
        let oam = self.oam_irq_dot();
        let deadline_dot = if self.dot < oam {
            deadline_dot.min(oam)
        } else {
            deadline_dot
        };
        u32::from(deadline_dot.saturating_sub(self.dot).max(1))
    }

    /// Positive distance in dots from `(self.line, self.dot)` to `(target_line, target_dot)`.
    fn dots_to_position(&self, target_line: u8, target_dot: u16) -> u32 {
        let cur = u32::from(self.line) * u32::from(DOTS_PER_LINE) + u32::from(self.dot);
        let target = u32::from(target_line) * u32::from(DOTS_PER_LINE) + u32::from(target_dot);
        let frame_dots = u32::from(LINE_COUNT) * u32::from(DOTS_PER_LINE);
        if target > cur {
            target - cur
        } else {
            frame_dots - cur + target
        }
    }

    /// Lower bound on the CGB HBlank dot for the current or next visible line,
    /// assuming no intervening OAM, LCDC, SCX or window writes.
    fn peek_cgb_hblank_dot(&self, line: u8) -> u16 {
        // A window can shorten sprite waits by restarting the tile grid.
        // Recheck at the earliest HBlank once drawing has latched the stalls.
        if self.lcdc & LCDC_WIN_ENABLE != 0 && (self.window_triggered || self.wy == line) {
            return OAM_SCAN_DOTS + DRAW_DOTS;
        }
        let fine_scroll = self.scx & 7;
        let mut sprite_dots = 0u16;
        let mut waits = [0u8; LINE_TILES as usize + 1];
        let current = line == self.line;
        let mut count = if current { self.sprite_count } else { 0 };
        for sprite in &self.sprites[..count] {
            add_cgb_sprite_penalty(sprite.x, fine_scroll, &mut waits, &mut sprite_dots);
        }
        if count < MAX_SPRITES {
            let obj_8x16 = self.lcdc & LCDC_OBJ_8X16 != 0;
            let start_entry = if current {
                usize::from(self.dot / OAM_ENTRY_DOTS)
            } else {
                0
            };
            let entries = self.oam.as_chunks::<OAM_ENTRY_BYTES>().0;
            if !self.oam_mask_dirty && self.oam_mask_8x16 == obj_8x16 {
                let mut bits = self.oam_line_mask[usize::from(line)] & !((1u64 << start_entry) - 1);
                while bits != 0 {
                    let entry = bits.trailing_zeros() as usize;
                    bits &= bits - 1;
                    add_cgb_sprite_penalty(
                        entries[entry][1],
                        fine_scroll,
                        &mut waits,
                        &mut sprite_dots,
                    );
                    count += 1;
                    if count == MAX_SPRITES {
                        break;
                    }
                }
            } else {
                let height = if obj_8x16 { 16 } else { 8 };
                for &[y, x, _, _] in &entries[start_entry.min(entries.len())..] {
                    let row = line.wrapping_sub(y.wrapping_sub(OAM_Y_OFFSET));
                    if row >= height {
                        continue;
                    }
                    add_cgb_sprite_penalty(x, fine_scroll, &mut waits, &mut sprite_dots);
                    count += 1;
                    if count == MAX_SPRITES {
                        break;
                    }
                }
            }
        }
        if count > 0 {
            sprite_dots += waits.into_iter().map(u16::from).sum::<u16>();
        }
        OAM_SCAN_DOTS + DRAW_DOTS + u16::from(fine_scroll) + sprite_dots
    }

    /// Positive lower bound on dots to the next VBlank or STAT interrupt,
    /// assuming no intervening writes and no active HBlank DMA.
    pub fn dots_to_interrupt(&self) -> u32 {
        if !self.enabled() {
            return u32::MAX;
        }
        let line_irq_dot = DOTS_PER_LINE - self.irq_lead;
        let mut dots = self.dots_to_position(VISIBLE_LINES - 1, line_irq_dot);
        if self.stat & STAT_VBLANK_INT != 0 {
            dots = dots.min(self.dots_to_position(VISIBLE_LINES, 0));
        }
        if self.stat & STAT_LYC_INT != 0 && self.lyc < LINE_COUNT {
            let match_line = if self.lyc == 0 {
                LINE_COUNT - 1
            } else {
                self.lyc - 1
            };
            dots = dots.min(self.dots_to_position(match_line, line_irq_dot));
            if self.lyc == 0 {
                dots = dots.min(self.dots_to_position(LINE_COUNT - 1, self.lyc_zero_dot()));
            }
        }
        if self.stat & STAT_OAM_INT != 0 {
            if self.line < VISIBLE_LINES {
                let target = if self.dot < self.oam_irq_dot() {
                    self.oam_irq_dot()
                } else if self.dot < line_irq_dot {
                    line_irq_dot
                } else {
                    DOTS_PER_LINE
                };
                dots = dots.min(u32::from(target - self.dot));
            } else {
                dots = dots.min(self.dots_to_position(LINE_COUNT - 1, line_irq_dot));
            }
        }
        if self.stat & STAT_HBLANK_INT != 0 {
            let min_next = OAM_SCAN_DOTS + DRAW_DOTS - self.hblank_lead();
            if self.line < VISIBLE_LINES {
                let hblank_irq = if self.mode == Mode::OamScan && !self.brief_hblank {
                    if self.model.is_cgb() {
                        self.peek_cgb_hblank_dot(self.line) - self.hblank_lead()
                    } else {
                        min_next
                    }
                } else if self.brief_hblank {
                    min_next
                } else {
                    self.hblank_irq_dot()
                };
                if self.dot < hblank_irq {
                    dots = dots.min(u32::from(hblank_irq - self.dot));
                } else if self.window_pending() {
                    dots = 1;
                } else if self.mode != Mode::Hblank && !self.stat_line {
                    // If STAT is already high, entering mode 0 cannot
                    // request a second interrupt on that same edge.
                    dots = dots.min(u32::from(
                        (self.hblank_dot + 1).saturating_sub(self.dot).max(1),
                    ));
                } else if self.line + 1 < VISIBLE_LINES {
                    // When the next scan has a known OAM mask, include its
                    // object stalls instead of waking at the sprite-free edge.
                    // A CPU OAM write closes this prediction before it can run.
                    let next = if self.model.is_cgb()
                        && self.irq_lead == super::DOUBLE_IRQ_LEAD_DOTS
                        && !self.oam_mask_dirty
                        && !self.oam_hidden
                    {
                        self.peek_cgb_hblank_dot(self.line + 1) - self.hblank_lead()
                    } else {
                        min_next
                    };
                    dots = dots.min(u32::from(DOTS_PER_LINE - self.dot + next));
                }
            } else {
                dots = dots.min(self.dots_to_position(0, min_next));
            }
        }
        dots
    }

    /// True when reading `STAT` (`$FF41`) after `elapsed` more dots is
    /// guaranteed to observe the exact same mode, `LY`, and `LYC == LY` bit
    /// as right now, with no side effects.
    #[inline]
    pub fn stat_unchanged_for(&self, elapsed: u32) -> bool {
        if !self.lcd_enabled() {
            return true;
        }
        let next_dot = u32::from(self.dot) + elapsed;
        let line_end = u32::from(DOTS_PER_LINE - self.irq_lead);
        match self.mode {
            Mode::OamScan => {
                // A double-speed poll can see drawing two dots before
                // a renderer started by a normal-speed LCDC write.
                let earliest =
                    self.last_pre_draw_dot() + super::DOUBLE_IRQ_LEAD_DOTS - self.irq_lead;
                !self.brief_hblank && self.dot >= LY_UPDATE_DOT && next_dot < u32::from(earliest)
            }
            Mode::Drawing if self.model.is_cgb() => {
                // A normal-speed poll can still see the last scan dots
                // after a double-speed LCDC write. STAT can also precede
                // the rounded deadline by up to six dots.
                self.dot + self.irq_lead >= OAM_SCAN_DOTS + super::NORMAL_IRQ_LEAD_DOTS
                    && next_dot + 6 < u32::from(self.hblank_dot)
            }
            Mode::Drawing => next_dot <= u32::from(self.hblank_irq_dot()),
            Mode::Hblank => {
                // In double speed an unrounded sprite wait may outlast
                // the HBlank transition by up to three dots.
                !self.brief_hblank
                    && self.dot >= self.hblank_dot + super::HBLANK_DELAY_QUANTUM
                    && next_dot < line_end
            }
            Mode::Vblank => {
                self.line >= VISIBLE_LINES
                    && self.line < LINE_COUNT - 1
                    && self.dot >= LY_UPDATE_DOT
                    && next_dot < line_end
            }
        }
    }

    /// True when reading `LY` (`$FF44`) after `elapsed` more dots is
    /// guaranteed to return the exact same value as right now.
    #[inline]
    pub fn ly_unchanged_for(&self, elapsed: u32) -> bool {
        if !self.lcd_enabled() {
            return true;
        }
        let lead = u32::from(self.irq_lead);
        self.dot >= LY_UPDATE_DOT
            && self.line < LINE_COUNT - 1
            && u32::from(self.dot) + elapsed < u32::from(DOTS_PER_LINE) - lead
    }

    /// No remaining sprites start within the visible part of the line.
    #[inline(always)]
    fn no_reachable_sprites(&self) -> bool {
        self.next_sprite == self.sprite_count
            || self.sprites[self.next_sprite].x >= WIDTH as u8 + OAM_X_OFFSET as u8
    }

    /// True once HBlank has entered and both pixel output and any late
    /// sprite fetches (including off the right edge) have drained.
    #[inline(always)]
    fn hblank_drained(&self) -> bool {
        self.mode == Mode::Hblank
            && self.dot > self.hblank_dot
            && self.pixel_x == WIDTH as u8
            && self.fetch_delay == 0
            && !self.sprite_fetcher.busy()
            && self.no_reachable_sprites()
    }

    /// Map base, map row, and tile row for whichever layer (window or BG)
    /// the pixel fetcher is currently drawing.
    #[inline(always)]
    fn active_map_coords(&self) -> (usize, usize, usize) {
        if self.window_active {
            let map_base = if self.lcdc & LCDC_WIN_MAP != 0 {
                TILE_MAP_HIGH
            } else {
                TILE_MAP_LOW
            };
            (
                map_base,
                usize::from(self.window_line >> 3),
                usize::from(self.window_line & 7),
            )
        } else {
            let y = self.line.wrapping_add(self.scy);
            let map_base = if self.lcdc & LCDC_BG_MAP != 0 {
                TILE_MAP_HIGH
            } else {
                TILE_MAP_LOW
            };
            (map_base, usize::from(y >> 3), usize::from(y & 7))
        }
    }

    /// Advance without intervening bus accesses. The HBlank request is a
    /// latch, so a bus servicing active HDMA must not batch past its edges.
    pub fn advance(&mut self, Dots(mut dots): Dots, interrupts: &mut Interrupts) {
        if !self.enabled() {
            return;
        }
        // Leave the LY/window latch, line 153 comparison, interrupt lead
        // and line rollover to the single-dot clock (except the common
        // drained-HBlank and dot-0..4 fast paths below).
        // A normal-speed LCD origin can coexist with the two-dot
        // double-speed OAM lead after KEY1, placing the edge at dot 450.
        let last_batch_dot = DOTS_PER_LINE
            - self.irq_lead
            - if self.double_speed() {
                super::DOUBLE_IRQ_LEAD_DOTS
            } else {
                0
            }
            - 1;
        while dots != 0 {
            if self.dot == 0 && dots >= u32::from(DOTS_PER_LINE) {
                if self.line < VISIBLE_LINES - 1
                    && !self.brief_hblank
                    && self.stat & STAT_HBLANK_INT == 0
                    && (self.model.is_cgb() || (!self.window_active && self.wx != LAST_WX))
                {
                    if self.dmg_pixels.is_some() {
                        self.render_full_dmg_line(interrupts);
                    } else {
                        self.render_full_cgb_line(interrupts);
                    }
                    dots -= u32::from(DOTS_PER_LINE);
                    continue;
                }
                if self.line >= VISIBLE_LINES && self.line < LINE_COUNT - 1 {
                    self.ly = self.line;
                    self.lyc_match = self.lyc == self.line + 1;
                    self.evaluate_line_as(Mode::Vblank, interrupts);
                    self.line += 1;
                    self.start_line(interrupts);
                    dots -= u32::from(DOTS_PER_LINE);
                    continue;
                }
            }
            // Dots 0..LY_UPDATE_DOT of a normal visible line only scan the
            // first two OAM entries and then latch `ly` and `window_triggered`.
            if self.dot == 0
                && dots >= u32::from(LY_UPDATE_DOT)
                && self.line < VISIBLE_LINES
                && !self.brief_hblank
            {
                self.advance_scan(LY_UPDATE_DOT);
                self.ly = self.line;
                if self.lcdc & LCDC_WIN_ENABLE != 0 && self.wy == self.ly {
                    self.window_triggered = true;
                }
                dots -= u32::from(LY_UPDATE_DOT);
                continue;
            }
            if self.dot >= last_batch_dot {
                let consumed = self.try_finish_hblank_line(dots, interrupts);
                if consumed != 0 {
                    dots -= u32::from(consumed);
                    continue;
                }
            }
            if self.dot < LY_UPDATE_DOT
                || self.dot >= last_batch_dot
                || (self.line == LINE_COUNT - 1 && self.dot < self.lyc_zero_dot())
            {
                self.tick(interrupts);
                #[cfg(feature = "stats")]
                {
                    self.work.detailed_dots += 1;
                }
                dots -= 1;
                continue;
            }
            let start = self.dot;
            let end = start + dots.min(u32::from(last_batch_dot - start)) as u16;
            if self.line >= VISIBLE_LINES {
                self.dot = end;
            } else if start < self.last_pre_draw_dot() {
                self.advance_scan(end.min(self.last_pre_draw_dot()));
            } else {
                self.advance_visible_span(end, interrupts);
            }
            dots -= u32::from(self.dot - start);
        }
    }

    /// Advance from the end of OAM scan through drawing and any remaining HBlank.
    #[inline]
    fn advance_visible_span(&mut self, end: u16, interrupts: &mut Interrupts) {
        while self.dot < end {
            if self.hblank_drained() {
                self.dot = end;
                break;
            }
            if self.dmg_pixels.is_none()
                && self.dot == OAM_SCAN_DOTS
                && self.mode == Mode::OamScan
                && !self.brief_hblank
                && self.try_render_cgb_background(end, interrupts)
            {
                continue;
            }
            if self.dmg_pixels.is_none()
                && self.mode == Mode::Drawing
                && self.pixel_x >= (WIDTH - TILE_PIXELS) as u8
                && end > self.hblank_dot
                && self.try_finish_cgb_line(end, interrupts)
            {
                break;
            }
            if self.try_skip_fetch_delay(end) {
                continue;
            }
            if self.dmg_pixels.is_none() && self.try_skip_cgb_fine_scroll(end) {
                continue;
            }
            if self.dmg_pixels.is_none()
                && self.mode == Mode::Drawing
                && self.fetch_delay == 0
                && if self.window_active {
                    self.discarded == 0 && self.fetch_column != 0
                } else {
                    !self.discarding_fine_scroll()
                }
            {
                let win_x = if !self.window_active
                    && self.window_triggered
                    && self.lcdc & LCDC_WIN_ENABLE != 0
                    && self.line_wx() <= (WIDTH as u8 - 1) + WX_OFFSET
                {
                    self.line_wx().saturating_sub(WX_OFFSET)
                } else {
                    WIDTH as u8
                };
                let stop = end.min(self.hblank_irq_dot().saturating_sub(1));
                if self.dot < stop && (self.pixel_x < win_x || win_x == WIDTH as u8) {
                    self.advance_cgb_drawing(stop, win_x);
                    continue;
                }
            }
            let tiles = if self.mode == Mode::Drawing
                && self.fetch_delay == 0
                && !self.sprite_fetcher.busy()
                && self.fetcher.at_tile_start()
            {
                self.batchable_tiles(end)
            } else {
                0
            };
            if tiles != 0 {
                if self.bg_fifo.is_empty() {
                    self.batch_tile();
                } else if self.dmg_pixels.is_some() {
                    self.batch_dmg_tiles(tiles);
                } else {
                    self.batch_cgb_tiles(tiles);
                }
            } else {
                self.dot += 1;
                self.tick_visible(interrupts);
                #[cfg(feature = "stats")]
                {
                    self.work.detailed_dots += 1;
                }
            }
        }
    }

    // A STAT interrupt can split the line just before the last pixels.
    // Drain already queued pixels without rechecking all drawing events
    // on each intervening dot. The next fetch must not push another tile.
    fn try_finish_cgb_line(&mut self, end: u16, interrupts: &mut Interrupts) -> bool {
        let left = WIDTH as u8 - self.pixel_x;
        if self.irq_lead != super::DOUBLE_IRQ_LEAD_DOTS
            || self.dot + u16::from(left) > end
            || self.bg_fifo.len() < usize::from(left)
            || self.fetch_delay != 0
            || (self.tiles_pushed < LINE_TILES && self.fetcher.dots_to_push() <= left)
            || self.sprite_fetcher.busy()
            || !self.no_reachable_sprites()
            || self.window_pending()
            || (self.window_active && self.discarded != 0)
        {
            return false;
        }
        if self.dot < self.hblank_irq_dot() {
            self.evaluate_line_as(Mode::Hblank, interrupts);
        }
        if self.dot < self.hdma_dot() {
            self.hdma_request = true;
        }
        for _ in 0..left {
            self.fetch_background(false);
            self.tick_pixel_output();
        }
        self.dot = end;
        self.mode = Mode::Hblank;
        self.evaluate_stat(interrupts);
        true
    }

    /// Finish a drained visible HBlank line across `irq_dot` and line rollover
    /// in one step instead of stepping dots 451..456 individually.
    #[inline(always)]
    fn try_finish_hblank_line(&mut self, dots: u32, interrupts: &mut Interrupts) -> u16 {
        if self.line >= VISIBLE_LINES - 1
            || !self.hblank_drained()
            || dots < u32::from(DOTS_PER_LINE - self.dot)
        {
            return 0;
        }
        let rem = DOTS_PER_LINE - self.dot;
        let irq_dot = DOTS_PER_LINE - self.irq_lead;
        if self.dot < irq_dot {
            self.dot = irq_dot;
            self.line_coincidence(interrupts);
            if self.lyc_match {
                self.evaluate_stat(interrupts);
            }
            self.evaluate_line_as(Mode::OamScan, interrupts);
        }
        self.dot = 0;
        self.line += 1;
        self.start_line(interrupts);
        rem
    }

    /// Skip idle `fetch_delay` startup dots when neither a sprite fetch nor
    /// a window transition can start during the delay.
    #[inline(always)]
    fn try_skip_fetch_delay(&mut self, end: u16) -> bool {
        if self.mode != Mode::Drawing
            || self.fetch_delay == 0
            || self.sprite_fetcher.busy()
            || !self.bg_fifo.is_empty()
            || (self.next_sprite < self.sprite_count
                && i16::from(self.sprites[self.next_sprite].x) - OAM_X_OFFSET
                    <= i16::from(self.pixel_x))
            || (!self.window_active
                && self.window_triggered
                && self.lcdc & LCDC_WIN_ENABLE != 0
                && self.line_wx() <= (WIDTH as u8 - 1) + WX_OFFSET
                && self.line_wx().saturating_sub(WX_OFFSET) == self.pixel_x)
        {
            return false;
        }
        let stop = end.min(self.hblank_irq_dot().saturating_sub(1));
        if self.dot >= stop {
            return false;
        }
        let skip = self.fetch_delay.min(stop - self.dot);
        self.fetch_delay -= skip;
        self.dot += skip;
        true
    }

    /// Collapse CGB's initial tile fetch and `scx & 7` fine-scroll pixel
    /// discards into one step, advancing the fetcher by `fine_scroll - 1`
    /// dots afterward so mid-line snapshots stay byte-for-byte identical.
    #[inline(always)]
    fn try_skip_cgb_fine_scroll(&mut self, end: u16) -> bool {
        if self.mode != Mode::Drawing
            || self.fetch_delay != 0
            || self.window_active
            || self.pixel_x != 0
            || self.discarded != 0
            || !self.bg_fifo.is_empty()
            || !self.fetcher.at_tile_start()
            || self.sprite_fetcher.busy()
            || self.tiles_pushed >= LINE_TILES
            || !self.discarding_fine_scroll()
            || (self.next_sprite < self.sprite_count
                && i16::from(self.sprites[self.next_sprite].x) - OAM_X_OFFSET <= 0)
            || (self.window_triggered && self.lcdc & LCDC_WIN_ENABLE != 0 && self.wx <= WX_OFFSET)
        {
            return false;
        }
        let fine_scroll = self.latched_fine.unwrap_or(self.scx & 7);
        // One full tile fetch (8 dots) pushes tile 0 and discards its first
        // pixel on dot 8; the remaining `fine_scroll - 1` discards run while
        // the fetcher begins tile 1.
        let need = TILE_FETCH_DOTS + u16::from(fine_scroll - 1);
        let stop = end.min(self.hblank_irq_dot().saturating_sub(1));
        if self.dot + need > stop {
            return false;
        }
        let bg_y = self.line.wrapping_add(self.scy);
        let bg_layout = self.bg_layout();
        let map_row = bg_y >> 3;
        let tile_row = bg_y & 7;
        let vram = &self.vram;
        let read = |bank, addr| read_vram_bank(vram, bank, addr);
        let tile0 = self
            .fetcher
            .fetch_tile(&read, bg_layout, map_row, tile_row, true);
        self.bg_fifo.push_tile(tile0);
        self.tiles_pushed += 1;
        self.fetch_column = (self.fetch_column + 1) % MAP_COLUMNS;
        if self.tiles_pushed < LINE_TILES {
            self.fetcher.restart(self.fetch_column);
        }
        for _ in 0..fine_scroll {
            let _ = self.bg_fifo.pop();
        }
        self.discarded = fine_scroll;
        for _ in 0..(fine_scroll - 1) {
            let _ = self.fetcher.tick(&read, bg_layout, map_row, tile_row, true);
        }
        self.dot += need;
        true
    }

    #[inline]
    fn ensure_oam_mask(&mut self, obj_8x16: bool) {
        if !self.oam_mask_dirty && self.oam_mask_8x16 == obj_8x16 {
            return;
        }
        self.rebuild_oam_mask(obj_8x16);
    }

    #[cold]
    fn rebuild_oam_mask(&mut self, obj_8x16: bool) {
        self.oam_line_mask.fill(0);
        let height = if obj_8x16 { 16i16 } else { 8i16 };
        let entries = self.oam.as_chunks::<OAM_ENTRY_BYTES>().0;
        for (i, &[y, _, _, _]) in entries.iter().enumerate() {
            let top = i16::from(y) - i16::from(OAM_Y_OFFSET);
            let lo = top.max(0) as usize;
            let hi = (top + height).clamp(0, i16::from(VISIBLE_LINES)) as usize;
            if lo < hi {
                let bit = 1u64 << i;
                for slot in &mut self.oam_line_mask[lo..hi] {
                    *slot |= bit;
                }
            }
        }
        self.oam_mask_dirty = false;
        self.oam_mask_8x16 = obj_8x16;
    }

    fn advance_scan(&mut self, end: u16) {
        if !self.brief_hblank && self.fetches_objects() && self.sprite_count < MAX_SPRITES {
            let obj_8x16 = self.lcdc & LCDC_OBJ_8X16 != 0;
            self.ensure_oam_mask(obj_8x16);
            let line = self.line;
            let start_entry = usize::from(self.dot / OAM_ENTRY_DOTS);
            let end_entry = usize::from(end / OAM_ENTRY_DOTS);
            let range_mask = (1u64 << end_entry) - (1u64 << start_entry);
            let mut bits = self.oam_line_mask[usize::from(line)] & range_mask;
            if bits != 0 {
                let entries = self.oam.as_chunks::<OAM_ENTRY_BYTES>().0;
                while bits != 0 {
                    let entry = bits.trailing_zeros() as usize;
                    bits &= bits - 1;
                    let [y, x, tile, attributes] = entries[entry];
                    let row = line.wrapping_sub(y.wrapping_sub(OAM_Y_OFFSET));
                    self.sprites[self.sprite_count] = Sprite {
                        index: entry as u8,
                        x,
                        attributes,
                        tile,
                        row,
                    };
                    self.sprite_count += 1;
                    if self.sprite_count == MAX_SPRITES {
                        break;
                    }
                }
            }
        }
        self.dot = end;
    }

    /// Number of consecutive 8-dot tiles safe to batch right now.
    /// The first fetch starts empty (returns at most 1); steady fetches
    /// have seven queued pixels and can span multiple tiles until the next
    /// STAT edge, sprite start, window start or end of line.
    #[inline]
    fn batchable_tiles(&self, end: u16) -> u8 {
        if self.mode != Mode::Drawing
            || self.fetch_delay != 0
            || self.tiles_pushed >= LINE_TILES
            || !self.fetcher.at_tile_start()
            || self.sprite_fetcher.busy()
            || self.obj_fifo.len() != self.next_sprite * TILE_PIXELS
        {
            return 0;
        }
        let empty = self.bg_fifo.is_empty();
        if !empty && self.bg_fifo.len() != TILE_PIXELS - 1 {
            return 0;
        }
        // Fetches are sorted by X. OAM X is also the exclusive end
        // of an eight-pixel object, so DMG batching (and empty-FIFO
        // first-tile batching) resumes after it; CGB steady-state
        // batching can mix already-fetched sprites via `cgb_obj_line`.
        if (self.dmg_pixels.is_some() || empty)
            && self.next_sprite != 0
            && self.sprites[self.next_sprite - 1].x > self.pixel_x
        {
            return 0;
        }
        if self.window_active {
            if self.discarded != 0 || self.fetch_column == 0 {
                return 0;
            }
        } else if self.discarding_fine_scroll() {
            return 0;
        }
        let dot_limit = end.min(self.hblank_irq_dot().saturating_sub(1));
        if self.dot + TILE_FETCH_DOTS > dot_limit {
            return 0;
        }
        if self.pixel_x > (WIDTH - TILE_PIXELS) as u8 {
            return 0;
        }
        let mut max_tiles = if empty {
            1
        } else {
            ((dot_limit - self.dot) / TILE_FETCH_DOTS) as u8
        };
        max_tiles = max_tiles.min(LINE_TILES - self.tiles_pushed);
        max_tiles = max_tiles.min((WIDTH as u8 - self.pixel_x) / TILE_PIXELS as u8);
        if self.next_sprite < self.sprite_count {
            let safe_end = i16::from(self.sprites[self.next_sprite].x) - OAM_X_OFFSET - 1;
            let room = safe_end - i16::from(self.pixel_x) + 1;
            if room < TILE_PIXELS as i16 {
                return 0;
            }
            max_tiles = max_tiles.min((room / TILE_PIXELS as i16) as u8);
        }
        if !self.window_active && self.window_triggered && self.lcdc & LCDC_WIN_ENABLE != 0 {
            let win_x = self.line_wx().saturating_sub(WX_OFFSET);
            if win_x >= self.pixel_x {
                max_tiles = max_tiles.min((win_x - self.pixel_x) / TILE_PIXELS as u8);
            }
        }
        max_tiles
    }
}
