use retroflux_gb::GameBoy;
use retroflux_gb::ppu::DMG_SHADES;
use retroflux_sdk::{Content, Step};
use retroflux_test_host::TestHost;

type Host = TestHost<GameBoy>;

/// A 32 KiB ROM-only cartridge with a valid header, filled with `fill`.
fn rom(fill: u8) -> Vec<u8> {
    let mut rom = vec![fill; 32768];
    fix_header_checksum(&mut rom);
    rom
}

fn fix_header_checksum(rom: &mut [u8]) {
    rom[0x14D] = rom[0x134..=0x14C]
        .iter()
        .fold(0u8, |acc, byte| acc.wrapping_sub(*byte).wrapping_sub(1));
}

fn load() -> Host {
    Host::load(Content::Bytes(&rom(0))).unwrap()
}

#[test]
fn rejects_absent_empty_truncated_and_oversized_content() {
    assert!(Host::load(Content::None).is_err());
    for size in [0, 0x147, 32767, 32769] {
        assert!(Host::load(Content::Bytes(&vec![0; size])).is_err());
    }
}

#[test]
fn rejects_unsupported_mappers_rom_sizes_and_bad_checksums() {
    // MBC4 (never released), a 8 MiB ROM size, and a stale checksum.
    for (field, value) in [(0x147, 0x20), (0x148, 0x09), (0x14D, 0)] {
        let mut rom = rom(0);
        rom[field] = value;
        if field != 0x14D {
            fix_header_checksum(&mut rom);
        }
        assert!(
            Host::load(Content::Bytes(&rom)).is_err(),
            "{field:#x} = {value:#x}"
        );
    }
}

#[test]
fn presents_the_lightest_shade_and_fractional_rate_silence() {
    let mut host = load();
    assert_eq!(host.run_frames(8).unwrap(), Step::Continue);
    let [av] = host.av.changes() else {
        panic!("expected one AV configuration")
    };
    assert_eq!(av.frames_per_second, 4_194_304.0 / 70_224.0);
    assert_eq!(av.sample_rate_hz, 32_768.0);
    assert_eq!(host.video.presentations(), 8);
    let lcd = host.video.last_frame().unwrap();
    assert_eq!((lcd.width, lcd.height, lcd.pitch), (160, 144, 320));
    // Tiles are all zero and the palette's shade 0 is the lightest green.
    let lightest = DMG_SHADES[0].to_le_bytes();
    let (pixels, _) = lcd.data.as_chunks::<2>();
    assert!(pixels.iter().all(|pixel| *pixel == lightest));
    assert_eq!(host.audio.samples().len(), 4389);
    assert!(
        host.audio
            .samples()
            .iter()
            .all(|s| s.left == 0 && s.right == 0)
    );
}

#[test]
fn reset_restarts_audio_phase() {
    let mut host = load();
    host.run_frames(1).unwrap();
    assert_eq!(host.audio.samples().len(), 548);
    host.reset().unwrap();
    host.run_frames(1).unwrap();
    assert_eq!(host.audio.samples().len(), 2 * 548);
}
