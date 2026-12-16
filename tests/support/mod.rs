//! Pixel observations from the separate pinned RGB565 build of libgambatte.

use retroflux_gb::ppu::{HEIGHT, WIDTH};

pub fn reference_frame(stderr: &str) -> Vec<u16> {
    let line = stderr
        .lines()
        .find_map(|line| line.strip_prefix("frame-rgb565: "))
        .expect("missing reference frame");
    assert_eq!(line.len(), WIDTH * HEIGHT * 4, "incomplete reference frame");
    line.as_bytes()
        .as_chunks::<4>()
        .0
        .iter()
        .map(|hex| u16::from_str_radix(std::str::from_utf8(hex).unwrap(), 16).unwrap())
        .collect()
}

/// Hash exact RGB565 words in display order, independent of host byte order.
pub fn digest(frame: &[u16]) -> String {
    let bytes: Vec<u8> = frame.iter().flat_map(|pixel| pixel.to_le_bytes()).collect();
    blake3::hash(&bytes).to_hex().to_string()
}
