//! Render unobserved lines and runs of tiles. Partial runs must rebuild the FIFO
//! and fetcher state that the next dot or snapshot will observe.

use super::*;
use crate::ppu::{Fifo, render};

impl Ppu {
    /// Fast-render a sprite-free, window-free CGB Drawing phase from
    /// `dot == OAM_SCAN_DOTS` through `hblank_dot` using
    /// `render_cgb_span`, while leaving every internal FIFO and fetcher field
    /// byte-for-byte identical to the dot pipeline.
    pub(super) fn try_render_cgb_drawing_no_sprites(
        &mut self,
        end: u16,
        interrupts: &mut Interrupts,
    ) -> bool {
        if self.window_triggered
            && self.lcdc & LCDC_WIN_ENABLE != 0
            && self.wx <= (WIDTH as u8 - 1) + WX_OFFSET
        {
            return false;
        }
        let fine_scroll = self.scx & 7;
        let target_dot = self.cgb_hblank_dot(u16::from(fine_scroll), 0, false);
        if end < target_dot {
            return false;
        }
        // Enter Drawing at dot 81 (evaluates STAT and sets hblank_dot).
        self.dot = OAM_SCAN_DOTS + 1;
        self.mode = Mode::Drawing;
        self.evaluate_stat(interrupts);
        self.hblank_dot = target_dot;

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
        if self.hdma_dot() <= target_dot {
            self.hdma_request = true;
        }
        #[cfg(feature = "stats")]
        {
            self.work.fast_tiles += (WIDTH / TILE_PIXELS) as u64;
        }
        true
    }

    /// Emit `count` steady-state DMG background/window tiles directly from
    /// VRAM without round-tripping intermediate tiles through `bg_fifo`.
    /// Only the final two tiles populate the 16-slot FIFO so mid-line
    /// snapshots stay byte-for-byte identical to the dot pipeline.
    pub(super) fn batch_dmg_tiles(&mut self, count: u8) {
        let count_usize = usize::from(count);
        let bgp = if self.lcdc & LCDC_BG_ENABLE != 0 {
            self.bgp
        } else {
            (self.bgp & 3) * 0x55
        };
        let (shades, colors) = dmg_palette_lut(bgp, self.dmg_palette[0]);
        let (map_base, map_row, tile_row) = self.active_map_coords();
        let map_row_base = map_base | (map_row << 5);
        let tile_row_offset = tile_row * TILE_ROW_BYTES;
        let unsigned_tiles = self.lcdc & LCDC_BG_UNSIGNED != 0;

        let line = usize::from(self.line);
        let mut dst = usize::from(self.pixel_x);
        let frame_row = &mut self.frame[line];
        let dmg_row = &mut self
            .dmg_pixels
            .as_mut()
            .expect("DMG renderer requires a shade buffer")[line];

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
    pub(super) fn render_full_dmg_line(&mut self, interrupts: &mut Interrupts) {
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
            self.dmg_pixels
                .as_mut()
                .expect("DMG renderer requires a shade buffer")[line_idx]
                .fill(self.bgp & 3);
            self.frame[line_idx].fill(self.dmg_palette[0][usize::from(self.bgp & 3)]);
            if win_active {
                self.window_line = self.window_line.wrapping_add(1);
            }
        } else {
            let palette = dmg_palette_lut(self.bgp, self.dmg_palette[0]);
            let unsigned_tiles = self.lcdc & LCDC_BG_UNSIGNED != 0;
            let frame_row = &mut self.frame[line_idx];
            let dmg_row = &mut self
                .dmg_pixels
                .as_mut()
                .expect("DMG renderer requires a shade buffer")[line_idx];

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
    pub(super) fn batch_cgb_tiles(&mut self, count: u8) {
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
        let mut output = CgbBatchOutput {
            frame: &mut self.frame[line],
            objects: &self.cgb_obj_line[..obj_end],
            obj_rgb565: &obj_rgb565,
            bg_priority_master,
        };
        output.emit_queued(dst, &self.bg_fifo, &bg_rgb565);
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

            if t + 1 < count_usize {
                output.emit_tile(dst, low, high, attr, pal);
                dst += TILE_PIXELS;
                if t + 2 == count_usize {
                    prev_attr = attr;
                    prev_low = low;
                    prev_high = high;
                }
            } else {
                // Only the first pixel of the final tile leaves the FIFO.
                let bit0 = if attr & ATTR_FLIP_X != 0 { 0 } else { 7 };
                let shade0 = ((low >> bit0) & 1) | (((high >> bit0) & 1) << 1);
                output.emit_pixel(
                    dst,
                    shade0,
                    attr & ATTR_PRIORITY != 0,
                    pal[usize::from(shade0)],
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
    pub(super) fn render_full_cgb_line(&mut self, interrupts: &mut Interrupts) {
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
        let dmg_row = &mut self
            .dmg_pixels
            .as_mut()
            .expect("DMG renderer requires a shade buffer")[line_idx];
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

    pub(super) fn batch_tile(&mut self) {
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
            // With the background disabled, every tile color selects BGP entry zero.
            let bgp = if self.lcdc & LCDC_BG_ENABLE != 0 {
                self.bgp
            } else {
                (self.bgp & 3) * 0x55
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

/// Output for a steady-state batch. Only columns up to the exclusive end
/// of the last fetched sprite can contribute object pixels.
struct CgbBatchOutput<'a> {
    frame: &'a mut [u16; WIDTH],
    objects: &'a [u16],
    obj_rgb565: &'a [u16; 32],
    bg_priority_master: bool,
}

impl CgbBatchOutput<'_> {
    #[inline(always)]
    fn emit_pixel(&mut self, x: usize, shade: u8, priority: bool, color: u16) {
        let obj = self.objects.get(x).copied().unwrap_or(0);
        self.frame[x] = mix_cgb_pixel(
            obj,
            shade,
            priority,
            color,
            self.bg_priority_master,
            self.obj_rgb565,
        );
    }

    /// The first seven pixels come from the FIFO, not the current VRAM tile.
    #[inline]
    fn emit_queued(&mut self, dst: usize, fifo: &Fifo<render::BgPixel>, bg_rgb565: &[u16; 32]) {
        if dst < self.objects.len() {
            for i in 0..TILE_PIXELS - 1 {
                let px = fifo.peek(i);
                let color =
                    bg_rgb565[((usize::from(px.palette) & 7) << 2) | (usize::from(px.shade) & 3)];
                self.emit_pixel(dst + i, px.shade, px.priority, color);
            }
        } else {
            for i in 0..TILE_PIXELS - 1 {
                let px = fifo.peek(i);
                self.frame[dst + i] =
                    bg_rgb565[((usize::from(px.palette) & 7) << 2) | (usize::from(px.shade) & 3)];
            }
        }
    }

    #[inline]
    fn emit_tile(&mut self, dst: usize, mut low: u8, mut high: u8, attr: u8, pal: &[u16]) {
        let flip_x = attr & ATTR_FLIP_X != 0;
        if dst < self.objects.len() {
            let bg_prio = attr & ATTR_PRIORITY != 0;
            for i in 0..TILE_PIXELS {
                let bit = if flip_x { i } else { 7 - i };
                let shade = ((low >> bit) & 1) | (((high >> bit) & 1) << 1);
                self.emit_pixel(dst + i, shade, bg_prio, pal[usize::from(shade)]);
            }
        } else if (low | high) == 0 {
            self.frame[dst..dst + TILE_PIXELS].fill(pal[0]);
        } else if flip_x {
            for i in 0..TILE_PIXELS {
                let idx = usize::from((low & 1) | ((high & 1) << 1));
                self.frame[dst + i] = pal[idx];
                low >>= 1;
                high >>= 1;
            }
        } else {
            for i in (0..TILE_PIXELS).rev() {
                let idx = usize::from((low & 1) | ((high & 1) << 1));
                self.frame[dst + i] = pal[idx];
                low >>= 1;
                high >>= 1;
            }
        }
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
