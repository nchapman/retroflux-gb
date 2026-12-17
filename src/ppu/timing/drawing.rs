//! CGB drawing between bus observations: keep sprite priority, fetches and output in sync.

use super::*;
use crate::ppu::render;

impl Ppu {
    /// Stamp one newly-fetched CGB sprite tile into the derived per-line
    /// object cache, preserving CGB's OAM-index priority.
    #[inline]
    fn stamp_cgb_obj_sprite(&mut self, idx: usize, pixels: &[render::SpritePixel; TILE_PIXELS]) {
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
    pub(super) fn sync_cgb_obj_line(&mut self, fetched: usize) {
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
    fn push_cgb_obj_tile(&mut self, pixels: [render::SpritePixel; TILE_PIXELS]) {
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
    pub(super) fn advance_cgb_drawing(&mut self, stop: u16, win_x: u8) {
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
                let tiles = if self.fetcher.at_tile_start() {
                    self.batchable_tiles(stop)
                } else {
                    0
                };
                if tiles != 0 {
                    if self.bg_fifo.is_empty() {
                        self.batch_tile();
                    } else {
                        self.batch_cgb_tiles(tiles);
                    }
                    continue;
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
            let bg = self
                .bg_fifo
                .pop()
                .expect("pre_out is bounded by FIFO length");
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
    #[expect(
        clippy::too_many_arguments,
        reason = "pass the line-invariant fetch and mixing inputs hoisted by advance_cgb_drawing"
    )]
    fn try_finish_cgb_bg_tile(
        &mut self,
        stop: u16,
        win_x: u8,
        line_idx: usize,
        bg_layout: render::TileLayout,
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
        let mut bg_pixels = [render::BgPixel::default(); TILE_PIXELS];
        for slot in &mut bg_pixels[..pre_pops] {
            *slot = self
                .bg_fifo
                .pop()
                .expect("pre_pops is bounded by FIFO length");
        }
        self.bg_fifo.push_tile(next_tile);
        bg_pixels[pre_pops] = self.bg_fifo.pop().expect("just pushed a complete tile");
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
        bg: render::BgPixel,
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
}
