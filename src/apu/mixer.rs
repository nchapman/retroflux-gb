//! Full DAC mix at the start of a playback span and after sequencer changes.
//! Adapted from Gambatte sound.cpp and sound/channel*.cpp.
//! Copyright (C) 2007–2008 Sindre Aamås (sinamas), GPL-2.0-only.

use super::*;

impl Apu {
    /// The channel's digital output, 0-15, before the terminal volume.
    #[cfg(test)]
    pub(super) fn digital(&self, channel: Channel) -> u8 {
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
    pub(super) fn mix(&self) -> (i16, i16) {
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
