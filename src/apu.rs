//! Audio processing unit: two pulse channels (the first with a frequency
//! sweep), a 32-step wave channel and a noise channel. An eight-step frame
//! sequencer clocks length, envelope and sweep; NR50 and NR51 mix the DAC
//! outputs into stereo before a 64:1 band-limited resampler.
//!
//! Everything runs on the base clock in two-dot ticks, the unit Gambatte's
//! sound code counts in, so its hardware-measured trigger delays, length
//! counter quirks and wave RAM access rules carry over unchanged. Register
//! accesses reach the APU at the start of their M-cycle (`Bus::read`).
//!
//! Adapted from Gambatte sound.cpp, sound/ and initstate.cpp.
//! Copyright (C) 2007–2008 Sindre Aamås (sinamas), GPL-2.0-only.

#[cfg(test)]
mod differential;
mod mixer;
mod playback;
mod sinc;
mod snapshot;

use sinc::Sinc;
use std::{collections::VecDeque, ops::Range};

use crate::clock::Dots;
use crate::model::Model;
use crate::state::{Reader, StateError, StateValue, Writer};

/// Base-clock dots per stereo sample: 4194304 / 32768.
const DOTS_PER_SAMPLE: u32 = DOTS_PER_TICK * sinc::PHASES as u32;
/// Base-clock dots in one tick, the unit of every period here.
const DOTS_PER_TICK: u32 = 2;
/// Ticks in one frame sequencer step: 8192 dots.
const STEP_TICKS: u16 = 4096;
const SEQUENCER_STEPS: u8 = 8;
/// Sweep calculation follows the length edge by two APU ticks.
const SWEEP_COUNTDOWN: u16 = STEP_TICKS - 2;
/// Bound undrained headless output, but fit a whole frontend step plus
/// instruction overrun (including a speed switch or DMA stall).
const MAX_QUEUED_SAMPLES: usize =
    (crate::machine::AUDIO_CHUNK_WITH_OVERRUN as usize).div_ceil(DOTS_PER_SAMPLE as usize);

// Register offsets from $FF10.
const NR10: usize = 0x00;
const NR11: usize = 0x01;
const NR12: usize = 0x02;
const NR13: usize = 0x03;
const NR14: usize = 0x04;
const NR21: usize = 0x06;
const NR22: usize = 0x07;
const NR23: usize = 0x08;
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
const WAVE_RAM: Range<usize> = 0x20..0x30;
/// $FF30-$FF3F mirror the wave RAM.
const WAVE_MIRROR: Range<usize> = 0x30..0x40;

/// $FF10-$FF3F as the boot ROMs leave them, by offset from $FF10: channel 1
/// was pinged, and every register shows what reading it returns (Gambatte's
/// `initstate.cpp`). Write-only registers read $FF for good.
const BOOT_REGISTERS: [u8; 0x30] = [
    0x80, 0xBF, 0xF3, 0xFF, 0xBF, 0xFF, 0x3F, 0x00, //
    0xFF, 0xBF, 0x7F, 0xFF, 0x9F, 0xFF, 0xBF, 0xFF, //
    0xFF, 0x00, 0x00, 0xBF, 0x77, 0xF3, 0xF1, 0xFF, //
    0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, //
    0x00, 0xFF, 0x00, 0xFF, 0x00, 0xFF, 0x00, 0xFF, //
    0x00, 0xFF, 0x00, 0xFF, 0x00, 0xFF, 0x00, 0xFF, //
];

/// Output of the four duty patterns at each of the eight positions.
const DUTY: [[u8; 8]; 4] = [
    [0, 0, 0, 0, 0, 0, 0, 1],
    [1, 0, 0, 0, 0, 0, 0, 1],
    [1, 0, 0, 0, 0, 1, 1, 1],
    [0, 1, 1, 1, 1, 1, 1, 0],
];

/// Channel index in NR51 and in the mixer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Channel {
    One,
    Two,
    Wave,
    Noise,
}

impl Channel {
    fn routed(self, nr51: u8) -> bool {
        // Right and left occupy the low and high nibbles respectively.
        nr51 & (0x11 << self as u8) != 0
    }
}

/// Count edges in a span of at most one output sample. The first countdown
/// can include trigger delay or a previous frequency; only reloads use the
/// current period. Leave the timer at the distance to the next edge.
#[inline(always)]
fn advance_periodic_timer(timer: &mut u32, span: u32, period: u32) -> u8 {
    if span < *timer {
        *timer -= span;
        return 0;
    }
    // Even the fastest wave (one edge per tick) fits with its initial
    // 0..31 position in a byte.
    const { assert!(sinc::PHASES + 31 <= u8::MAX as u64) }
    let after_first = span - *timer;
    if after_first < period {
        *timer = period - after_first;
        return 1;
    }
    *timer = period - after_first % period;
    (1 + after_first / period) as u8
}

/// A pulse channel: the length counter, envelope and duty units.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Pulse {
    /// Remaining length clocks; zero once the counter has expired.
    length: u16,
    /// NRx4 without the trigger bit; bit 6 enables the length counter.
    nr4: u8,
    /// NRx1 bits 6-7: the duty pattern.
    duty: u8,
    /// The duty unit's 11-bit frequency, which the sweep may move.
    frequency: u16,
    /// Ticks until the duty position advances, once a trigger set it going.
    timer: u32,
    running: bool,
    duty_position: u8,
    /// Duty writes select a pattern without changing the latched output.
    high: bool,
    /// The master flip-flop NR52 reports; it gates the output.
    enabled: bool,
    volume: u8,
    /// Whether the envelope counter still counts.
    envelope_active: bool,
    /// Envelope clocks until the next volume step.
    envelope_timer: u8,
}

/// Channel 1's frequency sweep unit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Sweep {
    /// The unit's private copy of the frequency, loaded at each trigger.
    shadow: u16,
    /// A calculation has run in negate mode since the last trigger.
    negating: bool,
    /// Whether the timer runs at all: period or shift non-zero.
    enabled: bool,
    /// Sweep clocks until the next calculation.
    timer: u8,
}

/// The wave channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Wave {
    length: u16,
    /// NR34 without the trigger bit; bit 6 enables the length counter.
    nr4: u8,
    /// NR33; the frequency's high bits are NR34's low three.
    nr3: u8,
    /// NR30 bit 7: the DAC is powered.
    dac: bool,
    /// The sample, 0-31, the channel is on.
    position: u8,
    /// The wave RAM byte read at the last sample read.
    sample_buffer: u8,
    /// Ticks until the next sample read while enabled.
    timer: u32,
    /// When, in ticks, the last sample read happened.
    last_read: u64,
    enabled: bool,
}

/// The noise channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Noise {
    length: u16,
    /// NR44 without the trigger bit; bit 6 enables the length counter.
    nr4: u8,
    lfsr: u16,
    /// NR43 clocks the shifter even without a trigger until the next
    /// routing or envelope change re-evaluates the output.
    clocked: bool,
    /// Free-running divider. Repeated triggers may extend it indefinitely.
    timer: u64,
    enabled: bool,
    volume: u8,
    envelope_active: bool,
    envelope_timer: u8,
}

impl Noise {
    fn disable(&mut self) {
        self.enabled = false;
        self.clocked = false;
        self.lfsr = 0x7fff;
    }

    /// Advance up to one sample and return a mask of shifts that flip
    /// the output bit, starting at the least significant bit.
    #[inline(always)]
    fn shift_many(&mut self, nr43: u8, count: u32) -> u32 {
        // The shortest noise period is four ticks. Even if the first
        // shift is due immediately, a sample holds at most 16 shifts.
        const { assert!(sinc::PHASES <= 16 * 4) }
        debug_assert!((1..=16).contains(&count));
        if nr43 >= 0xe0 {
            return 0;
        }
        if nr43 & 8 != 0 {
            // Narrow mode also overwrites bit 6 on every shift.
            let mut changes = 0;
            for i in 0..count {
                let before = self.lfsr;
                self.shift(nr43);
                changes |= u32::from((before ^ self.lfsr) & 1) << i;
            }
            return changes;
        }

        // In wide mode, bit i+15 of the output stream is bit i XOR
        // bit i+1. The initial register supplies bits 0..14, so we can
        // append 14 feedback bits at once, then repeat for bits 29..30.
        let mut stream = u32::from(self.lfsr);
        for start in [0, 14] {
            let window = stream >> start;
            stream |= ((window ^ (window >> 1)) & 0x3fff) << (start + 15);
        }
        self.lfsr = ((stream >> count) & 0x7fff) as u16;
        (stream ^ (stream >> 1)) & ((1 << count) - 1)
    }

    fn advance_unclocked(&mut self, elapsed: u64, period: u64) {
        if self.timer > elapsed {
            self.timer -= elapsed;
        } else {
            let after = elapsed - self.timer;
            let rem = if period.is_power_of_two() {
                after & (period - 1)
            } else {
                after % period
            };
            self.timer = period - rem;
        }
    }

    fn shift(&mut self, nr43: u8) {
        // Shift codes 14 and 15 run the divider but not the LFSR.
        if nr43 < 0xe0 {
            let bit = (self.lfsr ^ self.lfsr >> 1) & 1;
            self.lfsr = self.lfsr >> 1 | bit << 14;
            if nr43 & 8 != 0 {
                self.lfsr = self.lfsr & !(1 << 6) | bit << 6;
            }
        }
    }

    #[inline(always)]
    fn digital_level(&self) -> i16 {
        i16::from(if self.lfsr & 1 == 0 { self.volume } else { 0 })
    }
}

impl Wave {
    #[inline(always)]
    fn digital_level(&self, level: u8) -> i16 {
        if !self.enabled {
            return 0;
        }
        let sample = if self.position & 1 == 0 {
            self.sample_buffer >> 4
        } else {
            self.sample_buffer & 0x0F
        };
        i16::from(match level {
            0 => 0,
            1 => sample,
            2 => sample >> 1,
            _ => sample >> 2,
        })
    }
}

impl Pulse {
    #[inline(always)]
    fn audible(&self, routed: bool) -> bool {
        self.running && self.enabled && self.volume != 0 && routed
    }

    #[inline(always)]
    fn advance_duty(&mut self, span: u32, period: u32) -> bool {
        if !self.running {
            return false;
        }
        if span < self.timer {
            self.timer -= span;
            return false;
        }
        let advances = advance_periodic_timer(&mut self.timer, span, period);
        self.duty_position = (self.duty_position + advances) & 7;
        self.high = DUTY[usize::from(self.duty & 3)][usize::from(self.duty_position)] != 0;
        true
    }

    #[inline(always)]
    fn digital_level(&self) -> i16 {
        i16::from(if self.enabled && self.high {
            self.volume
        } else {
            0
        })
    }
}

/// The four channels, their registers and the sample stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Apu {
    #[cfg(feature = "stats")]
    pub(crate) work: Option<crate::stats::AudioWork>,
    /// Elapsed two-dot ticks not yet reflected in the channels or samples.
    /// Snapshots always describe the fully synchronized state instead.
    pending_ticks: u32,
    /// $FF10-$FF3F as reads return them: written values ORed with the bits
    /// that read as 1, wave RAM included. Write-only registers keep $FF.
    registers: [u8; 0x30],
    power: bool,
    model: Model,
    /// Ticks since construction; the time register accesses are seen at.
    now: u64,
    /// The frame sequencer step most recently entered, 0-7.
    step: u8,
    /// Ticks until the sequencer's next step; it free-runs while powered off.
    ticks_to_step: u16,
    square1: Pulse,
    sweep: Sweep,
    square2: Pulse,
    wave: Wave,
    noise: Noise,
    sinc: Sinc,
    /// Stereo samples ready for the host, in order.
    samples: VecDeque<[i16; 2]>,
}

impl Apu {
    /// Powered off with cleared registers, as after a reset.
    pub fn new(model: Model) -> Self {
        Self {
            #[cfg(feature = "stats")]
            work: None,
            pending_ticks: 0,
            registers: [0; 0x30],
            power: false,
            model,
            now: 0,
            step: 0,
            ticks_to_step: STEP_TICKS,
            square1: Pulse::default(),
            sweep: Sweep::default(),
            square2: Pulse::default(),
            wave: Wave {
                length: 0,
                nr4: 0,
                nr3: 0,
                dac: false,
                position: 0,
                sample_buffer: 0,
                timer: Self::period_from_parts(0, 0),
                last_read: 0,
                enabled: false,
            },
            noise: Noise {
                length: 0,
                nr4: 0,
                lfsr: 0x7FFF,
                timer: Self::noise_period_ticks(0),
                clocked: false,
                enabled: false,
                volume: 0,
                envelope_active: false,
                envelope_timer: 0,
            },
            sinc: Sinc::default(),
            samples: VecDeque::new(),
        }
    }

    /// State at the boot ROM's handoff, as Gambatte models it: channel 1 is
    /// still enabled at digital zero, giving a negative DAC level.
    pub fn post_boot(model: Model) -> Self {
        let mut apu = Self::new(model);
        let cgb = model.is_cgb();
        apu.power = true;
        apu.registers = BOOT_REGISTERS;
        if !cgb {
            apu.registers[WAVE_RAM].copy_from_slice(&crate::post_boot::DMG_WAVE);
        }
        // initstate.cpp folds the CPU clock's low bits into the SPU
        // counter (0x1F50 / 0x25E6). Our step zero is its step two:
        // sweep clocks at counter steps 4 and 0, envelope at step 1.
        apu.step = if cgb { 7 } else { 0 };
        apu.ticks_to_step = if cgb { 0xB0 } else { 0xA1A };
        // Frequency 0x7C1, 138 (CGB: 74) ticks to the next duty advance.
        apu.square1 = Pulse {
            length: 0x40,
            nr4: 0x07,
            duty: BOOT_REGISTERS[NR11] >> 6,
            frequency: 0x7C1,
            timer: if cgb { 74 } else { 138 },
            running: true,
            duty_position: if cgb { 6 } else { 3 },
            high: cgb,
            enabled: true,
            ..Pulse::default()
        };
        apu.square2.length = 0x40;
        apu.wave.length = 0x100;
        let noise = apu.noise;
        apu.noise = Noise {
            length: 0x40,
            lfsr: 0xFF,
            timer: 4,
            ..noise
        };
        apu
    }

    // ----- Registers ---------------------------------------------------------

    // Immutable observers can't consume pending time on the live APU. The
    // bus can flush before ordinary IO to keep this fallback off the hot path.
    fn synchronized_copy(&self) -> Self {
        let mut copy = self.clone();
        copy.flush();
        copy
    }

    pub fn read(&self, offset: usize) -> u8 {
        if self.pending_ticks != 0 {
            return self.synchronized_copy().read(offset);
        }
        let offset = if WAVE_MIRROR.contains(&offset) {
            offset - 0x10
        } else {
            offset
        };
        match offset {
            NR52 => 0x70 | (self.power as u8) << 7 | self.status(),
            // Write-only registers and the unused addresses ($FF15, $FF1F,
            // $FF27-$FF2F) are never stored and read as open bus.
            NR13 | NR23 | NR33 | NR31 | NR41 => 0xFF,
            0x05 | 0x0F | 0x17..=0x1F => 0xFF,
            _ if WAVE_RAM.contains(&offset) => self.read_wave_ram(offset - WAVE_RAM.start),
            _ => self.registers.get(offset).copied().unwrap_or(0xFF),
        }
    }

    pub fn write(&mut self, offset: usize, value: u8) {
        self.flush();
        let offset = if WAVE_MIRROR.contains(&offset) {
            offset - 0x10
        } else {
            offset
        };
        if WAVE_RAM.contains(&offset) {
            self.write_wave_ram(offset - WAVE_RAM.start, value);
            return;
        }
        let dmg_length_write = !self.power && !self.model.is_cgb();
        match offset {
            NR52 => self.write_nr52(value),
            // While powered off only the DMG still takes length loads.
            NR10 if self.power => {
                self.registers[NR10] = value | 0x80;
                if self.sweep.negating && value & 0x08 == 0 {
                    self.square1.enabled = false;
                }
            }
            NR11 | NR21 if self.power || dmg_length_write => {
                let value = if self.power { value } else { value & 0x3F };
                self.registers[offset] = value | 0x3F;
                let pulse = if offset == NR11 {
                    &mut self.square1
                } else {
                    &mut self.square2
                };
                pulse.length = 64 - (value as u16 & 0x3F);
                pulse.duty = value >> 6;
            }
            NR12 | NR22 if self.power => {
                let pulse = if offset == NR12 {
                    &mut self.square1
                } else {
                    &mut self.square2
                };
                Self::envelope_change(
                    &mut pulse.volume,
                    &mut pulse.envelope_active,
                    &mut pulse.enabled,
                    self.registers[offset],
                    value,
                );
                self.registers[offset] = value;
            }
            NR13 if self.power => {
                self.square1.frequency = self.square1.frequency & 0x700 | value as u16;
            }
            NR14 if self.power => {
                self.registers[NR14] = value | 0xBF;
                self.pulse_nr4_write(Channel::One, value);
            }
            NR23 if self.power => {
                self.square2.frequency = self.square2.frequency & 0x700 | value as u16;
            }
            NR24 if self.power => {
                self.registers[NR24] = value | 0xBF;
                self.pulse_nr4_write(Channel::Two, value);
            }
            NR30 if self.power => {
                self.registers[NR30] = value | 0x7F;
                self.wave.dac = value & 0x80 != 0;
                if !self.wave.dac {
                    self.wave.enabled = false;
                }
            }
            NR31 if self.power || dmg_length_write => self.wave.length = 256 - value as u16,
            NR32 if self.power => self.registers[NR32] = value | 0x9F,
            NR33 if self.power => self.wave.nr3 = value,
            NR34 if self.power => {
                self.registers[NR34] = value | 0xBF;
                self.wave_nr4_write(value);
            }
            NR41..=NR44 => self.write_noise(offset, value, dmg_length_write),
            NR50 if self.power => self.registers[NR50] = value,
            NR51 if self.power => {
                self.registers[NR51] = value;
                self.noise.clocked = self.noise.enabled;
            }
            _ => {}
        }
    }

    fn write_noise(&mut self, offset: usize, value: u8, dmg_length_write: bool) {
        match offset {
            NR41 if self.power || dmg_length_write => {
                self.noise.length = 64 - (value as u16 & 0x3F);
            }
            NR42 if self.power => {
                Self::envelope_change(
                    &mut self.noise.volume,
                    &mut self.noise.envelope_active,
                    &mut self.noise.enabled,
                    self.registers[NR42],
                    value,
                );
                self.registers[NR42] = value;
                if value & 0xf8 == 0 {
                    self.noise.disable();
                } else {
                    self.noise.clocked = self.noise.enabled;
                }
            }
            NR43 if self.power => {
                self.registers[NR43] = value;
                // Channel4::Lfsr::nr3Change schedules an event at the
                // write tick, not one full period later.
                self.noise.clocked = true;
                self.noise.shift(value);
                self.noise.timer = Self::noise_period_ticks(value);
            }
            NR44 if self.power => {
                self.registers[NR44] = value | 0xBF;
                self.noise_nr4_write(value);
            }
            _ => {}
        }
    }

    /// NR52's status bits: one per channel, set while it plays.
    pub fn status(&self) -> u8 {
        if self.pending_ticks != 0 {
            return self.synchronized_copy().status();
        }
        (self.square1.enabled as u8)
            | (self.square2.enabled as u8) << 1
            | (self.wave.enabled as u8) << 2
            | (self.noise.enabled as u8) << 3
    }

    /// Flush pending audio and return the queued stereo pairs as borrowed slices.
    pub fn flush_and_slices(&mut self) -> (&[[i16; 2]], &[[i16; 2]]) {
        self.flush();
        self.samples.as_slices()
    }

    /// Discard all queued stereo pairs after submitting them to the host.
    pub fn clear_samples(&mut self) {
        self.samples.clear();
    }

    /// Remove up to `count` samples for the host, in order.
    #[cfg(any(test, feature = "stats"))]
    pub fn drain_samples(&mut self, count: usize) -> Vec<[i16; 2]> {
        self.flush();
        self.samples
            .drain(..count.min(self.samples.len()))
            .collect()
    }

    /// Toggling the power bit: off writes zero to every register first, as
    /// the power drain does, and on restarts the units but not the lengths
    /// nor the sequencer's phase.
    fn write_nr52(&mut self, value: u8) {
        let power = value & 0x80 != 0;
        if self.power && !power {
            for offset in NR10..=NR51 {
                self.write(offset, 0);
            }
            self.power = false;
        } else if !self.power && power {
            self.power = true;
            // The sequencer's step numbering restarts (Gambatte's `reset`):
            // the next boundary is step 0, a length clock without a sweep,
            // when the write lands in the first half of a step or within two
            // ticks of its end, and step 7, the envelope clock, otherwise.
            self.step = if self.ticks_to_step >= STEP_TICKS / 2 + 3 || self.ticks_to_step <= 2 {
                7
            } else {
                6
            };
            for pulse in [&mut self.square1, &mut self.square2] {
                pulse.duty_position = 0;
                pulse.high = false;
                pulse.running = false;
                pulse.envelope_active = false;
            }
            self.sweep.enabled = false;
            self.wave.sample_buffer = 0;
            self.noise.disable();
            self.noise.timer = Self::noise_period_ticks(0);
            self.noise.envelope_active = false;
        }
        self.registers[NR52] = value & 0x80 | self.registers[NR52] & 0x7F;
    }

    // ----- Length counters ---------------------------------------------------

    /// An NRx4 write's effect on a length counter (Gambatte's `nr4Change`):
    /// enabling the counter clocks it, a trigger reloads an expired counter
    /// to one less, and nothing else moves it, but only when the next step
    /// is not a length clock (`dec` 1; 0 when it is). A bare trigger
    /// reloads to the full maximum. Returns whether this write clocked
    /// the counter to zero, even if a trigger reloads it immediately.
    fn length_nr4_write(
        length: &mut u16,
        enabled: &mut bool,
        was_enabled: bool,
        value: u8,
        dec: u16,
        maximum: u16,
    ) -> bool {
        let mut expired = false;
        let dec = if value & 0x40 != 0 { dec } else { 0 };
        if value & 0x40 != 0 && !was_enabled && *length != 0 {
            *length -= dec;
            if *length == 0 {
                *enabled = false;
                expired = true;
            }
        }
        if value & 0x80 != 0 && *length == 0 {
            *length = maximum - dec;
        }
        expired
    }

    /// One when the sequencer's next step does not clock length counters.
    fn length_dec(&self) -> u16 {
        u16::from(self.step & 1 == 0)
    }

    // ----- Envelope ----------------------------------------------------------

    /// An NRx2 write while the channel plays (Gambatte's `nr2Change`): a
    /// stopped period steps up, a decreasing one steps up twice, and a
    /// change of direction mirrors the volume about eight.
    fn envelope_change(volume: &mut u8, active: &mut bool, enabled: &mut bool, old: u8, new: u8) {
        if old & 0x07 == 0 && *active {
            *volume += 1;
        } else if old & 0x08 == 0 {
            *volume += 2;
        }
        if (old ^ new) & 0x08 != 0 {
            *volume = 0x10u8.wrapping_sub(*volume);
        }
        *volume &= 0x0F;
        if new & 0xF8 == 0 {
            *enabled = false;
        }
    }

    /// A trigger: the volume restarts from NRx2 and the counter with it.
    /// Gambatte's EnvelopeUnit::nr4Init samples the skip window at cc + 2,
    /// but counts the period from cc. Returns whether the DAC is on.
    fn envelope_init(
        volume: &mut u8,
        active: &mut bool,
        timer: &mut u8,
        nr2: u8,
        step: u8,
        ticks_to_step: u16,
    ) -> bool {
        let skip = step + u8::from(ticks_to_step <= 2) == 6;
        *volume = nr2 >> 4;
        *active = true;
        *timer = (if nr2 & 0x07 == 0 { 8 } else { nr2 & 0x07 }) + u8::from(skip);
        nr2 & 0xF8 != 0
    }

    /// The envelope clock, step 7: count down, step the volume, and stop
    /// once it saturates. Period zero keeps the counter alive but idle.
    fn envelope_clock(volume: &mut u8, active: &mut bool, timer: &mut u8, nr2: u8) {
        if !*active {
            return;
        }
        *timer = timer.saturating_sub(1);
        if *timer != 0 {
            return;
        }
        let period = nr2 & 0x07;
        *timer = if period == 0 { 8 } else { period };
        if period == 0 {
            return;
        }
        let next = i32::from(*volume) + if nr2 & 0x08 != 0 { 1 } else { -1 };
        if (0..16).contains(&next) {
            *volume = next as u8;
        } else {
            *active = false;
        }
    }

    // ----- Channel writes ----------------------------------------------------

    fn pulse_nr4_write(&mut self, channel: Channel, value: u8) {
        let dec = self.length_dec();
        let nr2 = self.registers[match channel {
            Channel::One => NR12,
            _ => NR22,
        }];
        let pulse = match channel {
            Channel::One => &mut self.square1,
            _ => &mut self.square2,
        };
        Self::length_nr4_write(
            &mut pulse.length,
            &mut pulse.enabled,
            pulse.nr4 & 0x40 != 0,
            value,
            dec,
            64,
        );
        pulse.nr4 = value & 0x7F;
        pulse.frequency = pulse.frequency & 0xFF | (value as u16 & 0x07) << 8;
        if value & 0x80 != 0 {
            pulse.enabled = Self::envelope_init(
                &mut pulse.volume,
                &mut pulse.envelope_active,
                &mut pulse.envelope_timer,
                nr2,
                self.step,
                self.ticks_to_step,
            );
            // Gambatte's DutyUnit starts the delay at the preceding even
            // APU tick. Double-speed writes can arrive halfway through it.
            pulse.timer = Self::pulse_period_ticks(pulse.frequency) + 4 - (self.now & 1) as u32;
            pulse.running = true;
        }
        if channel == Channel::One && value & 0x80 != 0 {
            self.sweep_init();
        }
    }

    fn wave_nr4_write(&mut self, value: u8) {
        let dec = self.length_dec();
        let was_enabled = self.wave.nr4 & 0x40 != 0;
        Self::length_nr4_write(
            &mut self.wave.length,
            &mut self.wave.enabled,
            was_enabled,
            value,
            dec,
            256,
        );
        self.wave.nr4 = value & 0x7F;
        if value & 0x80 != 0 && self.wave.dac {
            // Retriggering one tick before a sample read drags the bytes
            // about to be read onto the start of the wave RAM (DMG).
            if !self.model.is_cgb() && self.wave.enabled && self.wave.timer == 1 {
                let position = usize::from((self.wave.position + 1) & 0x1F) >> 1;
                let ram = WAVE_RAM.start;
                if position < 4 {
                    self.registers[ram] = self.registers[ram + position];
                } else {
                    let block = position & !3;
                    for i in 0..4 {
                        self.registers[ram + i] = self.registers[ram + block + i];
                    }
                }
            }
            let period = self.wave_period_ticks();
            self.wave.enabled = true;
            self.wave.position = 0;
            self.wave.timer = period + 3;
            self.wave.last_read = self.now + period as u64 + 3;
        }
    }

    fn noise_nr4_write(&mut self, value: u8) {
        let dec = self.length_dec();
        let nr2 = self.registers[NR42];
        let noise = &mut self.noise;
        let expired = Self::length_nr4_write(
            &mut noise.length,
            &mut noise.enabled,
            noise.nr4 & 0x40 != 0,
            value,
            dec,
            64,
        );
        // NR43 can restart the LFSR after expiry without enabling the
        // channel. Only a new expiry invokes Channel4's master disabler.
        if expired {
            noise.disable();
        }
        noise.nr4 = value & 0x7F;
        if value & 0x80 != 0 {
            noise.enabled = Self::envelope_init(
                &mut noise.volume,
                &mut noise.envelope_active,
                &mut noise.envelope_timer,
                nr2,
                self.step,
                self.ticks_to_step,
            );
            if noise.enabled {
                // A trigger resets the register but keeps the divider
                // phase, delaying its next edge by four ticks.
                noise.lfsr = 0x7fff;
                noise.timer = noise.timer.saturating_add(4);
            }
            noise.clocked = noise.enabled;
        }
    }

    // ----- Sweep -------------------------------------------------------------

    fn sweep_init(&mut self) {
        let nr10 = self.registers[NR10];
        let period = nr10 >> 4 & 0x07;
        self.sweep.negating = false;
        self.sweep.shadow = self.square1.frequency;
        self.sweep.enabled = (period | nr10 & 0x07) != 0;
        self.sweep.timer = if period == 0 { 8 } else { period };
        // SweepUnit::nr4Init skips a boundary within two ticks (four
        // on CGB) and any calculation still pending after that boundary.
        let imminent = self.ticks_to_step <= if self.model.is_cgb() { 4 } else { 2 };
        let next_is_sweep = matches!((self.step + 1) % SEQUENCER_STEPS, 2 | 6);
        let pending = matches!(self.step, 2 | 6) && self.ticks_to_step > SWEEP_COUNTDOWN;
        if self.sweep.enabled && (pending || (imminent && next_is_sweep)) {
            self.sweep.timer += 1;
        }
        if nr10 & 0x07 != 0 {
            self.sweep_calc();
        }
    }

    /// One calculation from the shadow copy; an overflow past $7FF turns
    /// the channel off.
    fn sweep_calc(&mut self) -> u16 {
        let nr10 = self.registers[NR10];
        let delta = self.sweep.shadow >> (nr10 & 0x07);
        let frequency = if nr10 & 0x08 != 0 {
            self.sweep.negating = true;
            self.sweep.shadow.wrapping_sub(delta)
        } else {
            self.sweep.shadow + delta
        };
        if frequency & 0x800 != 0 {
            self.square1.enabled = false;
        }
        frequency
    }

    fn clock_sweep(&mut self) {
        if !self.sweep.enabled {
            return;
        }
        self.sweep.timer = self.sweep.timer.saturating_sub(1);
        if self.sweep.timer != 0 {
            return;
        }
        let nr10 = self.registers[NR10];
        let period = nr10 >> 4 & 0x07;
        self.sweep.timer = if period == 0 { 8 } else { period };
        // Period zero never calculates.
        if period == 0 {
            return;
        }
        let frequency = self.sweep_calc();
        if frequency & 0x800 == 0 && nr10 & 0x07 != 0 {
            self.sweep.shadow = frequency;
            self.square1.frequency = frequency;
            // The overflow check for the next step runs now.
            self.sweep_calc();
        }
    }

    // ----- Wave RAM ----------------------------------------------------------

    /// While the channel plays, a read only works in the very tick of a
    /// sample read (DMG), and then returns the byte being sampled.
    fn read_wave_ram(&self, index: usize) -> u8 {
        match self.wave_ram_index(index) {
            Some(index) => self.registers[WAVE_RAM.start + index],
            None => 0xFF,
        }
    }

    fn write_wave_ram(&mut self, index: usize, value: u8) {
        if let Some(index) = self.wave_ram_index(index) {
            self.registers[WAVE_RAM.start + index] = value;
        }
    }

    /// The wave RAM byte an access lands on, or none when the DMG blocks it.
    fn wave_ram_index(&self, index: usize) -> Option<usize> {
        if !self.wave.enabled {
            return Some(index);
        }
        if !self.model.is_cgb() && self.now != self.wave.last_read {
            return None;
        }
        Some(usize::from(self.wave.position >> 1))
    }

    // ----- Output ------------------------------------------------------------

    fn pulse_period_ticks(frequency: u16) -> u32 {
        (2048 - frequency as u32) * 2
    }

    fn wave_level(&self) -> u8 {
        self.registers[NR32] >> 5 & 0x03
    }

    fn wave_period_ticks(&self) -> u32 {
        Self::period_from_parts(self.wave.nr4 & 0x07, self.wave.nr3)
    }

    /// The wave period in ticks from the frequency's high three and low
    /// eight bits.
    fn period_from_parts(high: u8, low: u8) -> u32 {
        2048 - (u32::from(high) << 8 | u32::from(low))
    }

    /// The longest noise period, for validating loaded states.
    const MAX_NOISE_PERIOD: u64 = 7 << 18;

    /// The noise period in ticks, Gambatte's `toPeriod`: the divisor code
    /// times sixteen dots, eight for code zero, doubled per shift step.
    fn noise_period_ticks(nr43: u8) -> u64 {
        let shift = u32::from(nr43 >> 4);
        match nr43 & 0x07 {
            0 => 4 << shift,
            code => u64::from(code) << (shift + 3),
        }
    }
}

#[cfg(test)]
mod tests;
