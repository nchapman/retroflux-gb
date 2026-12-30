//! STAT interrupt requests ($FF41 and $FF45).
//!
//! Hardware ORs the enabled sources into one line and requests an interrupt
//! when it rises. Gambatte instead schedules an event per source, and each
//! event decides whether another source would already have held the line high.
//! A write just before an event is too late for some of the register bits it
//! tests, so the event may still use the old ones. Both rules are observable,
//! and are followed here event by event.
//!
//! Adapted from Gambatte video.cpp, video/lyc_irq.cpp and video/m0_irq.h,
//! Copyright (C) 2007 by sinamas, GPL-2.0-only.

use super::*;

/// Ticks between a normal-speed CGB LYC write and the request it causes.
const LYC_WRITE_DELAY: u8 = 5;
/// Line 153 compares as zero this many dots after it begins.
const LYC_ZERO_DOT: u16 = 8;

/// Old register values an imminent event has yet to give up.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Held {
    stat: Option<u8>,
    lyc: Option<u8>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct StatEvents {
    coincidence: Held,
    hblank: Held,
    /// The HBlank source was enabled too late for this line. Transient.
    hblank_missed: bool,
    /// Disabling the HBlank source leaves its next event scheduled.
    hblank_scheduled: bool,
    vblank_stat: Option<u8>,
    oam_stat: Option<u8>,
    /// Dots left before a CGB LYC write requests its interrupt.
    lyc_write: u8,
}

impl StatEvents {
    /// Whether a request is less than two M-cycles away. The scheduler then
    /// steps by single dots instead of predicting it.
    pub fn imminent(&self) -> bool {
        let scheduled_only = Self {
            hblank_scheduled: self.hblank_scheduled,
            ..Self::default()
        };
        *self != scheduled_only
    }

    /// Whether HBlank still requests an interrupt that STAT has disabled.
    pub fn hblank_armed(&self) -> bool {
        self.hblank.stat.unwrap_or(0) & STAT_HBLANK_INT != 0
    }

    // Only the packed fields can outlast the M-cycle of the write. The held
    // LYC value matters solely for whether it equals the line of its event.
    const LYC_WRITE_BIT: u8 = 1 << 1;
    const COINCIDENCE_SHIFT: u32 = 2;
    const HBLANK_SHIFT: u32 = 4;
    const HBLANK_SCHEDULED_BIT: u8 = 1 << 6;

    /// Pack into the byte that held the combined line level in older states,
    /// where only bit 0 was used. That level is no longer needed.
    pub fn to_byte(self, next_compare: u8, line: u8) -> u8 {
        let held = |lyc: Option<u8>, target| match lyc {
            None => 0,
            Some(lyc) => 1 + u8::from(lyc == target),
        };
        let flag = |set: bool, bit: u8| if set { bit } else { 0 };
        flag(self.lyc_write != 0, Self::LYC_WRITE_BIT)
            | (held(self.coincidence.lyc, next_compare) << Self::COINCIDENCE_SHIFT)
            | (held(self.hblank.lyc, line) << Self::HBLANK_SHIFT)
            | flag(self.hblank_scheduled, Self::HBLANK_SCHEDULED_BIT)
    }

    pub fn from_byte(byte: u8, next_compare: u8, line: u8) -> Result<Self, StateError> {
        let held = |shift: u32, target| match byte >> shift & 3 {
            0 => Ok(None),
            1 => Ok(Some(u8::MAX)),
            2 => Ok(Some(target)),
            _ => Err(StateError::Corrupt),
        };
        if byte & 0x80 != 0 {
            return Err(StateError::Corrupt);
        }
        Ok(Self {
            coincidence: Held {
                stat: None,
                lyc: held(Self::COINCIDENCE_SHIFT, next_compare)?,
            },
            hblank: Held {
                stat: None,
                lyc: held(Self::HBLANK_SHIFT, line)?,
            },
            lyc_write: u8::from(byte & Self::LYC_WRITE_BIT != 0),
            hblank_scheduled: byte & Self::HBLANK_SCHEDULED_BIT != 0,
            ..Self::default()
        })
    }
}

/// Keep the old value while the event is too close to see a new one.
fn hold(old: u8, new: u8, seen: bool) -> Option<u8> {
    (!seen && old != new).then_some(old)
}

/// LCD line-clock position of a register access. The clock leads our
/// renderer's dots by `irq_lead`.
#[derive(Clone, Copy)]
struct Position {
    line: u8,
    dot: u16,
    /// Left shift converting dots to CPU T-cycles.
    speed: u32,
}

impl Position {
    fn ticks_to_next_line(self) -> u32 {
        u32::from(DOTS_PER_LINE - self.dot) << self.speed
    }

    /// Positive distance to a point of the frame, wrapping at line zero.
    fn ticks_to(self, line: u8, dot: u16) -> u32 {
        let at = |line: u8, dot: u16| u32::from(line) * u32::from(DOTS_PER_LINE) + u32::from(dot);
        let frame = at(LINE_COUNT, 0);
        let (now, target) = (at(self.line, self.dot), at(line, dot));
        let dots = if target > now {
            target - now
        } else {
            target + frame - now
        };
        dots << self.speed
    }

    /// The line LYC is compared with, and the ticks until that changes.
    fn comparison(self) -> (u8, u32) {
        if self.line != LINE_COUNT - 1 {
            (self.line, self.ticks_to_next_line())
        } else if self.dot < LYC_ZERO_DOT {
            (self.line, u32::from(LYC_ZERO_DOT - self.dot) << self.speed)
        } else {
            let first_line = u32::from(DOTS_PER_LINE) << self.speed;
            (0, self.ticks_to_next_line() + first_line)
        }
    }

    fn ticks_to_coincidence(self, stat: u8, lyc: u8) -> u32 {
        match lyc {
            _ if stat & STAT_LYC_INT == 0 || lyc >= LINE_COUNT => u32::MAX,
            0 => self.ticks_to(LINE_COUNT - 1, LYC_ZERO_DOT),
            _ => self.ticks_to(lyc, 0),
        }
    }

    fn ticks_to_oam_event(self, stat: u8) -> u32 {
        if stat & STAT_OAM_INT == 0 {
            return u32::MAX;
        }
        let lead = CpuTicks::M_CYCLE.0;
        let next_line = self.ticks_to_next_line();
        if self.line >= VISIBLE_LINES - 1
            || (self.line == VISIBLE_LINES - 2 && next_line <= lead)
            || stat & STAT_HBLANK_INT != 0
        {
            self.ticks_to(0, 0)
        } else if next_line <= lead {
            next_line + (u32::from(DOTS_PER_LINE) << self.speed) - lead
        } else {
            next_line - lead
        }
    }
}

// ----- Events ----------------------------------------------------------------

impl Ppu {
    /// The line clock reached the point where LYC is compared with `line`.
    pub(super) fn coincidence_event(&mut self, line: u8, interrupts: &mut Interrupts) {
        let held = core::mem::take(&mut self.stat_events.coincidence);
        let stat = held.stat.unwrap_or(self.stat);
        let lyc = held.lyc.unwrap_or(self.lyc);
        // Another source due at the same time already holds the line high.
        let blocker = if (1..VISIBLE_LINES).contains(&line) {
            STAT_OAM_INT
        } else {
            STAT_VBLANK_INT
        };
        if (stat | self.stat) & STAT_LYC_INT != 0 && lyc == line && stat & blocker == 0 {
            interrupts.request(STAT);
        }
    }

    pub(super) fn vblank_event(&mut self, interrupts: &mut Interrupts) {
        let stat = self.stat_events.vblank_stat.take().unwrap_or(self.stat);
        interrupts.request(VBLANK);
        if stat & (STAT_VBLANK_INT | STAT_HBLANK_INT) == STAT_VBLANK_INT {
            interrupts.request(STAT);
        }
    }

    /// The scan of `line` is about to begin. With the HBlank source enabled
    /// the line is already high, except after VBlank.
    pub(super) fn oam_event(&mut self, line: u8, interrupts: &mut Interrupts) {
        let stat = self.stat_events.oam_stat.take().unwrap_or(self.stat);
        if self.stat & STAT_OAM_INT == 0 || (self.stat & STAT_HBLANK_INT != 0 && line != 0) {
            return;
        }
        let after_vblank = line == 0 && stat & STAT_VBLANK_INT != 0;
        let after_coincidence = stat & STAT_LYC_INT != 0
            && if self.lyc == 0 {
                line <= 1
            } else {
                line.checked_sub(1) == Some(self.lyc)
            };
        if !after_vblank && !after_coincidence {
            interrupts.request(STAT);
        }
    }

    pub(super) fn hblank_event(&mut self, interrupts: &mut Interrupts) {
        let held = core::mem::take(&mut self.stat_events.hblank);
        self.finish_hblank_event();
        let stat = held.stat.unwrap_or(self.stat);
        let lyc = held.lyc.unwrap_or(self.lyc);
        let coincidence = stat & STAT_LYC_INT != 0 && lyc == self.line;
        if core::mem::take(&mut self.stat_events.hblank_missed) {
            return;
        }
        if (stat | self.stat) & STAT_HBLANK_INT != 0 && !coincidence {
            interrupts.request(STAT);
        }
    }

    /// Forget the schedule once this line's HBlank request time has passed.
    pub(super) fn finish_hblank_event(&mut self) {
        self.stat_events.hblank_scheduled = false;
    }

    /// Run a pending LYC write down by up to `dots`.
    #[inline]
    pub(super) fn advance_lyc_write(&mut self, dots: u32, interrupts: &mut Interrupts) {
        let remaining = &mut self.stat_events.lyc_write;
        if *remaining != 0 {
            *remaining = u32::from(*remaining).saturating_sub(dots) as u8;
            if *remaining == 0 {
                interrupts.request(STAT);
            }
        }
    }

    /// Turning the LCD on restarts every event with the current registers.
    /// Line zero has begun, but only the comparison can request at once.
    pub(super) fn restart_stat_events(&mut self, interrupts: &mut Interrupts) {
        self.stat_events = StatEvents::default();
        if self.lyc == 0 && self.stat & STAT_LYC_INT != 0 {
            interrupts.request(STAT);
        }
    }

    /// The comparison at the line clock, which states have always stored.
    /// Only the value frozen by turning the LCD off is ever read back.
    pub(super) fn latched_coincidence(&self) -> bool {
        if self.enabled() {
            self.position().comparison().0 == self.lyc
        } else {
            self.lyc_match
        }
    }

    pub(super) fn stat_events_byte(&self) -> u8 {
        self.stat_events
            .to_byte(self.next_compared_line(), self.line)
    }

    pub(super) fn restore_stat_events(&mut self, byte: u8) -> Result<(), StateError> {
        self.stat_events = StatEvents::from_byte(byte, self.next_compared_line(), self.line)?;
        Ok(())
    }

    fn next_compared_line(&self) -> u8 {
        let now = self.position();
        if now.line == LINE_COUNT - 1 {
            0
        } else {
            now.line + 1
        }
    }
}

// ----- Register writes -------------------------------------------------------

impl Ppu {
    fn position(&self) -> Position {
        let (line, dot) = self.lcd_position(0);
        Position {
            line,
            dot,
            speed: u32::from(self.double_speed()),
        }
    }

    /// Whether this visible line still reaches mode 0 more than `ahead`
    /// ticks from now.
    fn before_hblank(&self, now: Position, ahead: u32) -> bool {
        if now.line != self.line || self.mode == Mode::OamScan || self.brief_hblank {
            return true;
        }
        let hblank = if self.model.is_cgb() {
            self.cgb_access_dot(self.double_speed()) + 1
        } else {
            self.hblank_dot.saturating_sub(1)
        };
        (u32::from(now.dot) << now.speed) + ahead < u32::from(hblank) << now.speed
            || self.window_pending()
    }

    /// Ticks to this line's HBlank request. Before drawing starts it is
    /// too distant to matter.
    fn ticks_to_hblank_event(&self, now: Position) -> u32 {
        if self.mode != Mode::Drawing || self.window_delays_request() {
            return u32::MAX;
        }
        match self.hblank_request_dot().checked_sub(self.dot) {
            Some(dots @ 1..) => u32::from(dots) << now.speed,
            _ => u32::MAX,
        }
    }

    /// Whether both registers changed too late for the comparison about to
    /// happen (LycIrq::regChange).
    fn hold_for_coincidence(&mut self, now: Position, stat: u8, lyc: u8) {
        let held = self.stat_events.coincidence;
        let old_stat = held.stat.unwrap_or(self.stat);
        let old_lyc = held.lyc.unwrap_or(self.lyc);
        let new_event = now.ticks_to_coincidence(stat, lyc);
        let event = now
            .ticks_to_coincidence(old_stat, old_lyc)
            .min(now.ticks_to_coincidence(self.stat, self.lyc))
            .min(new_event);
        self.stat_events.coincidence = if self.model.is_cgb() {
            let close = self.cgb_write_margin();
            Held {
                stat: hold(old_stat, stat, event > close),
                lyc: hold(
                    old_lyc,
                    lyc,
                    event > 8 || (new_event != event && event > close),
                ),
            }
        } else {
            let kept_lyc = hold(old_lyc, lyc, event > 4 || new_event != event);
            let seen = event > 4 || kept_lyc.unwrap_or(lyc) != 0;
            // DMG holds only the enable bit of the comparison itself.
            let kept_stat = (old_stat & STAT_LYC_INT) | (stat & !STAT_LYC_INT);
            Held {
                stat: hold(kept_stat, stat, seen),
                lyc: kept_lyc,
            }
        };
    }

    /// A normal-speed CGB samples most sources one M-cycle early.
    fn cgb_write_margin(&self) -> u32 {
        if self.double_speed() { 0 } else { 4 }
    }

    pub(super) fn write_stat(&mut self, value: u8, interrupts: &mut Interrupts) {
        let value = value & 0x78;
        if !self.enabled() {
            self.stat = value;
            return;
        }
        let now = self.position();
        let old = self.stat;
        self.hold_for_coincidence(now, value, self.lyc);
        self.stat = value;
        let requested = if self.model.is_cgb() {
            self.cgb_stat_write_requests(now, old, value)
        } else {
            self.dmg_stat_write_requests(now, old)
        };
        if requested {
            interrupts.request(STAT);
        }

        let margin = if self.model.is_cgb() {
            self.cgb_write_margin()
        } else {
            0
        };
        // Blocking bits are sampled early; the others are always current.
        let hold_bit = |held: Option<u8>, bit: u8, seen: bool| {
            let kept = (held.unwrap_or(old) & bit) | (value & !bit);
            hold(kept, value, seen)
        };
        let events = self.stat_events;
        self.stat_events.oam_stat = hold_bit(
            events.oam_stat,
            STAT_VBLANK_INT,
            now.ticks_to_oam_event(value) > margin,
        );
        self.stat_events.vblank_stat = hold_bit(
            events.vblank_stat,
            STAT_HBLANK_INT,
            now.ticks_to(VISIBLE_LINES, 0) > margin,
        );
        let hblank_event = self.ticks_to_hblank_event(now);
        // A normal-speed CGB requests one tick after X=166. Enabling the
        // source on that tick schedules the next line instead.
        let scheduled = old & STAT_HBLANK_INT != 0 || self.stat_events.hblank_scheduled;
        self.stat_events.hblank_missed =
            self.model.is_cgb() && !self.double_speed() && !scheduled && hblank_event == 1;
        self.stat_events.hblank_scheduled = scheduled && value & STAT_HBLANK_INT == 0;
        let margin = 2 * u32::from(self.model.is_cgb());
        self.stat_events.hblank.stat = hold(
            events.hblank.stat.unwrap_or(old),
            value,
            hblank_event > margin,
        );
    }

    /// Every DMG write momentarily enables all four sources.
    fn dmg_stat_write_requests(&self, now: Position, old: u8) -> bool {
        let coincident = now.comparison().0 == self.lyc;
        let blocked = coincident && old & STAT_LYC_INT != 0;
        if now.line >= VISIBLE_LINES {
            old & STAT_VBLANK_INT == 0 && !blocked
        } else if self.before_hblank(now, 1) {
            coincident && old & STAT_LYC_INT == 0
        } else {
            old & STAT_HBLANK_INT == 0 && !blocked
        }
    }

    fn cgb_stat_write_requests(&self, now: Position, old: u8, new: u8) -> bool {
        if new & !old == 0 {
            return false;
        }
        let margin = self.cgb_write_margin();
        let next_line = now.ticks_to_next_line();
        let (compared, remaining) = now.comparison();
        let coincident = compared == self.lyc && remaining > margin;
        let raises_coincidence = coincident && new & STAT_LYC_INT != 0;
        let level = if coincident && old & STAT_LYC_INT != 0 {
            false
        } else if now.line >= VISIBLE_LINES {
            let in_vblank = now.line < LINE_COUNT - 1 || next_line > margin;
            old & STAT_VBLANK_INT == 0
                && (raises_coincidence || (in_vblank && new & STAT_VBLANK_INT != 0))
        } else if next_line <= 4 || self.before_hblank(now, 2 * u32::from(self.double_speed())) {
            raises_coincidence
        } else {
            old & STAT_HBLANK_INT == 0 && (raises_coincidence || new & STAT_HBLANK_INT != 0)
        };
        // The scan source is an edge at the start of the line, not a level.
        let scan_starts = (next_line <= 4 && now.line < VISIBLE_LINES - 1)
            || (self.double_speed() && now.dot == 0 && now.line < VISIBLE_LINES);
        let raises_scan = new & (STAT_OAM_INT | STAT_HBLANK_INT) == STAT_OAM_INT
            && old & STAT_OAM_INT == 0
            && scan_starts;
        level || raises_scan
    }

    pub(super) fn write_lyc(&mut self, value: u8, interrupts: &mut Interrupts) {
        if !self.enabled() || value == self.lyc {
            self.lyc = value;
            return;
        }
        let now = self.position();
        let old = self.lyc;
        let double_speed = self.double_speed();
        let margin = if self.model.is_cgb() {
            6 - u32::from(double_speed)
        } else {
            1
        };
        self.stat_events.hblank.lyc = hold(
            self.stat_events.hblank.lyc.unwrap_or(old),
            value,
            self.ticks_to_hblank_event(now) > margin,
        );
        self.hold_for_coincidence(now, self.stat, value);
        self.lyc = value;
        if self.lyc_write_requests(now, old) {
            if self.model.is_cgb() && !double_speed {
                self.stat_events.lyc_write = LYC_WRITE_DELAY;
            } else {
                interrupts.request(STAT);
            }
        }
    }

    fn lyc_write_requests(&self, now: Position, old: u8) -> bool {
        if self.stat & STAT_LYC_INT == 0 || self.lyc >= LINE_COUNT {
            return false;
        }
        let cgb = self.model.is_cgb();
        let normal_cgb = cgb && !self.double_speed();
        let lead = if cgb { 8 } else { 4 };
        let next_line = now.ticks_to_next_line();
        let line_low = if now.line < VISIBLE_LINES {
            self.stat & STAT_HBLANK_INT == 0 || self.before_hblank(now, 0) || next_line <= lead
        } else {
            self.stat & STAT_VBLANK_INT == 0
                || (now.line == LINE_COUNT - 1 && next_line <= 4 && normal_cgb)
        };
        if !line_low {
            return false;
        }
        let (mut compared, remaining) = now.comparison();
        if remaining <= lead {
            // The write already sees the next line. If that takes over from
            // the old match directly, the comparison never goes low.
            if old == compared && !(remaining <= 4 && normal_cgb) {
                return false;
            }
            compared = (compared + 1) % LINE_COUNT;
        }
        self.lyc == compared
    }
}
