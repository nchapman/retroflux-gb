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
    // A host draining the first 100 pairs should see the same remaining
    // audio as a late host that lets those pairs overflow.
    let mut timely = apu.clone();
    timely.tick(DOTS_PER_SAMPLE * 100);
    let first = timely.drain_samples(100);
    timely.tick(DOTS_PER_SAMPLE * MAX_QUEUED_SAMPLES as u32);
    let expected = timely.drain_samples(usize::MAX);
    assert_ne!(first, expected[..100]);

    apu.tick(DOTS_PER_SAMPLE * (MAX_QUEUED_SAMPLES as u32 + 100));
    let (head, tail) = apu.flush_and_slices();
    assert!(head.iter().chain(tail).eq(&expected));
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
fn unused_pcm_slots_are_ignored_on_load_and_zeroed_on_save() {
    let mut apu = powered();
    apu.samples.push_latest([-2, 0x1234]);
    let mut bytes = vec![0xff; Apu::STATE_BYTES];
    apu.save(&mut Writer::new(&mut bytes));
    let count = Apu::STATE_BYTES - Apu::QUEUE_BYTES - u16::SIZE;
    let (header, padding) = bytes[count..].split_at_mut(6);
    assert_eq!(header, [1, 0, 0xfe, 0xff, 0x34, 0x12]);
    assert!(padding.iter().all(|&b| b == 0));

    padding.fill(0xaa);
    let mut restored = powered();
    restored.load(&mut Reader::new(&bytes)).unwrap();
    assert_eq!(restored.samples, apu.samples);
    restored.save(&mut Writer::new(&mut bytes));
    assert!(bytes[count + 6..].iter().all(|&b| b == 0));
}

#[test]
fn an_oversized_pending_queue_is_rejected() {
    let mut bytes = vec![0; Apu::STATE_BYTES];
    powered().save(&mut Writer::new(&mut bytes));
    let count = Apu::STATE_BYTES - Apu::QUEUE_BYTES - u16::SIZE;
    bytes[count..count + u16::SIZE].copy_from_slice(&(MAX_QUEUED_SAMPLES as u16 + 1).to_le_bytes());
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

#[test]
fn envelope_trigger_samples_the_skip_window_two_ticks_ahead() {
    // The window spans the last two ticks of step 5 through step 6
    // except its last two ticks. The clock itself stays on step 7.
    for (before_clock, expected) in [(4099, 7), (4098, 8), (3, 8), (2, 7), (1, 7)] {
        let mut apu = powered();
        ticks(&mut apu, 8 * u32::from(STEP_TICKS) - before_clock);
        for (envelope, trigger) in [(NR12, NR14), (NR22, NR24), (NR42, NR44)] {
            apu.write(envelope, 0x81);
            apu.write(trigger, 0x80);
        }
        ticks(&mut apu, before_clock);
        assert_eq!(apu.square1.volume, expected, "{before_clock} ticks before");
        assert_eq!(apu.square2.volume, expected, "{before_clock} ticks before");
        assert_eq!(apu.noise.volume, expected, "{before_clock} ticks before");
    }
}

#[test]
fn writing_nr44_after_length_expiry_keeps_the_nr43_clock_running() {
    let mut apu = powered();
    apu.write(NR41, 63);
    apu.write(NR42, 0xf0);
    apu.write(NR44, 0xc0);
    steps(&mut apu, 1);
    assert_eq!(apu.status(), 0);

    // NR43 clocks the LFSR even though the channel has expired. A
    // non-triggering length write is not another length expiry.
    apu.write(NR43, 0x11);
    ticks(&mut apu, 10);
    apu.write(NR44, 0x40);
    ticks(&mut apu, 14 * 16 - 10);
    assert_eq!(apu.status(), 0);
    assert_eq!(apu.mix(), (7680, 7680));
}

#[test]
fn a_low_envelope_edge_stops_an_expired_noise_shifter_after_its_due_shift() {
    let mut apu = powered();
    apu.write(NR41, 63);
    apu.write(NR42, 0x21);
    apu.write(NR44, 0xc0);
    steps(&mut apu, 1);
    assert_eq!(apu.status(), 0);

    // The envelope continues after length expiry. Restart the shifter
    // one period before step 7 takes the volume from two to one.
    apu.tick(7 * STEP - 8);
    apu.write(NR43, 0);
    ticks(&mut apu, 8);
    assert_eq!(apu.noise.volume, 1);
    assert_eq!(apu.noise.lfsr, 0x1fff);
}
