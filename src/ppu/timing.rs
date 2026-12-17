//! LCD-local scheduling. Advance only to the bus horizon. Within that
//! span choose the largest safe unit (quiet interval, scan, tile or dot)
//! without changing the state visible at the next access.

use super::{
    DOTS_PER_LINE, Interrupts, LCDC_OBJ_ENABLE, LCDC_WIN_ENABLE, LINE_COUNT, LINE_TILES,
    LY_UPDATE_DOT, MAX_SPRITES, Mode, OAM_SCAN_DOTS, Ppu, SPRITE_LOOKAHEAD, VISIBLE_LINES, WIDTH,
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
        let line_irq = DOTS_PER_LINE - self.irq_lead;
        let next = if self.dot >= line_irq {
            DOTS_PER_LINE // start_line evaluates STAT again
        } else if self.line == LINE_COUNT - 1 && self.dot < 8 - self.irq_lead {
            8 - self.irq_lead
        } else if self.line >= VISIBLE_LINES {
            line_irq
        } else if self.mode == Mode::OamScan || self.brief_hblank {
            // HBlank timing isn't latched until drawing starts.
            self.last_pre_draw_dot() + 1
        } else if self.dot < self.hblank_dot {
            self.hblank_dot.min(line_irq)
        } else if self.dot == self.hblank_dot || self.pixel_x < WIDTH as u8 {
            // Mode 0 and HDMA follow STAT by one dot. A late window
            // trigger can still change hblank_dot until output finishes.
            self.dot + 1
        } else {
            line_irq
        };
        u32::from(next.saturating_sub(self.dot).max(1))
    }

    /// Advance without intervening bus accesses. The HBlank request is a
    /// latch, so a bus servicing active HDMA must not batch past its edges.
    #[inline]
    pub fn advance(&mut self, mut dots: u32, interrupts: &mut Interrupts) {
        if !self.enabled() {
            return;
        }
        // Leave the LY/window latch, line 153 comparison, interrupt lead
        // and line rollover to the single-dot clock.
        let last = DOTS_PER_LINE - self.irq_lead - 1;
        while dots != 0 {
            if self.dot < LY_UPDATE_DOT
                || self.dot >= last
                || (self.line == LINE_COUNT - 1 && self.dot < 8 - self.irq_lead)
            {
                self.tick(interrupts);
                dots -= 1;
                continue;
            }
            let start = self.dot;
            let end = start + dots.min(u32::from(last - start)) as u16;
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
                    if self.can_draw_tile(end) {
                        self.draw_tile();
                    } else {
                        self.dot += 1;
                        self.tick_visible(interrupts);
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
            for entry in self.dot / 2..end / 2 {
                if self.sprite_count == MAX_SPRITES {
                    break;
                }
                self.scan_sprite(usize::from(entry));
            }
        }
        self.dot = end;
    }

    /// The steady pipeline has seven queued pixels after each tile push.
    /// Stay strictly before STAT, sprite lookahead and any window restart.
    fn can_draw_tile(&self, end: u16) -> bool {
        if self.bg_fifo.len() != 7
            || self.dot + 8 > end
            || self.dot + 8 >= self.hblank_dot
            || self.mode != Mode::Drawing
            || self.pixel_x > WIDTH as u8 - 8
            || self.fetch_delay != 0
            || self.tiles_pushed >= LINE_TILES
            || !self.fetcher.at_tile_start()
            || self.sprite_fetcher.busy()
            || self.next_sprite != 0
        {
            return false;
        }
        let last = self.pixel_x + 7;
        if self.sprite_count != 0
            && i16::from(self.sprites[0].x) <= i16::from(last) + 8 + SPRITE_LOOKAHEAD
        {
            return false;
        }
        if self.window_active {
            self.discarded == 0 && self.fetch_column != 0
        } else {
            self.discarded >= self.scx & 7
                && !(self.window_triggered
                    && self.lcdc & LCDC_WIN_ENABLE != 0
                    && last + 7 >= self.wx)
        }
    }

    fn draw_tile(&mut self) {
        // 7 + 8 fits the FIFO. Moving the push before the seven pops
        // preserves even the backing slots and head saved in a snapshot.
        self.fetch_background(true);
        for _ in 0..8 {
            let bg = self.bg_fifo.pop().expect("complete tile");
            self.emit_pixel(bg, None);
        }
        self.dot += 8;
    }
}
