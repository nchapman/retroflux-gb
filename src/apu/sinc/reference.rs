//! Independent checks against Gambatte c29be25's blipper.c (Hans-Kristian
//! Arntzen, MIT; see the notice in sinc.rs). Use absolute output indices,
//! not the streaming implementation's phase reversal and sliding windows.

use super::{BANK, Reader, Sinc, Writer};

#[test]
fn bank_matches_pinned_blipper_filter_bank_header() {
    // BLAKE3 of the upstream initializer's 2048 signed words in LE order.
    let mut hash = blake3::Hasher::new();
    for tap in BANK.as_flattened() {
        hash.update(&tap.to_le_bytes());
    }
    assert_eq!(
        hash.finalize().to_hex().as_str(),
        "ba96d6750c742702024eccbf1b3c8fa61fe7b48f55fdd9732255a393f10f4bc6"
    );
}

// Compute a whole channel independently. Blipper counts the changed tick
// itself, then measures the distance to the next output to select a row.
fn deposit(buffer: &mut [[i64; 2]], tick: usize, before: [i16; 2], after: [i16; 2]) {
    let clocks = tick + 1;
    let target = clocks.div_ceil(64);
    for side in 0..2 {
        let change = i64::from(after[side]) - i64::from(before[side]);
        for (i, &tap) in BANK[target * 64 - clocks].iter().enumerate() {
            buffer[target + i][side] += change * i64::from(tap);
        }
    }
}

fn read(sum: &mut i64, accumulated: i64) -> i16 {
    // Narrow the wide convolution once, equivalent to modulo-2^32 deposits.
    *sum += i64::from(accumulated as i32).div_euclid(2) - sum.div_euclid(512);
    let pcm = (*sum + 16384).div_euclid(32768);
    if let Ok(sample) = i16::try_from(pcm) {
        return sample;
    }
    let rail = if pcm < 0 { i16::MIN } else { i16::MAX };
    *sum = i64::from(rail) * 32768;
    rail
}

fn check(events: &[(usize, [i16; 2])], initial: [i32; 2], outputs: usize) -> Vec<[i16; 2]> {
    let mut buffer = vec![[0; 2]; outputs + 32];
    let mut sums = initial.map(i64::from);
    let mut sinc = Sinc {
        sum: initial,
        ..Sinc::default()
    };
    let mut resumed = sinc.clone();
    let mut samples = Vec::new();
    let mut input = [0; 2];
    let mut changes = events.iter().copied().peekable();
    for tick in 0..outputs * 64 {
        let change = changes.next_if(|&(when, _)| when == tick);
        if let Some((_, next)) = change {
            deposit(&mut buffer, tick, input, next);
            input = next;
        }
        let actual = sinc.push(tick as u64, input);
        if tick % 64 == 0 {
            let delta = buffer[tick / 64];
            let expected = std::array::from_fn(|side| read(&mut sums[side], delta[side]));
            assert_eq!(actual, Some(expected), "tick {tick}, {events:?}");
            assert_eq!(sinc.sum.map(i64::from), sums, "feedback at tick {tick}");
            assert_eq!(resumed.push(tick as u64, input), Some(expected));
            assert_eq!(resumed.sum, sinc.sum);
            samples.push(expected);
        } else {
            assert_eq!(actual, None);
            if change.is_some() {
                resumed.push_mid_sample(tick % 64, input);
            }
        }
        if change.is_some() {
            // Compare before rounding can hide a one-tap error, then resume
            // from the serialized logical window at the same external clock.
            for i in 0..32 {
                let j = sinc.head + i;
                assert_eq!(
                    [sinc.tail_l[j], sinc.tail_r[j]],
                    buffer[samples.len() + i].map(|v| v as i32),
                    "deposit at tick {tick}, tap {i}"
                );
            }
            assert_eq!(resumed, sinc, "mid-sample path at tick {tick}");
            let mut bytes = [0; Sinc::STATE_BYTES];
            sinc.save(&mut Writer::new(&mut bytes));
            resumed = Sinc::default();
            resumed.load(&mut Reader::new(&bytes)).unwrap();
            assert_eq!(resumed, sinc, "restored window at tick {tick}");
        }
    }
    assert!(changes.next().is_none());
    samples
}

#[test]
fn signed_stereo_impulses_at_every_phase() {
    for phase in 0..64 {
        for level in [-30720, 30720] {
            for pair in [[level, 0], [0, level], [level; 2], [level, -level]] {
                check(&[(phase, pair), (phase + 1, [0; 2])], [0; 2], 66);
            }
        }
    }
}

#[test]
fn sustained_dc_leaks_to_silence_on_both_sides() {
    let samples = check(&[(0, [30720, -30720])], [0; 2], 6400);
    assert!(samples[32][0] > 0 && samples[32][1] < 0);
    assert_eq!(samples.last(), Some(&[0; 2]));
}

#[test]
fn clipping_recovers_across_overlapping_tails() {
    let rails = [i16::MAX, i16::MIN];
    let events = [
        (17, [30720, -30720]),
        (20 * 64, [-30720, 30720]),
        (22 * 64 + 63, [0; 2]),
    ];
    let samples = check(&events, rails.map(|v| i32::from(v) << 15), 96);
    assert!(samples.contains(&rails));
    assert_ne!(samples.last(), Some(&rails));
}
