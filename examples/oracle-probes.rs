//! Generate neutral-input cartridges for `mise run compare`. Gambatte supplies
//! the expected observations; the guests never decide whether a core passes.

use std::{env, fs, io, path::PathBuf};

fn cartridge(color: bool, battery: bool) -> Vec<u8> {
    let mut rom = vec![0u8; 32768];
    rom[0x100..0x103].copy_from_slice(&[0xc3, 0x50, 1]); // JP $0150
    if color {
        rom[0x143] = 0xc0;
    }
    if battery {
        rom[0x147] = 3; // MBC1 + RAM + battery
        rom[0x149] = 2; // 8 KiB
    }
    rom[0x14d] = rom[0x134..=0x14c]
        .iter()
        .fold(0u8, |sum, byte| sum.wrapping_sub(*byte).wrapping_sub(1));

    let mut code = Vec::new();
    let mut store = |address: u16, value| {
        let [lo, hi] = address.to_le_bytes();
        code.extend([0x3e, value, 0xea, lo, hi]); // LD A,n; LD (nn),A
    };
    if battery {
        store(0x0000, 0x0a);
    }
    // Tile zero: a striped row scrolled vertically once per VBlank.
    store(0xff40, 0);
    store(0x8000, 0x55);
    store(0x8001, 0x33);
    if color {
        store(0xff68, 0x80);
        for byte in [0xff, 0x7f, 0x1f, 0, 0xe0, 3, 0, 0x7c] {
            store(0xff69, byte);
        }
    } else {
        store(0xff47, 0xe4);
    }
    store(0xff40, 0x91);
    // Route pulse 2 to both speakers and trigger it.
    for (reg, value) in [(0x25, 0x22), (0x16, 0x80), (0x17, 0x70), (0x19, 0x84)] {
        store(0xff00 | reg, value);
    }
    code.extend([0x21, 0, 0xc0, 0x36, 0]); // HL = WRAM counter, initially zero
    let start = code.len();
    code.extend([0xf0, 0x44, 0xfe, 144, 0x20, 0xfa]); // wait for LY == 144
    code.extend([0x34, 0x7e, 0xe0, 0x42]); // INC (HL); LD A,(HL); LDH (SCY),A
    if battery {
        code.extend([0xea, 0, 0xa0]); // mirror the counter to save RAM
    }
    code.extend([0xf0, 0x44, 0xfe, 144, 0x28, 0xfa]); // wait for LY != 144
    code.extend([0x18, -((code.len() - start + 2) as i8) as u8]);
    rom[0x150..0x150 + code.len()].copy_from_slice(&code);
    rom
}

fn main() -> io::Result<()> {
    let dir = PathBuf::from(env::args_os().nth(1).expect("expected output directory"));
    fs::write(dir.join("dmg.gb"), cartridge(false, false))?;
    fs::write(dir.join("cgb.gbc"), cartridge(true, false))?;
    fs::write(dir.join("battery.gb"), cartridge(false, true))
}

#[test]
fn probes_keep_changing_the_observed_channels() {
    use retroflux_gb::GameBoy;
    use retroflux_sdk::Content;
    use retroflux_test_host::TestHost;

    for (color, battery) in [(false, false), (true, false), (false, true)] {
        let rom = cartridge(color, battery);
        let mut host = TestHost::<GameBoy>::load(Content::Bytes(&rom)).unwrap();
        host.run_frames(5).unwrap();
        // Exercise one whole tile scroll after startup. Exact pixels and
        // stereo samples are checked by the oracle, not defined here.
        for _ in 0..8 {
            let frame = host.video.last_frame().unwrap().data.to_vec();
            let next = host.session().system_ram()[0].wrapping_add(1);
            let start = host.audio.samples().len();
            host.run_frames(1).unwrap();
            let samples = &host.audio.samples()[start..];
            assert!(samples.windows(2).any(|pair| pair[0].left != pair[1].left));
            assert!(
                samples
                    .windows(2)
                    .any(|pair| pair[0].right != pair[1].right)
            );
            assert!(host.video.last_frame().unwrap().data != frame);
            assert_eq!(host.session().system_ram()[0], next);
            if battery {
                assert_eq!(host.save_ram().unwrap()[0], next);
            }
        }
    }
}
