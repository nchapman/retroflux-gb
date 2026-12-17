//! LCD-local scheduling. Advance only to the bus horizon. Within that
//! span choose the largest safe unit (line, quiet interval, scan, tile or
//! dot) without changing the state visible at the next access.
//!
//! A whole-line path resumes at the start of the next line, including the
//! updated interrupt and window latches. A partial-line path can resume
//! in the middle of drawing: it must also leave the fetchers and pixel
//! queues ready for a single dot, a register write or a snapshot.

use super::render::{
    ATTR_BANK, ATTR_DMG_PALETTE, ATTR_FLIP_X, ATTR_FLIP_Y, ATTR_PALETTE, ATTR_PRIORITY, Fetcher,
    OAM_X_OFFSET, Sprite, TILE_FETCH_DOTS, TILE_PIXELS,
};
use super::{
    DOTS_PER_LINE, DRAW_DOTS, Dots, Interrupts, LCDC_BG_ENABLE, LCDC_BG_MAP, LCDC_BG_UNSIGNED,
    LCDC_OBJ_8X16, LCDC_OBJ_ENABLE, LCDC_WIN_ENABLE, LCDC_WIN_MAP, LINE_COUNT, LINE_TILES,
    LY_UPDATE_DOT, MAP_COLUMNS, MAX_SPRITES, Mode, OAM_ENTRY_BYTES, OAM_ENTRY_DOTS, OAM_SCAN_DOTS,
    OAM_Y_OFFSET, Ppu, SPRITE_LOOKAHEAD, STAT_HBLANK_INT, STAT_LYC_INT, STAT_OAM_INT,
    STAT_VBLANK_INT, VISIBLE_LINES, WIDTH, WX_OFFSET,
};

const TILE_MAP_LOW: usize = 0x1800;
const TILE_MAP_HIGH: usize = 0x1C00;
const VRAM_BANK_BYTES: usize = 0x2000;
const SIGNED_TILE_BASE: i32 = 0x1000;
const TILE_BYTES: usize = 16;
const TILE_ROW_BYTES: usize = 2;

/// Sprites with `OAM X > OFF_SCREEN_SPRITE_X` are past the right edge of the
/// screen plus lookahead (`160 + 8 + 8 = 176`), so the fetcher can never start
/// them during visible pixel output (`pixel_x <= 160`).
const OFF_SCREEN_SPRITE_X: u8 = WIDTH as u8 + OAM_X_OFFSET as u8 + SPRITE_LOOKAHEAD as u8;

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
    if (x as usize) < WIDTH + OAM_X_OFFSET as usize {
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
        } else if self.dot < self.hblank_dot {
            self.hblank_dot.min(line_irq_dot)
        } else if self.dot == self.hblank_dot || self.pixel_x < WIDTH as u8 {
            // On CGB, HDMA follows STAT by one dot. A late window
            // trigger can still change hblank_dot until output finishes.
            self.dot + 1
        } else {
            line_irq_dot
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

    /// Exact CGB HBlank dot for the current visible line during OAM scan,
    /// assuming no intervening OAM, LCDC, SCX or window writes.
    fn peek_cgb_hblank_dot(&self) -> u16 {
        let fine_scroll = self.scx & 7;
        let scroll_delay = u16::from(fine_scroll).next_multiple_of(super::HBLANK_DELAY_QUANTUM);
        let mut sprite_dots = 0u16;
        let mut waits = [0u8; LINE_TILES as usize + 1];
        let mut count = self.sprite_count;
        for sprite in &self.sprites[..count] {
            add_cgb_sprite_penalty(sprite.x, fine_scroll, &mut waits, &mut sprite_dots);
        }
        if count < MAX_SPRITES {
            let obj_8x16 = self.lcdc & LCDC_OBJ_8X16 != 0;
            let line = self.line;
            let start_entry = usize::from(self.dot / OAM_ENTRY_DOTS);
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
                    if row < height {
                        add_cgb_sprite_penalty(x, fine_scroll, &mut waits, &mut sprite_dots);
                        count += 1;
                        if count == MAX_SPRITES {
                            break;
                        }
                    }
                }
            }
        }
        if count > 0 {
            sprite_dots += waits.into_iter().map(u16::from).sum::<u16>();
            sprite_dots -= sprite_dots % super::HBLANK_DELAY_QUANTUM;
        }
        OAM_SCAN_DOTS + DRAW_DOTS + scroll_delay + sprite_dots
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
                let target = if self.dot < line_irq_dot {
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
            let min_next = if self.model.is_cgb() {
                OAM_SCAN_DOTS + DRAW_DOTS
            } else {
                OAM_SCAN_DOTS + DRAW_DOTS - self.irq_lead
            };
            if self.line < VISIBLE_LINES {
                let hblank_irq = if self.mode == Mode::OamScan && !self.brief_hblank {
                    if self.model.is_cgb() {
                        self.peek_cgb_hblank_dot()
                    } else {
                        min_next
                    }
                } else if self.brief_hblank {
                    min_next - u16::from(self.model.is_cgb())
                } else {
                    self.hblank_irq_dot()
                };
                if self.dot < hblank_irq {
                    dots = dots.min(u32::from(hblank_irq - self.dot));
                } else if self.window_pending() {
                    dots = 1;
                } else if self.mode != Mode::Hblank {
                    dots = dots.min(u32::from(
                        (self.hblank_dot + 1).saturating_sub(self.dot).max(1),
                    ));
                } else if self.line + 1 < VISIBLE_LINES {
                    dots = dots.min(u32::from(DOTS_PER_LINE - self.dot + min_next));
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
                !self.brief_hblank
                    && self.dot >= LY_UPDATE_DOT
                    && next_dot < u32::from(self.last_pre_draw_dot())
            }
            Mode::Drawing if self.model.is_cgb() => {
                // STAT can precede the rounded deadline by three dots
                // plus up to three more from fine-scroll rounding.
                next_dot + 6 < u32::from(self.hblank_dot)
            }
            Mode::Drawing => next_dot <= u32::from(self.hblank_irq_dot()),
            Mode::Hblank => !self.brief_hblank && self.dot > self.hblank_dot && next_dot < line_end,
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
    pub fn ly_unchanged_for(&self, elapsed: u32, double_speed: bool) -> bool {
        if !self.lcd_enabled() {
            return true;
        }
        let lead = super::CpuTicks::M_CYCLE.dots_ceil(double_speed).0;
        self.dot >= LY_UPDATE_DOT
            && self.line < LINE_COUNT - 1
            && u32::from(self.dot) + elapsed < u32::from(DOTS_PER_LINE) - lead
    }

    /// True when no remaining unscanned sprite on this line can be triggered
    /// by the sprite lookahead window (`pixel_x <= 160`).
    #[inline(always)]
    fn no_reachable_sprites(&self) -> bool {
        self.next_sprite == self.sprite_count
            || self.sprites[self.next_sprite].x > OFF_SCREEN_SPRITE_X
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
        let last_batch_dot = DOTS_PER_LINE - self.irq_lead - 1;
        while dots != 0 {
            if self.dot == 0 && dots >= u32::from(DOTS_PER_LINE) {
                if self.line < VISIBLE_LINES - 1
                    && !self.brief_hblank
                    && self.stat & STAT_HBLANK_INT == 0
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
                while self.dot < end {
                    if self.hblank_drained() {
                        self.dot = end;
                        break;
                    }
                    if self.dmg_pixels.is_none()
                        && self.dot == OAM_SCAN_DOTS
                        && self.mode == Mode::OamScan
                        && !self.brief_hblank
                        && self.sprite_count == 0
                        && self.try_render_cgb_drawing_no_sprites(end, interrupts)
                    {
                        continue;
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
                            && self.wx <= (WIDTH as u8 - 1) + WX_OFFSET
                        {
                            self.wx.saturating_sub(WX_OFFSET)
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
                        if !self.bg_fifo.is_empty() {
                            if self.dmg_pixels.is_some() {
                                self.batch_dmg_tiles(tiles);
                            } else {
                                self.batch_cgb_tiles(tiles);
                            }
                        } else {
                            self.batch_tile();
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
            dots -= u32::from(self.dot - start);
        }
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
            self.latch_lyc();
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
                    <= i16::from(self.pixel_x) + SPRITE_LOOKAHEAD)
            || (!self.window_active
                && self.window_triggered
                && self.lcdc & LCDC_WIN_ENABLE != 0
                && self.wx <= (WIDTH as u8 - 1) + WX_OFFSET
                && self.wx.saturating_sub(WX_OFFSET) == self.pixel_x)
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
                && i16::from(self.sprites[self.next_sprite].x) - OAM_X_OFFSET <= SPRITE_LOOKAHEAD)
            || (self.window_triggered && self.lcdc & LCDC_WIN_ENABLE != 0 && self.wx <= WX_OFFSET)
        {
            return false;
        }
        let fine_scroll = self.scx & 7;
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

    /// Fast-render a sprite-free, window-free CGB Drawing phase from
    /// `dot == OAM_SCAN_DOTS` through `hblank_irq_dot() - 1` using
    /// `render_cgb_span`, while leaving every internal FIFO and fetcher field
    /// byte-for-byte identical to the dot pipeline.
    fn try_render_cgb_drawing_no_sprites(&mut self, end: u16, interrupts: &mut Interrupts) -> bool {
        if self.window_triggered
            && self.lcdc & LCDC_WIN_ENABLE != 0
            && self.wx <= (WIDTH as u8 - 1) + WX_OFFSET
        {
            return false;
        }
        let fine_scroll = self.scx & 7;
        let scroll_delay = u16::from(fine_scroll).next_multiple_of(super::HBLANK_DELAY_QUANTUM);
        let expected_hblank = OAM_SCAN_DOTS + DRAW_DOTS + scroll_delay;
        let target_dot = expected_hblank;
        if end < target_dot {
            return false;
        }
        // Enter Drawing at dot 81 (evaluates STAT and sets hblank_dot).
        self.dot = OAM_SCAN_DOTS + 1;
        self.mode = Mode::Drawing;
        self.evaluate_stat(interrupts);
        self.hblank_dot = expected_hblank;

        // Render all 160 pixels directly into the scanline buffer.
        let line = usize::from(self.line);
        let bg_y = self.line.wrapping_add(self.scy);
        let map_base = if self.lcdc & LCDC_BG_MAP != 0 {
            TILE_MAP_HIGH
        } else {
            TILE_MAP_LOW
        };
        let unsigned_tiles = self.lcdc & LCDC_BG_UNSIGNED != 0;
        let bg_rgb565 = *self.bg_palette.rgb565_table();
        render_cgb_span(
            &self.vram,
            &mut self.frame[line],
            None,
            &bg_rgb565,
            CgbSpan {
                map_row_base: map_base | (usize::from(bg_y >> 3) << 5),
                tile_row: usize::from(bg_y & 7),
                start_col: self.scx >> 3,
                columns: 0..WIDTH,
                first_skip: usize::from(fine_scroll),
                unsigned_tiles,
            },
        );

        // Reconstruct the exact end-of-drawing pipeline state for snapshots:
        // tile 0..tiles_pushed alternate slots[0..8] (even) and slots[8..16] (odd).
        let c0 = self.scx >> 3;
        let bg_layout = self.bg_layout();
        let map_row = bg_y >> 3;
        let tile_row = bg_y & 7;
        let vram = &self.vram;
        let read = |bank, addr| read_vram_bank(vram, bank, addr);

        let tiles_pushed = 20 + u8::from(fine_scroll != 0);
        let last_even = if fine_scroll == 0 { 18u8 } else { 20u8 };
        let last_odd = 19u8;
        self.fetcher.restart((c0 + last_even) & 31);
        let even_pixels = self
            .fetcher
            .fetch_tile(&read, bg_layout, map_row, tile_row, true);
        self.fetcher.restart((c0 + last_odd) & 31);
        let odd_pixels = self
            .fetcher
            .fetch_tile(&read, bg_layout, map_row, tile_row, true);
        self.bg_fifo.clear();
        self.bg_fifo.write_tile_at(0, even_pixels);
        self.bg_fifo.write_tile_at(TILE_PIXELS, odd_pixels);

        // Advance the fetcher through the exact partial tile in progress when
        // pixel_x reached 160.
        let final_col = (c0 + tiles_pushed) & 31;
        let partial_dots = if fine_scroll == 0 { 7 } else { fine_scroll - 1 };
        self.fetcher.restart(final_col);
        for _ in 0..partial_dots {
            let _ = self.fetcher.tick(&read, bg_layout, map_row, tile_row, true);
        }

        self.tiles_pushed = tiles_pushed;
        self.fetch_column = final_col;
        self.pixel_x = WIDTH as u8;
        self.discarded = fine_scroll;
        self.fetch_delay = 0;
        self.dot = target_dot;
        self.evaluate_line_as(Mode::Hblank, interrupts);
        #[cfg(feature = "stats")]
        {
            self.work.fast_tiles += (WIDTH / TILE_PIXELS) as u64;
        }
        true
    }

    /// Stamp one newly-fetched CGB sprite tile into the derived per-line
    /// object cache, preserving CGB's OAM-index priority.
    #[inline]
    fn stamp_cgb_obj_sprite(
        &mut self,
        idx: usize,
        pixels: &[super::render::SpritePixel; TILE_PIXELS],
    ) {
        if self.cgb_obj_synced == 0 {
            self.cgb_obj_line.fill(0);
        }
        let oam_index = self.sprites[idx].index;
        for &pixel in pixels {
            stamp_cgb_obj_pixel(&mut self.cgb_obj_line, oam_index, pixel);
        }
    }

    /// Ensure `cgb_obj_line` reflects the first `fetched` sprites in `obj_fifo`.
    /// Normally already up to date via `push_cgb_obj_tile`; only runs the cold
    /// rebuild after a mid-line save-state restore or a dot-stepped fetch.
    #[inline]
    fn sync_cgb_obj_line(&mut self, fetched: usize) {
        if usize::from(self.cgb_obj_synced) >= fetched {
            return;
        }
        self.sync_cgb_obj_line_slow(fetched);
    }

    #[cold]
    fn sync_cgb_obj_line_slow(&mut self, fetched: usize) {
        if self.cgb_obj_synced == 0 {
            self.cgb_obj_line.fill(0);
        }
        let mut idx = usize::from(self.cgb_obj_synced);
        while idx < fetched {
            let oam_index = self.sprites[idx].index;
            let base = TILE_PIXELS * idx;
            for k in 0..TILE_PIXELS {
                if let Some(pixel) = self.obj_fifo.get(base + k) {
                    stamp_cgb_obj_pixel(&mut self.cgb_obj_line, oam_index, pixel);
                }
            }
            idx += 1;
        }
        self.cgb_obj_synced = fetched as u8;
    }

    #[inline]
    fn push_cgb_obj_tile(&mut self, pixels: [super::render::SpritePixel; TILE_PIXELS]) {
        let idx = self.obj_fifo.len() / TILE_PIXELS;
        self.obj_fifo.push_tile(pixels);
        if usize::from(self.cgb_obj_synced) == idx {
            self.stamp_cgb_obj_sprite(idx, &pixels);
            self.cgb_obj_synced = (idx + 1) as u8;
        }
    }

    /// Tight CGB Drawing loop between `self.dot` and `stop` (strictly before
    /// `hblank_irq_dot`) when no fine-scroll or window-clip discard is active
    /// and no window transition can occur mid-span. Hoists line-invariant state,
    /// batches tiles both with and without already-fetched sprites, and skips
    /// trailing dots once all pixels and sprites have completed, while keeping
    /// every mid-line snapshot identical to the dot pipeline.
    fn advance_cgb_drawing(&mut self, stop: u16, win_x: u8) {
        let line_idx = usize::from(self.line);
        let (bg_layout, map_row, tile_row) = if self.window_active {
            (
                self.window_layout(),
                self.window_line >> 3,
                self.window_line & 7,
            )
        } else {
            let bg_y = self.line.wrapping_add(self.scy);
            (self.bg_layout(), bg_y >> 3, bg_y & 7)
        };
        let obj_8x16 = self.lcdc & LCDC_OBJ_8X16 != 0;
        let obj_enabled = self.lcdc & LCDC_OBJ_ENABLE != 0;
        let bg_priority_master = self.lcdc & LCDC_BG_ENABLE != 0;
        if obj_enabled {
            self.sync_cgb_obj_line(self.obj_fifo.len() / TILE_PIXELS);
        }

        while self.dot < stop {
            if self.pixel_x == win_x && win_x < WIDTH as u8 {
                break;
            }
            if self.pixel_x as usize == WIDTH {
                if !self.sprite_fetcher.busy() && self.no_reachable_sprites() {
                    self.dot = stop;
                    break;
                }
            } else if self.sprite_fetcher.busy() {
                if self.try_finish_cgb_sprite_fetch(
                    stop,
                    win_x,
                    line_idx,
                    obj_8x16,
                    obj_enabled,
                    bg_priority_master,
                ) {
                    continue;
                }
            } else {
                if self.fetcher.at_tile_start() {
                    let tiles = self.batchable_tiles(stop);
                    if tiles != 0 {
                        if !self.bg_fifo.is_empty() {
                            self.batch_cgb_tiles(tiles);
                        } else {
                            self.batch_tile();
                        }
                        continue;
                    }
                }
                if self.try_finish_cgb_bg_tile(
                    stop,
                    win_x,
                    line_idx,
                    bg_layout,
                    map_row,
                    tile_row,
                    obj_enabled,
                    bg_priority_master,
                ) {
                    continue;
                }
            }

            self.dot += 1;
            #[cfg(feature = "stats")]
            {
                self.work.detailed_dots += 1;
            }

            // Background fetcher.
            if self.pixel_x as usize != WIDTH
                && self.tiles_pushed < LINE_TILES
                && !self.sprite_fetcher.busy()
                && !self.fetcher.try_tick_wait(true)
            {
                let vram = &self.vram;
                let read = |bank, addr| read_vram_bank(vram, bank, addr);
                if let Some(tile) = self.fetcher.tick(&read, bg_layout, map_row, tile_row, true) {
                    self.bg_fifo.push_tile(tile);
                    self.tiles_pushed += 1;
                    self.fetch_column = (self.fetch_column + 1) % MAP_COLUMNS;
                    if self.tiles_pushed < LINE_TILES {
                        self.fetcher.restart(self.fetch_column);
                    }
                }
            }

            // Sprite fetcher.
            if self.sprite_fetcher.busy() {
                let vram = &self.vram;
                let read = |bank, addr| read_vram_bank(vram, bank, addr);
                if let Some((_, pixels)) = self.sprite_fetcher.tick(&read, obj_8x16) {
                    self.push_cgb_obj_tile(pixels);
                }
            } else if self.next_sprite < self.sprite_count {
                let due = (i16::from(self.sprites[self.next_sprite].x) - OAM_X_OFFSET)
                    <= self.pixel_x as i16 + SPRITE_LOOKAHEAD;
                if due {
                    let sprite = self.sprites[self.next_sprite];
                    self.next_sprite += 1;
                    self.sprite_fetcher.start(sprite, true);
                }
            }

            // Pixel output.
            if self.pixel_x as usize == WIDTH {
                continue;
            }
            let fetched = self.obj_fifo.len() / TILE_PIXELS;
            if fetched < self.sprite_count
                && self.sprites[fetched].x <= self.pixel_x + OAM_X_OFFSET as u8
            {
                continue;
            }
            let Some(bg) = self.bg_fifo.pop() else {
                continue;
            };
            #[cfg(feature = "stats")]
            {
                self.work.detailed_pixels += 1;
                self.work.pixels_after_sprite_start += u64::from(self.next_sprite != 0);
            }
            self.emit_cgb_pixel(line_idx, bg, obj_enabled, bg_priority_master);
        }
    }

    /// Collapse an active CGB sprite fetch (up to 6 dots) into one step:
    /// emit any unblocked BG pixels during the first `rem - 1` dots, push
    /// the finished sprite tile on dot `rem`, and emit the final dot's pixel
    /// if the next unfetched sprite does not stall it.
    #[inline(always)]
    fn try_finish_cgb_sprite_fetch(
        &mut self,
        stop: u16,
        win_x: u8,
        line_idx: usize,
        obj_8x16: bool,
        obj_enabled: bool,
        bg_priority_master: bool,
    ) -> bool {
        let rem = self.sprite_fetcher.dots_remaining();
        if self.dot + u16::from(rem) > stop || (win_x != WIDTH as u8 && self.pixel_x + rem > win_x)
        {
            return false;
        }
        let mut fetched = self.obj_fifo.len() / TILE_PIXELS;
        let limit_x = if fetched < self.sprite_count {
            self.sprites[fetched]
                .x
                .saturating_sub(OAM_X_OFFSET as u8)
                .min(WIDTH as u8)
        } else {
            WIDTH as u8
        };
        let pre_out = (rem - 1)
            .min(self.bg_fifo.len() as u8)
            .min(limit_x.saturating_sub(self.pixel_x));
        for _ in 0..pre_out {
            let bg = self.bg_fifo.pop().unwrap();
            self.emit_cgb_pixel(line_idx, bg, obj_enabled, bg_priority_master);
        }
        let vram = &self.vram;
        let read = |bank, addr| read_vram_bank(vram, bank, addr);
        let pixels = self.sprite_fetcher.finish(&read, obj_8x16);
        self.push_cgb_obj_tile(pixels);
        fetched += 1;
        if (self.pixel_x as usize) < WIDTH
            && !(fetched < self.sprite_count
                && self.sprites[fetched].x <= self.pixel_x + OAM_X_OFFSET as u8)
            && let Some(bg) = self.bg_fifo.pop()
        {
            self.emit_cgb_pixel(line_idx, bg, obj_enabled, bg_priority_master);
        }
        self.dot += u16::from(rem);
        true
    }

    /// Finish the current CGB BG/window tile (at tile start or mid-tile after
    /// a sprite fetch) in one step when no new sprite fetch can start during
    /// the remaining `rem` dots and the FIFO has room for the pushed tile.
    #[inline(always)]
    #[allow(clippy::too_many_arguments)]
    fn try_finish_cgb_bg_tile(
        &mut self,
        stop: u16,
        win_x: u8,
        line_idx: usize,
        bg_layout: super::render::TileLayout,
        map_row: u8,
        tile_row: u8,
        obj_enabled: bool,
        bg_priority_master: bool,
    ) -> bool {
        let rem = self.fetcher.dots_to_push();
        if rem == 0
            || self.tiles_pushed >= LINE_TILES
            || self.dot + u16::from(rem) > stop
            || self.obj_fifo.len() != self.next_sprite * TILE_PIXELS
        {
            return false;
        }
        let pre_pops = usize::from(rem - 1).min(self.bg_fifo.len());
        let out_count = pre_pops + 1;
        if self.bg_fifo.len() - pre_pops > TILE_PIXELS
            || usize::from(self.pixel_x) + out_count > usize::from(win_x)
            || (self.next_sprite < self.sprite_count
                && i16::from(self.sprites[self.next_sprite].x) - OAM_X_OFFSET - SPRITE_LOOKAHEAD
                    <= i16::from(self.pixel_x) + pre_pops as i16)
        {
            return false;
        }
        let fetched = self.next_sprite;
        let vram = &self.vram;
        let read = |bank, addr| read_vram_bank(vram, bank, addr);
        let next_tile = self
            .fetcher
            .finish_current_tile(&read, bg_layout, map_row, tile_row, true);
        let mut bg_pixels = [super::render::BgPixel::default(); TILE_PIXELS];
        for slot in &mut bg_pixels[..pre_pops] {
            *slot = self.bg_fifo.pop().unwrap();
        }
        self.bg_fifo.push_tile(next_tile);
        bg_pixels[pre_pops] = self.bg_fifo.pop().unwrap();
        self.tiles_pushed += 1;
        self.fetch_column = (self.fetch_column + 1) % MAP_COLUMNS;
        if self.tiles_pushed < LINE_TILES {
            self.fetcher.restart(self.fetch_column);
        }
        let base_x = usize::from(self.pixel_x);
        let bg_rgb565 = self.bg_palette.rgb565_table();
        if obj_enabled && fetched != 0 && usize::from(self.sprites[fetched - 1].x) > base_x {
            let obj_rgb565 = self.obj_palette.rgb565_table();
            for (dx, &bg) in bg_pixels[..out_count].iter().enumerate() {
                let px = base_x + dx;
                let bg_color =
                    bg_rgb565[((usize::from(bg.palette) & 7) << 2) | (usize::from(bg.shade) & 3)];
                self.frame[line_idx][px] = mix_cgb_pixel(
                    self.cgb_obj_line[px],
                    bg.shade,
                    bg.priority,
                    bg_color,
                    bg_priority_master,
                    obj_rgb565,
                );
            }
        } else {
            for (dx, &bg) in bg_pixels[..out_count].iter().enumerate() {
                self.frame[line_idx][base_x + dx] =
                    bg_rgb565[((usize::from(bg.palette) & 7) << 2) | (usize::from(bg.shade) & 3)];
            }
        }
        self.advance_output(out_count as u8);
        self.dot += u16::from(rem);
        #[cfg(feature = "stats")]
        {
            self.work.fast_tiles += 1;
        }
        true
    }

    #[inline(always)]
    fn emit_cgb_pixel(
        &mut self,
        line_idx: usize,
        bg: super::render::BgPixel,
        obj_enabled: bool,
        bg_priority_master: bool,
    ) {
        let px = usize::from(self.pixel_x);
        let obj = if obj_enabled && self.cgb_obj_synced != 0 {
            self.cgb_obj_line[px]
        } else {
            0
        };
        let bg_color = self.bg_palette.rgb565_table()
            [((usize::from(bg.palette) & 7) << 2) | (usize::from(bg.shade) & 3)];
        self.frame[line_idx][px] = mix_cgb_pixel(
            obj,
            bg.shade,
            bg.priority,
            bg_color,
            bg_priority_master,
            self.obj_palette.rgb565_table(),
        );
        self.advance_output(1);
    }

    /// Number of consecutive 8-dot tiles safe to batch right now.
    /// The first fetch starts empty (returns at most 1); steady fetches
    /// have seven queued pixels and can span multiple tiles until the next
    /// STAT edge, sprite lookahead, window start or end of line.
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
            let safe_end =
                i16::from(self.sprites[self.next_sprite].x) - OAM_X_OFFSET - SPRITE_LOOKAHEAD - 1;
            let room = safe_end - i16::from(self.pixel_x) + 1;
            if room < TILE_PIXELS as i16 {
                return 0;
            }
            max_tiles = max_tiles.min((room / TILE_PIXELS as i16) as u8);
        }
        if !self.window_active && self.window_triggered && self.lcdc & LCDC_WIN_ENABLE != 0 {
            let win_x = self.wx.saturating_sub(WX_OFFSET);
            if win_x >= self.pixel_x {
                max_tiles = max_tiles.min((win_x - self.pixel_x) / TILE_PIXELS as u8);
            }
        }
        max_tiles
    }

    /// Emit `count` steady-state DMG background/window tiles directly from
    /// VRAM without round-tripping intermediate tiles through `bg_fifo`.
    /// Only the final two tiles populate the 16-slot FIFO so mid-line
    /// snapshots stay byte-for-byte identical to the dot pipeline.
    fn batch_dmg_tiles(&mut self, count: u8) {
        let count_usize = usize::from(count);
        let bgp = if self.lcdc & LCDC_BG_ENABLE != 0 {
            self.bgp
        } else {
            0
        };
        let (shades, colors) = dmg_palette_lut(bgp, self.dmg_palette[0]);
        let (map_base, map_row, tile_row) = self.active_map_coords();
        let map_row_base = map_base | (map_row << 5);
        let tile_row_offset = tile_row * TILE_ROW_BYTES;
        let unsigned_tiles = self.lcdc & LCDC_BG_UNSIGNED != 0;

        let line = usize::from(self.line);
        let mut dst = usize::from(self.pixel_x);
        let frame_row = &mut self.frame[line];
        let dmg_row = &mut self.dmg_pixels.as_mut().unwrap()[line];

        // Emit the seven pixels already queued in bg_fifo.
        for i in 0..TILE_PIXELS - 1 {
            let shade = usize::from(self.bg_fifo.peek(i).shade);
            dmg_row[dst + i] = shades[shade];
            frame_row[dst + i] = colors[shade];
        }
        dst += TILE_PIXELS - 1;

        let mut col = self.fetch_column;
        let first_col = self.fetcher.column();
        let mut prev_low = 0u8;
        let mut prev_high = 0u8;
        let mut last_tile = 0u8;
        let mut last_low = 0u8;
        let mut last_high = 0u8;
        let mut last_col = first_col;

        for t in 0..count_usize {
            let tile_col = if t == 0 { first_col } else { col };
            let tile_id = self.vram[map_row_base | usize::from(tile_col)];
            let tile_addr = tile_address(tile_id, tile_row_offset, unsigned_tiles);
            let low = self.vram[tile_addr];
            let high = self.vram[tile_addr + 1];

            if t + 1 < count_usize {
                if (low | high) == 0 {
                    dmg_row[dst..dst + TILE_PIXELS].fill(shades[0]);
                    frame_row[dst..dst + TILE_PIXELS].fill(colors[0]);
                } else {
                    let mut lo = low;
                    let mut hi = high;
                    for i in (0..TILE_PIXELS).rev() {
                        let idx = usize::from((lo & 1) | ((hi & 1) << 1));
                        dmg_row[dst + i] = shades[idx];
                        frame_row[dst + i] = colors[idx];
                        lo >>= 1;
                        hi >>= 1;
                    }
                }
                dst += TILE_PIXELS;
                if t + 2 == count_usize {
                    prev_low = low;
                    prev_high = high;
                }
            } else {
                let idx0 = usize::from(((low >> 7) & 1) | (((high >> 7) & 1) << 1));
                dmg_row[dst] = shades[idx0];
                frame_row[dst] = colors[idx0];
                last_tile = tile_id;
                last_low = low;
                last_high = high;
                last_col = tile_col;
            }
            col = (col + 1) % MAP_COLUMNS;
        }

        if count_usize >= 2 {
            self.bg_fifo.advance_head(TILE_PIXELS * (count_usize - 2));
            self.bg_fifo
                .write_tile_at(TILE_PIXELS - 1, Fetcher::dmg_pixels(prev_low, prev_high));
            self.bg_fifo.advance_head(TILE_PIXELS);
        }
        self.bg_fifo
            .write_tile_at(TILE_PIXELS - 1, Fetcher::dmg_pixels(last_low, last_high));
        self.bg_fifo.advance_head(TILE_PIXELS);

        self.tiles_pushed += count;
        self.fetch_column = col;
        self.fetcher
            .finish_batch(last_tile, 0, last_low, last_high, last_col.wrapping_add(1));
        if self.tiles_pushed < LINE_TILES {
            self.fetcher.restart(self.fetch_column);
        }
        self.dot += u16::from(count) * TILE_FETCH_DOTS;
        #[cfg(feature = "stats")]
        {
            self.work.fast_tiles += u64::from(count);
        }
        self.advance_output(count * TILE_PIXELS as u8);
    }

    /// Render an entire unobserved DMG visible scanline (dots 0..456) directly
    /// into `frame` and `dmg_pixels` without running the dot pipeline.
    fn render_full_dmg_line(&mut self, interrupts: &mut Interrupts) {
        let line = self.line;
        self.ly = line;
        let win_enabled = self.lcdc & LCDC_WIN_ENABLE != 0;
        if win_enabled && self.wy == line {
            self.window_triggered = true;
        }
        let obj_8x16 = self.lcdc & LCDC_OBJ_8X16 != 0;
        self.scan_line_sprites(line, obj_8x16, true);
        self.render_dmg_line_pixels(line, obj_8x16);

        // End of line: STAT_HBLANK_INT is off, so during Drawing/HBlank only
        // LYC coincidence can hold the STAT line high before line_irq_dot.
        #[cfg(feature = "stats")]
        {
            self.work.fast_tiles += (WIDTH / TILE_PIXELS) as u64;
        }
        self.hdma_request = true;
        self.stat_line = self.lyc_match && self.stat & STAT_LYC_INT != 0;
        self.lyc_match = self.lyc == line + 1;
        self.evaluate_line_as(Mode::OamScan, interrupts);
        self.line += 1;
        self.start_line(interrupts);
    }

    fn render_dmg_line_pixels(&mut self, line: u8, obj_8x16: bool) {
        let win_enabled = self.lcdc & LCDC_WIN_ENABLE != 0;
        let win_active =
            self.window_triggered && win_enabled && self.wx <= (WIDTH as u8 - 1) + WX_OFFSET;
        let bg_end = if win_active {
            usize::from(self.wx.saturating_sub(WX_OFFSET))
        } else {
            WIDTH
        };
        let bg_enabled = self.lcdc & LCDC_BG_ENABLE != 0;
        let has_sprites = self.sprite_count != 0;
        let line_idx = usize::from(line);
        let mut bg_shades = [0u8; WIDTH];

        if !bg_enabled {
            self.dmg_pixels.as_mut().unwrap()[line_idx].fill(0);
            self.frame[line_idx].fill(self.dmg_palette[0][0]);
            if win_active {
                self.window_line = self.window_line.wrapping_add(1);
            }
        } else {
            let palette = dmg_palette_lut(self.bgp, self.dmg_palette[0]);
            let unsigned_tiles = self.lcdc & LCDC_BG_UNSIGNED != 0;
            let frame_row = &mut self.frame[line_idx];
            let dmg_row = &mut self.dmg_pixels.as_mut().unwrap()[line_idx];

            if bg_end > 0 {
                let bg_y = line.wrapping_add(self.scy);
                let map_base = if self.lcdc & LCDC_BG_MAP != 0 {
                    TILE_MAP_HIGH
                } else {
                    TILE_MAP_LOW
                };
                render_dmg_span(
                    &self.vram,
                    frame_row,
                    dmg_row,
                    has_sprites.then_some(&mut bg_shades),
                    &palette,
                    DmgSpan {
                        map_row_base: map_base | (usize::from(bg_y >> 3) << 5),
                        tile_row_offset: usize::from(bg_y & 7) * TILE_ROW_BYTES,
                        start_col: self.scx >> 3,
                        columns: 0..bg_end,
                        first_skip: usize::from(self.scx & 7),
                        unsigned_tiles,
                    },
                );
            }
            if win_active {
                let win_y = self.window_line;
                let map_base = if self.lcdc & LCDC_WIN_MAP != 0 {
                    TILE_MAP_HIGH
                } else {
                    TILE_MAP_LOW
                };
                render_dmg_span(
                    &self.vram,
                    frame_row,
                    dmg_row,
                    has_sprites.then_some(&mut bg_shades),
                    &palette,
                    DmgSpan {
                        map_row_base: map_base | (usize::from(win_y >> 3) << 5),
                        tile_row_offset: usize::from(win_y & 7) * TILE_ROW_BYTES,
                        start_col: 0,
                        columns: bg_end..WIDTH,
                        first_skip: usize::from(WX_OFFSET.saturating_sub(self.wx)),
                        unsigned_tiles,
                    },
                );
                self.window_line = self.window_line.wrapping_add(1);
            }
        }

        if has_sprites {
            self.composite_dmg_sprites(line_idx, obj_8x16, bg_enabled, &bg_shades);
        }
    }

    /// Emit `count` steady-state CGB background/window tiles directly from
    /// VRAM without round-tripping intermediate tiles through `bg_fifo`.
    /// When sprites have already been fetched on this line, composites them
    /// from the derived `cgb_obj_line` cache.
    fn batch_cgb_tiles(&mut self, count: u8) {
        let count_usize = usize::from(count);
        let (map_base, map_row, tile_row) = self.active_map_coords();
        let map_row_base = map_base | (map_row << 5);
        let unsigned_tiles = self.lcdc & LCDC_BG_UNSIGNED != 0;
        let bg_rgb565 = *self.bg_palette.rgb565_table();
        let obj_end = if self.lcdc & LCDC_OBJ_ENABLE != 0 && self.next_sprite != 0 {
            usize::from(self.sprites[self.next_sprite - 1].x).min(WIDTH)
        } else {
            0
        };
        let mix_obj = obj_end > usize::from(self.pixel_x);
        if mix_obj {
            self.sync_cgb_obj_line(self.obj_fifo.len() / TILE_PIXELS);
        }
        let bg_priority_master = self.lcdc & LCDC_BG_ENABLE != 0;
        let obj_rgb565 = if mix_obj {
            *self.obj_palette.rgb565_table()
        } else {
            [0; 32]
        };

        let line = usize::from(self.line);
        let mut dst = usize::from(self.pixel_x);
        let frame_row = &mut self.frame[line];

        // Emit the seven pixels already queued in bg_fifo.
        if mix_obj {
            for i in 0..TILE_PIXELS - 1 {
                let px = self.bg_fifo.peek(i);
                let col_x = dst + i;
                let obj = if col_x < obj_end {
                    self.cgb_obj_line[col_x]
                } else {
                    0
                };
                let bg_color =
                    bg_rgb565[((usize::from(px.palette) & 7) << 2) | (usize::from(px.shade) & 3)];
                frame_row[col_x] = mix_cgb_pixel(
                    obj,
                    px.shade,
                    px.priority,
                    bg_color,
                    bg_priority_master,
                    &obj_rgb565,
                );
            }
        } else {
            for i in 0..TILE_PIXELS - 1 {
                let px = self.bg_fifo.peek(i);
                frame_row[dst + i] =
                    bg_rgb565[((usize::from(px.palette) & 7) << 2) | (usize::from(px.shade) & 3)];
            }
        }
        dst += TILE_PIXELS - 1;

        let mut col = self.fetch_column;
        let first_col = self.fetcher.column();
        let mut prev_attr = 0u8;
        let mut prev_low = 0u8;
        let mut prev_high = 0u8;
        let mut last_tile = 0u8;
        let mut last_attr = 0u8;
        let mut last_low = 0u8;
        let mut last_high = 0u8;
        let mut last_col = first_col;

        for t in 0..count_usize {
            let tile_col = if t == 0 { first_col } else { col };
            let map_offset = map_row_base | usize::from(tile_col);
            let tile_id = self.vram[map_offset];
            let attr = self.vram[VRAM_BANK_BYTES | map_offset];
            let bank_base = if attr & ATTR_BANK != 0 {
                VRAM_BANK_BYTES
            } else {
                0
            };
            let row = if attr & ATTR_FLIP_Y != 0 {
                7 - tile_row
            } else {
                tile_row
            };
            let tile_addr = bank_base + tile_address(tile_id, row * TILE_ROW_BYTES, unsigned_tiles);
            let low = self.vram[tile_addr];
            let high = self.vram[tile_addr + 1];
            let pal_base = usize::from(attr & ATTR_PALETTE) * 4;
            let pal = &bg_rgb565[pal_base..pal_base + 4];
            let flip_x = attr & ATTR_FLIP_X != 0;

            if t + 1 < count_usize {
                if mix_obj && dst < obj_end {
                    let bg_prio = attr & ATTR_PRIORITY != 0;
                    for i in 0..TILE_PIXELS {
                        let bit = if flip_x { i } else { 7 - i };
                        let shade = ((low >> bit) & 1) | (((high >> bit) & 1) << 1);
                        let col_x = dst + i;
                        let obj = if col_x < obj_end {
                            self.cgb_obj_line[col_x]
                        } else {
                            0
                        };
                        frame_row[col_x] = mix_cgb_pixel(
                            obj,
                            shade,
                            bg_prio,
                            pal[usize::from(shade)],
                            bg_priority_master,
                            &obj_rgb565,
                        );
                    }
                } else if (low | high) == 0 {
                    frame_row[dst..dst + TILE_PIXELS].fill(pal[0]);
                } else if flip_x {
                    let mut lo = low;
                    let mut hi = high;
                    for i in 0..TILE_PIXELS {
                        let idx = usize::from((lo & 1) | ((hi & 1) << 1));
                        frame_row[dst + i] = pal[idx];
                        lo >>= 1;
                        hi >>= 1;
                    }
                } else {
                    let mut lo = low;
                    let mut hi = high;
                    for i in (0..TILE_PIXELS).rev() {
                        let idx = usize::from((lo & 1) | ((hi & 1) << 1));
                        frame_row[dst + i] = pal[idx];
                        lo >>= 1;
                        hi >>= 1;
                    }
                }
                dst += TILE_PIXELS;
                if t + 2 == count_usize {
                    prev_attr = attr;
                    prev_low = low;
                    prev_high = high;
                }
            } else {
                let bit0 = if flip_x { 0 } else { 7 };
                let shade0 = ((low >> bit0) & 1) | (((high >> bit0) & 1) << 1);
                let obj = if mix_obj && dst < obj_end {
                    self.cgb_obj_line[dst]
                } else {
                    0
                };
                frame_row[dst] = mix_cgb_pixel(
                    obj,
                    shade0,
                    attr & ATTR_PRIORITY != 0,
                    pal[usize::from(shade0)],
                    bg_priority_master,
                    &obj_rgb565,
                );
                last_tile = tile_id;
                last_attr = attr;
                last_low = low;
                last_high = high;
                last_col = tile_col;
            }
            col = (col + 1) % MAP_COLUMNS;
        }

        if count_usize >= 2 {
            self.bg_fifo.advance_head(TILE_PIXELS * (count_usize - 2));
            self.bg_fifo.write_tile_at(
                TILE_PIXELS - 1,
                Fetcher::pixels(prev_low, prev_high, prev_attr),
            );
            self.bg_fifo.advance_head(TILE_PIXELS);
        }
        self.bg_fifo.write_tile_at(
            TILE_PIXELS - 1,
            Fetcher::pixels(last_low, last_high, last_attr),
        );
        self.bg_fifo.advance_head(TILE_PIXELS);

        self.tiles_pushed += count;
        self.fetch_column = col;
        self.fetcher.finish_batch(
            last_tile,
            last_attr,
            last_low,
            last_high,
            last_col.wrapping_add(1),
        );
        if self.tiles_pushed < LINE_TILES {
            self.fetcher.restart(self.fetch_column);
        }
        self.dot += u16::from(count) * TILE_FETCH_DOTS;
        #[cfg(feature = "stats")]
        {
            self.work.fast_tiles += u64::from(count);
        }
        self.advance_output(count * TILE_PIXELS as u8);
    }

    /// Render an entire unobserved CGB visible scanline (dots 0..456) directly
    /// into `frame` without running the dot pipeline.
    fn render_full_cgb_line(&mut self, interrupts: &mut Interrupts) {
        let line = self.line;
        self.ly = line;
        let win_enabled = self.lcdc & LCDC_WIN_ENABLE != 0;
        if win_enabled && self.wy == line {
            self.window_triggered = true;
        }

        let obj_8x16 = self.lcdc & LCDC_OBJ_8X16 != 0;
        // CGB sprite priority is strictly OAM index order, so no X-sort needed.
        self.scan_line_sprites(line, obj_8x16, false);
        self.render_cgb_line_pixels(line, obj_8x16);

        #[cfg(feature = "stats")]
        {
            self.work.fast_tiles += (WIDTH / TILE_PIXELS) as u64;
        }
        self.hdma_request = true;
        self.stat_line = self.lyc_match && self.stat & STAT_LYC_INT != 0;
        self.lyc_match = self.lyc == line + 1;
        self.evaluate_line_as(Mode::OamScan, interrupts);
        self.line += 1;
        self.start_line(interrupts);
    }

    fn render_cgb_line_pixels(&mut self, line: u8, obj_8x16: bool) {
        let win_enabled = self.lcdc & LCDC_WIN_ENABLE != 0;
        let win_active =
            self.window_triggered && win_enabled && self.wx <= (WIDTH as u8 - 1) + WX_OFFSET;
        let bg_end = if win_active {
            usize::from(self.wx.saturating_sub(WX_OFFSET))
        } else {
            WIDTH
        };
        let has_sprites = self.sprite_count != 0;
        let line_idx = usize::from(line);
        let mut bg_info = [0u8; WIDTH];
        let unsigned_tiles = self.lcdc & LCDC_BG_UNSIGNED != 0;
        let bg_rgb565 = *self.bg_palette.rgb565_table();
        let frame_row = &mut self.frame[line_idx];

        if bg_end > 0 {
            let bg_y = line.wrapping_add(self.scy);
            let map_base = if self.lcdc & LCDC_BG_MAP != 0 {
                TILE_MAP_HIGH
            } else {
                TILE_MAP_LOW
            };
            render_cgb_span(
                &self.vram,
                frame_row,
                has_sprites.then_some(&mut bg_info),
                &bg_rgb565,
                CgbSpan {
                    map_row_base: map_base | (usize::from(bg_y >> 3) << 5),
                    tile_row: usize::from(bg_y & 7),
                    start_col: self.scx >> 3,
                    columns: 0..bg_end,
                    first_skip: usize::from(self.scx & 7),
                    unsigned_tiles,
                },
            );
        }
        if win_active {
            let win_y = self.window_line;
            let map_base = if self.lcdc & LCDC_WIN_MAP != 0 {
                TILE_MAP_HIGH
            } else {
                TILE_MAP_LOW
            };
            render_cgb_span(
                &self.vram,
                frame_row,
                has_sprites.then_some(&mut bg_info),
                &bg_rgb565,
                CgbSpan {
                    map_row_base: map_base | (usize::from(win_y >> 3) << 5),
                    tile_row: usize::from(win_y & 7),
                    start_col: 0,
                    columns: bg_end..WIDTH,
                    first_skip: usize::from(WX_OFFSET.saturating_sub(self.wx)),
                    unsigned_tiles,
                },
            );
            self.window_line = self.window_line.wrapping_add(1);
        }

        if has_sprites {
            let bg_priority_master = self.lcdc & LCDC_BG_ENABLE != 0;
            self.composite_cgb_sprites(line_idx, obj_8x16, bg_priority_master, &bg_info);
        }
    }

    #[inline]
    fn composite_cgb_sprites(
        &mut self,
        line_idx: usize,
        obj_8x16: bool,
        bg_priority_master: bool,
        bg_info: &[u8; WIDTH],
    ) {
        let height = if obj_8x16 { 16u8 } else { 8u8 };
        let frame_row = &mut self.frame[line_idx];
        let obj_rgb565 = *self.obj_palette.rgb565_table();
        let mut claimed = [false; WIDTH];
        for i in 0..self.sprite_count {
            let sprite = self.sprites[i];
            if sprite.x == 0 || usize::from(sprite.x) >= WIDTH + OAM_X_OFFSET as usize {
                continue;
            }
            let row = if sprite.attributes & ATTR_FLIP_Y != 0 {
                height - 1 - sprite.row
            } else {
                sprite.row
            };
            let tile = if obj_8x16 {
                sprite.tile & !1
            } else {
                sprite.tile
            };
            let bank_base = if sprite.attributes & ATTR_BANK != 0 {
                VRAM_BANK_BYTES
            } else {
                0
            };
            let addr =
                bank_base + usize::from(tile) * TILE_BYTES + usize::from(row) * TILE_ROW_BYTES;
            let low = self.vram[addr];
            let high = self.vram[addr + 1];
            if (low | high) == 0 {
                continue;
            }
            let pal_base = usize::from(sprite.attributes & ATTR_PALETTE) * 4;
            let pal = &obj_rgb565[pal_base..pal_base + 4];
            let behind_bg = sprite.attributes & ATTR_PRIORITY != 0;
            let flip_x = sprite.attributes & ATTR_FLIP_X != 0;
            let base_x = i16::from(sprite.x) - OAM_X_OFFSET;
            let start_px = (0 - base_x).max(0) as usize;
            let end_px = (WIDTH as i16 - base_x).min(TILE_PIXELS as i16) as usize;
            for px in start_px..end_px {
                let bit = if flip_x { px } else { 7 - px };
                let shade = ((high >> bit) & 1) << 1 | ((low >> bit) & 1);
                if shade == 0 {
                    continue;
                }
                let sx = (base_x + px as i16) as usize;
                if claimed[sx] {
                    continue;
                }
                claimed[sx] = true;
                let info = bg_info[sx];
                if !bg_priority_master
                    || (info & 3) == 0
                    || !(behind_bg || (info & ATTR_PRIORITY != 0))
                {
                    frame_row[sx] = pal[usize::from(shade)];
                }
            }
        }
    }

    #[inline]
    fn scan_line_sprites(&mut self, line: u8, obj_8x16: bool, sort_by_x: bool) {
        self.sprite_count = 0;
        if self.lcdc & LCDC_OBJ_ENABLE == 0 {
            return;
        }
        self.ensure_oam_mask(obj_8x16);
        let mut bits = self.oam_line_mask[usize::from(line)];
        if bits == 0 {
            return;
        }
        let entries = self.oam.as_chunks::<OAM_ENTRY_BYTES>().0;
        while bits != 0 {
            let entry = bits.trailing_zeros() as usize;
            bits &= bits - 1;
            let [y, x, tile, attributes] = entries[entry];
            let row = line.wrapping_sub(y.wrapping_sub(OAM_Y_OFFSET));
            self.sprites[self.sprite_count] = Sprite {
                index: entry as u8,
                x,
                tile,
                attributes,
                row,
            };
            self.sprite_count += 1;
            if self.sprite_count == MAX_SPRITES {
                break;
            }
        }
        if sort_by_x && self.sprite_count > 1 {
            self.sprites[..self.sprite_count].sort_unstable_by_key(|s| (s.x, s.index));
        }
    }

    #[inline]
    fn composite_dmg_sprites(
        &mut self,
        line_idx: usize,
        obj_8x16: bool,
        bg_enabled: bool,
        bg_shades: &[u8; WIDTH],
    ) {
        let height = if obj_8x16 { 16u8 } else { 8u8 };
        let frame_row = &mut self.frame[line_idx];
        let dmg_row = &mut self.dmg_pixels.as_mut().unwrap()[line_idx];
        let mut claimed = [false; WIDTH];
        for i in 0..self.sprite_count {
            let sprite = self.sprites[i];
            if sprite.x == 0 || usize::from(sprite.x) >= WIDTH + OAM_X_OFFSET as usize {
                continue;
            }
            let row = if sprite.attributes & ATTR_FLIP_Y != 0 {
                height - 1 - sprite.row
            } else {
                sprite.row
            };
            let tile = if obj_8x16 {
                sprite.tile & !1
            } else {
                sprite.tile
            };
            let addr = usize::from(tile) * TILE_BYTES + usize::from(row) * TILE_ROW_BYTES;
            let low = self.vram[addr];
            let high = self.vram[addr + 1];
            if (low | high) == 0 {
                continue;
            }
            let pal_idx = usize::from(sprite.attributes & ATTR_DMG_PALETTE != 0);
            let obp = self.obp[pal_idx];
            let behind_bg = sprite.attributes & ATTR_PRIORITY != 0;
            let flip_x = sprite.attributes & ATTR_FLIP_X != 0;
            let base_x = i16::from(sprite.x) - OAM_X_OFFSET;
            let start_px = (0 - base_x).max(0) as usize;
            let end_px = (WIDTH as i16 - base_x).min(TILE_PIXELS as i16) as usize;
            for px in start_px..end_px {
                let bit = if flip_x { px } else { 7 - px };
                let shade = ((high >> bit) & 1) << 1 | ((low >> bit) & 1);
                if shade == 0 {
                    continue;
                }
                let sx = (base_x + px as i16) as usize;
                if claimed[sx] {
                    continue;
                }
                claimed[sx] = true;
                if !bg_enabled || bg_shades[sx] == 0 || !behind_bg {
                    let mapped = (obp >> (shade * 2)) & 3;
                    dmg_row[sx] = ((1 + pal_idx) as u8) * 4 + mapped;
                    frame_row[sx] = self.dmg_palette[1 + pal_idx][usize::from(mapped)];
                }
            }
        }
    }

    fn batch_tile(&mut self) {
        // 7 + 8 fits the FIFO. Moving the push before the seven pops
        // preserves even the backing slots and head saved in a snapshot.
        let empty = self.bg_fifo.is_empty();
        self.fetch_background(true);
        self.dot += TILE_FETCH_DOTS;
        if empty {
            // Only the final dot can output a pixel on the first fetch.
            self.tick_pixel_output();
            return;
        }
        #[cfg(feature = "stats")]
        {
            self.work.fast_tiles += 1;
        }
        self.emit_background_tile();
    }

    fn emit_background_tile(&mut self) {
        let pixels = self.bg_fifo.pop_tile();
        let start = usize::from(self.pixel_x);
        let line = usize::from(self.line);
        let columns = start..start + TILE_PIXELS;
        let colors = if let Some(indices) = &mut self.dmg_pixels {
            // Disabled DMG background is mapped shade zero, regardless of BGP.
            let bgp = if self.lcdc & super::LCDC_BG_ENABLE != 0 {
                self.bgp
            } else {
                0
            };
            let shades = pixels.map(|bg| (bgp >> (bg.shade * 2)) & 3);
            indices[line][columns.clone()].copy_from_slice(&shades);
            shades.map(|shade| self.dmg_palette[0][usize::from(shade)])
        } else {
            pixels.map(|bg| self.cgb_color(bg, None))
        };
        self.frame[line][columns].copy_from_slice(&colors);
        self.advance_output(TILE_PIXELS as u8);
    }
}

struct DmgSpan {
    map_row_base: usize,
    tile_row_offset: usize,
    start_col: u8,
    columns: core::ops::Range<usize>,
    first_skip: usize,
    unsigned_tiles: bool,
}

#[inline]
fn render_dmg_span(
    vram: &[u8; 0x4000],
    frame_row: &mut [u16; WIDTH],
    dmg_row: &mut [u8; WIDTH],
    mut bg_shades: Option<&mut [u8; WIDTH]>,
    (shades, colors): &([u8; 4], [u16; 4]),
    span: DmgSpan,
) {
    let mut col = span.start_col;
    let mut x = span.columns.start;
    let end_x = span.columns.end;
    let mut skip = span.first_skip;
    while x < end_x {
        let tile_id = vram[span.map_row_base | usize::from(col)];
        let tile_addr = tile_address(tile_id, span.tile_row_offset, span.unsigned_tiles);
        let low = vram[tile_addr];
        let high = vram[tile_addr + 1];
        let take = (TILE_PIXELS - skip).min(end_x - x);
        if skip == 0 && take == TILE_PIXELS {
            if (low | high) == 0 {
                dmg_row[x..x + TILE_PIXELS].fill(shades[0]);
                frame_row[x..x + TILE_PIXELS].fill(colors[0]);
                if let Some(raw_row) = bg_shades.as_deref_mut() {
                    raw_row[x..x + TILE_PIXELS].fill(0);
                }
            } else {
                let mut lo = low;
                let mut hi = high;
                for i in (0..TILE_PIXELS).rev() {
                    let raw = (lo & 1) | ((hi & 1) << 1);
                    let idx = usize::from(raw);
                    dmg_row[x + i] = shades[idx];
                    frame_row[x + i] = colors[idx];
                    if let Some(raw_row) = bg_shades.as_deref_mut() {
                        raw_row[x + i] = raw;
                    }
                    lo >>= 1;
                    hi >>= 1;
                }
            }
        } else {
            for i in 0..take {
                let bit = 7 - (skip + i);
                let raw = ((high >> bit) & 1) << 1 | ((low >> bit) & 1);
                let idx = usize::from(raw);
                dmg_row[x + i] = shades[idx];
                frame_row[x + i] = colors[idx];
                if let Some(raw_row) = bg_shades.as_deref_mut() {
                    raw_row[x + i] = raw;
                }
            }
        }
        x += take;
        skip = 0;
        col = (col + 1) % MAP_COLUMNS;
    }
}

struct CgbSpan {
    map_row_base: usize,
    tile_row: usize,
    start_col: u8,
    columns: core::ops::Range<usize>,
    first_skip: usize,
    unsigned_tiles: bool,
}

#[inline]
fn render_cgb_span(
    vram: &[u8; 0x4000],
    frame_row: &mut [u16; WIDTH],
    mut bg_info: Option<&mut [u8; WIDTH]>,
    bg_rgb565: &[u16; 32],
    span: CgbSpan,
) {
    let mut col = span.start_col;
    let mut x = span.columns.start;
    let end_x = span.columns.end;
    let mut skip = span.first_skip;
    while x < end_x {
        let map_offset = span.map_row_base | usize::from(col);
        let tile_id = vram[map_offset];
        let attr = vram[VRAM_BANK_BYTES | map_offset];
        let bank_base = if attr & ATTR_BANK != 0 {
            VRAM_BANK_BYTES
        } else {
            0
        };
        let row = if attr & ATTR_FLIP_Y != 0 {
            7 - span.tile_row
        } else {
            span.tile_row
        };
        let tile_addr =
            bank_base + tile_address(tile_id, row * TILE_ROW_BYTES, span.unsigned_tiles);
        let low = vram[tile_addr];
        let high = vram[tile_addr + 1];
        let pal_base = usize::from(attr & ATTR_PALETTE) * 4;
        let pal = &bg_rgb565[pal_base..pal_base + 4];
        let prio = attr & ATTR_PRIORITY;
        let flip_x = attr & ATTR_FLIP_X != 0;
        let take = (TILE_PIXELS - skip).min(end_x - x);
        if skip == 0 && take == TILE_PIXELS {
            if (low | high) == 0 {
                frame_row[x..x + TILE_PIXELS].fill(pal[0]);
                if let Some(info_row) = bg_info.as_deref_mut() {
                    info_row[x..x + TILE_PIXELS].fill(prio);
                }
            } else if flip_x {
                let mut lo = low;
                let mut hi = high;
                for i in 0..TILE_PIXELS {
                    let raw = (lo & 1) | ((hi & 1) << 1);
                    frame_row[x + i] = pal[usize::from(raw)];
                    if let Some(info_row) = bg_info.as_deref_mut() {
                        info_row[x + i] = raw | prio;
                    }
                    lo >>= 1;
                    hi >>= 1;
                }
            } else {
                let mut lo = low;
                let mut hi = high;
                for i in (0..TILE_PIXELS).rev() {
                    let raw = (lo & 1) | ((hi & 1) << 1);
                    frame_row[x + i] = pal[usize::from(raw)];
                    if let Some(info_row) = bg_info.as_deref_mut() {
                        info_row[x + i] = raw | prio;
                    }
                    lo >>= 1;
                    hi >>= 1;
                }
            }
        } else {
            for i in 0..take {
                let bit = if flip_x { skip + i } else { 7 - (skip + i) };
                let raw = ((high >> bit) & 1) << 1 | ((low >> bit) & 1);
                frame_row[x + i] = pal[usize::from(raw)];
                if let Some(info_row) = bg_info.as_deref_mut() {
                    info_row[x + i] = raw | prio;
                }
            }
        }
        x += take;
        skip = 0;
        col = (col + 1) % MAP_COLUMNS;
    }
}
