//! Reductions for the pinned Gambatte comparison. Export the very same guests
//! with `cargo test --test lcd_edges export -- --ignored` for Lab diff.
use retroflux_gb::{GameBoy, ModelPreference};

fn cartridge(color: bool, code: &[u8]) -> Vec<u8> {
    let mut rom = vec![0; 32768];
    rom[0x100..0x103].copy_from_slice(&[0xc3, 0x50, 1]); // JP $0150
    rom[0x143] = if color { 0xc0 } else { 0 };
    rom[0x14d] = 0xe7 - rom[0x143];
    rom[0x150..0x154].copy_from_slice(&[0xf3, 0x21, 0, 0xc0]); // DI; HL = $C000
    let end = 0x154 + code.len();
    rom[0x154..end].copy_from_slice(code);
    rom[end..end + 2].copy_from_slice(&[0x18, 0xfe]);
    rom
}

fn io(reg: u8, value: u8) -> [u8; 4] {
    [0x3e, value, 0xe0, reg]
}

fn palette(color: bool, key: u8, after: Option<u8>) -> Vec<u8> {
    palette_guest(color, key, after, &[])
}

fn palette_guest(color: bool, key: u8, after: Option<u8>, extra: &[u8]) -> Vec<u8> {
    let mut code = io(0x40, 0).to_vec();
    // Four shades across the first tile; white/red/green/blue on CGB.
    code.extend([0x3e, 0x55, 0xea, 0, 0x80, 0x3e, 0x33, 0xea, 1, 0x80]);
    code.extend(io(0x47, 0xe4));
    code.extend(io(0x68, 0x80));
    for byte in [255, 127, 31, 0, 224, 3, 0, 124] {
        code.extend(io(0x69, byte));
    }
    code.extend(io(0x4c, key));
    if let Some(bgp) = after {
        code.extend(io(0x47, bgp));
    }
    code.extend([0xf0, 0x4c, 0x22]); // KEY0
    code.extend(io(0x68, 0));
    code.extend([0xf0, 0x69, 0x22]); // BGPD
    code.extend(extra);
    code.extend(io(0x40, 0x91));
    cartridge(color, &code)
}

fn run(rom: &[u8]) -> GameBoy {
    let mut gb = GameBoy::new(rom, ModelPreference::Auto).unwrap();
    gb.run_cycles(5000);
    gb
}

#[test]
fn dmg_key0_switch_replaces_all_four_shades() {
    for after in [None, Some(0x1b)] {
        let gb = run(&palette(false, 4, after));
        assert_eq!(&gb.frame()[0][..4], &[0; 4]);
    }
}

#[test]
fn cgb_key0_switch_maps_palette_zero_then_tracks_bgp() {
    for (after, pixels) in [(None, [31; 4]), (Some(0x1b), [31, 0x7c0, 0xf800, 0xffdf])] {
        let gb = run(&palette(true, 4, after));
        assert_eq!(&gb.frame()[0][..4], &pixels);
        assert_eq!(gb.peek(0xc001), after.unwrap_or(255));
    }
}

fn direct_write() -> Vec<u8> {
    palette_guest(true, 4, Some(0x1b), &[io(0x68, 2), io(0x69, 0)].concat())
}

#[test]
fn changed_palette_data_replaces_only_its_own_displayed_shade() {
    let gb = run(&direct_write());
    assert_eq!(&gb.frame()[0][..4], &[31, 0, 0xf800, 0xffdf]);
}

#[test]
fn restoring_key0_recovers_displayed_and_latched_colors() {
    for rom in [palette(false, 4, None), direct_write()] {
        let mut gb = run(&rom);
        let mut state = vec![0; GameBoy::SAVE_STATE_BYTES];
        gb.save_state(&mut state).unwrap();
        let mut resumed = GameBoy::new(&rom, ModelPreference::Auto).unwrap();
        resumed.restore_state(&state).unwrap();
        assert_eq!(gb.frame(), resumed.frame());
        gb.run_cycles(80000);
        resumed.run_cycles(80000);
        assert_eq!(gb.frame(), resumed.frame());
    }
}

fn objects() -> Vec<u8> {
    let mut code = io(0x40, 0).to_vec();
    code.extend([0x3e, 255, 0xea, 16, 0x80]); // tile one, shade one
    code.extend(io(0x6a, 0x80));
    for byte in [
        255, 127, 31, 0, 224, 3, 0, 124, 0, 0, 255, 127, 255, 3, 31, 0,
    ] {
        code.extend(io(0x6b, byte));
    }
    // Opposite CGB and DMG selectors on two adjacent objects.
    for (offset, value) in [16, 8, 1, 1, 16, 16, 1, 16].into_iter().enumerate() {
        code.extend([0x3e, value, 0xea, offset as u8, 0xfe]);
    }
    for (reg, value) in [(0x4c, 4), (0x48, 0x1b), (0x49, 0xe4)] {
        code.extend(io(reg, value));
    }
    for index in 0..2 {
        code.extend(io(0x6a, index));
        code.extend([0xf0, 0x6b, 0x22]);
    }
    code.extend(io(0x40, 0x93));
    cartridge(true, &code)
}

#[test]
fn key0_selects_objects_by_attribute_bit_four_and_aliases_obp() {
    let mut gb = run(&objects());
    gb.run_cycles(80000); // LCD restart skips the first line-zero object scan.
    assert_eq!([gb.peek(0xc000), gb.peek(0xc001)], [0x1b, 0xe4]);
    assert_eq!([gb.frame()[0][0], gb.frame()[0][8]], [0x7c0, 0xffdf]);
}

fn restart_lengths() -> Vec<u8> {
    let mut code = Vec::new();
    for length in 0..4 {
        code.extend(io(0x40, 0));
        code.extend(io(0x40, 0x91));
        code.extend([0; 15]);
        code.extend(io(0x55, 0x80 | length));
        code.extend([0xf0, 0x55, 0x22]);
    }
    cartridge(true, &code)
}

#[test]
fn restart_overlap_underflows_a_single_block() {
    let gb = run(&restart_lengths());
    assert_eq!(
        std::array::from_fn(|i| gb.peek(0xc000 + i as u16)),
        [0xfe, 0xff, 0, 1]
    );
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    Arm,
    Read,
    Stop,
}

fn dma(phase: Phase, scx: u8, delays: impl IntoIterator<Item = usize>) -> Vec<u8> {
    let mut code = Vec::new();
    for delay in delays {
        code.extend(io(0x40, 0));
        code.extend(io(0x43, scx));
        for i in 0..3 {
            code.extend([0x3e, 0, 0xea, 16 * i, 0x80]);
            code.extend([0x3e, 0x51 + i, 0xea, 16 * i, 0xc4]);
        }
        for (reg, value) in [(0x51, 0xc4), (0x52, 0), (0x53, 0), (0x54, 0), (0x40, 0x91)] {
            code.extend(io(reg, value));
        }
        if !matches!(phase, Phase::Arm) {
            code.extend(io(0x55, 0x82));
        }
        code.extend(std::iter::repeat_n(0, delay));
        if matches!(phase, Phase::Arm) {
            code.extend(io(0x55, 0x82));
        }
        if !matches!(phase, Phase::Stop) {
            code.extend([0xf0, 0x55, 0x22]);
        }
        code.extend(io(0x40, 0));
        code.extend([0xf0, 0x55, 0x22]);
        for i in 0..3 {
            code.extend([0xfa, 16 * i, 0x80, 0x22]);
        }
    }
    code.extend(io(0x40, 0x91));
    cartridge(true, &code)
}

#[test]
fn normal_speed_hdma_retires_before_the_next_read_or_lcd_stop() {
    for scx in 0..8 {
        let edge = 57 + (usize::from(scx) + 2) / 4;
        for phase in [Phase::Arm, Phase::Read] {
            let gb = run(&dma(phase, scx, [edge - 1, edge]));
            assert_eq!(
                [gb.peek(0xc000), gb.peek(0xc005)],
                [2, 1],
                "{phase:?} SCX={scx}"
            );
        }
        // LD A,0 takes two M-cycles before the LCDC store. Stopping the
        // display sends one final block, not the rest of the request.
        let gb = run(&dma(Phase::Stop, scx, [edge - 3, edge - 2]));
        assert_eq!([gb.peek(0xc002), gb.peek(0xc006)], [0, 0x52], "SCX={scx}");
    }
}

#[test]
fn arming_at_lcd_restart_draw_start_consumes_two_block_addresses() {
    for delay in [15, 16] {
        let gb = run(&dma(Phase::Arm, 0, [delay]));
        assert_eq!(
            std::array::from_fn(|i| gb.peek(0xc000 + i as u16)),
            [0, 255, 0, 0, 0x53]
        );
    }
}

#[test]
#[ignore = "write synthetic cartridges for external comparison"]
fn export() {
    let dir = std::path::Path::new("target/lcd-edges");
    std::fs::create_dir_all(dir).unwrap();
    for (color, ext) in [(false, "gb"), (true, "gbc")] {
        for (key, after) in [(0, None), (0x80, None), (4, None), (4, Some(0x1b))] {
            let name = format!("key-{key:02x}-{}.{ext}", after.unwrap_or(0));
            std::fs::write(dir.join(name), palette(color, key, after)).unwrap();
        }
    }
    std::fs::write(dir.join("objects.gbc"), objects()).unwrap();
    std::fs::write(dir.join("lengths.gbc"), restart_lengths()).unwrap();
    std::fs::write(dir.join("direct.gbc"), direct_write()).unwrap();
    for phase in [Phase::Arm, Phase::Read, Phase::Stop] {
        for scx in 0..8 {
            let name = format!("{phase:?}-{scx}.gbc");
            std::fs::write(dir.join(name), dma(phase, scx, 0..115)).unwrap();
        }
    }
}
