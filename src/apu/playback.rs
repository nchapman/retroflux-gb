//! Advance to audible edges and sequencer deadlines, carrying the stereo mix between them.
//! Adapted from Gambatte sound.cpp, sound/ and initstate.cpp.
//! Copyright (C) 2007–2008 Sindre Aamås (sinamas), GPL-2.0-only.

use super::*;

/// Routing and terminal volumes stay fixed throughout one call to `tick`.
/// Only sequencer changes require rebuilding the mix from all four DACs.
struct IncrementalMix {
    routes: u8,
    l_vol: i16,
    r_vol: i16,
    levels: [i16; 4],
    left: i16,
    right: i16,
}

impl IncrementalMix {
    #[inline(always)]
    fn new(apu: &Apu, wave_level: u8) -> Self {
        let nr50 = apu.registers[NR50];
        let mut mix = Self {
            routes: apu.registers[NR51],
            l_vol: (i16::from(nr50 >> 4 & 0x07) + 1) * 64,
            r_vol: (i16::from(nr50 & 0x07) + 1) * 64,
            levels: [0; 4],
            left: 0,
            right: 0,
        };
        mix.refresh(apu, wave_level);
        mix
    }

    #[inline(always)]
    fn refresh(&mut self, apu: &Apu, wave_level: u8) {
        self.levels[Channel::Wave as usize] = apu.wave.digital_level(wave_level);
        self.levels[Channel::One as usize] = apu.square1.digital_level();
        self.levels[Channel::Two as usize] = apu.square2.digital_level();
        self.levels[Channel::Noise as usize] = apu.noise.digital_level();
        (self.left, self.right) = apu.mix();
    }

    /// Each DAC maps digital `[0..=15]` linearly to `[-15..=15]` (step 2), so
    /// a digital delta `d` shifts each routed side by `2 * d * side_volume`.
    #[inline(always)]
    fn apply_channel_delta(&mut self, channel: Channel, next: i16) {
        let cur = &mut self.levels[channel as usize];
        if next != *cur {
            let delta = (next - *cur) * 2;
            *cur = next;
            if self.routes & (0x10 << channel as u8) != 0 {
                self.left += delta * self.l_vol;
            }
            if self.routes & (0x01 << channel as u8) != 0 {
                self.right += delta * self.r_vol;
            }
        }
    }
}

impl Apu {
    /// Accumulate whole two-dot ticks until the next observable access.
    #[inline]
    pub fn defer(&mut self, Dots(dots): Dots) {
        debug_assert!(dots.is_multiple_of(DOTS_PER_TICK));
        // Bound the work for immutable observers to one sequencer round.
        // Counting in ticks leaves room even for a full u32 of incoming dots.
        self.pending_ticks += dots / DOTS_PER_TICK;
        if self.pending_ticks >= u32::from(SEQUENCER_STEPS) * u32::from(STEP_TICKS) {
            self.flush();
        }
    }

    /// Bring all channels and the sample stream up to the current bus time.
    #[inline]
    pub fn flush(&mut self) {
        if self.pending_ticks != 0 {
            #[cfg(feature = "stats")]
            if let Some(work) = &mut self.work {
                work.flushes += 1;
            }
            self.tick(0);
        }
    }

    /// Advance immediately, including any previously deferred ticks.
    pub fn tick(&mut self, dots: u32) {
        let mut ticks = std::mem::take(&mut self.pending_ticks) + dots / DOTS_PER_TICK;
        if ticks == 0 {
            return;
        }
        let routes = self.registers[NR51];
        let nr43 = self.registers[NR43];
        let wave_level = self.wave_level();
        let wave_routed = wave_level != 0 && Channel::Wave.routed(routes);
        let sq1_routed = Channel::One.routed(routes);
        let sq2_routed = Channel::Two.routed(routes);
        let noise_routed = Channel::Noise.routed(routes);
        let wave_period = self.wave_period_ticks();
        let mut sq1_period = Self::pulse_period_ticks(self.square1.frequency);
        let sq2_period = Self::pulse_period_ticks(self.square2.frequency);
        let noise_period = Self::noise_period_ticks(nr43);

        let mut wave_audible = self.wave.enabled && wave_routed;
        let mut sq1_audible = self.square1.audible(sq1_routed);
        let mut sq2_audible = self.square2.audible(sq2_routed);
        let mut noise_audible = self.noise.clocked && self.noise.volume != 0 && noise_routed;

        let sq1_dac = self.power && self.registers[NR12] & 0xF8 != 0;
        let sq2_dac = self.power && self.registers[NR22] & 0xF8 != 0;
        let wave_dac = self.power && self.wave.dac;
        let noise_dac = self.power && self.registers[NR42] & 0xF8 != 0;

        let mut mix = IncrementalMix::new(self, wave_level);
        // While `noise.clocked` is false, the noise divider still free-runs
        // modulo `noise_period` without shifting the LFSR; accumulate those
        // ticks and fold them once after the loop.
        let mut unclocked_noise_ticks = 0u64;

        while ticks != 0 {
            let span = self.next_span(ticks, wave_audible, sq1_audible, sq2_audible);
            // A timer edge at the end of a tick changes the *next* mix.
            self.push_mix([mix.left, mix.right]);

            let noise_elapsed = if noise_audible && noise_dac && self.noise.timer < u64::from(span)
            {
                self.step_noise_mid_sample(span, nr43, noise_period, &mut mix)
            } else {
                u64::from(span)
            };

            self.now += u64::from(span);
            ticks -= span;

            // Channel3::update includes reads due on the length-expiry tick.
            if self.advance_wave(span, wave_period) && wave_dac {
                mix.apply_channel_delta(Channel::Wave, self.wave.digital_level(wave_level));
            }

            // Channel4::update includes the shift due at an envelope
            // edge before the envelope can stop the shifter.
            let shifted = if self.noise.clocked {
                self.noise
                    .advance_clocked(noise_elapsed, nr43, noise_period)
            } else {
                unclocked_noise_ticks += noise_elapsed;
                false
            };
            let mut sequencer_changed = self.advance_sequencer(span);
            if shifted && noise_dac && !sequencer_changed {
                mix.apply_channel_delta(Channel::Noise, self.noise.digital_level());
            }

            if self.square1.advance_duty(span, sq1_period) && sq1_dac && !sequencer_changed {
                mix.apply_channel_delta(Channel::One, self.square1.digital_level());
            }
            if self.square2.advance_duty(span, sq2_period) && sq2_dac && !sequencer_changed {
                mix.apply_channel_delta(Channel::Two, self.square2.digital_level());
            }

            // SweepUnit schedules the calculation two ticks *after* the
            // length edge. A duty advance at that tick uses the old period.
            if self.power && self.ticks_to_step == SWEEP_COUNTDOWN && matches!(self.step, 2 | 6) {
                self.clock_sweep();
                sq1_period = Self::pulse_period_ticks(self.square1.frequency);
                sequencer_changed = true;
            }

            if sequencer_changed {
                wave_audible = self.wave.enabled && wave_routed;
                sq1_audible = self.square1.audible(sq1_routed);
                sq2_audible = self.square2.audible(sq2_routed);
                noise_audible = self.noise.clocked && self.noise.volume != 0 && noise_routed;
                if ticks != 0 {
                    mix.refresh(self, wave_level);
                }
            }
        }
        if unclocked_noise_ticks != 0 {
            self.noise
                .advance_unclocked(unclocked_noise_ticks, noise_period);
        }
    }

    /// Noise edges can be handled inside the span; other audible edges end it.
    #[inline(always)]
    fn next_span(
        &self,
        ticks: u32,
        wave_audible: bool,
        sq1_audible: bool,
        sq2_audible: bool,
    ) -> u32 {
        let sample = (sinc::PHASES - (self.now & (sinc::PHASES - 1))) as u32;
        let mut span = ticks.min(sample).min(u32::from(self.ticks_to_step));
        if matches!(self.step, 2 | 6) && self.ticks_to_step > SWEEP_COUNTDOWN {
            span = span.min(u32::from(self.ticks_to_step - SWEEP_COUNTDOWN));
        }
        if wave_audible {
            span = span.min(self.wave.timer);
        }
        if sq1_audible {
            span = span.min(self.square1.timer);
        }
        if sq2_audible {
            span = span.min(self.square2.timer);
        }
        span
    }

    #[inline(always)]
    fn push_mix(&mut self, input: [i16; 2]) {
        #[cfg(feature = "stats")]
        if let Some(work) = &mut self.work {
            work.spans += 1;
            work.mix_changes += u64::from(self.sinc.last_input() != input);
        }
        if let Some(sample_out) = self.sinc.push(self.now, input) {
            if self.samples.len() == MAX_QUEUED_SAMPLES {
                self.samples.pop_front();
            }
            self.samples.push_back(sample_out);
        }
    }

    #[inline(always)]
    fn advance_wave(&mut self, span: u32, period: u32) -> bool {
        if !self.wave.enabled {
            return false;
        }
        if span < self.wave.timer {
            self.wave.timer -= span;
            return false;
        }
        let reads = advance_periodic_timer(&mut self.wave.timer, span, period);
        self.wave.position = (self.wave.position + reads) & 0x1F;
        self.wave.sample_buffer =
            self.registers[WAVE_RAM.start + usize::from(self.wave.position >> 1)];
        self.wave.last_read = self.now - u64::from(period - self.wave.timer);
        true
    }

    #[inline(always)]
    fn advance_sequencer(&mut self, span: u32) -> bool {
        self.ticks_to_step -= span as u16;
        if self.ticks_to_step != 0 {
            return false;
        }
        self.ticks_to_step = STEP_TICKS;
        self.step = (self.step + 1) % SEQUENCER_STEPS;
        if self.power {
            self.sequencer_step();
        }
        self.power
    }

    /// Step high-frequency noise edges strictly inside `[self.now, self.now + span)`.
    ///
    /// Because `span <= sample`, every edge here has `phase != 0` (no output sample
    /// can be emitted) and no other channel or sequencer event occurs until `end_now`,
    /// so we can push deltas directly via `Sinc::push_mid_sample` and return the
    /// remaining ticks to `end_now` for the final noise timer update.
    #[inline(always)]
    fn step_noise_mid_sample(
        &mut self,
        span: u32,
        nr43: u8,
        noise_period: u64,
        mix: &mut IncrementalMix,
    ) -> u64 {
        let routes = mix.routes;
        let l_vol = mix.l_vol;
        let r_vol = mix.r_vol;
        let left = &mut mix.left;
        let right = &mut mix.right;
        let noise_cur = &mut mix.levels[Channel::Noise as usize];
        let mut noise_now = self.now;
        let end_now = self.now + u64::from(span);
        let mut nt = self.noise.timer;
        let n_vol = i16::from(self.noise.volume);
        let n_l = if routes & 0x80 != 0 {
            n_vol * 2 * l_vol
        } else {
            0
        };
        let n_r = if routes & 0x08 != 0 {
            n_vol * 2 * r_vol
        } else {
            0
        };
        while noise_now + nt < end_now {
            noise_now += nt;
            nt = noise_period;
            let old_low = self.noise.lfsr & 1;
            self.noise.shift(nr43);
            let new_low = self.noise.lfsr & 1;
            if new_low != old_low {
                if new_low == 0 {
                    *left += n_l;
                    *right += n_r;
                    *noise_cur = n_vol;
                } else {
                    *left -= n_l;
                    *right -= n_r;
                    *noise_cur = 0;
                }
                #[cfg(feature = "stats")]
                if let Some(work) = &mut self.work {
                    work.mix_changes += u64::from(self.sinc.last_input() != [*left, *right]);
                }
                self.sinc
                    .push_mid_sample((noise_now & (sinc::PHASES - 1)) as usize, [*left, *right]);
            }
            #[cfg(feature = "stats")]
            if let Some(work) = &mut self.work {
                work.spans += 1;
            }
        }
        self.noise.timer = nt;
        end_now - noise_now
    }

    pub(super) fn sequencer_step(&mut self) {
        match self.step {
            0 | 2 | 4 | 6 => self.clock_lengths(),
            7 => self.clock_envelopes(),
            _ => {}
        }
    }

    fn clock_lengths(&mut self) {
        let noise_expires = self.noise.length == 1 && self.noise.nr4 & 0x40 != 0;
        for (length, enabled, counting) in [
            (
                &mut self.square1.length,
                &mut self.square1.enabled,
                self.square1.nr4 & 0x40 != 0,
            ),
            (
                &mut self.square2.length,
                &mut self.square2.enabled,
                self.square2.nr4 & 0x40 != 0,
            ),
            (
                &mut self.wave.length,
                &mut self.wave.enabled,
                self.wave.nr4 & 0x40 != 0,
            ),
            (
                &mut self.noise.length,
                &mut self.noise.enabled,
                self.noise.nr4 & 0x40 != 0,
            ),
        ] {
            Self::length_clock(length, enabled, counting);
        }
        if noise_expires {
            self.noise.disable();
        }
    }

    fn length_clock(length: &mut u16, enabled: &mut bool, counting: bool) {
        if counting && *length > 0 {
            *length -= 1;
            if *length == 0 {
                *enabled = false;
            }
        }
    }

    fn clock_envelopes(&mut self) {
        Self::envelope_clock(
            &mut self.square1.volume,
            &mut self.square1.envelope_active,
            &mut self.square1.envelope_timer,
            self.registers[NR12],
        );
        Self::envelope_clock(
            &mut self.square2.volume,
            &mut self.square2.envelope_active,
            &mut self.square2.envelope_timer,
            self.registers[NR22],
        );
        let old_volume = self.noise.volume;
        Self::envelope_clock(
            &mut self.noise.volume,
            &mut self.noise.envelope_active,
            &mut self.noise.envelope_timer,
            self.registers[NR42],
        );
        // EnvelopeUnit rechecks static output on a change to 0 or 1.
        // Active channels keep advancing even while muted (backup counter).
        if self.noise.volume != old_volume && self.noise.volume < 2 {
            self.noise.clocked = self.noise.enabled;
        }
    }
}
