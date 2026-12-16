//! Prints `blake3  <zip>` lines for [`tests/smoke-games.txt`].
//!
//! `cargo run --example smoke-digests -- <rom root> <relative zip>...`

use std::{env, fs, io::Read, path::Path};

fn main() {
    let mut args = env::args().skip(1);
    let root = args.next().expect("rom root directory");
    let root = Path::new(&root);
    for zip in args {
        let file = fs::File::open(root.join(&zip)).expect("open zip");
        let mut archive = zip::ZipArchive::new(file).expect("zip archive");
        let mut rom = Vec::new();
        let mut found = false;
        for index in 0..archive.len() {
            let mut entry = archive.by_index(index).expect("zip entry");
            let is_rom = entry
                .name()
                .map(|name| matches!(name.rsplit('.').next(), Some("gb" | "gbc")))
                .unwrap_or(false);
            if entry.is_dir() || !is_rom {
                continue;
            }
            assert!(!found, "more than one ROM in {zip}");
            entry.read_to_end(&mut rom).expect("read ROM");
            found = true;
        }
        assert!(found, "no ROM in {zip}");
        println!("{}  {zip}", blake3::hash(&rom).to_hex());
    }
}
