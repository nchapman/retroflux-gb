//! LCD-local scheduling. Advance only to the bus horizon. Within that
//! span choose the largest safe unit (quiet interval, scan, tile or dot)
//! without changing the state visible at the next access.

use super::render::{OAM_X_OFFSET, TILE_FETCH_DOTS, TILE_PIXELS};
use super::{
    DOTS_PER_LINE, Dots, Interrupts, LCDC_OBJ_ENABLE, LINE_COUNT, LINE_TILES, LY_UPDATE_DOT,
    MAX_SPRITES, Mode, OAM_ENTRY_DOTS, OAM_SCAN_DOTS, Ppu, SPRITE_LOOKAHEAD, VISIBLE_LINES, WIDTH,
};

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

    /// Advance without intervening bus accesses. The HBlank request is a
    /// latch, so a bus servicing active HDMA must not batch past its edges.
    #[inline]
    pub fn advance(&mut self, Dots(mut dots): Dots, interrupts: &mut Interrupts) {
        if !self.enabled() {
            return;
        }
        // Leave the LY/window latch, line 153 comparison, interrupt lead
        // and line rollover to the single-dot clock.
        let last_batch_dot = DOTS_PER_LINE - self.irq_lead - 1;
        while dots != 0 {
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
                    // Mode 0 alone doesn't guarantee that output and late
                    // sprite fetches have drained, even off the right edge.
                    if self.mode == Mode::Hblank
                        && self.dot > self.hblank_dot
                        && self.pixel_x == WIDTH as u8
                        && self.fetch_delay == 0
                        && !self.sprite_fetcher.busy()
                        && self.next_sprite == self.sprite_count
                    {
                        self.dot = end;
                        break;
                    }
                    if self.can_batch_tile(end) {
                        self.batch_tile();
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

    fn advance_scan(&mut self, end: u16) {
        if !self.brief_hblank && self.lcdc & LCDC_OBJ_ENABLE != 0 {
            // Each even dot completes one entry, including a partial pair
            // left by the previous batch.
            for entry in self.dot / OAM_ENTRY_DOTS..end / OAM_ENTRY_DOTS {
                if self.sprite_count == MAX_SPRITES {
                    break;
                }
                self.scan_sprite(usize::from(entry));
            }
        }
        self.dot = end;
    }

    /// The first fetch starts empty. Steady fetches have seven queued pixels.
    /// Stay strictly before STAT, sprite lookahead and any window restart.
    #[inline]
    fn can_batch_tile(&self, end: u16) -> bool {
        let tile_end_dot = self.dot + TILE_FETCH_DOTS;
        if tile_end_dot > end
            || (!self.bg_fifo.is_empty() && self.bg_fifo.len() != TILE_PIXELS - 1)
            || tile_end_dot >= self.hblank_irq_dot()
            || self.mode != Mode::Drawing
            || self.pixel_x > (WIDTH - TILE_PIXELS) as u8
            || self.fetch_delay != 0
            || self.tiles_pushed >= LINE_TILES
            || !self.fetcher.at_tile_start()
            || self.sprite_fetcher.busy()
            || self.obj_fifo.len() != self.next_sprite * TILE_PIXELS
        {
            return false;
        }
        let last_pixel_x = self.pixel_x + (TILE_PIXELS - 1) as u8;
        // Fetches are sorted by X. OAM X is also the exclusive end
        // of an eight-pixel object, so batching can resume after it.
        if self.next_sprite != 0 && self.sprites[self.next_sprite - 1].x > self.pixel_x {
            return false;
        }
        if self.next_sprite < self.sprite_count
            && i16::from(self.sprites[self.next_sprite].x)
                <= i16::from(last_pixel_x) + OAM_X_OFFSET + SPRITE_LOOKAHEAD
        {
            return false;
        }
        if self.window_active {
            self.discarded == 0 && self.fetch_column != 0
        } else {
            !self.discarding_fine_scroll() && !self.window_starts_in(self.pixel_x..=last_pixel_x)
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
