//! Streaming candidate CPU bus observations. No instruction or event history.

use std::collections::BTreeMap;

use retroflux_sdk::{Content, CoreError, Emulator, Joypad};
use retroflux_trace::recording::{Replay, content_id};

use super::{Event, Kind, Probe};
use crate::{GameBoy, Model};

/// One bit in either mask means that value occurred at least once.
#[derive(Clone, Debug, Default)]
pub struct Access {
    /// Bus accesses, including repeated values.
    pub count: u64,
    /// Bit positions observed clear at least once.
    pub seen_zero: u8,
    /// Bit positions observed set at least once.
    pub seen_one: u8,
}

/// Data accesses at one logical CPU address, excluding opcode fetches.
#[derive(Clone, Debug, Default)]
pub struct Register {
    /// Values returned to the CPU.
    pub reads: Access,
    /// Values driven by the CPU, even if the device ignored the write.
    pub writes: Access,
}

/// Logical addresses, omitting registers without observations.
pub type Rows = BTreeMap<u16, Register>;

pub(super) fn observe(rows: &mut Rows, event: Event) {
    if !matches!(event.address, 0xff00..=0xff7f | 0xffff) {
        return;
    }
    let access = match event.kind {
        Kind::Read => &mut rows.entry(event.address).or_default().reads,
        Kind::Write => &mut rows.entry(event.address).or_default().writes,
        Kind::Fetch => return,
    };
    access.count += 1;
    access.seen_zero |= !event.data;
    access.seen_one |= event.data;
}

/// Start at power-on with the SDK defaults. Consume every frontend step,
/// including duplicate presentations, without retaining the movie or A/V.
///
/// # Errors
/// Rejects invalid or mismatched inputs, partial movies and RTC cartridges
/// (headless stepping cannot supply the SDK's real-time persistence).
pub fn replay(rom: &[u8], mut movie: Replay) -> Result<(Model, Rows), CoreError> {
    movie.check_content(content_id(Some(rom))?)?;
    if movie.frames == 0 || movie.remaining_frames() != movie.frames {
        return Err("expected a complete recording from step one".into());
    }
    let options: Vec<_> = GameBoy::OPTIONS
        .iter()
        .map(|o| (o.key, o.default))
        .collect();
    let mut gb = GameBoy::load_configured(Content::Bytes(rom), &options)?;
    if gb.bus.cartridge.has_clock() {
        return Err("real-time cartridge replay is unsupported".into());
    }
    gb.bus.probe = Some(Probe {
        registers: Some(Rows::new()),
        ..Probe::default()
    });
    for _ in 0..movie.frames {
        let frame = movie.read_frame()?;
        let pad = Joypad(u16::from_le_bytes([frame[0], frame[1]]));
        // Like SDK playback, poll before advance_frame decides whether to
        // duplicate. Keep RAM in the cartridge; no external saves or resets.
        let buttons = gb.bus.joypad.input.map(pad);
        gb.advance_frame(buttons);
        gb.bus.flush_audio_slices();
        gb.bus.clear_audio_samples();
        gb.bus.cartridge.take_motor_samples();
    }
    let model = gb.model();
    let rows = gb
        .bus
        .probe
        .and_then(|p| p.registers)
        .ok_or("register probe detached")?;
    Ok((model, rows))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folds_only_data_accesses_in_scope_without_buffering() {
        let mut probe = Probe {
            registers: Some(Rows::new()),
            ..Probe::default()
        };
        probe.fetch = true;
        probe.read(0, 0xff00, 0xff);
        for address in [0xfeff, 0xff80, 0xfffe] {
            probe.read(0, address, 0xff);
            probe.write(address, 0xff);
        }
        probe.read(0, 0xff00, 0x81);
        probe.read(0, 0xff00, 1);
        probe.write(0xff7f, 0);
        probe.write(0xffff, 0xff);
        assert!(probe.events.is_empty());
        let rows = probe.registers.unwrap();
        assert_eq!(
            rows.keys().copied().collect::<Vec<_>>(),
            [0xff00, 0xff7f, 0xffff]
        );
        let reads = &rows[&0xff00].reads;
        assert_eq!(
            (reads.count, reads.seen_zero, reads.seen_one),
            (2, 254, 129)
        );
        assert_eq!(rows[&0xff7f].writes.seen_zero, 255);
        assert_eq!(rows[&0xffff].writes.seen_one, 255);
    }
}
