//! Pixel fetchers and FIFOs for the LCD controller.
//!
//! Background and sprite pixels are fetched a tile at a time into small
//! queues; the controller pops one background pixel per dot and overlays any
//! sprite pixels that land on that column. Pixel positions are screen
//! columns; sprites carry their left edge so the mixer can match them.

use crate::state::{Reader, StateError, StateValue, Writer};

pub(crate) const TILE_PIXELS: usize = 8;
pub(super) const OAM_X_OFFSET: i16 = 8;
const FETCH_STEP_DOTS: u8 = 2;
pub(super) const ATTR_BANK: u8 = 1 << 3;
pub(super) const ATTR_DMG_PALETTE: u8 = 1 << 4;
pub(super) const ATTR_FLIP_X: u8 = 1 << 5;
pub(super) const ATTR_FLIP_Y: u8 = 1 << 6;
pub(super) const ATTR_PRIORITY: u8 = 1 << 7;
pub(super) const ATTR_PALETTE: u8 = 0b111;
/// Map, low plane, high plane and push, without a window restart.
pub(super) const TILE_FETCH_DOTS: u16 = 4 * FETCH_STEP_DOTS as u16;

/// One background or window pixel before palette lookup.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BgPixel {
    /// Tile colour index, 0-3.
    pub shade: u8,
    /// Palette RAM index on CGB; 0 on DMG.
    pub palette: u8,
    /// CGB attribute bit 7: lose to sprites.
    pub priority: bool,
}

/// One sprite pixel. Shade 0 is transparent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SpritePixel {
    pub shade: u8,
    /// DMG: OBP0/OBP1 (0/1). CGB: palette RAM index, attribute bits 0-2.
    pub palette: u8,
    /// Show behind non-transparent background (OAM attribute bit 7).
    pub behind_background: bool,
    /// Screen column this pixel occupies.
    pub x: i16,
}

/// A sprite selected for the current line during OAM scan.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sprite {
    /// OAM index, which settles priority between overlapping sprites on DMG.
    pub index: u8,
    /// OAM X: screen column of the left edge plus 8.
    pub x: u8,
    pub attributes: u8,
    pub tile: u8,
    /// Row selected by OAM scan, before the fetcher's vertical flip.
    pub row: u8,
}

/// Fixed-capacity FIFO; the hardware queues are 16 pixels deep.
#[derive(Clone, Copy, Debug)]
pub struct Fifo<T: Copy + Default, const N: usize = 16> {
    slots: [T; N],
    head: usize,
    len: usize,
}

impl<T: Copy + Default, const N: usize> Default for Fifo<T, N> {
    fn default() -> Self {
        Self {
            slots: [T::default(); N],
            head: 0,
            len: 0,
        }
    }
}

impl<T: Copy + Default, const N: usize> Fifo<T, N> {
    #[inline(always)]
    pub fn len(&self) -> usize {
        self.len
    }

    #[inline(always)]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Append, dropping the pixel if the queue is full as hardware does.
    #[inline(always)]
    pub fn push(&mut self, value: T) {
        if self.len < N {
            let sum = self.head + self.len;
            let slot = if sum >= N { sum - N } else { sum };
            self.slots[slot] = value;
            self.len += 1;
        }
    }

    #[inline(always)]
    pub fn pop(&mut self) -> Option<T> {
        if self.len == 0 {
            return None;
        }
        let value = self.slots[self.head];
        let next = self.head + 1;
        self.head = if next == N { 0 } else { next };
        self.len -= 1;
        Some(value)
    }

    #[inline(always)]
    pub fn get(&self, index: usize) -> Option<T> {
        if index >= self.len {
            return None;
        }
        let sum = self.head + index;
        let slot = if sum >= N { sum - N } else { sum };
        Some(self.slots[slot])
    }

    #[inline(always)]
    pub fn peek(&self, index: usize) -> T {
        debug_assert!(index < self.len);
        self.slots[(self.head + index) & (N - 1)]
    }

    #[inline(always)]
    pub fn clear(&mut self) {
        self.head = 0;
        self.len = 0;
    }

    #[inline(always)]
    pub fn push_tile(&mut self, pixels: [T; TILE_PIXELS]) {
        if self.len + TILE_PIXELS <= N {
            let tail = self.head + self.len;
            if tail + TILE_PIXELS <= N {
                self.slots[tail..tail + TILE_PIXELS].copy_from_slice(&pixels);
            } else {
                for (i, pixel) in pixels.into_iter().enumerate() {
                    let sum = tail + i;
                    let slot = if sum >= N { sum - N } else { sum };
                    self.slots[slot] = pixel;
                }
            }
            self.len += TILE_PIXELS;
        } else {
            for pixel in pixels {
                self.push(pixel);
            }
        }
    }

    #[cfg(test)]
    fn iter(&self) -> impl Iterator<Item = T> + '_ {
        (0..self.len).map(move |i| self.slots[(self.head + i) % N])
    }
}

impl Fifo<BgPixel> {
    /// Resume after fetching whole tiles into alternating slots and
    /// consuming a prefix of their pixels.
    pub fn resume_after_pops(&mut self, popped: usize) {
        self.head = popped % self.slots.len();
        self.len = popped.next_multiple_of(TILE_PIXELS) - popped;
    }

    #[inline]
    pub fn pop_tile(&mut self) -> [BgPixel; TILE_PIXELS] {
        debug_assert!(self.len >= TILE_PIXELS);
        let pixels = std::array::from_fn(|i| self.slots[(self.head + i) % self.slots.len()]);
        self.head = (self.head + TILE_PIXELS) % self.slots.len();
        self.len -= TILE_PIXELS;
        pixels
    }
    #[inline(always)]
    pub fn write_tile_at(&mut self, offset: usize, pixels: [BgPixel; TILE_PIXELS]) {
        let start = self.head + offset;
        let mask = self.slots.len() - 1;
        for (i, pixel) in pixels.into_iter().enumerate() {
            self.slots[(start + i) & mask] = pixel;
        }
    }

    #[inline(always)]
    pub fn advance_head(&mut self, count: usize) {
        self.head = (self.head + count) & (self.slots.len() - 1);
    }
}

/// Which tile map and tile data area LCDC selects.
#[derive(Clone, Copy, Debug)]
pub struct TileLayout {
    pub map_base: u16,
    /// True for `$8000` unsigned indexing; false for `$9000` signed.
    pub unsigned_tiles: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Map,
    MapLatched,
    Low,
    High,
    Push,
}

/// Background and window fetcher: three two-dot reads per tile, then a push
/// of eight pixels. The controller drives it one dot at a time and supplies
/// the map row and the row within the tile.
#[derive(Clone, Debug, Default)]
pub struct Fetcher {
    step: Option<Step>,
    step_dots: u8,
    tile: u8,
    attributes: u8,
    low: u8,
    high: u8,
    /// Tile column in the map, 0-31, wrapping.
    column: u8,
}

impl Fetcher {
    /// Begin a tile at `column`. The fetcher starts with the map read.
    pub fn restart(&mut self, column: u8) {
        self.step = Some(Step::Map);
        self.step_dots = 0;
        self.column = column;
    }

    pub fn at_tile_start(&self) -> bool {
        self.step == Some(Step::Map) && self.step_dots == 0
    }

    pub fn column(&self) -> u8 {
        self.column
    }

    pub(super) fn latch_dmg_map(&mut self, vram: &[u8], layout: TileLayout, row: u8) {
        if self.step != Some(Step::Map) {
            return;
        }
        self.read_map(
            &|_, addr| vram[usize::from(addr & 0x1fff)],
            layout,
            row,
            false,
        );
        self.step = Some(Step::MapLatched);
    }

    fn read_map(
        &mut self,
        vram: &impl Fn(u8, u16) -> u8,
        layout: TileLayout,
        map_row: u8,
        cgb: bool,
    ) {
        let address = layout.map_base | ((map_row as u16) << 5) | self.column as u16;
        self.tile = vram(0, address);
        self.attributes = if cgb { vram(1, address) } else { 0 };
    }

    /// The same three reads and push when all eight dots are unobserved.
    /// Leave the latches intact, including on the final tile of the line.
    #[inline(always)]
    pub fn fetch_tile(
        &mut self,
        vram: &impl Fn(u8, u16) -> u8,
        layout: TileLayout,
        map_row: u8,
        tile_row: u8,
        cgb: bool,
    ) -> [BgPixel; TILE_PIXELS] {
        debug_assert!(self.at_tile_start());
        self.read_map(vram, layout, map_row, cgb);
        let bank = self.tile_bank();
        let address = self.tile_address(layout, tile_row);
        self.low = vram(bank, address);
        self.high = vram(bank, address + 1);
        self.finish_tile()
    }

    /// Remaining dots until the current tile completes and pushes to the FIFO.
    #[inline(always)]
    pub fn dots_to_push(&self) -> u8 {
        match self.step {
            Some(Step::Map | Step::MapLatched) => 8 - self.step_dots,
            Some(Step::Low) => 6 - self.step_dots,
            Some(Step::High) => 4 - self.step_dots,
            Some(Step::Push) => 2 - self.step_dots,
            None => 0,
        }
    }

    /// Finish the remaining steps of the current tile without per-dot stepping.
    #[inline(always)]
    pub fn finish_current_tile(
        &mut self,
        vram: &impl Fn(u8, u16) -> u8,
        layout: TileLayout,
        map_row: u8,
        tile_row: u8,
        cgb: bool,
    ) -> [BgPixel; TILE_PIXELS] {
        let step = self
            .step
            .expect("finish_current_tile requires an active step");
        self.step_dots = 0;
        if matches!(step, Step::Map) {
            self.read_map(vram, layout, map_row, cgb);
        }
        if matches!(step, Step::Map | Step::MapLatched | Step::Low) {
            let address = self.tile_address(layout, tile_row);
            self.low = vram(self.tile_bank(), address);
        }
        if matches!(step, Step::Map | Step::MapLatched | Step::Low | Step::High) {
            let address = self.tile_address(layout, tile_row);
            self.high = vram(self.tile_bank(), address + 1);
        }
        self.finish_tile()
    }

    /// Fast path for the first dot of any two-dot fetch step, which only
    /// increments `step_dots` without touching VRAM.
    #[inline(always)]
    pub fn try_tick_wait(&mut self, cgb: bool) -> bool {
        if self.step.is_some()
            && !(cgb && self.step == Some(Step::Map))
            && self.step_dots + 1 < FETCH_STEP_DOTS
        {
            self.step_dots += 1;
            true
        } else {
            false
        }
    }

    /// Advance one dot. Returns eight pixels when a tile completes.
    #[inline(always)]
    pub fn tick(
        &mut self,
        vram: &impl Fn(u8, u16) -> u8,
        layout: TileLayout,
        map_row: u8,
        tile_row: u8,
        cgb: bool,
    ) -> Option<[BgPixel; TILE_PIXELS]> {
        let step = self.step?;
        self.step_dots += 1;
        if self.step_dots < FETCH_STEP_DOTS {
            // CGB captures the map entry on the first dot. A scroll write
            // between dots can still change the row for the data reads.
            if cgb && step == Step::Map {
                self.read_map(vram, layout, map_row, true);
                self.step = Some(Step::MapLatched);
            }
            return None;
        }
        self.step_dots = 0;
        match step {
            Step::Map | Step::MapLatched => {
                if step == Step::Map {
                    self.read_map(vram, layout, map_row, cgb);
                }
                // DMG Tile::f2 and f4 sample the planes two dots earlier
                // than the corresponding CGB fetch steps.
                if !cgb {
                    self.low = vram(0, self.tile_address(layout, tile_row));
                }
                self.step = Some(Step::Low);
                None
            }
            Step::Low => {
                let address = self.tile_address(layout, tile_row);
                if cgb {
                    self.low = vram(self.tile_bank(), address);
                } else {
                    self.high = vram(0, address + 1);
                }
                self.step = Some(Step::High);
                None
            }
            Step::High => {
                if cgb {
                    let address = self.tile_address(layout, tile_row);
                    self.high = vram(self.tile_bank(), address + 1);
                }
                self.step = Some(Step::Push);
                None
            }
            Step::Push => self.push_ready(),
        }
    }

    /// The first window tile can be pushed as soon as the high byte arrives.
    #[inline(always)]
    pub fn push_ready(&mut self) -> Option<[BgPixel; TILE_PIXELS]> {
        if !matches!(self.step, Some(Step::Push)) {
            return None;
        }
        Some(self.finish_tile())
    }

    #[inline]
    fn finish_tile(&mut self) -> [BgPixel; TILE_PIXELS] {
        self.step = None;
        self.column = self.column.wrapping_add(1);
        Self::pixels(self.low, self.high, self.attributes)
    }

    fn tile_bank(&self) -> u8 {
        u8::from(self.attributes & ATTR_BANK != 0)
    }

    fn tile_address(&self, layout: TileLayout, tile_row: u8) -> u16 {
        let row = if self.attributes & ATTR_FLIP_Y != 0 {
            7 - tile_row
        } else {
            tile_row
        };
        if layout.unsigned_tiles {
            0x8000 + self.tile as u16 * 16 + row as u16 * 2
        } else {
            0x9000u16.wrapping_add_signed(self.tile as i8 as i16 * 16) + row as u16 * 2
        }
    }

    /// Restore latches after a multi-tile batch that bypassed `fetch_tile`.
    #[inline(always)]
    pub fn finish_batch(&mut self, tile: u8, attributes: u8, low: u8, high: u8, next_column: u8) {
        self.step = None;
        self.step_dots = 0;
        self.tile = tile;
        self.attributes = attributes;
        self.low = low;
        self.high = high;
        self.column = next_column;
    }

    #[inline(always)]
    pub fn dmg_pixels(low: u8, high: u8) -> [BgPixel; TILE_PIXELS] {
        Self::pixels(low, high, 0)
    }

    #[inline(always)]
    pub(super) fn pixels(low: u8, high: u8, attributes: u8) -> [BgPixel; TILE_PIXELS] {
        let flip_horizontal = attributes & ATTR_FLIP_X != 0;
        let palette = attributes & ATTR_PALETTE;
        let priority = attributes & ATTR_PRIORITY != 0;
        let mut pixels = [BgPixel::default(); TILE_PIXELS];
        for (i, pixel) in pixels.iter_mut().enumerate() {
            let bit = if flip_horizontal {
                i
            } else {
                TILE_PIXELS - 1 - i
            };
            *pixel = BgPixel {
                shade: ((high >> bit) & 1) << 1 | ((low >> bit) & 1),
                palette,
                priority,
            };
        }
        pixels
    }
}

/// Sprite fetcher: the controller hands it a sprite, it reads the tile row
/// in two two-dot steps with a two-dot lead-in, then produces eight pixels.
#[derive(Clone, Debug, Default)]
pub struct SpriteFetcher {
    pub dots: u8,
    sprite: Sprite,
    low: u8,
    high: u8,
    cgb: bool,
}

/// Dots a sprite fetch takes from the background fetcher.
pub const SPRITE_FETCH_DOTS: u8 = 6;

impl SpriteFetcher {
    // LoadSprites::f0 reads the tile after any Tile::f5 wait. Its
    // attribute read follows one dot later, even if DMA intervenes.
    pub(super) fn hide_oam(&mut self) {
        if self.dots >= SPRITE_FETCH_DOTS {
            self.sprite.tile = 0xff;
        }
        if self.dots >= SPRITE_FETCH_DOTS - 1 {
            self.sprite.attributes = 0xff;
        }
    }

    pub fn start(&mut self, sprite: Sprite, cgb: bool) {
        self.dots = SPRITE_FETCH_DOTS;
        self.sprite = sprite;
        self.low = 0;
        self.high = 0;
        self.cgb = cgb;
    }

    #[inline(always)]
    pub fn busy(&self) -> bool {
        self.dots != 0
    }

    #[inline(always)]
    pub fn dots_remaining(&self) -> u8 {
        self.dots
    }

    /// Complete the remaining dots of an active sprite fetch in one step,
    /// leaving `low`, `high`, and `dots` identical to dot-by-dot ticking.
    #[inline(always)]
    pub fn finish(
        &mut self,
        vram: &impl Fn(u8, u16) -> u8,
        obj_mode_8x16: bool,
    ) -> [SpritePixel; TILE_PIXELS] {
        debug_assert!(self.dots > 0);
        let bank = self.bank();
        let address = self.tile_address(obj_mode_8x16);
        if self.dots > 3 {
            self.low = vram(bank, address);
        }
        if self.dots > 1 {
            self.high = vram(bank, address + 1);
        }
        self.dots = 0;
        self.pixels()
    }

    /// Advance one dot; returns the sprite's pixels on the final dot.
    #[inline(always)]
    pub fn tick(
        &mut self,
        vram: &impl Fn(u8, u16) -> u8,
        obj_mode_8x16: bool,
    ) -> Option<(Sprite, [SpritePixel; TILE_PIXELS])> {
        if self.dots == 0 {
            return None;
        }
        self.dots -= 1;
        match self.dots {
            3 => {
                let address = self.tile_address(obj_mode_8x16);
                self.low = vram(self.bank(), address);
            }
            1 => {
                let address = self.tile_address(obj_mode_8x16);
                self.high = vram(self.bank(), address + 1);
            }
            0 => {
                let sprite = self.sprite;
                return Some((sprite, self.pixels()));
            }
            _ => {}
        }
        None
    }

    fn bank(&self) -> u8 {
        if self.cgb {
            u8::from(self.sprite.attributes & ATTR_BANK != 0)
        } else {
            0
        }
    }

    fn tile_address(&self, obj_mode_8x16: bool) -> u16 {
        // LCDC may have changed since the sprite was selected in mode 2.
        let mask = if obj_mode_8x16 { 15 } else { 7 };
        let row = if self.sprite.attributes & ATTR_FLIP_Y != 0 {
            !self.sprite.row & mask
        } else {
            self.sprite.row & mask
        };
        let tile = if obj_mode_8x16 {
            self.sprite.tile & 0xFE | (row >> 3)
        } else {
            self.sprite.tile
        };
        let row = row & 7;
        0x8000 + tile as u16 * 16 + row as u16 * 2
    }

    /// Palette the sprite's colours index: OBP0/OBP1 on DMG, one of the eight
    /// object palettes in CGB mode.
    fn palette_number(&self) -> u8 {
        if self.cgb {
            self.sprite.attributes & ATTR_PALETTE
        } else {
            self.sprite.attributes >> 4 & 1
        }
    }

    fn pixels(&self) -> [SpritePixel; TILE_PIXELS] {
        let flip_horizontal = self.sprite.attributes & ATTR_FLIP_X != 0;
        let left = i16::from(self.sprite.x) - OAM_X_OFFSET;
        let mut pixels = [SpritePixel::default(); TILE_PIXELS];
        for (i, pixel) in pixels.iter_mut().enumerate() {
            let bit = if flip_horizontal {
                i
            } else {
                TILE_PIXELS - 1 - i
            };
            *pixel = SpritePixel {
                shade: ((self.high >> bit) & 1) << 1 | ((self.low >> bit) & 1),
                palette: self.palette_number(),
                behind_background: self.sprite.attributes & ATTR_PRIORITY != 0,
                x: left + i as i16,
            };
        }
        pixels
    }
}

impl StateValue for BgPixel {
    const SIZE: usize = 2 * u8::SIZE + bool::SIZE;
    fn write(&self, writer: &mut Writer<'_>) {
        writer.put(self.shade);
        writer.put(self.palette);
        writer.put(self.priority);
    }
    fn read(reader: &mut Reader<'_>) -> Result<Self, StateError> {
        let value = Self {
            shade: reader.get()?,
            palette: reader.get()?,
            priority: reader.get()?,
        };
        if value.shade > 3 || value.palette > 7 {
            return Err(StateError::Corrupt);
        }
        Ok(value)
    }
}

impl StateValue for SpritePixel {
    const SIZE: usize = 3 * u8::SIZE + i16::SIZE;
    fn write(&self, writer: &mut Writer<'_>) {
        writer.put(self.shade);
        writer.put(self.palette);
        writer.put(self.behind_background);
        writer.put(self.x);
    }
    fn read(reader: &mut Reader<'_>) -> Result<Self, StateError> {
        let value = Self {
            shade: reader.get()?,
            palette: reader.get()?,
            behind_background: reader.get()?,
            x: reader.get()?,
        };
        if value.shade > 3 || value.palette > 7 || !(-8..=254).contains(&value.x) {
            return Err(StateError::Corrupt);
        }
        Ok(value)
    }
}

impl StateValue for Sprite {
    const SIZE: usize = 5 * u8::SIZE;
    fn write(&self, writer: &mut Writer<'_>) {
        writer.put(self.index);
        writer.put(self.x);
        writer.put(self.attributes);
        writer.put(self.tile);
        writer.put(self.row);
    }
    fn read(reader: &mut Reader<'_>) -> Result<Self, StateError> {
        let value = Self {
            index: reader.get()?,
            x: reader.get()?,
            attributes: reader.get()?,
            tile: reader.get()?,
            row: reader.get()?,
        };
        if value.index >= 40 || value.row >= 16 {
            return Err(StateError::Corrupt);
        }
        Ok(value)
    }
}

impl<T: StateValue + Copy + Default, const N: usize> Fifo<T, N> {
    pub const STATE_BYTES: usize = N * T::SIZE + 2 * u16::SIZE;

    pub fn save(&self, writer: &mut Writer<'_>) {
        for slot in &self.slots {
            writer.put(*slot);
        }
        writer.put(self.head as u16);
        writer.put(self.len as u16);
    }

    pub fn load(&mut self, reader: &mut Reader<'_>) -> Result<(), StateError> {
        for slot in &mut self.slots {
            *slot = reader.get()?;
        }
        let head = reader.get::<u16>()? as usize;
        let len = reader.get::<u16>()? as usize;
        if head >= N || len > N {
            return Err(StateError::Corrupt);
        }
        self.head = head;
        self.len = len;
        Ok(())
    }
}

impl Fetcher {
    pub const STATE_BYTES: usize = 7 * u8::SIZE;

    pub fn save(&self, writer: &mut Writer<'_>) {
        let step: u8 = match self.step {
            None => 0,
            Some(Step::Map) => 1,
            Some(Step::Low) => 2,
            Some(Step::High) => 3,
            Some(Step::Push) => 4,
            Some(Step::MapLatched) => 5,
        };
        writer.put(step);
        writer.put(self.step_dots);
        writer.put(self.tile);
        writer.put(self.attributes);
        writer.put(self.low);
        writer.put(self.high);
        writer.put(self.column);
    }

    pub fn load(&mut self, reader: &mut Reader<'_>, cgb: bool) -> Result<(), StateError> {
        self.step = match reader.get::<u8>()? {
            0 => None,
            1 => Some(Step::Map),
            2 => Some(Step::Low),
            3 => Some(Step::High),
            4 => Some(Step::Push),
            5 => Some(Step::MapLatched),
            _ => return Err(StateError::Corrupt),
        };
        self.step_dots = reader.get()?;
        self.tile = reader.get()?;
        self.attributes = reader.get()?;
        self.low = reader.get()?;
        self.high = reader.get()?;
        self.column = reader.get()?;
        // A completed push can leave the idle fetcher one past column 31.
        if self.step_dots >= FETCH_STEP_DOTS
            // DMG can latch at the boundary; CGB latches one dot later.
            || (cgb && self.step == Some(Step::MapLatched) && self.step_dots != 1)
            || self.column > 31 + u8::from(self.step.is_none())
        {
            return Err(StateError::Corrupt);
        }
        Ok(())
    }
}

impl SpriteFetcher {
    pub(super) fn valid_for_dmg<const N: usize>(&self, fifo: &Fifo<SpritePixel, N>) -> bool {
        !self.cgb && fifo.slots.iter().all(|pixel| pixel.palette < 2)
    }

    pub const STATE_BYTES: usize = u8::SIZE + Sprite::SIZE + 2 * u8::SIZE + bool::SIZE;

    pub fn save(&self, writer: &mut Writer<'_>) {
        writer.put(self.dots);
        writer.put(self.sprite);
        writer.put(self.low);
        writer.put(self.high);
        writer.put(self.cgb);
    }

    pub fn load(&mut self, reader: &mut Reader<'_>) -> Result<(), StateError> {
        self.dots = reader.get()?;
        self.sprite = reader.get()?;
        self.low = reader.get()?;
        self.high = reader.get()?;
        self.cgb = reader.get()?;
        if self.dots > SPRITE_FETCH_DOTS + super::MAX_SPRITE_WAIT_DOTS {
            return Err(StateError::Corrupt);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrapped_fifo_round_trips_and_rejects_invalid_bounds() {
        let mut fifo = Fifo::<u8, 4>::default();
        for value in 1..=4 {
            fifo.push(value);
        }
        fifo.pop();
        fifo.push(5);
        let mut bytes = [0; Fifo::<u8, 4>::STATE_BYTES];
        fifo.save(&mut Writer::new(&mut bytes));
        let mut restored = Fifo::<u8, 4>::default();
        restored.load(&mut Reader::new(&bytes)).unwrap();
        assert_eq!(restored.iter().collect::<Vec<_>>(), [2, 3, 4, 5]);
        for (head, len) in [(4, 0), (0, 5)] {
            bytes[4] = head;
            bytes[6] = len;
            assert_eq!(
                restored.load(&mut Reader::new(&bytes)),
                Err(StateError::Corrupt)
            );
        }
    }

    #[test]
    fn old_half_map_states_still_read_the_map_on_the_second_dot() {
        // v8 tag 1 did not yet latch the tile, even on CGB.
        let bytes = [1, 1, 0, 0, 0, 0, 0];
        let mut fetcher = Fetcher::default();
        fetcher.load(&mut Reader::new(&bytes), true).unwrap();
        let layout = TileLayout {
            map_base: 0x9800,
            unsigned_tiles: true,
        };
        let read = |bank, address| match (bank, address) {
            (0, 0x9800) => 1,
            (0, 0x8010) => 0xff,
            _ => 0,
        };
        let pixels = fetcher.finish_current_tile(&read, layout, 0, 0, true);
        assert_eq!(pixels[0].shade, 1);
    }

    #[test]
    fn invalid_fetcher_progress_is_rejected() {
        for (step_dots, column) in [(2, 0), (0, 32)] {
            let mut bytes = [0; Fetcher::STATE_BYTES];
            bytes[0] = 1;
            bytes[1] = step_dots;
            bytes[6] = column;
            assert_eq!(
                Fetcher::default().load(&mut Reader::new(&bytes), true),
                Err(StateError::Corrupt)
            );
        }
        let mut bytes = [0; SpriteFetcher::STATE_BYTES];
        bytes[0] = SPRITE_FETCH_DOTS + super::super::MAX_SPRITE_WAIT_DOTS + 1;
        assert_eq!(
            SpriteFetcher::default().load(&mut Reader::new(&bytes)),
            Err(StateError::Corrupt)
        );
    }

    #[test]
    fn fifo_wraps_and_drops_when_full() {
        let mut fifo = Fifo::<u8, 4>::default();
        fifo.push(1);
        fifo.push(2);
        assert_eq!(fifo.pop(), Some(1));
        for value in 3..=6 {
            fifo.push(value);
        }
        assert_eq!(
            fifo.iter().collect::<Vec<_>>(),
            [2, 3, 4, 5],
            "sixth entry dropped"
        );
        assert_eq!(fifo.get(0), Some(2));
        fifo.clear();
        assert!(fifo.is_empty() && fifo.pop().is_none());
    }

    #[test]
    fn fetcher_reads_map_then_two_planes_then_pushes() {
        let layout = TileLayout {
            map_base: 0x9800,
            unsigned_tiles: true,
        };
        // Tile 2 at map (3, 1); tile 2 row 4 = $F0 low, $0F high.
        const MAP_ENTRY: u16 = 0x9800 + 32 + 3;
        const TILE_LOW: u16 = 0x8000 + 2 * 16 + 4 * 2;
        let read = |bank: u8, address: u16| -> u8 {
            assert_eq!(bank, 0);
            match address {
                MAP_ENTRY => 2,
                TILE_LOW => 0xF0,
                _ if address == TILE_LOW + 1 => 0x0F,
                _ => 0xAA,
            }
        };
        let mut fetcher = Fetcher::default();
        fetcher.restart(3);
        let mut result = None;
        for _ in 0..8 {
            if let Some(pixels) = fetcher.tick(&read, layout, 1, 4, false) {
                result = Some(pixels);
            }
        }
        let pixels = result.expect("tile completes after four two-dot steps");
        assert_eq!(pixels.map(|p| p.shade), [1, 1, 1, 1, 2, 2, 2, 2]);
    }

    #[test]
    fn signed_tile_addressing_and_vertical_flip() {
        let layout = TileLayout {
            map_base: 0x9C00,
            unsigned_tiles: false,
        };
        // Attributes come from bank 1 on CGB: vertical flip set.
        let read = |bank: u8, address: u16| -> u8 {
            if address == 0x9C00 {
                return if bank == 1 { 0x40 } else { 0x80 };
            }
            // Tile $80 is tile -128 at $8800; flipped row 2 -> row 5.
            assert!(
                address == 0x8800 + 5 * 2 || address == 0x8800 + 5 * 2 + 1,
                "bank {bank}"
            );
            0xFF
        };
        let mut fetcher = Fetcher::default();
        fetcher.restart(0);
        let mut result = None;
        for _ in 0..8 {
            if let Some(pixels) = fetcher.tick(&read, layout, 0, 2, true) {
                result = Some(pixels);
            }
        }
        assert_eq!(result.map(|p| p.map(|q| q.shade)), Some([3; 8]));
    }

    #[test]
    fn sprite_pixels_carry_their_screen_columns() {
        let mut fetcher = SpriteFetcher::default();
        let sprite = Sprite {
            index: 7,
            x: 12,
            attributes: 0x10,
            tile: 1,
            row: 3,
        };
        fetcher.start(sprite, false);
        let read = |_: u8, address: u16| {
            if address == 0x8000 + 16 + 3 * 2 {
                0x80
            } else {
                0x00
            }
        };
        let mut result = None;
        for _ in 0..SPRITE_FETCH_DOTS {
            result = fetcher.tick(&read, false).or(result);
        }
        let (done, pixels) = result.expect("completes after the lead-in and two reads");
        assert_eq!(done, sprite);
        assert_eq!(pixels.map(|p| p.x), [4, 5, 6, 7, 8, 9, 10, 11]);
        assert_eq!(pixels[0].shade, 1, "low plane bit 7 only");
        assert!(
            pixels
                .iter()
                .all(|p| p.palette == 1 && !p.behind_background)
        );
    }
}
