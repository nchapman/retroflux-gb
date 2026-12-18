//! CPU-visible LCD registers, memory access restrictions and LCD power transitions.

use super::*;

impl Ppu {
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
        } else if self.mode == Mode::OamScan && self.dot == OAM_SCAN_DOTS {
            // STAT changes on the last scan dot, before the CGB VRAM gate.
            Mode::Drawing
        } else if self.model.is_cgb()
            && (self.mode == Mode::Drawing
                || (self.mode == Mode::Hblank
                    && !self.brief_hblank
                    && self.dot < self.hblank_dot + HBLANK_DELAY_QUANTUM))
        {
            // STAT follows the unrounded VRAM gate. In double speed a
            // poll can still see mode 3 after the rounded HBlank request.
            // A KEY1 switch without an LCD restart keeps the normal-speed
            // line origin, but the double-speed STAT poll is one dot later.
            let phase = u16::from(double_speed && self.irq_lead == NORMAL_IRQ_LEAD_DOTS);
            if self.dot < self.cgb_vram_open_dot() + self.irq_lead + phase || self.window_pending()
            {
                Mode::Drawing
            } else {
                Mode::Hblank
            }
        } else {
            self.bus_mode()
        };
        let coincidence = u8::from(self.visible_coincidence(double_speed)) << 2;
        (self.stat & 0x78) | 0x80 | coincidence | mode.bits()
    }

    // Gambatte's cgbpAccessible closes one dot later in double speed.
    // Palette data reopens one M-cycle after the CPU sees mode 0, not
    // when the renderer drains or the HBlank interrupt is requested.
    fn palette_blocked(&self) -> bool {
        self.enabled()
            && self.line < VISIBLE_LINES
            && self.dot >= OAM_SCAN_DOTS + u16::from(self.irq_lead == DOUBLE_IRQ_LEAD_DOTS)
            && (self.mode == Mode::OamScan
                || self.dot < self.cgb_vram_open_dot() + 2 * self.irq_lead)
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
            0xFF69 | 0xFF6B if self.palette_blocked() => 0xff,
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
                let old = self.stat;
                self.stat = value & 0x78;
                if !self.model.is_cgb() && self.enabled() {
                    // Gambatte's lcdstatChange pulses only coincidence before
                    // HBlank. In the OAM lead it still checks the old HBlank
                    // enable, not the incoming scan's interrupt line.
                    let mode = self.bus_mode();
                    let pulse =
                        if self.brief_hblank || matches!(mode, Mode::OamScan | Mode::Drawing) {
                            self.lyc_match && old & STAT_LYC_INT == 0
                        } else {
                            !self.line_high(mode, old)
                        };
                    if pulse {
                        interrupts.request(STAT);
                    }
                    self.stat_line = self.line_high(self.stat_source(), self.stat);
                } else {
                    self.evaluate_stat(interrupts);
                }
            }
            0xFF42 => self.write_scy(value),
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
            0xFF4B => self.write_wx(value),
            0xFF4F if self.model.is_cgb() => self.vram_bank = value & 1,
            0xFF68 if self.model.is_cgb() => self.bg_palette.write_index(value),
            0xFF69 if self.model.is_cgb() && self.palette_blocked() => {
                self.bg_palette.increment_index()
            }
            0xFF69 if self.model.is_cgb() => self.bg_palette.write_data(value),
            0xFF6A if self.model.is_cgb() => self.obj_palette.write_index(value),
            0xFF6B if self.model.is_cgb() && self.palette_blocked() => {
                self.obj_palette.increment_index()
            }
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
            // DMG readback is three dots after the interrupt request.
            // SCX 0..=3 all reach mode 0 by the CPU read at dot 252.
            Mode::Drawing
                if self.dot > self.hblank_dot.saturating_sub(self.irq_lead)
                    && !self.window_pending() =>
            {
                Mode::Hblank
            }
            _ => self.mode,
        }
    }

    pub(super) fn in_line_lead(&self) -> bool {
        self.dot >= DOTS_PER_LINE - self.irq_lead
    }

    // The coincidence source can already have raised STAT during the
    // one-cycle gap in bit 2. Line 153 compares as zero through the wrap.
    fn visible_coincidence(&self, double_speed: bool) -> bool {
        // In double speed there is no gap in STAT bit 2. The interrupt
        // latch can already compare the following line during this read.
        if double_speed && self.enabled() {
            let line = if self.line == LINE_COUNT - 1 && self.dot >= LINE_153_LYC_RESET_DOT {
                0
            } else {
                self.line
            };
            return self.lyc == line;
        }
        let gap = if self.line == LINE_COUNT - 1 {
            (self.lyc_zero_dot()..LINE_153_LYC_RESET_DOT).contains(&self.dot)
        } else {
            self.in_line_lead()
        };
        self.lyc_match && !gap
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

    // Gambatte's M3Start samples the first map entry at dot 82 at normal
    // speed and 85 at double speed, then the two planes two dots apart.
    fn cgb_first_map_dot(&self) -> u16 {
        OAM_SCAN_DOTS
            + if self.irq_lead == DOUBLE_IRQ_LEAD_DOTS {
                5
            } else {
                2
            }
    }

    fn latch_cgb_tile(&mut self) {
        // On the uninterrupted background grid Tile::f0 repeats every eight
        // dots. At normal speed the next low byte can already be latched
        // one dot before our previous tile pushes. Queue that tile now and
        // repay the borrowed dot below, without moving pixel output.
        if self.tiles_pushed >= LINE_TILES || self.pixel_x == WIDTH as u8 {
            return;
        }
        // After object stalls the tile count no longer gives the fetch dot.
        // M3Start itself always precedes the first sprite.
        if self.tiles_pushed != 0 && self.next_sprite != 0 {
            return;
        }
        let mut map_dot =
            self.cgb_first_map_dot() + u16::from(self.tiles_pushed) * TILE_PIXELS as u16;
        if self.next_sprite == 0
            && self.fetch_delay == 0
            && self.fetcher.dots_to_push() == 1
            && self.dot >= map_dot + TILE_PIXELS as u16
        {
            self.fetch_background(false);
            self.fetch_delay = 1;
            map_dot += TILE_PIXELS as u16;
        }
        let Some(elapsed) = self.dot.checked_sub(map_dot) else {
            return;
        };
        // M3Start runs before the first object fetch. Materialize even if
        // our sprite lookahead has already paused the background fetcher.
        let remaining = match elapsed {
            0..=1 => 7, // map latched
            2..=3 => 4, // low plane latched
            _ => 2,     // both planes latched
        };
        let y = self.line.wrapping_add(self.scy);
        let layout = self.bg_layout();
        let read = |bank: u8, addr: u16| {
            self.vram[usize::from(bank) * 0x2000 + usize::from(addr & 0x1fff)]
        };
        for _ in remaining..self.fetcher.dots_to_push() {
            self.fetcher.tick(&read, layout, y >> 3, y & 7, true);
            // Repay these reads before the next push.
            self.fetch_delay = (self.fetch_delay + 1).min(CGB_DRAW_START_DELAY);
        }
    }

    fn write_scy(&mut self, value: u8) {
        if self.mode == Mode::Drawing && !self.window_active && self.scy != value {
            if self.model.is_cgb() {
                self.latch_cgb_tile();
            } else if self.fetch_delay == 0 && self.fetcher.at_tile_start() {
                // DMG Tile::f0 sampled the map at the tile boundary. Only
                // the following data-plane reads see the new scroll row.
                let row = self.line.wrapping_add(self.scy) >> 3;
                let layout = self.bg_layout();
                self.fetcher.latch_dmg_map(&self.vram[..], layout, row);
            }
        }
        self.scy = value;
    }

    pub(super) fn line_wx(&self) -> u8 {
        self.latched_wx.unwrap_or(self.wx)
    }

    fn write_wx(&mut self, value: u8) {
        // LCD::wxChange updates through one extra dot before changing WX.
        // Relative to our output cursor the comparator has already seen four
        // columns at normal speed and one at double speed. Keep an old match
        // in that interval, or suppress a new match that arrived too late.
        if self.model.is_cgb()
            && self.mode == Mode::Drawing
            && !self.window_active
            && self.latched_wx.is_none()
            && self.pixel_x != 0
            && self.wx != value
            && self.window_triggered
            && self.lcdc & LCDC_WIN_ENABLE != 0
        {
            let lead = if self.irq_lead == NORMAL_IRQ_LEAD_DOTS {
                4
            } else {
                1
            };
            let first = self.pixel_x + WX_OFFSET;
            let sampled = first..(first + lead).min(WIDTH as u8 + WX_OFFSET);
            if sampled.contains(&self.wx) {
                self.latched_wx = Some(self.wx);
            } else if sampled.contains(&value) {
                self.latched_wx = Some(WIDTH as u8 + WX_OFFSET);
            }
        }
        self.wx = value;
    }

    fn write_scx(&mut self, value: u8) {
        let old_fine = self.scx & 7;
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
        // M3Start stops comparing SCX once the fine-scroll count matches.
        // Later writes still move subsequent columns, not that first discard.
        let comparison = if self.model.is_cgb() {
            self.cgb_first_map_dot()
        } else {
            OAM_SCAN_DOTS + 3
        };
        let fine = if self.pixel_x != 0 {
            Some(self.discarded)
        } else if self.latched_fine.is_some() || self.dot >= comparison + u16::from(old_fine) {
            Some(*self.latched_fine.get_or_insert(old_fine))
        } else {
            None
        };
        if let Some(fine) = fine {
            map_x = map_x
                .wrapping_sub(fine)
                .wrapping_add(u8::from(!self.model.is_cgb()));
        }
        self.fetch_column = map_x / TILE_PIXELS as u8;
        if self.model.is_cgb() && self.tiles_pushed == 0 && self.dot < self.cgb_first_map_dot() {
            self.fetcher.restart(self.fetch_column);
        }
    }

    pub(crate) fn write_lcdc(&mut self, value: u8, interrupts: &mut Interrupts, cycle_dots: u16) {
        let was_enabled = self.enabled();
        self.lcdc = value;
        // Gambatte clears win_draw_started on LCDC.5 falling. Preserve the
        // pixels and map address already fetched, then resume background
        // addressing. This line has already consumed its window row.
        if self.enabled()
            && value & LCDC_WIN_ENABLE == 0
            && self.window_active
            && self.mode == Mode::Drawing
            && self.pixel_x < WIDTH as u8
        {
            self.window_active = false;
            self.window_line = self.window_line.wrapping_add(1);
            self.write_scx(self.scx);
        }
        match (was_enabled, self.enabled()) {
            (true, false) => self.turn_off(),
            (false, true) => {
                self.irq_lead = cycle_dots;
                self.line = 0;
                self.dot = 0;
                self.ly = 0;
                self.window_line = 0;
                self.stat_line = false;

                // Line zero starts in mode 0 instead of scanning OAM.
                self.reset_line();
                self.mode = Mode::Hblank;
                self.brief_hblank = true;
                self.compare_lyc(interrupts);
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
}
