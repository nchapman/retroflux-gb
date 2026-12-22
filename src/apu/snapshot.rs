//! Fixed-width channel, filter and pending sample state.
//! Adapted from Gambatte sound.cpp, sound/ and initstate.cpp.
//! Copyright (C) 2007–2008 Sindre Aamås (sinamas), GPL-2.0-only.

use super::*;

impl Apu {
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
    pub(super) const QUEUE_BYTES: usize = MAX_QUEUED_SAMPLES * Self::SAMPLE_BYTES;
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
        for &[left, right] in self.samples.iter() {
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
            self.samples.push_latest([reader.get()?, reader.get()?]);
        }
        reader.get_slice((MAX_QUEUED_SAMPLES - pending) * Self::SAMPLE_BYTES)?;
        Ok(())
    }
}
