//! Streaming stereo translation of Gambatte's libgambatte/libretro/blipper.c
//! (c29be25df4e65241cb91830f138e2ef93a4cbdbd), fixed 64:1 ratio.
/*
 * Copyright (C) 2013 - Hans-Kristian Arntzen
 *
 * Permission is hereby granted, free of charge,
 * to any person obtaining a copy of this software and
 * associated documentation files (the "Software"),
 * to deal in the Software without restriction,
 * including without limitation the rights to
 * use, copy, modify, merge, publish, distribute, sublicense,
 * and/or sell copies of the Software,
 * and to permit persons to whom the Software is furnished to do so,
 * subject to the following conditions:
 *
 * The above copyright notice and this permission notice shall be included
 * in all copies or substantial portions of the Software.
 *
 * THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND,
 * EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF
 * MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT.
 * IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM,
 * DAMAGES OR OTHER LIABILITY,
 * WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
 * OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS
 * IN THE SOFTWARE.
 */

mod bank;

use crate::state::{Reader, StateError, StateValue, Writer};
use bank::BANK;
use retroflux_dsp::{round_shift, wrapping_round_shift};

const TAPS: usize = 32;
pub(super) const PHASES: u64 = BANK.len() as u64;

/// Each change in DAC input contributes to the next `TAPS` output samples.
/// Keep that window contiguous by sliding through double-sized buffers and
/// compacting after `TAPS` emissions. Only the live window affects future
/// output, so equality and snapshots ignore its physical offset.
#[derive(Clone, Debug, Eq)]
pub(super) struct Sinc {
    last: [i16; 2],
    tail_l: [i32; TAPS * 2],
    tail_r: [i32; TAPS * 2],
    head: usize,
    sum: [i32; 2],
}

impl Default for Sinc {
    fn default() -> Self {
        Self {
            last: [0; 2],
            tail_l: [0; TAPS * 2],
            tail_r: [0; TAPS * 2],
            head: 0,
            sum: [0; 2],
        }
    }
}

impl PartialEq for Sinc {
    fn eq(&self, other: &Self) -> bool {
        self.last == other.last
            && self.sum == other.sum
            && self.tail_l[self.head..self.head + TAPS]
                == other.tail_l[other.head..other.head + TAPS]
            && self.tail_r[self.head..self.head + TAPS]
                == other.tail_r[other.head..other.head + TAPS]
    }
}

#[inline(always)]
fn accumulate_channel(tail: &mut [i32], delta: i32, response: &[i16; TAPS]) {
    let dst: &mut [i32; TAPS] = tail
        .first_chunk_mut()
        .expect("sinc tail has room for a full impulse");
    for i in 0..TAPS {
        dst[i] = dst[i].wrapping_add(delta * i32::from(response[i]));
    }
}

#[inline(always)]
fn accumulate_mono(tail_l: &mut [i32], tail_r: &mut [i32], delta: i32, response: &[i16; TAPS]) {
    let dl: &mut [i32; TAPS] = tail_l
        .first_chunk_mut()
        .expect("sinc tail has room for a full impulse");
    let dr: &mut [i32; TAPS] = tail_r
        .first_chunk_mut()
        .expect("sinc tail has room for a full impulse");
    for i in 0..TAPS {
        let prod = delta * i32::from(response[i]);
        dl[i] = dl[i].wrapping_add(prod);
        dr[i] = dr[i].wrapping_add(prod);
    }
}

impl Sinc {
    #[cfg(feature = "stats")]
    pub(super) fn last_input(&self) -> [i16; 2] {
        self.last
    }

    /// The reference makes ceil(ticks / 64) samples available. At tick
    /// zero (and every 64 ticks thereafter) emit the previous interval
    /// *before* applying this tick's change to the next 32 outputs.
    #[inline]
    pub fn push(&mut self, tick: u64, input: [i16; 2]) -> Option<[i16; 2]> {
        let phase = (tick & (PHASES - 1)) as usize;
        let output = (phase == 0).then(|| self.emit());
        if input != self.last {
            self.apply_delta(phase, input);
        }
        output
    }

    /// Apply a mix change strictly between sample boundaries (`phase != 0`).
    #[inline]
    pub fn push_mid_sample(&mut self, phase: usize, input: [i16; 2]) {
        debug_assert!(phase != 0 && phase < BANK.len());
        if input != self.last {
            self.apply_delta(phase, input);
        }
    }

    #[inline]
    fn apply_delta(&mut self, phase: usize, input: [i16; 2]) {
        let [l, r] = input;
        let dl = i32::from(l) - i32::from(self.last[0]);
        let dr = i32::from(r) - i32::from(self.last[1]);
        let response = &BANK[BANK.len() - 1 - phase];
        let h = self.head;
        if dl == dr {
            accumulate_mono(&mut self.tail_l[h..], &mut self.tail_r[h..], dl, response);
        } else {
            if dl != 0 {
                accumulate_channel(&mut self.tail_l[h..], dl, response);
            }
            if dr != 0 {
                accumulate_channel(&mut self.tail_r[h..], dr, response);
            }
        }
        self.last = input;
    }

    #[inline]
    fn emit(&mut self) -> [i16; 2] {
        let left = self.tail_l[self.head];
        let right = self.tail_r[self.head];
        self.head += 1;
        if self.head == TAPS {
            self.tail_l.copy_within(TAPS.., 0);
            self.tail_l[TAPS..].fill(0);
            self.tail_r.copy_within(TAPS.., 0);
            self.tail_r[TAPS..].fill(0);
            self.head = 0;
        }
        [
            integrate(&mut self.sum[0], left),
            integrate(&mut self.sum[1], right),
        ]
    }

    // Phase comes from the already serialized APU tick count.
    pub const STATE_BYTES: usize = 2 * i16::SIZE + (TAPS + 1) * 2 * i32::SIZE;

    pub fn save(&self, writer: &mut Writer<'_>) {
        for sample in self.last {
            writer.put(sample);
        }
        writer.put(self.sum[0]);
        writer.put(self.sum[1]);
        for i in 0..TAPS {
            writer.put(self.tail_l[self.head + i]);
            writer.put(self.tail_r[self.head + i]);
        }
    }

    pub fn load(&mut self, reader: &mut Reader<'_>) -> Result<(), StateError> {
        self.last = [reader.get()?, reader.get()?];
        self.sum = [reader.get()?, reader.get()?];
        if self
            .last
            .iter()
            .any(|&s| s.unsigned_abs() > 4 * 15 * 8 * 64 || s % 64 != 0)
            || self
                .sum
                .iter()
                .any(|&s| i16::try_from(round_shift::<15>(i64::from(s))).is_err())
        {
            return Err(StateError::Corrupt);
        }
        self.head = 0;
        self.tail_l[TAPS..].fill(0);
        self.tail_r[TAPS..].fill(0);
        for i in 0..TAPS {
            let l: i32 = reader.get()?;
            let r: i32 = reader.get()?;
            // Integer taps preserve the DAC scale even across wrapping sums.
            if l % 64 != 0 || r % 64 != 0 {
                return Err(StateError::Corrupt);
            }
            self.tail_l[i] = l;
            self.tail_r[i] = r;
        }
        Ok(())
    }
}

/// Integrate the filtered changes with a 1/512 leak to remove DC.
/// On clipping, clamp the integrator itself as well as the output.
fn integrate(sum: &mut i32, delta: i32) -> i16 {
    let next = i64::from(*sum) + i64::from(delta >> 1) - i64::from(*sum >> 9);
    // Three i32 terms leave ample headroom for the Q15 rounding bias.
    let quant = wrapping_round_shift::<15>(next);
    let sample = quant.clamp(i64::from(i16::MIN), i64::from(i16::MAX)) as i16;
    *sum = if i64::from(sample) == quant {
        next as i32
    } else {
        i32::from(sample) << 15
    };
    sample
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_steps_round_up_without_quantizing_feedback() {
        for (delta, expected) in [(-32832, -1), (-32768, 0), (32704, 0), (32768, 1)] {
            let mut sum = 0;
            assert_eq!(integrate(&mut sum, delta), expected);
            assert_eq!(sum, delta >> 1);
        }
    }

    #[test]
    fn clipping_limits_feedback_as_well_as_the_output() {
        for (limit, delta, next) in [(i16::MAX, i32::MAX, 32703), (i16::MIN, i32::MIN, -32704)] {
            let mut sum = i32::from(limit) << 15;
            assert_eq!(integrate(&mut sum, delta), limit);
            assert_eq!(integrate(&mut sum, 0), next);
        }
    }

    #[test]
    fn a_fractional_dac_increment_in_the_tail_is_rejected() {
        let mut bytes = [0; Sinc::STATE_BYTES];
        let mut invalid = Sinc::default();
        invalid.tail_r[TAPS - 1] = 1;
        invalid.save(&mut Writer::new(&mut bytes));
        assert_eq!(
            Sinc::default().load(&mut Reader::new(&bytes)),
            Err(StateError::Corrupt)
        );
    }

    #[test]
    fn impossible_dac_levels_and_integrator_history_are_rejected() {
        for (last, sum) in [
            ([1, 0], [0, 0]),
            ([0, i16::MIN], [0, 0]),
            ([0, 0], [i32::MAX, 0]),
            ([0, 0], [0, i32::MIN]),
        ] {
            let invalid = Sinc {
                last,
                sum,
                ..Sinc::default()
            };
            let mut bytes = [0; Sinc::STATE_BYTES];
            invalid.save(&mut Writer::new(&mut bytes));
            assert_eq!(
                Sinc::default().load(&mut Reader::new(&bytes)),
                Err(StateError::Corrupt)
            );
        }
    }
}

#[cfg(test)]
mod reference;
