//! Audio processing unit: two pulse channels (the first with a frequency
//! sweep), a 32-step wave channel and a noise channel. An eight-step frame
//! sequencer clocks length, envelope and sweep; NR50 and NR51 mix the DAC
//! outputs into stereo at the host sample rate. Everything here runs on the
//! base clock, like the LCD.

use std::collections::VecDeque;
use std::ops::Range;

use crate::model::Model;
use crate::state::{Reader, StateError, StateValue, Writer};

/// Base-clock dots per stereo sample: 4194304 / 32768.
pub const DOTS_PER_SAMPLE: u32 = 128;
const SEQUENCER_STEP_DOTS: u16 = 8192;
/// The tick granularity; the wave channel's shortest period is two dots.
const TICK: u32 = 2;
/// Samples kept for a host that has not drained yet: about two frames.
const MAX_QUEUED_SAMPLES: usize = 1100;

// Register offsets from $FF10.
const NR10: usize = 0x00;
const NR11: usize = 0x01;
const NR12: usize = 0x02;
const NR13: usize = 0x03;
const NR14: usize = 0x04;
const NR21: usize = 0x06;
const NR22: usize = 0x07;
const NR24: usize = 0x09;
const NR30: usize = 0x0A;
const NR31: usize = 0x0B;
const NR32: usize = 0x0C;
const NR33: usize = 0x0D;
const NR34: usize = 0x0E;
const NR41: usize = 0x10;
const NR42: usize = 0x11;
const NR43: usize = 0x12;
const NR44: usize = 0x13;
const NR50: usize = 0x14;
const NR51: usize = 0x15;
const NR52: usize = 0x16;
/// Wave RAM, which `$FF30-$FF3F` mirrors.
const WAVE_RAM: Range<usize> = 0x20..0x30;
const WAVE_MIRROR: Range<usize> = 0x30..0x40;

/// Duty patterns by NRx1 bits 7-6, one entry per position, 1 = high.
const DUTY: [[u8; 8]; 4] = [
    [0, 0, 0, 0, 0, 0, 0, 1],
    [1, 0, 0, 0, 0, 0, 0, 1],
    [1, 0, 0, 0, 0, 1, 1, 1],
    [0, 1, 1, 1, 1, 1, 1, 0],
];

/// Audio registers as the DMG boot ROM leaves them, by offset from $FF10.
/// Mooneye's `boot_hwio` reads these back on a DMG ABC and MGB.
const DMG_BOOT_REGISTERS: [u8; 0x30] = [
    0x80, 0xBF, 0xF3, 0xFF, 0xBF, 0xFF, 0x3F, 0x00, //
    0xFF, 0xBF, 0x7F, 0xFF, 0x9F, 0xFF, 0xBF, 0xFF, //
    0xFF, 0x00, 0x00, 0xBF, 0x77, 0xF3, 0xF1, 0xFF, //
    0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, //
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, //
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, //
];

/// Bits of the DMG audio registers that read as 1 whatever was written,
/// including whole addresses nothing is mapped to. Mooneye's `unused_hwio`.
const DMG_READ_ONE: [u8; 0x30] = [
    0x80, 0x00, 0x00, 0x00, 0x00, 0xFF, 0x00, 0x00, //
    0xFF, 0x00, 0x7F, 0x00, 0x9F, 0x00, 0x00, 0xFF, //
    0xC0, 0x00, 0x00, 0x3F, 0x00, 0x00, 0x70, 0xFF, //
    0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, //
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, //
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, //
];

/// A pulse channel's running state; duty and envelope settings are read
/// from the registers when needed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Pulse {
    length: u16,
    volume: u8,
    envelope_timer: u8,
    duty_position: u8,
    /// Dots until the duty position advances.
    timer: u16,
    enabled: bool,
}

impl Pulse {
    const STATE_BYTES: usize = 2 * u16::SIZE + 3 * u8::SIZE + bool::SIZE;

    fn save(&self, writer: &mut Writer<'_>) {
        writer.put(self.length);
        writer.put(self.volume);
        writer.put(self.envelope_timer);
        writer.put(self.duty_position);
        writer.put(self.timer);
        writer.put(self.enabled);
    }

    fn load(&mut self, reader: &mut Reader<'_>) -> Result<(), StateError> {
        self.length = reader.get()?;
        self.volume = reader.get()?;
        self.envelope_timer = reader.get()?;
        self.duty_position = reader.get()?;
        self.timer = reader.get()?;
        self.enabled = reader.get()?;
        Ok(())
    }
}

/// Square 1's frequency sweep.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Sweep {
    shadow: u16,
    timer: u8,
    enabled: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Wave {
    length: u16,
    position: u8,
    /// The nibble read last, for reads of the other half of its byte.
    sample_buffer: u8,
    /// Dots until the next nibble.
    timer: u16,
    enabled: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Noise {
    length: u16,
    volume: u8,
    envelope_timer: u8,
    lfsr: u16,
    /// Dots until the next shift; the longest period is 112 << 15 dots.
    timer: u32,
    enabled: bool,
}

/// Channel index in NR51 and in the mixer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Channel {
    One,
    Two,
    Wave,
    Noise,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Apu {
    /// `$FF10-$FF3F` as written; the wave RAM is at offsets 0x20-0x2F.
    registers: [u8; 0x30],
    power: bool,
    model: Model,
    /// Frame sequencer step, 0-7, and the dots until the next one.
    step: u8,
    dots_to_step: u16,
    square1: Pulse,
    sweep: Sweep,
    square2: Pulse,
    wave: Wave,
    noise: Noise,
    /// Dots accumulated towards the next stereo sample, the running sums
    /// of both terminals over that time and the ticks they cover.
    dots_to_sample: u32,
    left_sum: u32,
    right_sum: u32,
    ticks: u32,
    /// Stereo samples ready for the host, in order.
    samples: VecDeque<[i16; 2]>,
}

impl Apu {
    /// Powered off with cleared registers, as after a reset.
    pub fn new(model: Model) -> Self {
        Self {
            registers: [0; 0x30],
            power: false,
            model,
            step: 0,
            dots_to_step: SEQUENCER_STEP_DOTS,
            square1: Pulse::default(),
            sweep: Sweep::default(),
            square2: Pulse::default(),
            wave: Wave::default(),
            noise: Noise {
                lfsr: 0x7FFF,
                ..Noise::default()
            },
            dots_to_sample: 0,
            left_sum: 0,
            right_sum: 0,
            ticks: 0,
            samples: VecDeque::new(),
        }
    }

    /// State at the boot ROM's handoff, as Gambatte models it: channel 1 is
    /// still enabled with its envelope at zero, so nothing is heard.
    pub fn post_boot(model: Model) -> Self {
        let mut apu = Self::new(model);
        apu.power = true;
        apu.step = if model.is_cgb() { 1 } else { 2 };
        if !model.is_cgb() {
            apu.registers = DMG_BOOT_REGISTERS;
        }
        // Frequency 0x7C1: (2048 - 1985) * 4 dots per duty position. The
        // boot ROM's trigger came 69 (CGB: 37) dots of position before the
        // handoff; the CGB is at position 6, the DMG at 3.
        apu.square1 = Pulse {
            length: 0x40,
            duty_position: if model.is_cgb() { 6 } else { 3 },
            timer: if model.is_cgb() { 37 * 2 } else { 69 * 2 },
            enabled: true,
            ..Pulse::default()
        };
        apu.square2.length = 0x40;
        apu.wave.length = 0x100;
        apu.noise.length = 0x40;
        apu
    }

    pub const STATE_BYTES: usize = 0x30
        + 2 * u8::SIZE
        + Model::SIZE
        + u16::SIZE
        + 2 * Pulse::STATE_BYTES
        + (u16::SIZE + u8::SIZE + bool::SIZE)
        + (2 * u16::SIZE + 2 * u8::SIZE + bool::SIZE)
        + (2 * u16::SIZE + 2 * u8::SIZE + u32::SIZE + bool::SIZE)
        + 4 * u32::SIZE;

    pub fn save(&self, writer: &mut Writer<'_>) {
        writer.put_slice(&self.registers);
        writer.put(self.power);
        writer.put(self.step);
        writer.put(self.model);
        writer.put(self.dots_to_step);
        self.square1.save(writer);
        writer.put(self.sweep.shadow);
        writer.put(self.sweep.timer);
        writer.put(self.sweep.enabled);
        self.square2.save(writer);
        writer.put(self.wave.length);
        writer.put(self.wave.position);
        writer.put(self.wave.sample_buffer);
        writer.put(self.wave.timer);
        writer.put(self.wave.enabled);
        writer.put(self.noise.length);
        writer.put(self.noise.volume);
        writer.put(self.noise.envelope_timer);
        writer.put(self.noise.lfsr);
        writer.put(self.noise.timer);
        writer.put(self.noise.enabled);
        writer.put(self.dots_to_sample);
        writer.put(self.left_sum);
        writer.put(self.right_sum);
        writer.put(self.ticks);
    }

    pub fn load(&mut self, reader: &mut Reader<'_>) -> Result<(), StateError> {
        self.registers = reader.get()?;
        self.power = reader.get()?;
        self.step = reader.get()?;
        let model = reader.get::<Model>()?;
        if model != self.model {
            return Err(StateError::DifferentModel);
        }
        self.dots_to_step = reader.get()?;
        self.square1.load(reader)?;
        self.sweep.shadow = reader.get()?;
        self.sweep.timer = reader.get()?;
        self.sweep.enabled = reader.get()?;
        self.square2.load(reader)?;
        self.wave.length = reader.get()?;
        self.wave.position = reader.get()?;
        self.wave.sample_buffer = reader.get()?;
        self.wave.timer = reader.get()?;
        self.wave.enabled = reader.get()?;
        self.noise.length = reader.get()?;
        self.noise.volume = reader.get()?;
        self.noise.envelope_timer = reader.get()?;
        self.noise.lfsr = reader.get()?;
        self.noise.timer = reader.get()?;
        self.noise.enabled = reader.get()?;
        self.dots_to_sample = reader.get()?;
        self.left_sum = reader.get()?;
        self.right_sum = reader.get()?;
        self.ticks = reader.get()?;
        // Every timer counts dots two at a time, so an odd one would wrap
        // below zero on its next tick rather than expire.
        if self.step >= 8
            || self.dots_to_step == 0
            || self.dots_to_step > SEQUENCER_STEP_DOTS
            || self.dots_to_step & 1 != 0
            || self.dots_to_sample >= DOTS_PER_SAMPLE
            || self.square1.timer & 1 != 0
            || self.square1.timer > (2047 * 4)
            || self.square2.timer & 1 != 0
            || self.square2.timer > (2047 * 4)
            || self.wave.timer & 1 != 0
            || self.wave.timer > 2048 * 2
            || self.noise.timer & 1 != 0
            || self.noise.timer > Self::MAX_NOISE_PERIOD
            || self.square1.length > 64
            || self.square2.length > 64
            || self.wave.length > 256
            || self.noise.length > 64
            || self.square1.envelope_timer > 7
            || self.square2.envelope_timer > 7
            || self.noise.envelope_timer > 7
            || self.sweep.timer > 8
            || self.sweep.shadow > 2047
            || self.noise.lfsr > 0x7FFF
            || self.wave.position >= 32
            || self.square1.duty_position >= 8
            || self.square2.duty_position >= 8
            || self.square1.volume > 15
            || self.square2.volume > 15
            || self.noise.volume > 15
        {
            return Err(StateError::Corrupt);
        }
        self.samples.clear();
        Ok(())
    }

    // ----- Registers ---------------------------------------------------------

    pub fn read(&self, offset: usize) -> u8 {
        let offset = if WAVE_MIRROR.contains(&offset) {
            offset - 0x10
        } else {
            offset
        };
        let Some(&register) = self.registers.get(offset) else {
            return 0xFF;
        };
        if WAVE_RAM.contains(&offset) {
            return self.wave_ram(offset - WAVE_RAM.start);
        }
        if offset == NR52 {
            return 0x70 | (self.power as u8) << 7 | self.status();
        }
        if !self.power {
            return 0;
        }
        let mut value = register;
        if !self.model.is_cgb() {
            value |= DMG_READ_ONE[offset];
        }
        value
    }

    pub fn write(&mut self, offset: usize, value: u8) {
        let offset = if WAVE_MIRROR.contains(&offset) {
            offset - 0x10
        } else {
            offset
        };
        if WAVE_RAM.contains(&offset) {
            self.write_wave_ram(offset - WAVE_RAM.start, value);
            return;
        }
        if offset == NR52 {
            let power = value & 0x80 != 0;
            if self.power && !power {
                self.power_off();
            } else if !self.power && power {
                self.power = true;
                self.step = 0;
                self.dots_to_step = SEQUENCER_STEP_DOTS;
            }
            self.registers[NR52] = value;
            return;
        }
        if !self.power {
            return;
        }
        self.registers[offset] = value;
        match offset {
            NR11 => self.square1.length = 64 - (value & 0x3F) as u16,
            NR21 => self.square2.length = 64 - (value & 0x3F) as u16,
            NR31 => self.wave.length = 256 - value as u16,
            NR41 => self.noise.length = 64 - (value & 0x3F) as u16,
            NR12 => envelope_write(&mut self.square1.enabled, value),
            NR22 => envelope_write(&mut self.square2.enabled, value),
            NR42 => envelope_write(&mut self.noise.enabled, value),
            NR30 => self.wave.enabled &= value & 0x80 != 0,
            NR14 => self.pulse_trigger(Channel::One, value),
            NR24 => self.pulse_trigger(Channel::Two, value),
            NR34 => self.wave_trigger(value),
            NR44 => self.noise_trigger(value),
            _ => {}
        }
    }

    /// NR52 bits 0-3: which channels are playing.
    pub fn status(&self) -> u8 {
        (self.square1.enabled as u8)
            | (self.square2.enabled as u8) << 1
            | (self.wave.enabled as u8) << 2
            | (self.noise.enabled as u8) << 3
    }

    /// Remove up to `count` samples for the host, in order.
    pub fn drain_samples(&mut self, count: usize) -> Vec<[i16; 2]> {
        self.samples
            .drain(..count.min(self.samples.len()))
            .collect()
    }

    fn power_off(&mut self) {
        self.power = false;
        self.registers[..0x20].fill(0);
        self.square1 = Pulse::default();
        self.sweep = Sweep::default();
        self.square2 = Pulse::default();
        self.wave = Wave::default();
        self.noise = Noise {
            lfsr: 0x7FFF,
            ..Noise::default()
        };
    }

    fn wave_ram(&self, index: usize) -> u8 {
        if !self.wave.enabled {
            return self.registers[WAVE_RAM.start + index];
        }
        // While playing, the byte being sampled is reachable, and the half
        // that was just read shows the sample buffer instead.
        let byte = self.registers[WAVE_RAM.start + (self.wave.position >> 1) as usize];
        if self.wave.position & 1 == 1 {
            byte & 0x0F | self.wave.sample_buffer << 4
        } else {
            byte & 0xF0 | self.wave.sample_buffer
        }
    }

    fn write_wave_ram(&mut self, index: usize, value: u8) {
        let address = if self.wave.enabled {
            WAVE_RAM.start + (self.wave.position >> 1) as usize
        } else {
            WAVE_RAM.start + index
        };
        self.registers[address] = value;
    }

    // ----- Triggers and register side effects --------------------------------

    /// The frame sequencer clocks length on its even steps.
    fn clocks_length_next(&self) -> bool {
        (self.step + 1) & 1 == 0
    }

    /// Enabling a length counter when the next sequencer step would not
    /// clock it and the counter is about to expire costs one extra tick.
    fn extra_length_clock(length: &mut u16) {
        if *length > 0 {
            *length -= 1;
        }
    }

    fn pulse_trigger(&mut self, channel: Channel, value: u8) {
        let dac = self.registers[match channel {
            Channel::One => NR12,
            _ => NR22,
        }];
        let nr10 = self.registers[NR10];
        let period = self.pulse_period(channel);
        let clocks_length_next = self.clocks_length_next();
        {
            let pulse = match channel {
                Channel::One => &mut self.square1,
                _ => &mut self.square2,
            };
            if value & 0x80 == 0 {
                if value & 0x40 != 0 && !clocks_length_next && pulse.length > 0 {
                    Self::extra_length_clock(&mut pulse.length);
                }
                return;
            }
            pulse.enabled = dac & 0xF8 != 0;
            if pulse.length == 0 {
                pulse.length = 64;
            }
            pulse.timer = period;
            pulse.envelope_timer = dac & 0x07;
            pulse.volume = dac >> 4;
        }
        if channel == Channel::One {
            self.sweep.shadow = self.pulse_frequency(Channel::One);
            self.sweep.timer = match nr10 >> 4 & 0x07 {
                0 => 8,
                period => period,
            };
            self.sweep.enabled = nr10 & 0x07 != 0 || nr10 >> 4 & 0x07 != 0;
            if nr10 & 0x07 != 0 && self.sweep_calculation() > 2047 {
                self.square1.enabled = false;
            }
        }
        let length = match channel {
            Channel::One => &mut self.square1.length,
            _ => &mut self.square2.length,
        };
        if value & 0x40 != 0 && !clocks_length_next && *length > 0 {
            Self::extra_length_clock(length);
        }
    }

    fn wave_trigger(&mut self, value: u8) {
        if value & 0x80 == 0 {
            return;
        }
        self.wave.enabled = self.registers[NR30] & 0x80 != 0;
        if self.wave.length == 0 {
            self.wave.length = 256;
        }
        self.wave.position = 0;
        self.wave.sample_buffer = 0;
        self.wave.timer = self.wave_period();
    }

    fn noise_trigger(&mut self, value: u8) {
        if value & 0x80 == 0 {
            return;
        }
        self.noise.enabled = self.registers[NR42] & 0xF8 != 0;
        if self.noise.length == 0 {
            self.noise.length = 64;
        }
        self.noise.lfsr = 0x7FFF;
        self.noise.timer = self.noise_period();
        self.noise.envelope_timer = self.registers[NR42] & 0x07;
        self.noise.volume = self.registers[NR42] >> 4;
    }

    fn wave_period(&self) -> u16 {
        (2048 - self.wave_frequency()) * 2
    }

    fn pulse_period(&self, channel: Channel) -> u16 {
        (2048 - self.pulse_frequency(channel)) * 4
    }

    fn pulse_frequency(&self, channel: Channel) -> u16 {
        let (low, high) = match channel {
            Channel::One => (self.registers[NR10 + 3], self.registers[NR14]),
            _ => (self.registers[NR22 + 1], self.registers[NR24]),
        };
        (high as u16 & 0x07) << 8 | low as u16
    }

    fn wave_frequency(&self) -> u16 {
        (self.registers[NR34] as u16 & 0x07) << 8 | self.registers[NR33] as u16
    }

    fn noise_period(&self) -> u32 {
        let nr43 = self.registers[NR43];
        let divisor = match nr43 & 0x07 {
            0 => 8,
            1 => 16,
            2 => 32,
            3 => 48,
            4 => 64,
            5 => 80,
            6 => 112,
            _ => 16,
        };
        divisor << (nr43 >> 4)
    }

    /// The longest noise period, for validating loaded states.
    const MAX_NOISE_PERIOD: u32 = 112 << 15;

    fn sweep_calculation(&self) -> u16 {
        let nr10 = self.registers[NR10];
        let shift = nr10 & 0x07;
        // The overflow test needs the carry, so the result is not masked.
        if nr10 & 0x08 != 0 {
            self.sweep.shadow.wrapping_sub(self.sweep.shadow >> shift)
        } else {
            self.sweep.shadow + (self.sweep.shadow >> shift)
        }
    }

    // ----- Clocking ----------------------------------------------------------

    /// Advance by a multiple of two base-clock dots.
    pub fn tick(&mut self, dots: u32) {
        for _ in 0..dots / TICK {
            self.tick_one();
        }
    }

    fn tick_one(&mut self) {
        if self.power {
            self.dots_to_step -= TICK as u16;
            if self.dots_to_step == 0 {
                self.dots_to_step = SEQUENCER_STEP_DOTS;
                self.sequencer_step();
            }
            self.clock_channels();
        }
        // The DACs draw current whenever powered, silence included.
        let (left, right) = self.mix();
        self.left_sum += left;
        self.right_sum += right;
        self.ticks += 1;
        self.dots_to_sample += TICK;
        if self.dots_to_sample == DOTS_PER_SAMPLE {
            self.dots_to_sample = 0;
            let scale = |sum: u32| (sum as f64 / self.ticks as f64) * 32767.0 / 512.0;
            let left = scale(self.left_sum)
                .round()
                .clamp(i16::MIN as f64, i16::MAX as f64);
            let right = scale(self.right_sum)
                .round()
                .clamp(i16::MIN as f64, i16::MAX as f64);
            // A host that never drains must not grow the queue without end;
            // two frames' worth covers every legitimate consumer.
            if self.samples.len() == MAX_QUEUED_SAMPLES {
                self.samples.pop_front();
            }
            self.samples.push_back([left as i16, right as i16]);
            self.left_sum = 0;
            self.right_sum = 0;
            self.ticks = 0;
        }
    }

    fn sequencer_step(&mut self) {
        self.step = (self.step + 1) & 7;
        match self.step {
            0 | 4 => self.clock_lengths(),
            2 | 6 => {
                self.clock_lengths();
                self.clock_sweep();
            }
            7 => self.clock_envelopes(),
            _ => {}
        }
    }

    fn clock_lengths(&mut self) {
        let nr14 = self.registers[NR14];
        let nr24 = self.registers[NR24];
        let nr34 = self.registers[NR34];
        let nr44 = self.registers[NR44];
        for (length, enabled, length_enable) in [
            (
                &mut self.square1.length,
                &mut self.square1.enabled,
                nr14 & 0x40,
            ),
            (
                &mut self.square2.length,
                &mut self.square2.enabled,
                nr24 & 0x40,
            ),
            (&mut self.wave.length, &mut self.wave.enabled, nr34 & 0x40),
            (&mut self.noise.length, &mut self.noise.enabled, nr44 & 0x40),
        ] {
            if length_enable != 0 && *length > 0 {
                *length -= 1;
                if *length == 0 {
                    *enabled = false;
                }
            }
        }
    }

    fn clock_envelopes(&mut self) {
        let nr12 = self.registers[NR12];
        let nr22 = self.registers[NR22];
        let nr42 = self.registers[NR42];
        for (volume, timer, envelope) in [
            (
                &mut self.square1.volume,
                &mut self.square1.envelope_timer,
                nr12,
            ),
            (
                &mut self.square2.volume,
                &mut self.square2.envelope_timer,
                nr22,
            ),
            (&mut self.noise.volume, &mut self.noise.envelope_timer, nr42),
        ] {
            Self::envelope_tick(*volume, *timer, envelope, |new_volume, new_timer| {
                *volume = new_volume;
                *timer = new_timer;
            });
        }
    }

    fn envelope_tick(volume: u8, timer: u8, envelope: u8, apply: impl FnOnce(u8, u8)) {
        let period = envelope & 0x07;
        let mut new_volume = volume;
        let mut new_timer = timer;
        if period != 0 {
            new_timer = timer.saturating_sub(1);
            if new_timer == 0 {
                new_timer = period;
                if envelope & 0x08 != 0 && volume < 15 {
                    new_volume += 1;
                } else if envelope & 0x08 == 0 && volume > 0 {
                    new_volume -= 1;
                }
            }
        }
        apply(new_volume, new_timer);
    }

    fn clock_sweep(&mut self) {
        if !self.sweep.enabled {
            return;
        }
        let nr10 = self.registers[NR10];
        let period = nr10 >> 4 & 0x07;
        self.sweep.timer = self.sweep.timer.saturating_sub(1);
        if self.sweep.timer == 0 {
            self.sweep.timer = if period == 0 { 8 } else { period };
            let new = self.sweep_calculation();
            if new > 2047 {
                self.square1.enabled = false;
            } else if nr10 & 0x07 != 0 {
                self.sweep.shadow = new;
                self.registers[NR13] = new as u8;
                self.registers[NR14] = self.registers[NR14] & !0x07 | (new >> 8) as u8;
            }
        }
    }

    fn clock_channels(&mut self) {
        if self.square1.enabled && self.square1.timer <= TICK as u16 {
            self.square1.timer = self.square1.timer - TICK as u16 + self.pulse_period(Channel::One);
            self.square1.duty_position = (self.square1.duty_position + 1) & 7;
        } else {
            self.square1.timer = self.square1.timer.saturating_sub(TICK as u16);
        }
        if self.square2.enabled && self.square2.timer <= TICK as u16 {
            self.square2.timer = self.square2.timer - TICK as u16 + self.pulse_period(Channel::Two);
            self.square2.duty_position = (self.square2.duty_position + 1) & 7;
        } else {
            self.square2.timer = self.square2.timer.saturating_sub(TICK as u16);
        }
        if self.wave.enabled && self.wave.timer <= TICK as u16 {
            self.wave.timer = self.wave.timer - TICK as u16 + self.wave_period();
            self.wave.position = (self.wave.position + 1) & 31;
            let byte = self.registers[WAVE_RAM.start + (self.wave.position >> 1) as usize];
            self.wave.sample_buffer = if self.wave.position & 1 == 1 {
                byte & 0x0F
            } else {
                byte >> 4
            };
        } else {
            self.wave.timer = self.wave.timer.saturating_sub(TICK as u16);
        }
        if self.noise.enabled && self.noise.timer <= TICK {
            self.noise.timer = self.noise.timer - TICK + self.noise_period();
            let bit = (self.noise.lfsr ^ self.noise.lfsr >> 1) & 1;
            self.noise.lfsr = self.noise.lfsr >> 1 | bit << 14;
            if self.registers[NR43] & 0x08 != 0 {
                self.noise.lfsr = self.noise.lfsr & !(1 << 6) | bit << 6;
            }
        } else {
            self.noise.timer = self.noise.timer.saturating_sub(TICK);
        }
    }

    // ----- Mixing ------------------------------------------------------------

    /// A channel's digital output, 0-15, or 0 when it is not playing.
    fn digital(&self, channel: Channel) -> u8 {
        match channel {
            Channel::One => self.pulse_output(&self.square1, self.registers[NR11]),
            Channel::Two => self.pulse_output(&self.square2, self.registers[NR21]),
            Channel::Wave => {
                if !self.wave.enabled {
                    return 0;
                }
                let shift = self.registers[NR32] >> 5 & 0x03;
                match shift {
                    0 => 0,
                    1 => self.wave.sample_buffer,
                    2 => self.wave.sample_buffer >> 1,
                    _ => self.wave.sample_buffer >> 2,
                }
            }
            Channel::Noise => {
                if !self.noise.enabled {
                    return 0;
                }
                u8::from(self.noise.lfsr & 1 == 0) * self.noise.volume
            }
        }
    }

    fn pulse_output(&self, pulse: &Pulse, nr_x1: u8) -> u8 {
        if !pulse.enabled {
            return 0;
        }
        DUTY[nr_x1 as usize >> 6 & 0x03][pulse.duty_position as usize] * pulse.volume
    }

    /// Whether a channel's DAC is powered: the top five bits of its
    /// envelope register, or bit 7 of NR30 for the wave channel.
    fn dac_enabled(&self, channel: Channel) -> bool {
        match channel {
            Channel::One => self.registers[NR12] & 0xF8 != 0,
            Channel::Two => self.registers[NR22] & 0xF8 != 0,
            Channel::Wave => self.registers[NR30] & 0x80 != 0,
            Channel::Noise => self.registers[NR42] & 0xF8 != 0,
        }
    }

    /// Both terminals' sums for this tick, each up to 4 * 16 * 8 = 512.
    fn mix(&self) -> (u32, u32) {
        if !self.power {
            return (0, 0);
        }
        let nr50 = self.registers[NR50];
        let nr51 = self.registers[NR51];
        let left_volume = (nr50 >> 4 & 0x07) as u32 + 1;
        let right_volume = (nr50 & 0x07) as u32 + 1;
        let mut left = 0;
        let mut right = 0;
        for (index, channel) in [Channel::One, Channel::Two, Channel::Wave, Channel::Noise]
            .into_iter()
            .enumerate()
        {
            if !self.dac_enabled(channel) {
                continue;
            }
            // A DAC maps 0-15 onto 1/15-1 of full scale, but that offset is
            // DC, which the console's coupled output removes; a silent
            // channel therefore contributes nothing.
            let level = self.digital(channel) as u32;
            if nr51 & 1 << (index + 4) != 0 {
                left += level * left_volume;
            }
            if nr51 & 1 << index != 0 {
                right += level * right_volume;
            }
        }
        (left, right)
    }
}

/// A DAC turned off stops the channel; otherwise only the register
/// changes, and the envelope keeps counting with the new period.
fn envelope_write(enabled: &mut bool, envelope: u8) {
    *enabled &= envelope & 0xF8 != 0;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Powered on, all channels to both terminals at full volume.
    fn powered() -> Apu {
        let mut apu = Apu::new(Model::Dmg);
        apu.write(NR52, 0x80);
        apu.write(NR50, 0x77);
        apu.write(NR51, 0xFF);
        apu
    }

    #[test]
    fn a_pulse_plays_its_duty_pattern() {
        let mut apu = powered();
        apu.write(NR11, 0x80); // duty 2: 50%
        apu.write(NR12, 0xF0); // volume 15, no envelope decay
        apu.write(NR13, 0xFF); // frequency 2047: 4 dots per position
        apu.write(NR14, 0xC7);
        assert_eq!(apu.status(), 1);
        let mut highs = 0;
        for _ in 0..64 {
            apu.tick(2);
            highs += u32::from(apu.digital(Channel::One) != 0);
        }
        assert_eq!(highs, 32, "half of the ticks at 50% duty");
    }

    #[test]
    fn the_envelope_decays_once_per_sequencer_round_at_period_one() {
        let mut apu = powered();
        apu.write(NR12, 0xF1); // volume 15, decreasing, period 1
        apu.write(NR14, 0xC0);
        assert_eq!(apu.square1.volume, 15);
        apu.tick(8192 * 7); // step 7: the first envelope clock
        assert_eq!(apu.square1.volume, 14, "one step down at the first clock");
        apu.tick(8192 * 8);
        assert_eq!(apu.square1.volume, 13, "and once per round after");
        apu.tick(8192 * 8);
        assert_eq!(apu.square1.volume, 12);
    }

    #[test]
    fn the_wave_channel_steps_through_its_nibbles() {
        let mut apu = powered();
        for (i, byte) in apu.registers[WAVE_RAM].iter_mut().enumerate() {
            *byte = i as u8 * 0x11;
        }
        apu.write(NR30, 0x80);
        apu.write(NR32, 0x20); // full volume
        apu.write(NR33, 0x00); // 4096 dots per nibble
        apu.write(NR34, 0x80);
        assert_eq!(apu.status(), 4);
        apu.tick(4096 * 2);
        assert_eq!((apu.wave.position, apu.wave.sample_buffer), (2, 1));
        assert_eq!(apu.digital(Channel::Wave), 1);
        // While playing, the wave RAM reads the byte being sampled.
        apu.write(NR30, 0x00);
        assert_eq!(apu.status(), 0, "the DAC off stops the channel");
        assert_eq!(apu.read(0x20), 0x00);
        assert_eq!(apu.read(0x30), 0x00, "$FF30 mirrors the wave RAM");
        assert_eq!(apu.read(0x2F), 0xFF);
    }

    #[test]
    fn the_frame_sequencer_clocks_length_on_even_steps() {
        let mut apu = powered();
        apu.write(NR12, 0xF0);
        apu.write(NR11, 0x3E); // length 2
        apu.write(NR14, 0xC0); // trigger with length enable: the extra clock leaves 1
        assert_eq!((apu.status(), apu.square1.length), (1, 1));
        apu.tick(8192); // step 1: nothing
        assert_eq!(apu.status(), 1);
        apu.tick(8192); // step 2: length
        assert_eq!(apu.status(), 0, "the channel stops when its length expires");
    }

    #[test]
    fn the_sweep_moves_the_frequency_and_can_stop_the_channel() {
        let mut apu = powered();
        apu.write(NR10, 0x11); // period 1: every sweep clock, shift 1, add
        apu.write(NR12, 0xF0);
        apu.write(NR13, 0x00);
        apu.write(NR14, 0xC0); // frequency 0
        apu.tick(8192 * 2); // step 2: the first sweep clock
        assert_eq!(apu.pulse_frequency(Channel::One), 0, "0 >> 1 is 0");
        apu.write(NR10, 0x17); // period 1, shift 7
        apu.write(NR13, 0x00);
        apu.write(NR14, 0xC7); // frequency 0x700
        apu.tick(8192 * 4); // step 6
        assert_eq!(
            apu.pulse_frequency(Channel::One),
            0x700 + 0xE,
            "0x700 >> 7 added"
        );
        // Adding past 2047 turns the channel off, at the trigger or at a clock.
        apu.write(NR10, 0x11);
        apu.write(NR13, 0xFF);
        apu.write(NR14, 0xC7); // frequency 2047
        assert_eq!(apu.status(), 0, "the trigger's own calculation overflowed");
        apu.write(NR10, 0x21); // period 2: 1024 + 512 passes at the trigger
        apu.write(NR13, 0x00);
        apu.write(NR14, 0xC4); // frequency 1024
        assert_eq!(apu.status(), 1);
        // The sequencer is at step 6; sweep clocks come at steps 2 and 6.
        apu.tick(8192 * 4);
        assert_eq!(
            apu.pulse_frequency(Channel::One),
            1024,
            "the first clock only counts"
        );
        apu.tick(8192 * 4);
        assert_eq!(
            apu.pulse_frequency(Channel::One),
            1536,
            "the second clock sweeps"
        );
        apu.tick(8192 * 4);
        assert_eq!(apu.status(), 1, "period 2: every other clock calculates");
        apu.tick(8192 * 4);
        assert_eq!(apu.status(), 0, "the fourth clock: 1536 + 768 overflows");
    }

    #[test]
    fn the_noise_channel_shifts_a_fifteen_bit_register() {
        let mut apu = powered();
        apu.write(NR42, 0xF0);
        apu.write(NR43, 0x01); // 16 dots per shift
        apu.write(NR44, 0xC0);
        assert_eq!(apu.noise.lfsr, 0x7FFF);
        apu.tick(16);
        assert_eq!(apu.noise.lfsr, 0x3FFF, "ones shift out zeros: 1 ^ 1");
        assert_eq!(
            apu.digital(Channel::Noise),
            0,
            "the output is the inverted low bit"
        );
        apu.tick(16 * 13);
        assert_eq!(apu.noise.lfsr, 0x0001);
        apu.tick(16);
        assert_eq!((apu.noise.lfsr, apu.digital(Channel::Noise)), (0x4000, 15));
        apu.write(NR44, 0xC0);
        apu.write(NR43, 0x08 + 1); // width mode
        apu.tick(16 * 15);
        let lfsr = apu.noise.lfsr;
        assert_eq!(lfsr & 0x40, (lfsr & 1) << 6, "bit 6 takes the feedback too");
    }

    #[test]
    fn power_clears_the_registers_and_ignores_writes() {
        let mut apu = powered();
        apu.write(NR12, 0xF0);
        apu.write(NR14, 0x80);
        assert_eq!(apu.read(NR52) & 0x81, 0x81, "power bit and channel 1");
        apu.write(NR52, 0x00);
        assert_eq!(apu.read(NR52), 0x70);
        assert_eq!(apu.read(NR12), 0, "powering off clears the registers");
        apu.write(NR12, 0xF0);
        assert_eq!(apu.read(NR12), 0, "writes are ignored while off");
        apu.write(NR52, 0x80);
        apu.write(NR12, 0xF0);
        assert_eq!(apu.read(NR12), 0xF0);
    }

    #[test]
    fn the_mixer_routes_each_channel_with_the_master_volume() {
        let mut apu = powered();
        apu.write(NR50, 0x00);
        apu.write(NR51, 0x00);
        apu.write(NR12, 0xF0);
        apu.write(NR11, 0x80);
        apu.write(NR14, 0xC0);
        assert_eq!(apu.mix(), (0, 0), "no terminal selected");
        apu.write(NR51, 0x10);
        assert_eq!(apu.mix(), (15, 0), "left, master 1");
        apu.write(NR51, 0x01);
        assert_eq!(apu.mix(), (0, 15), "right, master 1");
        apu.write(NR50, 0x77);
        apu.write(NR51, 0x11);
        assert_eq!(apu.mix(), (15 * 8, 15 * 8));
        // The duty position moves on; both halves of the pattern are mixed.
        apu.tick(2 * 8);
        assert_eq!(apu.mix(), (15 * 8, 15 * 8));
        apu.write(NR51, 0x00);
        assert_eq!(apu.mix(), (0, 0));
    }

    #[test]
    fn samples_arrive_at_the_host_rate_and_carry_the_signal() {
        let mut apu = powered();
        apu.write(NR12, 0xF0);
        apu.write(NR14, 0xC0);
        apu.tick(DOTS_PER_SAMPLE);
        assert_eq!(apu.drain_samples(4).len(), 1);
        apu.tick(DOTS_PER_SAMPLE);
        assert_eq!(apu.drain_samples(4).len(), 1);
        apu.write(NR52, 0x00);
        apu.tick(DOTS_PER_SAMPLE);
        let silence = apu.drain_samples(4);
        assert_eq!(silence, [[0, 0]]);
        assert!(apu.drain_samples(4).is_empty());
    }

    #[test]
    fn the_wave_frequency_spans_both_registers() {
        let mut apu = powered();
        apu.write(NR30, 0x80);
        apu.write(NR32, 0x20);
        apu.write(NR33, 0x00);
        apu.write(NR34, 0x87); // frequency 0x700: (2048 - 1792) * 2 dots per nibble
        apu.tick(510);
        assert_eq!(apu.wave.position, 0);
        apu.tick(2);
        assert_eq!(apu.wave.position, 1);
    }

    #[test]
    fn the_noise_period_reaches_the_longest_shift() {
        let mut apu = powered();
        apu.write(NR42, 0xF0);
        apu.write(NR43, 0xF0); // divisor 8, shift 15: 262144 dots per shift
        apu.write(NR44, 0xC0);
        apu.tick(262144 - 16);
        assert_eq!(apu.noise.lfsr, 0x7FFF);
        apu.tick(16);
        assert_eq!(apu.noise.lfsr, 0x3FFF);
    }

    #[test]
    fn the_sample_queue_is_bounded() {
        let mut apu = powered();
        apu.tick(DOTS_PER_SAMPLE * 4);
        assert_eq!(apu.drain_samples(100).len(), 4);
        apu.tick(DOTS_PER_SAMPLE * MAX_QUEUED_SAMPLES as u32 * 2);
        assert_eq!(apu.samples.len(), MAX_QUEUED_SAMPLES);
        assert_eq!(apu.drain_samples(usize::MAX).len(), MAX_QUEUED_SAMPLES);
    }

    #[test]
    fn corrupt_timers_are_rejected() {
        // Section offsets: registers 0x00..0x30, power, step, model, then
        // dots_to_step, then the first pulse's length, volume, envelope
        // timer, duty position and timer.
        for (offset, byte) in [(0x33, 1), (0x3A, 1)] {
            let mut apu = powered();
            apu.write(NR12, 0xF0);
            apu.write(NR14, 0xC0);
            apu.tick(1000);
            let mut bytes = vec![0u8; Apu::STATE_BYTES];
            apu.save(&mut Writer::new(&mut bytes));
            bytes[offset] = byte;
            let result = Apu::new(Model::Dmg).load(&mut Reader::new(&bytes));
            assert_eq!(result, Err(StateError::Corrupt), "byte {offset:#x}");
        }
    }

    #[test]
    fn a_state_round_trips() {
        let mut apu = powered();
        apu.write(NR12, 0xF0);
        apu.write(NR14, 0xC0);
        apu.tick(1000);
        let mut bytes = vec![0u8; Apu::STATE_BYTES];
        apu.save(&mut Writer::new(&mut bytes));
        let mut restored = Apu::new(Model::Dmg);
        restored.load(&mut Reader::new(&bytes)).unwrap();
        apu.samples.clear();
        assert_eq!(restored, apu);
        let mut wrong = bytes.clone();
        wrong[0x30 + 2] = 1; // the model byte
        assert_eq!(
            Apu::new(Model::Dmg).load(&mut Reader::new(&wrong)),
            Err(StateError::DifferentModel)
        );
    }
}
