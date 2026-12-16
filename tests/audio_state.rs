use retroflux_gb::GameBoy;
use retroflux_sdk::Content;
use retroflux_test_host::TestHost;

#[test]
fn a_sample_completed_during_frame_overshoot_survives_restore() {
    // As in headless::sound_rom, trigger a 50% duty pulse on both terminals.
    let mut rom = vec![0u8; 32768];
    rom[0x14D] = 0xE7; // checksum of the all-zero header
    for (code, (register, value)) in rom[0x100..0x11E].as_chunks_mut::<5>().0.iter_mut().zip([
        (0x26, 0x80),
        (0x24, 0x77),
        (0x25, 0xFF),
        (0x11, 0x80),
        (0x12, 0xF0),
        (0x14, 0xC0),
    ]) {
        code.copy_from_slice(&[0x3E, value, 0xEA, register, 0xFF]);
    }
    // Four NOPs then CALL/RET/JP: frame three ends across a sample boundary.
    rom[0x11E..0x129].copy_from_slice(&[0, 0, 0, 0, 0xCD, 0x28, 1, 0xC3, 0x22, 1, 0xC9]);

    let mut host = TestHost::<GameBoy>::load(Content::Bytes(&rom)).unwrap();
    host.run_frames(3).unwrap();
    let state = host.capture_state().unwrap();
    let start = host.audio.samples().len();
    host.run_frames(1).unwrap();
    let expected = host.audio.samples()[start..].to_vec();
    assert!(expected.iter().any(|s| s.left != 0));

    host.restore_state(&state).unwrap();
    let start = host.audio.samples().len();
    host.run_frames(1).unwrap();
    let actual = &host.audio.samples()[start..];
    assert_eq!(actual.len(), expected.len());
    let differences = actual.iter().zip(&expected).filter(|(a, b)| a != b).count();
    assert_eq!(differences, 0, "different stereo pairs in frame four");
}
