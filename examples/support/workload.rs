//! GB policy on top of the shared Lab verifier.
use retroflux_gb::Model;
use retroflux_sdk::CoreError;
use retroflux_test_host::workload::{self, Limits, Route};
use retroflux_trace::recording::content_id;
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

// Lab normally selects one regular file. With --zip-extension there may
// be others. Route keeps the selected name private, so disambiguate by
// identity, then let Route verify the exact name as well as the bytes.
pub fn resolve_archive(expected: &str) -> impl FnOnce(&Path) -> io::Result<(String, Vec<u8>)> + '_ {
    move |path| {
        if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("zst"))
        {
            return retroflux_libretro::read_archive_member_checked(path, &[], |_, size| {
                if size > LIMITS.max_content {
                    return Err(io::Error::other("cartridge exceeds 8 MiB"));
                }
                Ok(())
            });
        }
        resolve_zip(path, expected)
    }
}

fn resolve_zip(path: &Path, expected: &str) -> io::Result<(String, Vec<u8>)> {
    let mut archive = zip::ZipArchive::new(File::open(path)?)?;
    if archive.has_duplicate_names() {
        return Err(io::Error::other("duplicate ZIP names"));
    }
    let mut selected = None;
    let mut remaining = LIMITS.max_file;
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
        if !entry.is_file() || entry.size() > LIMITS.max_content {
            continue;
        }
        let name = name.into_owned();
        // Bound both a single extraction and the whole scan even for
        // misleading ZIP sizes. Never extract to disk.
        let mut bytes = Vec::new();
        let limit = LIMITS.max_content.min(remaining);
        archive
            .by_index(index)?
            .take(limit + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > limit {
            return Err(io::Error::other("cartridge exceeds ZIP budget"));
        }
        remaining -= bytes.len() as u64;
        if blake3::Hash::from(content_id(Some(bytes.as_slice()))?).to_string() == expected
            && selected.replace((name, bytes)).is_some()
        {
            return Err(io::Error::other("ambiguous cartridge archive"));
        }
    }
    selected.ok_or_else(|| io::Error::other("missing cartridge or member exceeds 8 MiB"))
}

pub fn check_model(model: Model, mode: &str) -> Result<(), CoreError> {
    if !matches!((model, mode), (Model::Dmg, "dmg") | (Model::Cgb, "cgb")) {
        return Err("cartridge model differs from workload mode".into());
    }
    Ok(())
}
