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
mod sinc;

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
    (crate::machine::MAX_STEP_WITH_OVERRUN as usize).div_ceil(DOTS_PER_SAMPLE as usize);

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

impl Pulse {
    #[inline(always)]
    fn digital_level(&self) -> i16 {
        i16::from(if self.enabled && self.high {
            self.volume
        } else {
            0
        })
    }
}

/// Apply one channel's digital-level change to the incremental stereo mix.
/// Each DAC maps digital `[0..=15]` linearly to `[-15..=15]` (step 2), so
/// a digital delta `d` shifts each routed side by `2 * d * side_volume`.
#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn apply_channel_delta(
    cur: &mut i16,
    next: i16,
    routes: u8,
    left_mask: u8,
    right_mask: u8,
    l_vol: i16,
    r_vol: i16,
    left: &mut i16,
    right: &mut i16,
) {
    if next != *cur {
        let delta = (next - *cur) * 2;
        *cur = next;
        if routes & left_mask != 0 {
            *left += delta * l_vol;
        }
        if routes & right_mask != 0 {
            *right += delta * r_vol;
        }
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

    pub const STATE_BYTES: usize = 0x30
        + 2 * u8::SIZE
        + u64::SIZE
        + u8::SIZE
        + u16::SIZE
        + 2 * Self::PULSE_BYTES
        + (u16::SIZE + 2 * bool::SIZE + u8::SIZE)
        + Self::WAVE_BYTES
        + Self::NOISE_BYTES
        + Sinc::STATE_BYTES
        + u16::SIZE
        + Self::QUEUE_BYTES;

    const SAMPLE_BYTES: usize = 2 * i16::SIZE;
    const QUEUE_BYTES: usize = MAX_QUEUED_SAMPLES * Self::SAMPLE_BYTES;
    const PULSE_BYTES: usize = 2 * u16::SIZE + 5 * u8::SIZE + u32::SIZE + 4 * bool::SIZE;
    const WAVE_BYTES: usize = u16::SIZE + 4 * u8::SIZE + u32::SIZE + u64::SIZE + 2 * bool::SIZE;
    const NOISE_BYTES: usize = 2 * u16::SIZE + 3 * u8::SIZE + u64::SIZE + 3 * bool::SIZE;

    pub fn save(&self, writer: &mut Writer<'_>) {
        if self.pending_ticks != 0 {
            return self.synchronized_copy().save(writer);
        }
        writer.put_slice(&self.registers);
        writer.put(self.power);
        writer.put(self.model);
        writer.put(self.now);
        writer.put(self.step);
        writer.put(self.ticks_to_step);
        Self::save_pulse(&self.square1, writer);
        writer.put(self.sweep.shadow);
        writer.put(self.sweep.negating);
        writer.put(self.sweep.enabled);
        writer.put(self.sweep.timer);
        Self::save_pulse(&self.square2, writer);
        let wave = &self.wave;
        writer.put(wave.length);
        writer.put(wave.nr4);
        writer.put(wave.nr3);
        writer.put(wave.dac);
        writer.put(wave.position);
        writer.put(wave.sample_buffer);
        writer.put(wave.timer);
        writer.put(wave.last_read);
        writer.put(wave.enabled);
        let noise = &self.noise;
        writer.put(noise.length);
        writer.put(noise.nr4);
        writer.put(noise.lfsr);
        writer.put(noise.timer);
        writer.put(noise.enabled);
        writer.put(noise.clocked);
        writer.put(noise.volume);
        writer.put(noise.envelope_active);
        writer.put(noise.envelope_timer);
        self.sinc.save(writer);

        // A frame can overshoot by a sample, and run_cycles can leave the
        // entire queue pending. Store FIFO order, not the deque's layout.
        writer.put(self.samples.len() as u16);
        for &[left, right] in &self.samples {
            writer.put(left);
            writer.put(right);
        }
        const EMPTY: [u8; Apu::QUEUE_BYTES] = [0; Apu::QUEUE_BYTES];
        writer.put_slice(&EMPTY[self.samples.len() * Self::SAMPLE_BYTES..]);
    }

    fn save_pulse(pulse: &Pulse, writer: &mut Writer<'_>) {
        writer.put(pulse.length);
        writer.put(pulse.frequency);
        writer.put(pulse.nr4);
        writer.put(pulse.duty);
        writer.put(pulse.duty_position);
        writer.put(pulse.volume);
        writer.put(pulse.envelope_timer);
        writer.put(pulse.timer);
        writer.put(pulse.running);
        writer.put(pulse.high);
        writer.put(pulse.enabled);
        writer.put(pulse.envelope_active);
    }

    fn load_pulse(pulse: &mut Pulse, reader: &mut Reader<'_>) -> Result<(), StateError> {
        pulse.length = reader.get()?;
        pulse.frequency = reader.get()?;
        pulse.nr4 = reader.get()?;
        pulse.duty = reader.get()?;
        pulse.duty_position = reader.get()?;
        pulse.volume = reader.get()?;
        pulse.envelope_timer = reader.get()?;
        pulse.timer = reader.get()?;
        pulse.running = reader.get()?;
        pulse.high = reader.get()?;
        pulse.enabled = reader.get()?;
        pulse.envelope_active = reader.get()?;
        Ok(())
    }

    pub fn load(&mut self, reader: &mut Reader<'_>) -> Result<(), StateError> {
        // Don't expose a partially decoded (possibly zero) event timer to
        // the clock. A successful restore also discards any deferred time.
        let mut restored = Self::new(self.model);
        restored.load_state(reader)?;
        *self = restored;
        Ok(())
    }

    fn load_state(&mut self, reader: &mut Reader<'_>) -> Result<(), StateError> {
        self.registers = reader.get()?;
        self.power = reader.get()?;
        let model = reader.get::<Model>()?;
        if model != self.model {
            return Err(StateError::DifferentModel);
        }
        self.now = reader.get()?;
        self.step = reader.get()?;
        self.ticks_to_step = reader.get()?;
        Self::load_pulse(&mut self.square1, reader)?;
        self.sweep.shadow = reader.get()?;
        self.sweep.negating = reader.get()?;
        self.sweep.enabled = reader.get()?;
        self.sweep.timer = reader.get()?;
        Self::load_pulse(&mut self.square2, reader)?;
        let wave = &mut self.wave;
        wave.length = reader.get()?;
        wave.nr4 = reader.get()?;
        wave.nr3 = reader.get()?;
        wave.dac = reader.get()?;
        wave.position = reader.get()?;
        wave.sample_buffer = reader.get()?;
        wave.timer = reader.get()?;
        wave.last_read = reader.get()?;
        wave.enabled = reader.get()?;
        let noise = &mut self.noise;
        noise.length = reader.get()?;
        noise.nr4 = reader.get()?;
        noise.lfsr = reader.get()?;
        noise.timer = reader.get()?;
        noise.enabled = reader.get()?;
        noise.clocked = reader.get()?;
        noise.volume = reader.get()?;
        noise.envelope_active = reader.get()?;
        noise.envelope_timer = reader.get()?;
        self.sinc.load(reader)?;
        let pending = usize::from(reader.get::<u16>()?);

        // A running channel's period timer is never zero: it counts down
        // to one and reloads. The envelope timer reaches nine after a
        // trigger in step 6 at period 8, and the sweep's after its skipped
        // clock.
        let pulse_ok = |pulse: &Pulse| {
            pulse.length <= 64
                && pulse.frequency <= 0x7FF
                && pulse.duty_position < 8
                && pulse.volume <= 15
                && pulse.envelope_timer <= 9
                && (!pulse.running || (1..=Self::pulse_period_ticks(0) + 4).contains(&pulse.timer))
        };
        let wave = &self.wave;
        let noise = &self.noise;
        // The bus counts dots in a u64. Bound the tick clock before adding
        // the wave trigger delay.
        if self.now > u64::MAX / u64::from(DOTS_PER_TICK)
            || self.step >= SEQUENCER_STEPS
            || self.ticks_to_step == 0
            || self.ticks_to_step > STEP_TICKS
            || !pulse_ok(&self.square1)
            || !pulse_ok(&self.square2)
            || self.sweep.shadow > 0x7FF
            || self.sweep.timer > 9
            || wave.length > 256
            || wave.position >= 32
            || !(1..=Self::period_from_parts(0, 0) + 3).contains(&wave.timer)
            || wave.last_read > self.now + Self::period_from_parts(0, 0) as u64 + 3
            || noise.length > 64
            || noise.lfsr > 0x7FFF
            // Each write adds four ticks; even at double speed the
            // fastest consecutive writes are two ticks apart.
            || noise.timer == 0
            || noise.timer.saturating_sub(Self::MAX_NOISE_PERIOD + 4) > self.now * 2
            || noise.volume > 15
            || noise.envelope_timer > 9
            || pending > MAX_QUEUED_SAMPLES
        {
            return Err(StateError::Corrupt);
        }
        self.samples.clear();
        for _ in 0..pending {
            self.samples.push_back([reader.get()?, reader.get()?]);
        }
        reader.get_slice((MAX_QUEUED_SAMPLES - pending) * Self::SAMPLE_BYTES)?;
        Ok(())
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
            NR11 if self.power || dmg_length_write => {
                let value = if self.power { value } else { value & 0x3F };
                self.registers[NR11] = value | 0x3F;
                self.square1.length = 64 - (value as u16 & 0x3F);
                self.square1.duty = value >> 6;
            }
            NR12 if self.power => {
                Self::envelope_change(
                    &mut self.square1.volume,
                    &mut self.square1.envelope_active,
                    &mut self.square1.enabled,
                    self.registers[NR12],
                    value,
                );
                self.registers[NR12] = value;
            }
            NR13 if self.power => {
                self.square1.frequency = self.square1.frequency & 0x700 | value as u16;
            }
            NR14 if self.power => {
                self.registers[NR14] = value | 0xBF;
                self.pulse_nr4_write(Channel::One, value);
            }
            NR21 if self.power || dmg_length_write => {
                let value = if self.power { value } else { value & 0x3F };
                self.registers[NR21] = value | 0x3F;
                self.square2.length = 64 - (value as u16 & 0x3F);
                self.square2.duty = value >> 6;
            }
            NR22 if self.power => {
                Self::envelope_change(
                    &mut self.square2.volume,
                    &mut self.square2.envelope_active,
                    &mut self.square2.enabled,
                    self.registers[NR22],
                    value,
                );
                self.registers[NR22] = value;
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
            NR50 if self.power => self.registers[NR50] = value,
            NR51 if self.power => {
                self.registers[NR51] = value;
                self.noise.clocked = self.noise.enabled;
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
    /// reloads to the full maximum.
    fn length_nr4_write(
        length: &mut u16,
        enabled: &mut bool,
        was_enabled: bool,
        value: u8,
        dec: u16,
        maximum: u16,
    ) {
        let dec = if value & 0x40 != 0 { dec } else { 0 };
        if value & 0x40 != 0 && !was_enabled && *length != 0 {
            *length -= dec;
            if *length == 0 {
                *enabled = false;
            }
        }
        if value & 0x80 != 0 && *length == 0 {
            *length = maximum - dec;
        }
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
    /// An envelope clock within the following step does not count (a
    /// trigger in step 6). Returns whether the DAC is on.
    fn envelope_init(
        volume: &mut u8,
        active: &mut bool,
        timer: &mut u8,
        nr2: u8,
        step: u8,
    ) -> bool {
        *volume = nr2 >> 4;
        *active = true;
        *timer = (if nr2 & 0x07 == 0 { 8 } else { nr2 & 0x07 }) + u8::from(step == 6);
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
        Self::length_nr4_write(
            &mut noise.length,
            &mut noise.enabled,
            noise.nr4 & 0x40 != 0,
            value,
            dec,
            64,
        );
        if !noise.enabled && noise.length == 0 {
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

    // ----- Clock -------------------------------------------------------------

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
        let nr50 = self.registers[NR50];
        let nr43 = self.registers[NR43];
        let l_vol = (i16::from(nr50 >> 4 & 0x07) + 1) * 64;
        let r_vol = (i16::from(nr50 & 0x07) + 1) * 64;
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
        let mut sq1_audible =
            self.square1.running && self.square1.enabled && self.square1.volume != 0 && sq1_routed;
        let mut sq2_audible =
            self.square2.running && self.square2.enabled && self.square2.volume != 0 && sq2_routed;
        let mut noise_audible = self.noise.clocked && self.noise.volume != 0 && noise_routed;

        let sq1_dac = self.power && self.registers[NR12] & 0xF8 != 0;
        let sq2_dac = self.power && self.registers[NR22] & 0xF8 != 0;
        let wave_dac = self.power && self.wave.dac;
        let noise_dac = self.power && self.registers[NR42] & 0xF8 != 0;

        let wave_dig = |wave: &Wave| -> i16 {
            if !wave.enabled {
                return 0;
            }
            let sample = if wave.position & 1 == 0 {
                wave.sample_buffer >> 4
            } else {
                wave.sample_buffer & 0x0F
            };
            i16::from(match wave_level {
                0 => 0,
                1 => sample,
                2 => sample >> 1,
                _ => sample >> 2,
            })
        };

        let mut wave_cur = wave_dig(&self.wave);
        let mut sq1_cur = self.square1.digital_level();
        let mut sq2_cur = self.square2.digital_level();
        let mut noise_cur = self.noise.digital_level();

        // Maintain the stereo mix incrementally across channel timer edges so
        // `self.mix()` only recomputes on frame-sequencer state changes.
        let (mut left, mut right) = self.mix();
        // While `noise.clocked` is false, the noise divider still free-runs
        // modulo `noise_period` without shifting the LFSR; accumulate those
        // ticks and fold them once after the loop.
        let mut unclocked_noise_ticks = 0u64;

        while ticks != 0 {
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

            // A timer edge at the end of a tick changes the *next* mix.
            #[cfg(feature = "stats")]
            if let Some(work) = &mut self.work {
                work.spans += 1;
                work.mix_changes += u64::from(self.sinc.last_input() != [left, right]);
            }
            if let Some(sample_out) = self.sinc.push(self.now, [left, right]) {
                if self.samples.len() == MAX_QUEUED_SAMPLES {
                    self.samples.pop_front();
                }
                self.samples.push_back(sample_out);
            }

            let noise_elapsed = if noise_audible && noise_dac && self.noise.timer < u64::from(span)
            {
                self.step_noise_mid_sample(
                    span,
                    nr43,
                    noise_period,
                    routes,
                    l_vol,
                    r_vol,
                    &mut left,
                    &mut right,
                    &mut noise_cur,
                )
            } else {
                u64::from(span)
            };

            self.now += u64::from(span);
            ticks -= span;

            // Channel3::update includes reads due on the length-expiry tick.
            if self.wave.enabled {
                if span < self.wave.timer {
                    self.wave.timer -= span;
                } else {
                    let reads = advance_periodic_timer(&mut self.wave.timer, span, wave_period);
                    self.wave.position = (self.wave.position + reads) & 0x1F;
                    self.wave.sample_buffer =
                        self.registers[WAVE_RAM.start + usize::from(self.wave.position >> 1)];
                    self.wave.last_read = self.now - u64::from(wave_period - self.wave.timer);
                    if wave_dac {
                        apply_channel_delta(
                            &mut wave_cur,
                            wave_dig(&self.wave),
                            routes,
                            0x40,
                            0x04,
                            l_vol,
                            r_vol,
                            &mut left,
                            &mut right,
                        );
                    }
                }
            }

            let mut sequencer_changed = false;
            self.ticks_to_step -= span as u16;
            if self.ticks_to_step == 0 {
                self.ticks_to_step = STEP_TICKS;
                self.step = (self.step + 1) % SEQUENCER_STEPS;
                if self.power {
                    self.sequencer_step();
                    sequencer_changed = true;
                }
            }

            if self.square1.running {
                if span < self.square1.timer {
                    self.square1.timer -= span;
                } else {
                    let advances =
                        advance_periodic_timer(&mut self.square1.timer, span, sq1_period);
                    self.square1.duty_position = (self.square1.duty_position + advances) & 7;
                    self.square1.high = DUTY[usize::from(self.square1.duty & 3)]
                        [usize::from(self.square1.duty_position)]
                        != 0;
                    if sq1_dac && !sequencer_changed {
                        apply_channel_delta(
                            &mut sq1_cur,
                            self.square1.digital_level(),
                            routes,
                            0x10,
                            0x01,
                            l_vol,
                            r_vol,
                            &mut left,
                            &mut right,
                        );
                    }
                }
            }
            if self.square2.running {
                if span < self.square2.timer {
                    self.square2.timer -= span;
                } else {
                    let advances =
                        advance_periodic_timer(&mut self.square2.timer, span, sq2_period);
                    self.square2.duty_position = (self.square2.duty_position + advances) & 7;
                    self.square2.high = DUTY[usize::from(self.square2.duty & 3)]
                        [usize::from(self.square2.duty_position)]
                        != 0;
                    if sq2_dac && !sequencer_changed {
                        apply_channel_delta(
                            &mut sq2_cur,
                            self.square2.digital_level(),
                            routes,
                            0x20,
                            0x02,
                            l_vol,
                            r_vol,
                            &mut left,
                            &mut right,
                        );
                    }
                }
            }

            if self.noise.clocked {
                if self.noise.timer > noise_elapsed {
                    self.noise.timer -= noise_elapsed;
                } else {
                    while self.noise.timer <= noise_elapsed {
                        self.noise.shift(nr43);
                        self.noise.timer += noise_period;
                    }
                    self.noise.timer -= noise_elapsed;
                    if noise_dac && !sequencer_changed {
                        apply_channel_delta(
                            &mut noise_cur,
                            self.noise.digital_level(),
                            routes,
                            0x80,
                            0x08,
                            l_vol,
                            r_vol,
                            &mut left,
                            &mut right,
                        );
                    }
                }
            } else {
                unclocked_noise_ticks += noise_elapsed;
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
                sq1_audible = self.square1.running
                    && self.square1.enabled
                    && self.square1.volume != 0
                    && sq1_routed;
                sq2_audible = self.square2.running
                    && self.square2.enabled
                    && self.square2.volume != 0
                    && sq2_routed;
                noise_audible = self.noise.clocked && self.noise.volume != 0 && noise_routed;
                if ticks != 0 {
                    wave_cur = wave_dig(&self.wave);
                    sq1_cur = self.square1.digital_level();
                    sq2_cur = self.square2.digital_level();
                    noise_cur = self.noise.digital_level();
                    (left, right) = self.mix();
                }
            }
        }
        if unclocked_noise_ticks != 0 {
            if self.noise.timer > unclocked_noise_ticks {
                self.noise.timer -= unclocked_noise_ticks;
            } else {
                let after = unclocked_noise_ticks - self.noise.timer;
                let rem = if noise_period.is_power_of_two() {
                    after & (noise_period - 1)
                } else {
                    after % noise_period
                };
                self.noise.timer = noise_period - rem;
            }
        }
    }

    /// Step high-frequency noise edges strictly inside `[self.now, self.now + span)`.
    ///
    /// Because `span <= sample`, every edge here has `phase != 0` (no output sample
    /// can be emitted) and no other channel or sequencer event occurs until `end_now`,
    /// so we can push deltas directly via `Sinc::push_mid_sample` and return the
    /// remaining ticks to `end_now` for the final noise timer update.
    #[inline(always)]
    #[allow(clippy::too_many_arguments)]
    fn step_noise_mid_sample(
        &mut self,
        span: u32,
        nr43: u8,
        noise_period: u64,
        routes: u8,
        l_vol: i16,
        r_vol: i16,
        left: &mut i16,
        right: &mut i16,
        noise_cur: &mut i16,
    ) -> u64 {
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

    fn sequencer_step(&mut self) {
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
        Self::envelope_clock(
            &mut self.noise.volume,
            &mut self.noise.envelope_active,
            &mut self.noise.envelope_timer,
            self.registers[NR42],
        );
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

    /// The channel's digital output, 0-15, before the terminal volume.
    #[cfg(test)]
    fn digital(&self, channel: Channel) -> u8 {
        match channel {
            Channel::One => Self::pulse_output(&self.square1),
            Channel::Two => Self::pulse_output(&self.square2),
            Channel::Wave => {
                if !self.wave.enabled {
                    return 0;
                }
                let sample = if self.wave.position & 1 == 0 {
                    self.wave.sample_buffer >> 4
                } else {
                    self.wave.sample_buffer & 0x0F
                };
                match self.wave_level() {
                    0 => 0,
                    1 => sample,
                    2 => sample >> 1,
                    _ => sample >> 2,
                }
            }
            Channel::Noise => u8::from(self.noise.lfsr & 1 == 0) * self.noise.volume,
        }
    }

    #[cfg(test)]
    fn pulse_output(pulse: &Pulse) -> u8 {
        if !pulse.enabled {
            return 0;
        }
        u8::from(pulse.high) * pulse.volume
    }

    /// Gambatte's sound.cpp and sound/channel*.cpp: each powered DAC
    /// maps its four-bit code to -15..15, even when the channel has
    /// stopped. The integrator removes the DC component after routing.
    #[inline]
    fn mix(&self) -> (i16, i16) {
        if !self.power {
            return (0, 0);
        }
        let nr51 = self.registers[NR51];
        if nr51 == 0 {
            return (0, 0);
        }
        let mut left = 0i16;
        let mut right = 0i16;
        if nr51 & 0x11 != 0 && self.registers[NR12] & 0xF8 != 0 {
            let dig = if self.square1.enabled && self.square1.high {
                self.square1.volume
            } else {
                0
            };
            let level = i16::from(dig) * 2 - 15;
            if nr51 & 0x10 != 0 {
                left += level;
            }
            if nr51 & 0x01 != 0 {
                right += level;
            }
        }
        if nr51 & 0x22 != 0 && self.registers[NR22] & 0xF8 != 0 {
            let dig = if self.square2.enabled && self.square2.high {
                self.square2.volume
            } else {
                0
            };
            let level = i16::from(dig) * 2 - 15;
            if nr51 & 0x20 != 0 {
                left += level;
            }
            if nr51 & 0x02 != 0 {
                right += level;
            }
        }
        if nr51 & 0x44 != 0 && self.wave.dac {
            let dig = if self.wave.enabled {
                let sample = if self.wave.position & 1 == 0 {
                    self.wave.sample_buffer >> 4
                } else {
                    self.wave.sample_buffer & 0x0F
                };
                match self.wave_level() {
                    0 => 0,
                    1 => sample,
                    2 => sample >> 1,
                    _ => sample >> 2,
                }
            } else {
                0
            };
            let level = i16::from(dig) * 2 - 15;
            if nr51 & 0x40 != 0 {
                left += level;
            }
            if nr51 & 0x04 != 0 {
                right += level;
            }
        }
        if nr51 & 0x88 != 0 && self.registers[NR42] & 0xF8 != 0 {
            let dig = if self.noise.lfsr & 1 == 0 {
                self.noise.volume
            } else {
                0
            };
            let level = i16::from(dig) * 2 - 15;
            if nr51 & 0x80 != 0 {
                left += level;
            }
            if nr51 & 0x08 != 0 {
                right += level;
            }
        }
        let nr50 = self.registers[NR50];
        let left_volume = (i16::from(nr50 >> 4 & 0x07) + 1) * 64;
        let right_volume = (i16::from(nr50 & 0x07) + 1) * 64;
        (left * left_volume, right * right_volume)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Dots in one frame sequencer step.
    const STEP: u32 = STEP_TICKS as u32 * DOTS_PER_TICK;

    /// Powered on, all channels to both terminals at full volume. The
    /// sequencer sits in step 1, so its next boundary is step 2.
    fn powered() -> Apu {
        let mut apu = Apu::new(Model::Dmg);
        apu.write(NR52, 0x80);
        apu.write(NR50, 0x77);
        apu.write(NR51, 0xFF);
        apu
    }

    /// Advance whole frame sequencer steps.
    fn steps(apu: &mut Apu, count: u32) {
        apu.tick(count * STEP);
    }

    /// Advance single two-dot ticks.
    fn ticks(apu: &mut Apu, count: u32) {
        apu.tick(count * DOTS_PER_TICK);
    }

    #[test]
    fn a_wave_fetch_on_the_length_edge_survives_retriggering() {
        let mut apu = powered();
        apu.write(WAVE_RAM.start, 0x12);
        apu.write(WAVE_RAM.start + 1, 0xab);
        apu.write(NR30, 0x80);
        apu.write(NR32, 0x20);
        apu.write(NR31, 255); // One length clock left.
        // Period two: fetch position one after five ticks, two after seven.
        ticks(&mut apu, 4096 - 7);
        apu.write(NR33, 0xfe);
        apu.write(NR34, 0xc7);
        ticks(&mut apu, 7);
        assert_eq!(apu.status(), 0);
        ticks(&mut apu, 4);
        apu.write(NR34, 0x87);
        assert_eq!(apu.digital(Channel::Wave), 0xa);
        ticks(&mut apu, 5);
        assert_eq!(apu.digital(Channel::Wave), 2);
    }

    #[test]
    fn the_wave_latch_stays_empty_until_the_first_triggered_fetch() {
        let mut apu = powered();
        apu.write(WAVE_RAM.start, 0xab);
        ticks(&mut apu, 2048);
        apu.write(NR30, 0x80);
        apu.write(NR32, 0x20);
        apu.write(NR34, 0x80);
        assert_eq!(apu.digital(Channel::Wave), 0);
        ticks(&mut apu, 2051);
        assert_eq!(apu.digital(Channel::Wave), 0xb);
    }

    #[test]
    fn double_speed_pulse_triggers_share_the_even_tick_grid() {
        for (channel, nr1, nr2, nr3, nr4) in [
            (Channel::One, NR11, NR12, NR13, NR14),
            (Channel::Two, NR21, NR22, NR23, NR24),
        ] {
            for delay in [0, 1] {
                let mut apu = Apu::new(Model::Cgb);
                apu.write(NR52, 0x80);
                apu.write(nr1, 0xc0); // position 1 is high
                apu.write(nr2, 0xf0);
                apu.write(nr3, 0xff);
                ticks(&mut apu, delay);
                apu.write(nr4, 0x87); // period 2 plus 4 ticks from the even boundary
                ticks(&mut apu, 5 - delay);
                assert_eq!(apu.digital(channel), 0);
                ticks(&mut apu, 1);
                assert_eq!(apu.digital(channel), 15);
            }
        }
    }

    #[test]
    fn a_pulse_plays_its_duty_pattern() {
        let mut apu = powered();
        apu.write(NR11, 0x80); // duty 2: 50%
        apu.write(NR12, 0xF0); // volume 15, no envelope decay
        apu.write(NR13, 0xFF); // frequency 2047: two ticks per position
        apu.write(NR14, 0xC7);
        assert_eq!(apu.status(), 1);
        // The first position change comes four ticks late.
        ticks(&mut apu, 8);
        let mut highs = 0;
        for _ in 0..64 {
            apu.tick(DOTS_PER_TICK);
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
        steps(&mut apu, 8); // step 7: the first envelope clock
        assert_eq!(apu.square1.volume, 14, "one step down at the first clock");
        steps(&mut apu, 8);
        assert_eq!(apu.square1.volume, 13, "and once per round after");
        steps(&mut apu, 8);
        assert_eq!(apu.square1.volume, 12);
        // The counter stops at zero, so a write no longer steps it up.
        steps(&mut apu, 8 * 13);
        assert_eq!(
            (apu.square1.volume, apu.square1.envelope_active),
            (0, false)
        );
        apu.write(NR12, 0x18);
        assert_eq!(
            apu.square1.volume, 14,
            "a decreasing envelope steps up twice, then mirrors"
        );
    }

    #[test]
    fn an_envelope_clock_in_the_step_after_a_trigger_does_not_count() {
        let mut apu = powered();
        apu.write(NR12, 0xF1); // volume 15, decreasing, period 1
        steps(&mut apu, 7); // step 6: an envelope clock is due next
        apu.write(NR14, 0xC0);
        assert_eq!(
            apu.square1.envelope_timer, 2,
            "the imminent clock is skipped"
        );
        steps(&mut apu, 1); // step 7
        assert_eq!(apu.square1.volume, 15);
        steps(&mut apu, 8); // step 7 again
        assert_eq!(apu.square1.volume, 14);
    }

    #[test]
    fn powering_on_restarts_the_sequencer_on_the_length_clock() {
        // Powering on in the first half of a step (here at its very start)
        // makes the next boundary step 0: a length clock without a sweep,
        // so the sweep's first clock is the second length clock.
        let mut apu = powered();
        assert_eq!((apu.step, apu.ticks_to_step), (7, STEP_TICKS));
        apu.write(NR12, 0xF0);
        apu.write(NR11, 0x3F); // length 1
        apu.write(NR14, 0xC0);
        steps(&mut apu, 1); // step 0: the channel's length expires
        assert_eq!((apu.step, apu.status()), (0, 0));
        steps(&mut apu, 2); // step 2
        assert_eq!(apu.step, 2);

        // Powering on in the second half makes the next boundary the
        // envelope clock, step 7, and the one after that step 0.
        apu.write(NR52, 0x00);
        apu.tick(2100 * DOTS_PER_TICK);
        apu.write(NR52, 0x80);
        assert_eq!((apu.step, apu.ticks_to_step), (6, STEP_TICKS - 2100));
        steps(&mut apu, 1);
        assert_eq!(apu.step, 7);
        steps(&mut apu, 1);
        assert_eq!(apu.step, 0);
    }

    #[test]
    fn an_envelope_write_while_playing_follows_the_dmg_quirks() {
        let mut apu = powered();
        apu.write(NR12, 0xF0);
        apu.write(NR14, 0xC0);
        // A stopped period with the counter running: one step up, wrapping.
        apu.write(NR12, 0xF0);
        assert_eq!(apu.square1.volume, 0, "15 + 1 wraps to 0");
        // A change of direction mirrors the volume about eight.
        apu.write(NR12, 0x08);
        assert_eq!(apu.square1.volume, 15, "0 + 1, mirrored");
        apu.write(NR12, 0x18);
        assert_eq!(apu.square1.volume, 0, "15 + 1 = 16, same direction, masked");
        apu.write(NR12, 0x10);
        assert_eq!(apu.square1.volume, 15, "0 + 1, mirrored");
        // A decreasing envelope with a running period steps up twice.
        apu.write(NR12, 0x12);
        assert_eq!(apu.square1.volume, 0, "15 + 1, same direction, masked");
        apu.write(NR12, 0x12);
        assert_eq!(apu.square1.volume, 2, "0 + 2");
        // The DAC bit clears the channel.
        apu.write(NR12, 0x00);
        assert_eq!((apu.square1.volume, apu.status()), (4, 0));
    }

    #[test]
    fn the_wave_channel_steps_through_its_nibbles() {
        let mut apu = powered();
        for (i, byte) in apu.registers[WAVE_RAM].iter_mut().enumerate() {
            *byte = i as u8 * 0x11;
        }
        apu.write(NR30, 0x80);
        apu.write(NR32, 0x20); // full volume
        apu.write(NR33, 0x00); // 2048 ticks per nibble
        apu.write(NR34, 0x80);
        assert_eq!(apu.status(), 4);
        // Three ticks pass before the first sample read.
        ticks(&mut apu, 2050);
        assert_eq!((apu.wave.position, apu.wave.sample_buffer), (0, 0));
        ticks(&mut apu, 1);
        assert_eq!((apu.wave.position, apu.wave.sample_buffer), (1, 0x00));
        ticks(&mut apu, 2048);
        assert_eq!((apu.wave.position, apu.wave.sample_buffer), (2, 0x11));
        assert_eq!(apu.digital(Channel::Wave), 1);
        // Outside the sample read's tick the DMG reads $FF and drops writes.
        ticks(&mut apu, 1);
        apu.write(WAVE_RAM.start, 0xAB);
        assert_eq!(apu.read(WAVE_RAM.start), 0xFF);
        assert_eq!(apu.wave.sample_buffer, 0x11, "the write was dropped");
        apu.write(NR30, 0x00);
        assert_eq!(apu.status(), 0, "the DAC off stops the channel");
        assert_eq!(apu.read(WAVE_RAM.start), 0x00, "and frees the RAM");
        assert_eq!(apu.read(WAVE_RAM.start + 15), 0xFF);
        assert_eq!(
            apu.read(WAVE_MIRROR.start),
            0x00,
            "$FF30 mirrors the wave RAM"
        );
    }

    #[test]
    fn the_frame_sequencer_clocks_length_on_even_steps() {
        let mut apu = powered();
        apu.write(NR12, 0xF0);
        apu.write(NR11, 0x3E); // length 2
        apu.write(NR14, 0xC0); // the next step clocks length, so no extra clock
        assert_eq!((apu.status(), apu.square1.length), (1, 2));
        steps(&mut apu, 1); // step 2: length
        assert_eq!((apu.status(), apu.square1.length), (1, 1));
        steps(&mut apu, 1); // step 3: nothing
        assert_eq!(apu.status(), 1);
        steps(&mut apu, 1); // step 4: length
        assert_eq!(apu.status(), 0, "the channel stops when its length expires");
    }

    #[test]
    fn enabling_length_clocks_it_unless_the_next_step_does() {
        let mut apu = powered();
        apu.write(NR12, 0xF0);
        // Step 1: the next step is a length clock, so enabling takes none.
        apu.write(NR11, 0x3E); // length 2
        apu.write(NR14, 0x40);
        assert_eq!(apu.square1.length, 2, "step 1: the next step clocks");
        steps(&mut apu, 1); // step 2: length
        assert_eq!(apu.square1.length, 1);
        // Step 2: the next step is not a length clock, so enabling is one.
        apu.write(NR11, 0x3C); // length 4
        apu.write(NR14, 0x00);
        apu.write(NR14, 0x40);
        assert_eq!(apu.square1.length, 3, "step 2: enabling clocks");
        apu.write(NR14, 0x40); // enabled -> enabled: nothing
        apu.write(NR14, 0x00); // enabled -> disabled: nothing
        apu.write(NR14, 0x00); // disabled -> disabled: nothing
        assert_eq!(apu.square1.length, 3);
    }

    #[test]
    fn a_trigger_reloads_an_expired_length_clocking_it_unless_the_next_step_does() {
        let mut apu = powered();
        apu.write(NR12, 0xF0);
        steps(&mut apu, 1); // step 2: the next step is not a length clock
        apu.write(NR11, 0x3F); // length 1
        apu.write(NR14, 0x40); // enabling clocks it to zero: frozen, channel off
        assert_eq!((apu.square1.length, apu.status()), (0, 0));
        // A trigger reloads an expired counter to the maximum, one less
        // when the write also enables the counter right after a length clock.
        apu.write(NR14, 0x80); // trigger without length enable
        assert_eq!((apu.square1.length, apu.status()), (64, 1));
        apu.write(NR11, 0x3F);
        apu.write(NR14, 0xC0); // enable clocks 1 to 0, then the trigger reloads
        assert_eq!((apu.square1.length, apu.status()), (63, 1));
        apu.write(NR14, 0xC0); // enabled already, 63 left: nothing
        assert_eq!((apu.square1.length, apu.status()), (63, 1));
        apu.write(NR11, 0x3F);
        steps(&mut apu, 1); // step 3: the next step (4) clocks length
        apu.write(NR14, 0xC0); // 1 - 0 stays 1: no reload
        assert_eq!((apu.square1.length, apu.status()), (1, 1));
        steps(&mut apu, 1); // step 4: length
        assert_eq!((apu.square1.length, apu.status()), (0, 0));
        apu.write(NR14, 0xC0); // step 4, enable bit set: 64 - 1
        assert_eq!((apu.square1.length, apu.status()), (63, 1));
        steps(&mut apu, 2); // step 6: length, to 62
        apu.write(NR11, 0x3F);
        apu.write(NR14, 0x00); // disabling never clocks
        apu.write(NR14, 0x40); // enabling right after a length clock: 1 - 1
        assert_eq!((apu.square1.length, apu.status()), (0, 0));
        apu.write(NR14, 0x80); // a bare trigger: the full 64
        assert_eq!((apu.square1.length, apu.status()), (64, 1));
    }

    #[test]
    fn sweep_overflow_reaches_nr52_two_ticks_after_the_length_clock() {
        // cgb_sound/04-sweep: NR52 still reads F1 at T=2466144.
        let mut apu = powered();
        apu.write(NR10, 0x11);
        apu.write(NR12, 0x08);
        apu.write(NR13, 0xff);
        apu.write(NR14, 0x83);
        steps(&mut apu, 3);
        assert_eq!(apu.read(NR52), 0xf1);
        ticks(&mut apu, 1);
        assert_eq!(apu.read(NR52), 0xf1);
        ticks(&mut apu, 1);
        assert_eq!(apu.read(NR52), 0xf0);
    }

    #[test]
    fn triggering_on_the_sweep_boundary_skips_the_pending_calculation() {
        let mut apu = powered();
        steps(&mut apu, 3);
        apu.write(NR10, 0x11);
        apu.write(NR12, 0x08);
        apu.write(NR13, 0xff);
        apu.write(NR14, 0x83);
        ticks(&mut apu, 2);
        assert_eq!(apu.status(), 1);
        steps(&mut apu, 4);
        assert_eq!(apu.status(), 0);
    }

    #[test]
    fn the_sweep_moves_the_frequency_and_can_stop_the_channel() {
        let mut apu = powered();
        apu.write(NR10, 0x11); // period 1: every sweep clock, shift 1, add
        apu.write(NR12, 0xF0);
        apu.write(NR13, 0x00);
        apu.write(NR14, 0xC0); // frequency 0
        steps(&mut apu, 2); // step 2: the first sweep clock
        assert_eq!(apu.square1.frequency, 0, "0 >> 1 is 0");
        apu.write(NR10, 0x17); // period 1, shift 7
        apu.write(NR13, 0x00);
        apu.write(NR14, 0xC7); // frequency 0x700
        steps(&mut apu, 4); // step 6
        assert_eq!(apu.square1.frequency, 0x700 + 0xE, "0x700 >> 7 added");
        // The sweep keeps its own copy of the frequency.
        apu.write(NR13, 0x00);
        steps(&mut apu, 4); // step 2
        assert_eq!(
            apu.square1.frequency,
            0x70E + 0xE,
            "from the shadow, not NR13"
        );
        // Adding past 2047 turns the channel off, at the trigger or at a clock.
        apu.write(NR10, 0x11);
        apu.write(NR13, 0xFF);
        apu.write(NR14, 0xC7); // frequency 2047
        assert_eq!(apu.status(), 0, "the trigger's own calculation overflowed");
        // Each sweep clock also runs the calculation for the step after it,
        // and that overflow check turns the channel off at once.
        apu.write(NR10, 0x11); // period 1, shift 1
        apu.write(NR13, 0x00);
        apu.write(NR14, 0xC4); // frequency 1024
        assert_eq!(apu.status(), 1);
        steps(&mut apu, 4); // step 6: 1024 + 512 applies, then 2304 overflows
        assert_eq!((apu.square1.frequency, apu.status()), (1536, 0));

        apu.write(NR10, 0x21); // period 2: every other sweep clock calculates
        apu.write(NR13, 0x00);
        apu.write(NR14, 0xC1); // frequency 256
        assert_eq!(apu.status(), 1);
        // The sequencer is at step 6; sweep clocks come at steps 2 and 6.
        steps(&mut apu, 4); // step 2
        assert_eq!(apu.square1.frequency, 256, "the first clock only counts");
        steps(&mut apu, 4); // step 6
        assert_eq!(apu.square1.frequency, 384, "the second clock sweeps");
        steps(&mut apu, 4); // step 2
        assert_eq!(
            apu.square1.frequency, 384,
            "period 2: the third clock only counts"
        );
        steps(&mut apu, 4); // step 6
        assert_eq!(apu.square1.frequency, 576, "the fourth clock sweeps");
        steps(&mut apu, 8 * 2); // 864, then 1296 with 1944 passing the check
        assert_eq!((apu.square1.frequency, apu.status()), (1296, 1));
        steps(&mut apu, 8);
        assert_eq!(apu.status(), 0, "1296 + 648 applies, then 2916 overflows");
    }

    #[test]
    fn a_period_zero_sweep_never_calculates() {
        let mut apu = powered();
        apu.write(NR12, 0xF0);
        apu.write(NR10, 0x03); // period 0, shift 1: the timer runs but never calculates
        apu.write(NR13, 0x00);
        apu.write(NR14, 0xC4); // frequency 1024
        assert_eq!(apu.status(), 1);
        assert_eq!(
            apu.sweep.shadow, 1024,
            "the trigger's calculation applies nothing until a clock"
        );
        steps(&mut apu, 16);
        assert_eq!(
            (apu.sweep.shadow, apu.square1.frequency, apu.status()),
            (1024, 1024, 1),
            "period zero means no calculation at all"
        );
        // Leaving negate mode after a calculation disables the channel.
        apu.write(NR10, 0x09); // negate, shift 1
        apu.write(NR13, 0x00);
        apu.write(NR14, 0xC0);
        assert_eq!((apu.status(), apu.sweep.negating), (1, true));
        apu.write(NR10, 0x01);
        assert_eq!(
            apu.status(),
            0,
            "clearing negate after a negate calculation"
        );
    }

    #[test]
    fn the_noise_channel_shifts_a_fifteen_bit_register() {
        let mut apu = powered();
        apu.write(NR42, 0xF0);
        apu.write(NR43, 0x01); // divisor code 1: 8 ticks per shift
        apu.write(NR44, 0xC0);
        assert_eq!(apu.noise.lfsr, 0x7FFF, "a trigger resets the register");
        ticks(&mut apu, 11);
        assert_eq!(apu.noise.lfsr, 0x7FFF, "the first shift is four ticks late");
        ticks(&mut apu, 1);
        assert_eq!(apu.noise.lfsr, 0x3FFF, "ones shift out zeros: 1 ^ 1");
        assert_eq!(
            apu.digital(Channel::Noise),
            0,
            "the output is the inverted low bit"
        );
        ticks(&mut apu, 8 * 13);
        assert_eq!(apu.noise.lfsr, 0x0001);
        ticks(&mut apu, 8);
        assert_eq!((apu.noise.lfsr, apu.digital(Channel::Noise)), (0x4000, 15));
    }

    #[test]
    fn width_mode_feeds_bit_six_too() {
        let mut apu = powered();
        apu.write(NR42, 0xF0);
        apu.write(NR43, 0x09); // width mode, divisor code 1: 8 ticks per shift
        apu.write(NR44, 0x80);
        // 3FBF 1F9F 0F8F 0787 0383 0181, then the first one-bit feedback.
        ticks(&mut apu, 4 + 8 * 7);
        assert_eq!(apu.noise.lfsr, 0x40C0, "bit 6 takes the feedback as well");
        ticks(&mut apu, 8);
        assert_eq!(apu.noise.lfsr, 0x2020, "and shifts with the rest");
        ticks(&mut apu, 8 * 5);
        assert_eq!(apu.noise.lfsr, 0x4141);
    }

    #[test]
    fn rapid_retriggers_can_delay_noise_beyond_one_period() {
        let mut apu = Apu::new(Model::Cgb);
        apu.write(NR52, 0x80);
        apu.write(NR42, 0xf0);
        apu.write(NR43, 0xf7);
        // Consecutive LD (HL),A writes at double speed are two ticks apart.
        for _ in 0..4 {
            ticks(&mut apu, 2);
            apu.write(NR44, 0x80);
        }
        let mut bytes = vec![0; Apu::STATE_BYTES];
        apu.save(&mut Writer::new(&mut bytes));
        let mut restored = Apu::new(Model::Cgb);
        restored.load(&mut Reader::new(&bytes)).unwrap();
        assert_eq!(restored, apu);
    }

    #[test]
    fn the_two_highest_noise_shifts_freeze_the_register() {
        let mut apu = powered();
        apu.write(NR42, 0xF0);
        apu.write(NR43, 0xF7); // divisor code 7, shift 15: 7 << 18 ticks per shift
        apu.write(NR44, 0x80);
        ticks(&mut apu, 4);
        ticks(&mut apu, 7 << 18);
        assert_eq!(apu.noise.lfsr, 0x7fff);
        apu.write(NR43, 0xe0);
        ticks(&mut apu, 4 << 14);
        assert_eq!(apu.noise.lfsr, 0x7fff);
        apu.write(NR43, 0xd0);
        assert_eq!(apu.noise.lfsr, 0x3fff);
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
        for (offset, mask) in [
            (NR10, 0x80),
            (NR11, 0x3F),
            (NR13, 0xFF),
            (NR14, 0xBF),
            (NR30, 0x7F),
            (NR32, 0x9F),
            (NR44, 0xBF),
        ] {
            assert_eq!(apu.read(offset), mask, "register {offset:#x}");
        }
        apu.write(NR12, 0xF0);
        assert_eq!(apu.read(NR12), 0, "writes are ignored while off");
        apu.write(NR52, 0x80);
        apu.write(NR12, 0xF0);
        assert_eq!(apu.read(NR12), 0xF0);
    }

    #[test]
    fn powering_off_clears_every_register_through_nr51() {
        let mut apu = powered();
        for offset in 0..0x20 {
            apu.write(offset, 0xFF);
        }
        apu.write(NR52, 0x00);
        apu.write(NR52, 0x80);
        // Blargg's mask table for $FF10-$FF25.
        let masks: [u8; 0x16] = [
            0x80, 0x3F, 0x00, 0xFF, 0xBF, //
            0xFF, 0x3F, 0x00, 0xFF, 0xBF, //
            0x7F, 0xFF, 0x9F, 0xFF, 0xBF, //
            0xFF, 0xFF, 0x00, 0x00, 0xBF, //
            0x00, 0x00,
        ];
        for (offset, mask) in masks.iter().enumerate() {
            assert_eq!(apu.read(offset), *mask, "register NR{offset:02X}");
        }
    }

    #[test]
    fn registers_read_back_with_their_masks() {
        let mut apu = powered();
        for value in [0x00, 0x5A, 0xFF] {
            for (offset, mask) in [
                (NR10, 0x80),
                (NR11, 0x3F),
                (NR12, 0x00),
                (NR13, 0xFF),
                (NR14, 0xBF),
                (NR30, 0x7F),
                (NR32, 0x9F),
                (NR50, 0x00),
                (NR51, 0x00),
            ] {
                apu.write(offset, value);
                assert_eq!(apu.read(offset), mask | value, "register {offset:#x}");
            }
            for index in 0..16 {
                apu.write(WAVE_RAM.start + index, value);
                assert_eq!(apu.read(WAVE_RAM.start + index), value);
            }
        }
    }

    #[test]
    fn a_dmg_keeps_taking_length_loads_while_powered_off() {
        let mut apu = powered();
        apu.write(NR52, 0x00);
        // The power-off itself loaded every length counter to its maximum.
        assert_eq!(apu.noise.length, 64);
        apu.write(NR41, 0x11); // noise length 64 - 17
        apu.write(NR11, 0xFF); // pulse 1 length 1, duty ignored
        assert_eq!((apu.noise.length, apu.square1.length), (47, 1));
        assert_eq!(apu.read(NR11), 0x3F);
        assert_eq!(apu.read(NR41), 0xFF, "write-only, so never stored");

        let mut cgb = Apu::new(Model::Cgb);
        cgb.write(NR52, 0x80);
        cgb.write(NR52, 0x00);
        cgb.write(NR41, 0x11);
        assert_eq!(cgb.noise.length, 64, "the CGB ignores writes while off");
    }

    #[test]
    fn a_routed_dac_at_digital_zero_is_not_disconnected() {
        let mut apu = Apu::post_boot(Model::Dmg);
        assert_eq!(apu.mix(), (-7680, -7680));
        apu.write(NR50, 0x21);
        assert_eq!(apu.mix(), (-2880, -1920));
        apu.write(NR12, 0);
        assert_eq!(apu.mix(), (0, 0));
    }

    #[test]
    fn the_mixer_routes_each_channel_with_the_master_volume() {
        let mut apu = powered();
        apu.write(NR50, 0x00);
        apu.write(NR51, 0x00);
        apu.write(NR12, 0xF0);
        apu.write(NR11, 0x80);
        apu.write(NR14, 0xC0);
        ticks(&mut apu, 5 * 4096 + 4); // First high position of duty 2.
        assert_eq!(apu.mix(), (0, 0), "no terminal selected");
        apu.write(NR51, 0x10);
        assert_eq!(apu.mix(), (960, 0), "left, master 1");
        apu.write(NR51, 0x01);
        assert_eq!(apu.mix(), (0, 960), "right, master 1");
        apu.write(NR50, 0x77);
        apu.write(NR51, 0x11);
        assert_eq!(apu.mix(), (7680, 7680));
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
        apu.tick(DOTS_PER_SAMPLE * 32);
        let tail = apu.drain_samples(32);
        assert_eq!(tail.len(), 32);
        assert!(tail.iter().any(|&[l, r]| l != 0 && r != 0));
        assert!(apu.drain_samples(4).is_empty());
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
    fn a_state_round_trips() {
        let mut apu = powered();
        apu.write(NR12, 0xF0);
        apu.write(NR14, 0xC0);
        apu.write(NR30, 0x80);
        apu.write(NR34, 0xC0);
        apu.tick(1000);
        let mut bytes = vec![0u8; Apu::STATE_BYTES];
        apu.save(&mut Writer::new(&mut bytes));
        let mut restored = Apu::new(Model::Dmg);
        restored.load(&mut Reader::new(&bytes)).unwrap();
        assert_eq!(restored, apu);
        let mut wrong = bytes.clone();
        wrong[0x30 + 1] = 1; // the model byte
        assert_eq!(
            Apu::new(Model::Dmg).load(&mut Reader::new(&wrong)),
            Err(StateError::DifferentModel)
        );
    }

    #[test]
    fn restoring_mid_phase_preserves_the_next_stereo_samples() {
        let mut apu = powered();
        apu.write(NR51, 0x10);
        apu.write(NR12, 0xf0);
        apu.write(NR13, 0xe0);
        apu.write(NR14, 0x87);
        ticks(&mut apu, 1037);
        apu.drain_samples(usize::MAX);
        let mut bytes = vec![0; Apu::STATE_BYTES];
        apu.save(&mut Writer::new(&mut bytes));
        let mut restored = powered();
        restored.load(&mut Reader::new(&bytes)).unwrap();
        for a in [&mut apu, &mut restored] {
            a.tick(DOTS_PER_SAMPLE * 64);
        }
        let samples = apu.drain_samples(64);
        assert!(samples.iter().any(|[l, r]| l != r));
        assert_eq!(restored.drain_samples(64), samples);
    }

    #[test]
    fn the_full_pending_queue_round_trips_in_order() {
        let mut apu = powered();
        apu.write(NR51, 0x10);
        apu.write(NR12, 0xF0);
        apu.write(NR14, 0x80);
        apu.tick(DOTS_PER_SAMPLE * (MAX_QUEUED_SAMPLES as u32 + 100));
        assert_eq!(apu.samples.len(), MAX_QUEUED_SAMPLES);
        let mut bytes = vec![0; Apu::STATE_BYTES];
        apu.save(&mut Writer::new(&mut bytes));
        let mut restored = powered();
        restored.load(&mut Reader::new(&bytes)).unwrap();
        assert_eq!(restored.samples, apu.samples);

        // Reusing a host buffer must not leak older queued samples.
        apu.drain_samples(usize::MAX);
        apu.save(&mut Writer::new(&mut bytes));
        let mut fresh = vec![0; Apu::STATE_BYTES];
        apu.save(&mut Writer::new(&mut fresh));
        assert_eq!(bytes, fresh);
        restored.load(&mut Reader::new(&bytes)).unwrap();
        assert!(restored.samples.is_empty());
    }

    #[test]
    fn an_oversized_pending_queue_is_rejected() {
        let mut bytes = vec![0; Apu::STATE_BYTES];
        powered().save(&mut Writer::new(&mut bytes));
        let count = Apu::STATE_BYTES - Apu::QUEUE_BYTES - u16::SIZE;
        bytes[count..count + u16::SIZE]
            .copy_from_slice(&(MAX_QUEUED_SAMPLES as u16 + 1).to_le_bytes());
        assert_eq!(
            powered().load(&mut Reader::new(&bytes)),
            Err(StateError::Corrupt)
        );
    }

    #[test]
    fn corrupt_tick_clock_is_rejected() {
        let mut invalid = powered();
        invalid.now = u64::MAX;
        let mut bytes = vec![0; Apu::STATE_BYTES];
        invalid.save(&mut Writer::new(&mut bytes));
        assert_eq!(
            powered().load(&mut Reader::new(&bytes)),
            Err(StateError::Corrupt)
        );
    }

    #[test]
    fn a_state_loads_with_an_envelope_timer_of_nine() {
        let mut apu = powered();
        apu.write(NR12, 0xF8); // period 8
        steps(&mut apu, 7); // step 6
        apu.write(NR14, 0xC0);
        assert_eq!(apu.square1.envelope_timer, 9);
        let mut bytes = vec![0u8; Apu::STATE_BYTES];
        apu.save(&mut Writer::new(&mut bytes));
        Apu::new(Model::Dmg).load(&mut Reader::new(&bytes)).unwrap();
    }

    #[test]
    fn corrupt_timers_are_rejected() {
        // Section offsets: registers 0x00..0x30, power, model, now (8),
        // step, ticks_to_step, then the first pulse's length and frequency;
        // the first pulse's period timer follows its envelope timer, the
        // wave's its sample buffer, the noise's its LFSR.
        for (offsets, byte) in [
            (&[0x3A][..], 8),
            (&[0x3B, 0x3C][..], 0),
            (&[0x46, 0x47, 0x48, 0x49][..], 0),
            (&[0x6B, 0x6C, 0x6D, 0x6E][..], 0),
            (&[0x7D, 0x7E, 0x7F, 0x80][..], 0),
            (&[0x45][..], 10),
        ] {
            let mut apu = powered();
            apu.write(NR12, 0xF0);
            apu.write(NR14, 0xC0);
            apu.tick(1000);
            let mut bytes = vec![0u8; Apu::STATE_BYTES];
            apu.save(&mut Writer::new(&mut bytes));
            for offset in offsets {
                bytes[*offset] = byte;
            }
            let result = Apu::new(Model::Dmg).load(&mut Reader::new(&bytes));
            assert_eq!(result, Err(StateError::Corrupt), "bytes {offsets:?}");
        }
    }
}
