//! The SDK supplies battery cells but no clock callback. Sample host time
//! here, never in the mapper or the deterministic instruction runner.

use crate::cartridge::Cartridge;
use retroflux_sdk::CoreError;
use std::time::{SystemTime, UNIX_EPOCH};

pub(super) fn unix_seconds() -> Result<u64, CoreError> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}

// Real-time saves reuse the four-byte dot phase for Unix seconds. Tag
// them in formerly cleared bits, so a legacy phase is never an epoch.
// MBC3 has a spare byte; HuC3 uses only three bits of its command byte.
const REAL_TIME: u8 = 0x80;
struct Layout {
    phase: usize,
    tag: usize,
    shift: u32,
}

fn layout(bytes: &[u8]) -> Option<Layout> {
    match bytes.len() {
        16 => Some(Layout {
            phase: 10,
            tag: 15,
            shift: 0,
        }),
        264 => Some(Layout {
            phase: 257,
            tag: 261,
            shift: 3,
        }),
        _ => None,
    }
}

pub(super) fn stamp(bytes: &mut [u8], now: u64) {
    let Some(layout) = layout(bytes) else { return };
    bytes[layout.phase..layout.phase + 4].copy_from_slice(&(now as u32).to_le_bytes());
    bytes[layout.tag] |= REAL_TIME | (((now >> 32) as u8) << layout.shift);
}

fn take_timestamp(bytes: &mut [u8]) -> Option<u64> {
    let layout = layout(bytes)?;
    let tag = bytes[layout.tag];
    if tag & REAL_TIME == 0 {
        return None;
    }
    let phase = &mut bytes[layout.phase..layout.phase + 4];
    let low = u32::from_le_bytes(phase.try_into().ok()?);
    phase.fill(0);
    bytes[layout.tag] &= (1 << layout.shift) - 1;
    let high = (tag & !REAL_TIME) >> layout.shift;
    Some((u64::from(high) << 32) | u64::from(low))
}

pub(super) fn restore(cart: &mut Cartridge, bytes: &mut [u8], now: Option<u64>) {
    let saved = take_timestamp(bytes);
    // A recognized timestamp is not enough: the register file must
    // also belong to the active mapper before we apply elapsed time.
    if !cart.restore_clock(bytes) {
        return;
    }
    // Fresh and legacy saves start from the supplied registers. Switching
    // to emulated time discards the anchor without applying offline time.
    let Some((now, saved)) = now.zip(saved) else {
        return;
    };
    // A host clock correction must not rewind the cartridge. The next
    // successful frame publishes the new anchor, even when halted.
    let seconds = now.saturating_sub(saved);
    if let Some(rtc) = cart.rtc_mut() {
        rtc.advance_seconds(seconds);
    } else if let Some(huc3) = cart.huc3_mut() {
        huc3.advance_seconds(seconds);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cartridge(kind: u8) -> Cartridge {
        let mut rom = [0; 0x8000];
        rom[0x147] = kind;
        rom[0x14d] = 0u8.wrapping_sub(25).wrapping_sub(kind);
        Cartridge::parse(&rom).unwrap()
    }

    #[test]
    fn legacy_phase_is_not_a_timestamp_and_switching_modes_keeps_registers() {
        for kind in [0x10, 0xfe] {
            let mut cart = cartridge(kind);
            let mut legacy = cart.clock_bytes().unwrap();
            let layout = layout(&legacy).unwrap();
            legacy[layout.phase] = 42;
            if kind == 0xfe {
                legacy[layout.tag] = 7;
            }
            let now = (1 << 33) + 123;
            restore(&mut cart, &mut legacy, Some(now));
            assert_eq!(cart.clock_bytes().unwrap(), legacy);
            let mut wall = legacy.clone();
            stamp(&mut wall, now);
            assert_eq!(take_timestamp(&mut wall.clone()), Some(now));
            restore(&mut cart, &mut wall, None);
            legacy[layout.phase] = 0;
            assert_eq!(cart.clock_bytes().unwrap(), legacy);
        }
    }

    #[test]
    fn advancing_depends_on_elapsed_seconds_not_frames_or_clock_reversals() {
        for kind in [0x10, 0xfe] {
            let mut cart = cartridge(kind);
            let mut saved = cart.clock_bytes().unwrap();
            for (previous, now, expected) in
                [(100, 100, 0), (100, 99, 0), (99, 112, 13), (112, 112, 13)]
            {
                stamp(&mut saved, previous);
                restore(&mut cart, &mut saved, Some(now));
                saved = cart.clock_bytes().unwrap();
                let seconds = if kind == 0xfe { 256 } else { 0 };
                assert_eq!(saved[seconds], expected);
            }
        }
    }

    #[test]
    fn mbc3_offline_rollover_preserves_the_read_window_across_restarts() {
        let mut saved = [0; 16];
        saved[0] = 59;
        saved[5] = 59;
        saved[14] = 1; // already latched
        let anchor = u64::from(u32::MAX);
        stamp(&mut saved, anchor);
        let mut cart = cartridge(0x10);
        restore(&mut cart, &mut saved, Some(anchor + 2));
        assert_eq!(&cart.clock_bytes().unwrap()[..2], &[1, 1]);

        // Editing minutes must not expose the new live seconds.
        cart.write_rom(0, 0x0a);
        cart.write_rom(0x4000, 9);
        cart.write_ram(0xa000, 42);
        let mut published = cart.clock_bytes().unwrap();
        stamp(&mut published, anchor + 2);
        let mut resumed = cartridge(0x10);
        restore(&mut resumed, &mut published, Some(anchor + 2));
        resumed.write_rom(0, 0x0a);
        resumed.write_rom(0x4000, 9);
        assert_eq!(resumed.read_ram(0xa000), 42);
        resumed.write_rom(0x4000, 8);
        resumed.write_rom(0x6000, 1);
        assert_eq!(resumed.read_ram(0xa000), 59, "repeated 1 is not a latch");
        resumed.write_rom(0x6000, 0);
        resumed.write_rom(0x6000, 1);
        assert_eq!(resumed.read_ram(0xa000), 1, "elapsed time applied once");
    }

    #[test]
    fn a_timestamp_for_the_other_clock_cannot_advance_the_live_mapper() {
        for (kind, other) in [(0x10, 0xfe), (0xfe, 0x10)] {
            let mut cart = cartridge(kind);
            let original = cart.clock_bytes();
            let mut foreign = cartridge(other).clock_bytes().unwrap();
            stamp(&mut foreign, 1);
            restore(&mut cart, &mut foreign, Some(91));
            assert_eq!(cart.clock_bytes(), original);
        }
    }
}
