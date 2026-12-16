use retroflux_gb::GameBoy;
use retroflux_sdk::{Content, Step};
use retroflux_test_host::TestHost;

type Host = TestHost<GameBoy>;

fn load() -> Host {
    Host::load(Content::Bytes(&[0; 32768])).unwrap()
}

#[test]
fn rejects_absent_empty_truncated_and_oversized_content() {
    assert!(Host::load(Content::None).is_err());
    for size in [0, 0x147, 32767, 32769] {
        assert!(Host::load(Content::Bytes(&vec![0; size])).is_err());
    }
}

#[test]
fn rejects_mapper_or_size_codes_outside_the_rom_only_subset() {
    for field in [0x147, 0x148, 0x149] {
        let mut rom = [0; 32768];
        rom[field] = 1;
        assert!(Host::load(Content::Bytes(&rom)).is_err(), "{field:#x}");
    }
}

#[test]
fn scaffold_presents_blank_lcd_and_fractional_rate_silence() {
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
    assert_eq!(lcd.data, &[0xff; 160 * 144 * 2]);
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
