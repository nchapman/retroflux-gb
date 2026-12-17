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

const TAPS: usize = 32;
pub(super) const PHASES: u64 = BANK.len() as u64;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Sinc {
    last: [i16; 2],
    tail: [[i32; 2]; TAPS],
    sum: [i32; 2],
}

impl Sinc {
    #[cfg(feature = "stats")]
    pub(super) fn last_input(&self) -> [i16; 2] {
        self.last
    }

    /// The reference makes ceil(ticks / 64) samples available. At tick
    /// zero (and every 64 ticks thereafter) emit the previous interval
    /// *before* applying this tick's change to the next 32 outputs.
    pub fn push(&mut self, tick: u64, input: [i16; 2]) -> Option<[i16; 2]> {
        let phase = (tick % PHASES) as usize;
        let output = (phase == 0).then(|| self.emit());
        if input != self.last {
            let [l, r] = input;
            let dl = i32::from(l) - i32::from(self.last[0]);
            let dr = i32::from(r) - i32::from(self.last[1]);
            let response = &BANK[BANK.len() - 1 - phase];
            for (pair, &tap) in self.tail.iter_mut().zip(response) {
                // Match the 32-bit accumulation even for extreme edges.
                pair[0] = pair[0].wrapping_add(dl * i32::from(tap));
                pair[1] = pair[1].wrapping_add(dr * i32::from(tap));
            }
            self.last = input;
        }
        output
    }

    fn emit(&mut self) -> [i16; 2] {
        let [left, right] = self.tail[0];
        self.tail.copy_within(1.., 0);
        self.tail[TAPS - 1] = [0; 2];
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
        for pair in std::iter::once(&self.sum).chain(&self.tail) {
            writer.put(pair[0]);
            writer.put(pair[1]);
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
                .any(|&s| i16::try_from((i64::from(s) + 0x4000) >> 15).is_err())
        {
            return Err(StateError::Corrupt);
        }
        for pair in &mut self.tail {
            *pair = [reader.get()?, reader.get()?];
            // Integer taps preserve the DAC scale even across wrapping sums.
            if pair.iter().any(|v| v % 64 != 0) {
                return Err(StateError::Corrupt);
            }
        }
        Ok(())
    }
}

/// Integrate the filtered changes with a 1/512 leak to remove DC.
/// On clipping, clamp the integrator itself as well as the output.
fn integrate(sum: &mut i32, delta: i32) -> i16 {
    let next = i64::from(*sum) + i64::from(delta >> 1) - i64::from(*sum >> 9);
    let quant = (next + 0x4000) >> 15;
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
        invalid.tail[TAPS - 1][1] = 1;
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
