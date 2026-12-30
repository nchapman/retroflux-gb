//! GB policy on top of the shared Lab verifier.
use retroflux_gb::Model;
use retroflux_sdk::CoreError;
use retroflux_test_host::workload::{self, Limits, Route};
use std::{
    fs::File,
    io::{self, Read},
    path::Path,
};

pub const LIMITS: Limits = Limits {
    max_json: 512 * 1024,
    max_content: 8 * 1024 * 1024,
    max_file: 16 * 1024 * 1024,
    max_frames: 1_000_000,
};

/// The gameplay suites compare raw colors. These options only recolor finished
/// frames, so native runs accept such routes but keep the default picture.
const RAW_PICTURE: [&str; 2] = [
    "retroflux_gb_colorization=Manual",
    "retroflux_gb_color_correction=Disabled",
];

pub fn read(input: impl Read) -> Result<Vec<Route>, CoreError> {
    workload::read_with_options(input, env!("CARGO_PKG_NAME"), LIMITS, |route| {
        route
            .candidate_options
            .iter()
            .all(|option| RAW_PICTURE.contains(&option.as_str()))
    })
}

// GB rejects unsafe and duplicate ZIP names even on unselected entries.
// Check only metadata here; never inflate other files to guess by hash.
pub fn read_member(path: &Path, name: &str, max_bytes: u64) -> io::Result<(String, Vec<u8>)> {
    if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
    {
        check_zip_names(path)?;
    }
    retroflux_libretro::read_archive_member_exact(path, name, max_bytes)
}

fn check_zip_names(path: &Path) -> io::Result<()> {
    let archive = zip::ZipArchive::new(File::open(path)?)?;
    if archive.has_duplicate_names() {
        return Err(io::Error::other("duplicate ZIP names"));
    }
    for index in 0..archive.len() {
        let entry = archive.by_index_data(index)?;
        let name = entry.name()?;
        if entry.is_symlink()
            || entry.enclosed_name().is_none()
            || name.contains(['\\', ':'])
            || name.split('/').any(|part| part == "..")
        {
            return Err(io::Error::other("unsafe cartridge archive"));
        }
    }
    Ok(())
}

pub fn check_model(model: Model, mode: &str) -> Result<(), CoreError> {
    if !matches!((model, mode), (Model::Dmg, "dmg") | (Model::Cgb, "cgb")) {
        return Err("cartridge model differs from workload mode".into());
    }
    Ok(())
}
