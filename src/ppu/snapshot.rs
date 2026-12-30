//! Persist observable LCD and in-flight pipeline state, not derived rendering caches.

use super::*;

/// Saved for a latched WX of zero, since zero itself means live WX.
const LATCHED_WX_ZERO: u8 = WIDTH as u8 + WX_OFFSET + 1;

impl PaletteRam {
    const STATE_BYTES: usize = PALETTE_ENTRIES * u16::SIZE + u8::SIZE;

    fn save(&self, writer: &mut Writer<'_>) {
        // Only even words hold RAM. Use spare odd words for the KEY0
        // selectors and latched shades. Direct data writes can replace
        // individual displayed colors independently of a BGP/OBP remap.
        let mut colors = self.colors;
        if let Some(mapping) = self.mapping {
            colors[1] = 4;
            colors[3] = mapping;
            for i in 0..8 {
                colors[5 + 2 * i] = self.rgb565[i];
            }
        }
        writer.put(colors);
        writer.put(self.index);
    }

    fn load(&mut self, reader: &mut Reader<'_>) -> Result<(), StateError> {
        self.colors = reader.get()?;
        self.mapping = None;
        for (slot, rgb) in self.rgb565.iter_mut().enumerate() {
            *rgb = cgb_to_rgb565(self.colors[2 * slot]);
        }
        self.index = reader.get()?;
        Ok(())
    }
}

impl Ppu {
    pub(crate) fn restore_key0_palette(&mut self, switched: bool) {
        if !switched {
            return;
        }
        // Older v8 states stored the bus lock but no latched colors.
        self.switch_key0_palette();
        for ram in [&mut self.bg_palette, &mut self.obj_palette] {
            if ram.colors[1] == 4 {
                ram.mapping = Some(ram.colors[3]);
                for i in 0..8 {
                    ram.rgb565[i] = ram.colors[5 + 2 * i];
                }
            }
        }
    }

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
        + 4 * bool::SIZE
        + u8::SIZE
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
        // Batch each row to avoid opening a codec cursor for every pixel.
        if let Some(indices) = &self.dmg_pixels {
            for (row, pixels) in indices.iter().zip(self.frame.iter()) {
                let mut words = row.map(|index| [index, 0]);
                if self.bg_palette.mapping.is_some() {
                    // A mid-frame switch leaves earlier host-colored pixels intact.
                    for (word, &rgb) in words.iter_mut().zip(pixels) {
                        word[1] = u8::from(rgb == 0);
                    }
                }
                writer.put_slice(words.as_flattened());
            }
        } else {
            for row in self.frame.iter() {
                writer.put_slice(row.map(u16::to_le_bytes).as_flattened());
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
        writer.put(self.window_triggered);
        writer.put(self.window_byte());
        writer.put(self.latched_coincidence());
        writer.put(self.stat_events_byte());
        writer.put(self.brief_hblank);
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
            // The count needs five bits. Zero high bits retain the original
            // encoding of a fine scroll found on the first pass.
            self.tiles_pushed | self.start_wraps << 5,
            self.pixel_x,
            // Zero high nibble retains the original live-SCX encoding.
            self.discarded | self.latched_fine.map_or(0, |fine| (fine + 1) << 4),
        ] {
            writer.put(byte);
        }
        // The fetch delay needs only its low byte. A zero high byte
        // preserves the original live-WX encoding.
        let latched_wx = match self.latched_wx {
            None => 0,
            Some(0) => LATCHED_WX_ZERO,
            Some(wx) => wx,
        };
        writer.put(self.fetch_delay | (u16::from(latched_wx) << 8));
        self.bg_fifo.save(writer);
        self.obj_fifo.save(writer);
    }

    /// The byte that has always held `window_active`: bit 1 is a carried
    /// window, bits 2-3 the held LCDC changes and bits 4-5 their dots.
    fn window_byte(&self) -> u8 {
        u8::from(self.window_active)
            | u8::from(self.window_carried) << 1
            | self.held_lcdc.changed << 2
            | self.held_lcdc.dots << 4
    }

    fn load_window_byte(&mut self, byte: u8) -> Result<(), StateError> {
        let held = HeldLcdc {
            changed: byte >> 2 & HeldLcdc::BITS,
            dots: byte >> 4,
        };
        let carried = byte & 2 != 0;
        if held.dots > HeldLcdc::DOTS
            || (held.dots == 0) != (held.changed == 0)
            || (if self.model.is_cgb() {
                carried
            } else {
                held.dots != 0
            })
        {
            return Err(StateError::Corrupt);
        }
        // Older DMG states marked a carried window active between lines.
        let between_lines = matches!(self.mode, Mode::OamScan | Mode::Vblank);
        let old_carry = !self.model.is_cgb() && between_lines && byte & 1 != 0;
        self.window_active = byte & 1 != 0 && !old_carry;
        self.window_carried = carried || old_carry;
        self.held_lcdc = held;
        Ok(())
    }

    pub fn load(&mut self, reader: &mut Reader<'_>) -> Result<(), StateError> {
        self.bg_cache.invalidate();
        self.display_palette = self.dmg_palette;
        self.vram.copy_from_slice(reader.get_slice(0x4000)?);
        self.oam.copy_from_slice(reader.get_slice(0xA0)?);
        self.oam_mask_dirty = true;
        self.cgb_obj_synced = 0;
        if reader.get::<Model>()? != self.model {
            return Err(StateError::DifferentModel);
        }
        let frame = reader.get_slice(WIDTH * HEIGHT * u16::SIZE)?;
        self.bg_palette.load(reader)?;
        self.obj_palette.load(reader)?;
        let (words, _) = frame.as_chunks::<2>();
        if let Some(indices) = &mut self.dmg_pixels {
            for ((rgb, index), &word) in self
                .frame
                .as_flattened_mut()
                .iter_mut()
                .zip(indices.as_flattened_mut())
                .zip(words)
            {
                let [stored, black] = word;
                if black > u8::from(self.bg_palette.colors[1] == 4) {
                    return Err(StateError::Corrupt);
                }
                *rgb = *self
                    .dmg_palette
                    .as_flattened()
                    .get(usize::from(stored))
                    .ok_or(StateError::Corrupt)?;
                if black == 1 {
                    *rgb = 0;
                }
                *index = stored;
            }
        } else {
            for (pixel, &word) in self.frame.as_flattened_mut().iter_mut().zip(words) {
                *pixel = u16::from_le_bytes(word);
            }
        }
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
        self.load_window_byte(reader.get()?)?;
        self.lyc_match = reader.get()?;
        let stat_events = reader.get::<u8>()?;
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
        let tiles = reader.get::<u8>()?;
        self.tiles_pushed = tiles & 0x1f;
        self.start_wraps = tiles >> 5;
        self.pixel_x = reader.get()?;
        let discard = reader.get::<u8>()?;
        self.discarded = discard & 0xf;
        self.latched_fine = match discard >> 4 {
            0 => None,
            tag @ 1..=8 => Some(tag - 1),
            _ => return Err(StateError::Corrupt),
        };
        let delay = reader.get::<u16>()?;
        self.fetch_delay = delay & 0xff;
        self.latched_wx = match (delay >> 8) as u8 {
            0 => None,
            LATCHED_WX_ZERO => Some(0),
            wx if wx < LATCHED_WX_ZERO => Some(wx),
            _ => return Err(StateError::Corrupt),
        };
        self.bg_fifo.load(reader)?;
        self.obj_fifo.load(reader)?;
        if self.vram_bank > u8::from(self.model.is_cgb())
            || self.line >= LINE_COUNT
            || self.ly >= LINE_COUNT
            || self.dot >= DOTS_PER_LINE
            || !(self.irq_lead == NORMAL_IRQ_LEAD_DOTS
                || (self.model.is_cgb() && self.irq_lead == DOUBLE_IRQ_LEAD_DOTS))
            || self.hblank_dot >= DOTS_PER_LINE
            || sprite_count > MAX_SPRITES
            || next_sprite > sprite_count
            || !self.valid_object_pipeline(next_sprite)
            || self.fetch_column >= MAP_COLUMNS
            || self.tiles_pushed > LINE_TILES
            || self.pixel_x as usize > WIDTH
            || (self.pixel_x as usize == WIDTH && !self.bg_fifo.is_empty())
            || self.discarded > 7
            || self.fetch_delay > self.draw_start_delay() + self.start_wrap_dots()
            || (!self.model.is_cgb() && !self.sprite_fetcher.valid_for_dmg(&self.obj_fifo))
        {
            return Err(StateError::Corrupt);
        }
        self.restore_stat_events(stat_events)?;
        self.sprite_count = sprite_count;
        self.next_sprite = next_sprite;
        Ok(())
    }

    fn valid_object_pipeline(&self, next_sprite: usize) -> bool {
        // The queue is cleared at LCD off and after the last pixel, not
        // consumed piecemeal. While drawing, each started fetch owns one
        // tile, including the slot reserved for a fetch still in progress.
        if !self.enabled() || self.pixel_x == WIDTH as u8 {
            return self.obj_fifo.is_empty();
        }
        if (self.mode == Mode::OamScan || self.brief_hblank) && next_sprite != 0 {
            return false;
        }
        self.obj_fifo.len() + usize::from(self.sprite_fetcher.busy()) * TILE_PIXELS
            == next_sprite * TILE_PIXELS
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
