//! Generated v0.1.0 (22183bd, SDK 75cb055) checkpoints. Hash the machine
//! image, RAM and RTC together, in that order, before and after continuation.

use retroflux_gb::{GameBoy, MODEL_OPTION, RTC_OPTION};
use retroflux_sdk::Content;
use retroflux_test_host::TestHost;

fn capture(host: &mut TestHost<GameBoy>, expected: &str) -> [Vec<u8>; 3] {
    let parts = [
        host.capture_state().unwrap(),
        host.save_ram().unwrap(),
        host.rtc().unwrap(),
    ];
    let mut hash = blake3::Hasher::new();
    for part in &parts {
        hash.update(part);
    }
    assert_eq!(hash.finalize().to_hex().as_str(), expected);
    parts
}

#[test]
fn release_checkpoints_resume_with_their_battery_and_clock() {
    for (kind, model, checkpoint, continued) in [
        (
            0x10,
            "DMG",
            "5afd8ab608e2f14e323252a12b4200a46803d7a9ee06446017446f11ea47cc7e",
            "0dc009127fbc79d704fbc4745b72c9cd6ddb5fe3939dfda7b0571c71e6d12045",
        ),
        (
            0xfe,
            "CGB",
            "2a16f06962bd6e556159355f0e9be8aa756ce9f0b05e86b5f72421422461bd04",
            "cb751de41786dde9969e2d176b87a0a572708de7aa13618b9e55705dba978ac8",
        ),
    ] {
        let mut rom = vec![0u8; 32768];
        let program = [
            0x3e, 0x0a, 0xea, 0, 0, // enable RAM
            0x21, 0, 0xa0, // HL = battery RAM
            0x34, 0x7e, 0xe0, 0x42, 0x18, 0xfa, // increment, scroll, repeat
        ];
        rom[0x100..0x100 + program.len()].copy_from_slice(&program);
        rom[0x147] = kind;
        rom[0x149] = 2;
        rom[0x14d] = 0u8.wrapping_sub(27).wrapping_sub(kind);
        let load = || {
            let mut host = TestHost::<GameBoy>::load(Content::Bytes(&rom)).unwrap();
            host.session().set_option(MODEL_OPTION, model).unwrap();
            host.session().set_option(RTC_OPTION, "Emulated").unwrap();
            host
        };
        let mut producer = load();
        producer.run_frames(3).unwrap();
        let [state, ram, rtc] = capture(&mut producer, checkpoint);
        let mut resumed = load();
        resumed.restore_save_ram(&ram).unwrap();
        resumed.restore_rtc(&rtc).unwrap();
        resumed.restore_state(&state).unwrap();
        capture(&mut resumed, checkpoint);
        resumed.run_frames(2).unwrap();
        capture(&mut resumed, continued);
    }
}
