use std::path::{Path, PathBuf};
use std::process::Command;
use std::{
    env::consts::{DLL_PREFIX, DLL_SUFFIX},
    fs,
    io::Read,
};

/// Per-test files, including saves, are removed even on unwind.
pub struct TestDir(pub PathBuf);

impl TestDir {
    pub fn new(prefix: &str) -> Self {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR"));
        let pid = std::process::id();
        for n in 0..100 {
            let path = root.join(format!("{prefix}-{pid}-{n}"));
            match std::fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("create test directory: {e}"),
            }
        }
        panic!("could not create a unique test directory");
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The cdylib of this crate for the profile under test, rebuilt
/// incrementally so it always matches the native core under test.
pub fn core_library() -> PathBuf {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut command = Command::new(env!("CARGO"));
    command.args(["build", "--locked", "--lib", "-p", "retroflux-gb-libretro"]);
    if !cfg!(debug_assertions) {
        command.arg("--release");
    }
    let status = command
        .current_dir(workspace)
        .status()
        .expect("build the export");
    assert!(status.success(), "could not build retroflux-gb-libretro");
    let profile = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    let library = workspace
        .join("target")
        .join(profile)
        .join(format!("{DLL_PREFIX}retroflux_gb_libretro{DLL_SUFFIX}"));
    assert!(library.exists(), "{} is missing", library.display());
    library
}

/// A 32 KiB MBC cartridge whose entry code keeps the machine busy: it
/// enables RAM, leaves a marker in RAM bank 2, then loops scrolling the
/// screen and feeding WRAM, VRAM and HRAM from a counter while copying
/// RAM bank 1 into tile 0, so the picture depends on the battery too.
pub fn working_rom(cart_type: u8, ram_size_code: u8) -> Vec<u8> {
    let mut rom = vec![0u8; 32768];
    rom[0x134..0x134 + 11].copy_from_slice(b"RETROFLUXGB");
    rom[0x147] = cart_type;
    rom[0x148] = 0;
    rom[0x149] = ram_size_code;
    let mut code = vec![
        // RAM enable, banking mode 1, a marker in RAM bank 2, then bank 1
        // selected for the loop to read.
        0x3E, 0x0A, 0xEA, 0x00, 0x00, 0x3E, 0x01, 0xEA, 0x00, 0x60, 0x3E, 0x02, 0xEA, 0x00, 0x40,
        0x21, 0x00, 0xA0, 0x36, 0xAB, 0x3E, 0x01, 0xEA, 0x00, 0x40,
        // LCD on with the background showing unsigned tiles; WRAM pointer.
        0x3E, 0x91, 0xEA, 0x40, 0xFF, 0x21, 0x00, 0xC1,
    ];
    // loop: INC (HL); LD A,(HL); LD ($FF42),A; LD ($8000),A; LD A,($A000);
    //       LD ($8001),A; LD ($FF80),A
    let loop_start = code.len();
    let body = [
        0x34, 0x7E, 0xEA, 0x42, 0xFF, 0xEA, 0x00, 0x80, 0xFA, 0x00, 0xA0, 0xEA, 0x01, 0x80, 0xEA,
        0x80, 0xFF,
    ];
    code.extend_from_slice(&body);
    // Sample actions, directions, both and neither into bank 1 after the
    // tile byte. Each frame runs many complete passes through this loop.
    for (offset, select) in [(1, 0x10), (2, 0x20), (3, 0x00), (4, 0x30)] {
        code.extend_from_slice(&[
            0x3E, select, // LD A,select
            0xE0, 0x00, // LDH ($FF00),A
            0xF0, 0x00, // LDH A,($FF00)
            0xEA, offset, 0xA0, // LD ($A000+offset),A
        ]);
    }
    let distance = i8::try_from(code.len() - loop_start + 2).expect("loop fits JR");
    code.extend_from_slice(&[0x18, (-distance) as u8]); // JR loop
    // Jump over the cartridge header so the longer loop cannot overwrite it.
    rom[0x100..0x103].copy_from_slice(&[0xC3, 0x50, 0x01]);
    rom[0x150..0x150 + code.len()].copy_from_slice(&code);
    rom[0x14D] = rom[0x134..=0x14C]
        .iter()
        .fold(0u8, |acc, byte| acc.wrapping_sub(*byte).wrapping_sub(1));
    rom
}

/// Zip names of the tracked playability sample, in list order.
pub fn sample_names() -> Vec<String> {
    include_str!("../../../tests/smoke-games.txt")
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| line.split_once("  ").expect("digest and zip").1.to_owned())
        .collect()
}

/// One sample ROM by zip name. ROMs are found under `$RETROFLUX_GB_ROMS`
/// (default `~/Code/ROMs`) and checked against their pinned digests.
pub fn sample_rom(zip: &str) -> Vec<u8> {
    let digest = include_str!("../../../tests/smoke-games.txt")
        .lines()
        .map(str::trim)
        .filter_map(|line| line.split_once("  "))
        .find(|(_, name)| *name == zip)
        .unwrap_or_else(|| panic!("{zip} is not in the sample"))
        .0;
    let path = rom_root().join(zip);
    let file = fs::File::open(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut archive = zip::ZipArchive::new(file).expect("zip archive");
    let mut rom = Vec::new();
    let mut entries = 0;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).expect("zip entry");
        let is_rom = entry
            .name()
            .map(|name| matches!(name.rsplit('.').next(), Some("gb" | "gbc")))
            .unwrap_or(false);
        if entry.is_dir() || !is_rom {
            continue;
        }
        entry.read_to_end(&mut rom).expect("read ROM");
        entries += 1;
    }
    assert_eq!(entries, 1, "{}: expected exactly one ROM", path.display());
    assert_eq!(
        blake3::hash(&rom).to_hex().as_str(),
        digest,
        "{}: unexpected ROM content",
        path.display()
    );
    rom
}

fn rom_root() -> PathBuf {
    std::env::var_os("RETROFLUX_GB_ROMS").map_or_else(
        || PathBuf::from(std::env::var_os("HOME").expect("HOME")).join("Code/ROMs"),
        PathBuf::from,
    )
}
