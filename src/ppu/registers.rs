//! CPU-visible LCD registers, memory access restrictions and LCD power transitions.

use super::*;

impl Ppu {
    pub(crate) fn switch_key0_palette(&mut self) {
        // The initial selectors come from palette RAM, not FF47-49.
        self.bg_palette
            .map_shades(0, self.bg_palette.colors[0] as u8);
        for (i, value) in self.obj_palette.colors[0]
            .to_le_bytes()
            .into_iter()
            .enumerate()
        {
            self.obj_palette.map_shades(i, value);
        }
        if !self.model.is_cgb() {
            // No CGB source colors were loaded on a DMG boot.
            self.display_palette = [[0; 4]; 3];
        }
    }

    // LCDC starts the line clock at the beginning of the write cycle,
    // the renderer at its end. A KEY1 switch changes the duration of
    // the read cycle, not the original write. Sample at bus start.
    fn lcd_sample(&self, double_speed: bool) -> (u8, u16) {
        self.lcd_position(CpuTicks::M_CYCLE.dots_ceil(double_speed).0 as u16)
    }

    /// Line-clock position `cycle` dots ago.
    pub(super) fn lcd_position(&self, cycle: u16) -> (u8, u16) {
        let dot = self.dot + self.irq_lead;
        if dot < cycle {
            (
                self.line.checked_sub(1).unwrap_or(LINE_COUNT - 1),
                dot + DOTS_PER_LINE - cycle,
            )
        } else if dot - cycle >= DOTS_PER_LINE {
            ((self.line + 1) % LINE_COUNT, dot - cycle - DOTS_PER_LINE)
        } else {
            (self.line, dot - cycle)
        }
    }

    /// Gambatte's getLyReg leads the line transition by four CPU ticks.
    /// In double speed LY stays at 153 for the first eight ticks of that line.
    pub(crate) fn read_ly(&self, double_speed: bool) -> u8 {
        if !self.enabled() {
            return 0;
        }
        let (line, dot) = self.lcd_sample(double_speed);
        if line == LINE_COUNT - 1 {
            return if double_speed && dot < 4 { line } else { 0 };
        }
        let lead = CpuTicks::M_CYCLE.dots_ceil(double_speed).0 as u16;
        line + u8::from(dot >= DOTS_PER_LINE - lead)
    }

    // STAT and CPU VRAM accesses use the same line-clock boundary.
    // Gambatte's m2_ds_offset delays the pixel pipeline by three dots
    // in double speed. The renderer timing was latched at LCD enable.
    pub(super) fn cgb_access_dot(&self, double_speed: bool) -> u16 {
        let open = self.cgb_vram_open_dot() + self.irq_lead;
        match (self.irq_lead == DOUBLE_IRQ_LEAD_DOTS, double_speed) {
            (false, true) => open + 3,
            (true, false) => open.saturating_sub(3),
            _ => open,
        }
    }

    fn lcd_mode(&self, double_speed: bool, line: u8, dot: u16) -> Mode {
        if !self.enabled() {
            Mode::Hblank
        } else if line >= VISIBLE_LINES {
            if line == LINE_COUNT - 1
                && !double_speed
                && dot >= DOTS_PER_LINE - NORMAL_IRQ_LEAD_DOTS
            {
                Mode::Hblank
            } else {
                Mode::Vblank
            }
        } else if line != self.line {
            if dot < OAM_SCAN_DOTS {
                Mode::OamScan
            } else {
                Mode::Hblank
            }
        } else if self.model.is_cgb() && dot < OAM_SCAN_DOTS && !self.brief_hblank {
            Mode::OamScan
        } else if self.mode == Mode::OamScan && dot >= OAM_SCAN_DOTS {
            Mode::Drawing
        } else if self.model.is_cgb()
            && (self.mode == Mode::Drawing
                || (self.mode == Mode::Hblank
                    && !self.brief_hblank
                    && self.dot < self.hblank_dot + HBLANK_DELAY_QUANTUM))
        {
            if dot < self.cgb_access_dot(double_speed) || self.window_pending() {
                Mode::Drawing
            } else {
                Mode::Hblank
            }
        } else {
            self.bus_mode()
        }
    }

    pub fn read_stat(&self, double_speed: bool) -> u8 {
        let (line, dot) = self.lcd_sample(double_speed);
        let mode = self.lcd_mode(double_speed, line, dot);
        let coincidence = u8::from(self.visible_coincidence(double_speed, line, dot)) << 2;
        (self.stat & 0x78) | 0x80 | coincidence | mode.bits()
    }

    // Gambatte's cgbpAccessible closes one dot later in double speed.
    // Palette data reopens one M-cycle after the CPU sees mode 0, not
    // when the renderer drains or the HBlank interrupt is requested.
    fn palette_blocked(&self) -> bool {
        let speed = self.double_speed();
        let (line, dot) = self.lcd_sample(speed);
        let cycle = CpuTicks::M_CYCLE.dots_ceil(speed).0 as u16;
        self.enabled()
            && line < VISIBLE_LINES
            && dot >= OAM_SCAN_DOTS + u16::from(speed)
            && (self.mode == Mode::OamScan && line == self.line
                || dot < self.cgb_access_dot(speed) + cycle)
    }

    pub fn read(&self, address: u16) -> u8 {
        match address {
            0xFF40 => self.lcdc,
            0xFF41 => self.read_stat(self.double_speed()),
            0xFF42 => self.scy,
            0xFF43 => self.scx,
            0xFF44 => self.read_ly(self.double_speed()),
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
            0xFF41 => self.write_stat(value, interrupts),
            0xFF42 => self.write_scy(value),
            0xFF43 => self.write_scx(value),
            0xFF45 => self.write_lyc(value, interrupts),
            0xFF47 => {
                self.bgp = value;
                if self.bg_palette.mapping.is_some() {
                    self.bg_palette.map_shades(0, value);
                }
            }
            0xFF48 | 0xFF49 => {
                let i = usize::from(address & 1);
                self.obp[i] = value;
                if self.obj_palette.mapping.is_some() {
                    self.obj_palette.map_shades(i, value);
                }
            }
            0xFF4A => self.wy = value,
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
        self.bus_mode_after(self.irq_lead)
    }

    /// `lead` is how many dots before the end of drawing HBlank is visible.
    fn bus_mode_after(&self, lead: u16) -> Mode {
        if self.model.is_cgb() {
            return self.mode;
        }
        match self.mode {
            Mode::OamScan if self.dot == OAM_SCAN_DOTS => Mode::Drawing,
            // DMG readback is three dots after the interrupt request.
            // SCX 0..=3 all reach mode 0 by the CPU read at dot 252.
            Mode::Drawing
                if self.dot > self.hblank_dot.saturating_sub(lead) && !self.window_pending() =>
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
    fn visible_coincidence(&self, double_speed: bool, line: u8, dot: u16) -> bool {
        if !self.enabled() {
            return self.lyc_match;
        }
        let gap = if double_speed {
            0
        } else {
            NORMAL_IRQ_LEAD_DOTS
        };
        if line == LINE_COUNT - 1 {
            if dot >= LINE_153_LYC_RESET_DOT {
                return self.lyc == 0;
            }
            return self.lyc == line && dot < LINE_153_LYC_RESET_DOT - gap;
        }
        self.lyc == line && dot < DOTS_PER_LINE - gap
    }

    // Mooneye lcdon_timing-GS and lcdon_write_timing-GS distinguish
    // OAM reads from writes during the last DMG cycle of the scan.
    fn last_scan_cycle(&self) -> bool {
        !self.model.is_cgb()
            && self.mode == Mode::OamScan
            && (OAM_SCAN_DOTS - NORMAL_IRQ_LEAD_DOTS..OAM_SCAN_DOTS).contains(&self.dot)
    }

    pub(super) fn vram_blocked(&self, double_speed: bool) -> bool {
        let (line, dot) = self.lcd_sample(double_speed);
        self.lcd_mode(double_speed, line, dot) == Mode::Drawing
    }

    pub fn oam_blocked(&self) -> bool {
        self.enabled() && matches!(self.bus_mode(), Mode::OamScan | Mode::Drawing)
    }

    pub fn read_vram(&self, address: u16, double_speed: bool) -> u8 {
        if self.vram_blocked(double_speed) {
            return 0xFF;
        }
        self.read_vram_unlocked(address)
    }

    pub(crate) fn read_vram_unlocked(&self, address: u16) -> u8 {
        self.vram[((self.vram_bank as usize) * 0x2000) | (address as usize & 0x1FFF)]
    }

    pub fn write_vram(&mut self, address: u16, value: u8, double_speed: bool) {
        if !self.vram_blocked(double_speed) {
            let index = ((self.vram_bank as usize) * 0x2000) | (address as usize & 0x1FFF);
            self.store_vram(index, value);
        }
    }

    pub fn oam_read_blocked(&self) -> bool {
        let scan_pending =
            !self.model.is_cgb() && self.line < VISIBLE_LINES - 1 && self.in_line_lead();
        self.oam_blocked() || scan_pending
    }

    pub fn read_oam(&self, address: u16) -> u8 {
        if self.oam_read_blocked() {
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
        // LCD::oamWritable closes one M-cycle before the next CGB scan.
        let scan_pending = self.model.is_cgb()
            && self.in_line_lead()
            && (self.line < VISIBLE_LINES - 1 || self.line == LINE_COUNT - 1);
        if !scan_pending && (!self.oam_blocked() || self.last_scan_cycle()) {
            self.write_oam_byte((address & 0xFF) as usize, value);
        }
    }

    // Gambatte's M3Start samples the first map entry at dot 82 at normal
    // speed and 85 at double speed, then the two planes two dots apart.
    // KEY1 moves that edge three dots but keeps our two-dot offset from
    // the line clock until the LCD restarts.
    fn cgb_first_map_dot(&self) -> u16 {
        OAM_SCAN_DOTS
            + match (self.irq_lead == DOUBLE_IRQ_LEAD_DOTS, self.speed_changed) {
                (false, false) => 2,
                (false, true) => 3,
                (true, false) => 5,
                (true, true) => 4,
            }
    }

    fn cgb_map_dot(&self, tile: u8) -> u16 {
        // Tile::f0 precedes any object fetch at the same raw X. Only
        // objects in earlier tiles can delay this map read.
        let x = tile * TILE_PIXELS as u8;
        let fine = self.latched_fine.unwrap_or(self.scx & 7);
        self.cgb_first_map_dot()
            + self.start_wrap_dots()
            + u16::from(x)
            + self.sprite_fetch_dots_before(x.saturating_sub(fine), false)
    }

    /// The window's first map read follows the WX match. Its next tile is due
    /// once that fetch completes, and later ones every eight dots.
    fn cgb_window_map_dot(&self, tile: u8) -> u16 {
        // An untrusted state can pair a drawn window with any WX.
        let wx = self.line_wx().min(WIDTH as u8 + WX_OFFSET);
        let start = self.cgb_first_map_dot()
            + self.start_wrap_dots()
            + u16::from(self.latched_fine.unwrap_or(self.scx & 7))
            + u16::from(wx)
            + 1;
        let Some(drawn) = tile.checked_sub(1) else {
            return start + self.sprite_fetch_dots_before(wx + 1, true);
        };
        let drawn = drawn.saturating_mul(TILE_PIXELS as u8);
        start
            + WINDOW_FETCH_DOTS
            + u16::from(drawn)
            + self.sprite_fetch_dots_before((wx + 1).saturating_add(drawn), true)
    }

    fn cgb_fetch_dot(&self, ahead: u8) -> u16 {
        if self.window_active {
            self.cgb_window_map_dot(self.fetch_column + ahead)
        } else {
            self.cgb_map_dot(self.tiles_pushed + ahead)
        }
    }

    /// Finish the reads Gambatte's fetcher has made by `dot`, before a
    /// register they depend on changes.
    fn latch_cgb_tile(&mut self, dot: u16) {
        if self.tiles_pushed >= LINE_TILES || self.pixel_x == WIDTH as u8 {
            return;
        }
        // At normal speed the next map read can precede our FIFO push
        // by three dots. Queue the completed tile behind the remaining
        // pixels and repay the borrowed dots before the following push.
        let pending = self.fetcher.dots_to_push();
        if self.tiles_pushed + 1 < LINE_TILES
            && !self.sprite_fetcher.busy()
            && self.fetch_delay + u16::from(pending) <= CGB_DRAW_START_DELAY
            && usize::from(pending) <= self.bg_fifo.len() + 1
            && dot >= self.cgb_fetch_dot(1)
        {
            for _ in 0..pending {
                self.fetch_background(false);
            }
            self.fetch_delay += u16::from(pending);
        }
        let map_dot = self.cgb_fetch_dot(0);
        let Some(elapsed) = dot.checked_sub(map_dot) else {
            return;
        };
        // M3Start runs before the first object fetch.
        let remaining = match elapsed {
            0..=1 => 7, // map latched
            2..=3 => 4, // low plane latched
            _ => 2,     // both planes latched
        };
        let (layout, y) = if self.window_active {
            (self.window_layout(), self.window_line)
        } else {
            (self.bg_layout(), self.line.wrapping_add(self.scy))
        };
        let read = |bank: u8, addr: u16| {
            self.vram[usize::from(bank) * 0x2000 + usize::from(addr & 0x1fff)]
        };
        for _ in remaining..self.fetcher.dots_to_push() {
            self.fetcher.tick(&read, layout, y >> 3, y & 7, true);
            // Repay these reads before the next push.
            self.fetch_delay = (self.fetch_delay + 1).min(CGB_DRAW_START_DELAY);
        }
    }

    fn latch_background(&mut self) {
        if self.mode == Mode::Drawing && !self.window_active {
            if self.model.is_cgb() {
                self.latch_cgb_tile(self.dot);
            } else if self.fetch_delay == 0 {
                // DMG Tile::f0 sampled the map at the tile boundary. Only
                // the following data-plane reads see the new registers.
                let row = self.line.wrapping_add(self.scy) >> 3;
                let layout = self.bg_layout();
                self.fetcher.latch_dmg_map(&self.vram[..], layout, row);
            }
        }
    }

    /// CGB switches the tile-data area one dot before the tile map.
    fn latch_cgb_lcdc(&mut self, changed: u8) {
        if self.mode != Mode::Drawing {
            return;
        }
        if self.irq_lead == NORMAL_IRQ_LEAD_DOTS && changed & HeldLcdc::BITS != 0 {
            self.held_lcdc = HeldLcdc {
                changed: changed & HeldLcdc::BITS,
                dots: HeldLcdc::DOTS,
            };
        }
        if changed & LCDC_BG_UNSIGNED != 0 {
            self.latch_cgb_tile(self.dot - 1);
            self.lcdc ^= LCDC_BG_UNSIGNED;
        }
        if changed & (LCDC_BG_MAP | LCDC_WIN_MAP | LCDC_WIN_ENABLE) != 0 {
            self.latch_cgb_tile(self.dot);
        }
    }

    fn write_scy(&mut self, value: u8) {
        if self.scy != value {
            self.latch_background();
        }
        self.scy = value;
    }

    pub(super) fn line_wx(&self) -> u8 {
        self.latched_wx.unwrap_or(self.wx)
    }

    fn write_wx(&mut self, value: u8) {
        // On CGB a window already on this line stays where it began. The DMG
        // comparator keeps following the register, for its WX=166 carry.
        if self.model.is_cgb()
            && self.mode == Mode::Drawing
            && self.window_active
            && self.latched_wx.is_none()
        {
            self.latched_wx = Some(self.wx.min(WIDTH as u8 + WX_OFFSET));
        }
        // LCD::wxChange updates through one extra dot before changing WX.
        // Relative to our output cursor the comparator has already seen two
        // columns on DMG. On CGB it is four at normal speed, less the delay
        // of the first map read at double speed. Keep an old match in that
        // interval, or suppress a new match that arrived too late.
        if self.mode == Mode::Drawing
            && !self.window_active
            && self.latched_wx.is_none()
            && self.pixel_x != 0
            && self.wx != value
            && self.window_open()
            && self.lcdc & LCDC_WIN_ENABLE != 0
        {
            let lead = if self.model.is_cgb() {
                (OAM_SCAN_DOTS + 6 - self.cgb_first_map_dot()) as u8
            } else {
                2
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

    /// Address the background from the window's tile grid, which stays in
    /// place for the rest of the line.
    fn resume_background(&mut self) {
        // A carried DMG window began at the left edge with its second column.
        let carried = self.pixel_x + WX_OFFSET < self.line_wx();
        let start = if carried { 0 } else { self.line_wx() + 1 };
        let next_x =
            (start + self.fetch_column * TILE_PIXELS as u8).wrapping_sub(TILE_PIXELS as u8);
        let map_x = next_x
            .wrapping_add(self.scx)
            .wrapping_add(u8::from(!self.model.is_cgb()));
        self.fetch_column = map_x / TILE_PIXELS as u8;
        if self.model.is_cgb() && self.fetcher.at_tile_start() {
            self.fetcher.restart(self.fetch_column);
        }
    }

    /// Whether the CGB comparator, which runs ahead of our output, has already
    /// met WX on this line. The window then uses up its row even if LCDC.5
    /// falls before we draw it.
    fn window_matched_ahead(&self) -> bool {
        if !self.model.is_cgb()
            || self.mode != Mode::Drawing
            || self.window_active
            || !self.window_open()
            || self.line_wx() >= WIDTH as u8 + WX_OFFSET
            || self.pixel_x > self.line_wx().saturating_sub(WX_OFFSET)
        {
            return false;
        }
        let wx = self.line_wx();
        let fine = self.latched_fine.unwrap_or(self.scx & 7);
        let matched = self.cgb_first_map_dot()
            + self.start_wrap_dots()
            + u16::from(fine)
            + u16::from(wx)
            + self.sprite_fetch_dots_before(wx + 1, false);
        self.dot >= matched
    }

    fn write_scx(&mut self, value: u8) {
        let old_fine = self.scx & 7;
        if self.mode != Mode::Drawing || self.window_active {
            self.scx = value;
            return;
        }
        // M3Start stops comparing SCX once the fine-scroll count matches.
        // Later writes still move subsequent columns, not that first discard.
        let comparison = if self.model.is_cgb() {
            self.cgb_first_map_dot()
        } else {
            OAM_SCAN_DOTS + 3
        };
        let old_start = self.start_wrap_dots() + u16::from(old_fine);
        let fine = if self.pixel_x != 0 {
            Some(self.discarded)
        } else if self.latched_fine.is_some() || self.dot >= comparison + old_start {
            Some(*self.latched_fine.get_or_insert(old_fine))
        } else {
            None
        };
        let Some(fine) = fine else {
            self.move_fine_scroll(value, comparison, old_start);
            return;
        };
        if self.model.is_cgb() && self.scx != value {
            self.latch_cgb_tile(self.dot);
        }
        self.scx = value;
        // A tile push already put the next map address in the fetcher.
        // Rebase the column counter, not that address or the queued pixels.
        // At a tile boundary the map lookup includes the left-edge discard;
        // DMG samples one pixel ahead of CGB (Gambatte Tile::f0).
        let tile_x = self.tiles_pushed * TILE_PIXELS as u8;
        let map_x = tile_x
            .wrapping_add(self.scx)
            .wrapping_sub(fine)
            .wrapping_add(u8::from(!self.model.is_cgb()));
        self.fetch_column = map_x / TILE_PIXELS as u8;
        if self.model.is_cgb() && self.fetcher.at_tile_start() {
            self.fetcher.restart(self.fetch_column);
        }
    }

    pub(super) fn start_wrap_dots(&self) -> u16 {
        u16::from(self.start_wraps) * TILE_PIXELS as u16
    }

    /// Change SCX while M3Start still compares it with a modulo-eight count.
    /// A target already behind the count is met on the next pass, which
    /// repeats the map read and lengthens drawing by eight dots.
    fn move_fine_scroll(&mut self, scx: u8, comparison: u16, old_start: u16) {
        const LAST_WRAP: u16 = 7;
        let old_end = self.draw_end_dot(old_start);
        self.scx = scx;
        let compared = (self.dot + 1).saturating_sub(comparison);
        let fine = u16::from(scx & 7);
        let wraps = (compared + 7 - fine) / TILE_PIXELS as u16;
        self.start_wraps = wraps.min(LAST_WRAP) as u8;
        let new_end = self.draw_end_dot(self.start_wrap_dots() + fine);
        // A restored deadline need not agree with the stalls beside it.
        self.hblank_dot = (self.hblank_dot + new_end)
            .saturating_sub(old_end)
            .min(DOTS_PER_LINE - 1);
        self.fetch_column = self.scx / TILE_PIXELS as u8;
        if self.dot < comparison + self.start_wrap_dots() {
            self.fetcher.restart(self.fetch_column);
            self.fetch_delay =
                OAM_SCAN_DOTS + self.draw_start_delay() + self.start_wrap_dots() - self.dot;
        }
    }

    fn draw_end_dot(&self, scroll: u16) -> u16 {
        let sprites = self.sprite_fetch_dots();
        if self.model.is_cgb() {
            self.cgb_hblank_dot(scroll, sprites, false)
        } else {
            OAM_SCAN_DOTS + DRAW_DOTS + scroll + sprites
        }
    }

    pub(crate) fn write_lcdc(&mut self, value: u8, interrupts: &mut Interrupts, cycle_dots: u16) {
        let was_enabled = self.enabled();
        let changed = self.lcdc ^ value;
        if was_enabled && value & LCDC_LCD_ENABLE == 0 {
            // STAT bit 2 holds what the CPU last saw until the LCD is next
            // turned on.
            let double_speed = self.double_speed();
            let (line, dot) = self.lcd_sample(double_speed);
            self.lyc_match = self.visible_coincidence(double_speed, line, dot);
        }
        if was_enabled && value & LCDC_LCD_ENABLE != 0 {
            if self.model.is_cgb() {
                self.latch_cgb_lcdc(changed);
            } else if changed & (LCDC_BG_MAP | LCDC_BG_UNSIGNED) != 0 {
                self.latch_background();
            }
        }
        self.lcdc = value;
        if was_enabled
            && self.enabled()
            && !self.model.is_cgb()
            && changed & value & LCDC_OBJ_ENABLE != 0
            && self.sprite_count == 0
            && matches!(self.mode, Mode::OamScan | Mode::Drawing)
        {
            self.resume_dmg_objects();
        }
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
            self.resume_background();
            if self.model.is_cgb() {
                // The window can start again on this line at the current WX.
                self.latched_wx = None;
            }
        } else if was_enabled
            && self.enabled()
            && changed & LCDC_WIN_ENABLE != 0
            && self.window_matched_ahead()
        {
            if value & LCDC_WIN_ENABLE == 0 {
                self.window_line = self.window_line.wrapping_add(1);
            } else {
                self.latched_wx = Some(WIDTH as u8 + WX_OFFSET);
            }
        }
        if was_enabled && changed & value & LCDC_WIN_ENABLE != 0 && self.window_carried {
            // Between lines a remembered WX=166 match starts at once. It
            // uses up a row here and another when the next line begins.
            self.window_line = self.window_line.wrapping_add(1);
        }
        match (was_enabled, self.enabled()) {
            (true, false) => self.turn_off(),
            (false, true) => {
                self.irq_lead = cycle_dots;
                self.speed_changed = false;
                self.line = 0;
                self.dot = 0;
                self.ly = 0;
                self.start_frame();
                // Line zero starts in mode 0 instead of scanning OAM.
                self.reset_line();
                self.mode = Mode::Hblank;
                self.brief_hblank = true;
                self.restart_stat_events(interrupts);
            }
            _ => {}
        }
    }

    // The mapper scans even with LCDC.1 clear. Recover the skipped
    // entries before continuing the scan, or skip already missed X
    // comparisons if the fetcher is running (plotPixelIfNoSprite).
    fn resume_dmg_objects(&mut self) {
        for entry in 0..self.scanned_entries(self.dot) {
            self.scan_sprite(entry);
            if self.sprite_count == MAX_SPRITES {
                break;
            }
        }
        if self.mode == Mode::Drawing {
            let sprites = &mut self.sprites[..self.sprite_count];
            sprites.sort_unstable_by_key(|s| (s.x, s.index));
            let missed = sprites.partition_point(|s| s.x < self.pixel_x + OAM_X_OFFSET as u8);
            sprites.copy_within(missed.., 0);
            self.sprite_count -= missed;
            self.hblank_dot += self.sprite_fetch_dots();
        }
    }

    fn turn_off(&mut self) {
        self.line = 0;
        self.dot = 0;
        self.ly = 0;
        self.mode = Mode::Hblank;
        self.window_line = 0;
        self.window_triggered = false;
        self.stat_events = Default::default();
        self.brief_hblank = false;
        self.bg_fifo.clear();
        self.obj_fifo.clear();
        self.cgb_obj_synced = 0;
        self.blank_frame();
    }

    pub(crate) fn blank_frame(&mut self) {
        let blank = if let Some(indices) = &mut self.dmg_pixels {
            indices.fill([0; WIDTH]);
            self.display_palette[0][0]
        } else {
            cgb_to_rgb565(CGB_WHITE)
        };
        self.frame.fill([blank; WIDTH]);
    }
}
