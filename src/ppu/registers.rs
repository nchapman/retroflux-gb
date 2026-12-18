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

    pub(super) fn in_line_lead(&self) -> bool {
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

    fn write_scy(&mut self, value: u8) {
        // Gambatte Tile::f0 has sampled the DMG map at the tile boundary.
        // Materialize that read only when a write could redirect it. The
        // following data-plane reads still use the new scroll position.
        if !self.model.is_cgb()
            && self.mode == Mode::Drawing
            && !self.window_active
            && self.fetch_delay == 0
            && self.fetcher.at_tile_start()
            && self.scy != value
        {
            let row = self.line.wrapping_add(self.scy) >> 3;
            let layout = self.bg_layout();
            self.fetcher.latch_dmg_map(&self.vram[..], layout, row);
        }
        self.scy = value;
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
}
