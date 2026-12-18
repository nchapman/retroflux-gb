//! Oracle for advancement: retain the original two-dot clock, independent
//! of event selection, timer batching and deferred synchronization.

use super::*;

impl Apu {
    fn reference_tick(&mut self) {
        // A timer edge at the end of a tick changes the *next* mix.
        let (left, right) = self.mix();
        if let Some(sample) = self.sinc.push(self.now, [left, right]) {
            if self.samples.len() == MAX_QUEUED_SAMPLES {
                self.samples.pop_front();
            }
            self.samples.push_back(sample);
        }
        self.now += 1;
        // Channel3::update includes reads due on the length-expiry tick.
        if self.wave.enabled {
            self.reference_wave();
        }
        self.reference_pulses_and_noise();
        self.ticks_to_step -= 1;
        if self.ticks_to_step == 0 {
            self.ticks_to_step = STEP_TICKS;
            self.step = (self.step + 1) & 7;
            if self.power {
                self.sequencer_step();
            }
        }
        // SweepUnit schedules the calculation two ticks *after* the
        // length edge. A duty advance at that tick uses the old period.
        if self.power && self.ticks_to_step == STEP_TICKS - 2 && matches!(self.step, 2 | 6) {
            self.clock_sweep();
        }
    }

    fn reference_wave(&mut self) {
        self.wave.timer -= 1;
        if self.wave.timer == 0 {
            self.wave.timer = self.wave_period_ticks();
            self.wave.position = (self.wave.position + 1) & 0x1F;
            let byte = self.registers[WAVE_RAM.start + usize::from(self.wave.position >> 1)];
            self.wave.sample_buffer = byte;
            self.wave.last_read = self.now;
        }
    }

    fn reference_pulses_and_noise(&mut self) {
        for pulse in [&mut self.square1, &mut self.square2] {
            if pulse.running {
                pulse.timer -= 1;
                if pulse.timer == 0 {
                    pulse.timer = Self::pulse_period_ticks(pulse.frequency);
                    pulse.duty_position = (pulse.duty_position + 1) & 7;
                    pulse.high =
                        DUTY[usize::from(pulse.duty & 3)][usize::from(pulse.duty_position)] != 0;
                }
            }
        }
        self.noise.timer -= 1;
        if self.noise.timer == 0 {
            self.noise.timer = Self::noise_period_ticks(self.registers[NR43]);
            if self.noise.clocked {
                self.noise.shift(self.registers[NR43]);
            }
        }
    }
}

fn snapshot(apu: &Apu) -> Vec<u8> {
    let mut bytes = vec![0; Apu::STATE_BYTES];
    apu.save(&mut Writer::new(&mut bytes));
    bytes
}

#[test]
fn deferred_io_and_restore_match_the_two_dot_clock() {
    for model in [Model::Dmg, Model::Cgb] {
        let mut reference = Apu::post_boot(model);
        let mut actual = reference.clone();
        // Include a one-tick wave period, short duty periods and a free-running
        // noise divider before the randomized writes start changing the mix.
        for apu in [&mut reference, &mut actual] {
            for (offset, value) in [
                (NR51, 0xff),
                (NR10, 0x19),
                (NR14, 0x83),
                (NR22, 0xc1),
                (NR23, 0xff),
                (NR24, 0x87),
                (WAVE_RAM.start, 0xab),
                (NR30, 0x80),
                (NR32, 0x20),
                (NR33, 0xff),
                (NR34, 0x87),
                (NR42, 0xf2),
                (NR43, 8),
                (NR44, 0x80),
            ] {
                apu.write(offset, value);
            }
        }
        let mut seed = 0x5eed_u32;
        for i in 0..512 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let ticks = match i % 16 {
                0 => 1,
                1 => 3,
                2 => 63,
                3 => 64,
                4 => 65,
                5 => u32::from(reference.ticks_to_step),
                6 => 2,
                7 => 32769,
                _ => seed % 8192,
            };
            for _ in 0..ticks {
                reference.reference_tick();
            }
            let dots = ticks * DOTS_PER_TICK;
            let chunk = DOTS_PER_TICK * (1 + (seed >> 16) % 257);
            for _ in 0..dots / chunk {
                actual.defer(Dots(chunk));
            }
            if i % 11 == 0 {
                actual.tick(dots % chunk);
            } else {
                actual.defer(Dots(dots % chunk));
            }
            let offset = (i * 17) % 0x30;
            for addr in [NR52, WAVE_RAM.start, WAVE_MIRROR.end - 1, offset] {
                assert_eq!(
                    actual.read(addr),
                    reference.read(addr),
                    "{model:?} {i} {addr:#x}"
                );
            }
            assert_eq!(actual.status(), reference.status());
            let bytes = snapshot(&actual);
            assert!(bytes == snapshot(&reference), "{model:?} step {i}");
            match i % 13 {
                0 => {
                    // Restoring replaces, rather than replays, pending time.
                    actual.defer(Dots(1024));
                    actual.load(&mut Reader::new(&bytes)).unwrap();
                    assert_eq!(actual, reference);
                }
                1 => {
                    let count = (seed % 500) as usize;
                    assert_eq!(actual.drain_samples(count), reference.drain_samples(count));
                }
                2 => actual.flush(),
                _ => {}
            }
            for apu in [&mut reference, &mut actual] {
                apu.write(offset, (seed >> 24) as u8);
            }
            assert_eq!(actual, reference, "{model:?} after write {i}");
        }
    }
}

#[test]
fn rejected_timer_state_cannot_stall_subsequent_advancement() {
    let mut actual = Apu::post_boot(Model::Dmg);
    actual.defer(Dots(40));
    let before = actual.clone();
    let mut invalid = Apu::post_boot(Model::Dmg);
    invalid.square1.timer = 0;
    assert_eq!(
        actual.load(&mut Reader::new(&snapshot(&invalid))),
        Err(StateError::Corrupt)
    );
    assert_eq!(actual, before);
    actual.flush();
}

#[test]
fn coincident_length_sample_and_sweep_edges_keep_their_order() {
    let mut reference = Apu::post_boot(Model::Dmg);
    reference.step = 1;
    reference.ticks_to_step = 8;
    reference.now = sinc::PHASES - 8;
    // Wave fetch and noise shift due on the length edge; duty reload due
    // on the delayed sweep calculation two ticks later.
    for (offset, value) in [
        (NR10, 0x19),
        (NR13, 0xfd),
        (NR14, 0x87),
        (NR30, 0x80),
        (NR31, 0xff),
        (NR33, 0xfb),
        (NR34, 0xc7),
        (NR41, 0x3f),
        (NR42, 0xf1),
        (NR43, 0),
        (NR44, 0xc0),
    ] {
        reference.write(offset, value);
    }
    let mut actual = reference.clone();
    for ticks in [8, 1, 1, 64] {
        for _ in 0..ticks {
            reference.reference_tick();
        }
        actual.defer(Dots(ticks * DOTS_PER_TICK));
        assert_eq!(actual.read(NR52), reference.read(NR52));
        actual.flush();
        assert_eq!(actual, reference);
    }
}

#[cfg(feature = "stats")]
#[test]
fn silent_timers_do_not_split_a_sample_into_multiple_mixes() {
    // The fastest duty clocks every two ticks even after its channel
    // stops. A muted wave can fetch a new sample on every tick.
    for (label, writes) in [
        (
            "disabled pulse",
            [(NR22, 0x51), (NR23, 0xff), (NR24, 0x87), (NR22, 0)],
        ),
        (
            "zero volume pulse",
            [(NR12, 0x09), (NR13, 0xff), (NR14, 0x87), (NR51, 0xff)],
        ),
        (
            "unrouted pulse",
            [(NR22, 0xf0), (NR23, 0xff), (NR24, 0x87), (NR51, 0xdd)],
        ),
        (
            "muted wave",
            [(NR30, 0x80), (NR32, 0), (NR33, 0xff), (NR34, 0x87)],
        ),
    ] {
        let mut apu = Apu::post_boot(Model::Dmg);
        apu.write(NR51, 0xff);
        for (register, value) in writes {
            apu.write(register, value);
        }
        apu.work = Some(Default::default());
        apu.tick(DOTS_PER_SAMPLE);
        assert_eq!(apu.work.unwrap().spans, 1, "{label}");
    }
}

fn compare_ticks(actual: &mut Apu, reference: &mut Apu, ticks: u32) {
    for _ in 0..ticks {
        reference.reference_tick();
    }
    actual.tick(ticks * DOTS_PER_TICK);
    assert_eq!(actual, reference);
}

#[test]
fn silent_duty_clocks_survive_frequency_writes_and_becoming_audible() {
    for (volume, routes) in [(0, 0xff), (0x09, 0xff), (0xf1, 0)] {
        let mut reference = Apu::post_boot(Model::Dmg);
        reference.write(NR51, routes);
        reference.write(NR22, volume);
        reference.write(NR23, 0xff);
        reference.write(NR24, 0x87);
        reference.step = 6;
        reference.ticks_to_step = 59;
        let mut actual = reference.clone();
        compare_ticks(&mut actual, &mut reference, 31);
        for apu in [&mut reference, &mut actual] {
            apu.write(NR21, 0x80); // duty write doesn't update the output latch
            apu.write(NR23, 0xfd); // new period starts at the next reload
        }
        for ticks in [28, 1, 69] {
            compare_ticks(&mut actual, &mut reference, ticks);
        }
        for apu in [&mut reference, &mut actual] {
            apu.write(NR51, 0x20); // left only
            if volume == 0 {
                apu.write(NR22, 0xf1);
                apu.write(NR24, 0x87);
            }
        }
        compare_ticks(&mut actual, &mut reference, 257);
    }
}

#[test]
fn muted_wave_preserves_the_last_fetch_and_ram_access_window() {
    for model in [Model::Dmg, Model::Cgb] {
        for (level, routes) in [(0, 0xff), (0x20, 0)] {
            let mut reference = Apu::post_boot(model);
            for i in 0..16 {
                reference.write(WAVE_RAM.start + i, (i * 13) as u8);
            }
            reference.write(NR51, routes);
            reference.write(NR30, 0x80);
            reference.write(NR32, level);
            reference.write(NR33, 0xfd);
            reference.write(NR34, 0x87); // first fetch at tick 6, then every 3
            let mut actual = reference.clone();
            for ticks in [107, 1, 1] {
                compare_ticks(&mut actual, &mut reference, ticks);
                assert_eq!(actual.read(WAVE_RAM.start), reference.read(WAVE_RAM.start));
            }
            for apu in [&mut reference, &mut actual] {
                apu.write(NR32, 0x20);
                apu.write(NR51, 0x04); // right only
            }
            compare_ticks(&mut actual, &mut reference, 257);
        }
    }
}

#[test]
fn wide_noise_batches_match_every_initial_register_and_shift_count() {
    let mut noise = Apu::post_boot(Model::Cgb).noise;
    for initial in 0..=0x7fff {
        noise.lfsr = initial;
        let mut reference = noise;
        let mut changes = 0;
        for count in 1..=16 {
            let before = reference.lfsr;
            reference.shift(0);
            changes |= u32::from((before ^ reference.lfsr) & 1) << (count - 1);
            let mut actual = noise;
            assert_eq!(actual.shift_many(0, count), changes);
            assert_eq!(actual.lfsr, reference.lfsr);
        }
    }
}

#[test]
fn fast_noise_transitions_match_the_two_dot_mix_at_sample_boundaries() {
    for width in [0, 8] {
        let mut reference = Apu::post_boot(Model::Cgb);
        reference.write(NR50, 0x37);
        reference.write(NR42, 0xf1);
        reference.write(NR43, width);
        reference.write(NR44, 0x80);
        let mut actual = reference.clone();
        for routes in [0x88, 0x80, 0x08, 0, 0x88] {
            actual.write(NR51, routes);
            reference.write(NR51, routes);
            for ticks in [64, 64, 63, 1, 257] {
                compare_ticks(&mut actual, &mut reference, ticks);
            }
        }
    }
}

#[test]
fn inaudible_noise_keeps_its_phase_until_routing_or_envelope_changes() {
    for width in [0, 8] {
        for volume in [0, 13] {
            let mut reference = Apu::post_boot(Model::Dmg);
            reference.write(NR51, if volume == 0 { 0xff } else { 0 });
            reference.write(NR42, (volume << 4) | 0x09);
            reference.write(NR43, width);
            reference.write(NR44, 0x80);
            reference.step = 6;
            reference.ticks_to_step = 59;
            let mut actual = reference.clone();
            for ticks in [58, 1, 5, 67, 257] {
                for _ in 0..ticks {
                    reference.reference_tick();
                }
                actual.tick(ticks * DOTS_PER_TICK);
                assert_eq!(actual, reference);
                if ticks == 1 {
                    assert_eq!(actual.noise.volume, volume + 1, "envelope edge");
                    actual.write(NR51, 0xff);
                    reference.write(NR51, 0xff);
                }
            }
        }
    }
}

#[test]
fn a_long_noise_timer_is_not_truncated_to_a_zero_span() {
    let mut reference = Apu::post_boot(Model::Cgb);
    reference.now = 1 << 32;
    reference.noise.clocked = true;
    reference.noise.timer = 1 << 32;
    let mut actual = Apu::new(Model::Cgb);
    actual
        .load(&mut Reader::new(&snapshot(&reference)))
        .unwrap();
    for _ in 0..65 {
        reference.reference_tick();
    }
    actual.tick(65 * DOTS_PER_TICK);
    assert_eq!(actual, reference);
}
