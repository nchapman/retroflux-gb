//! Runs a ROM for a while, printing CPU and IO state each second, then what it
//! sent over the serial port and anything left in high RAM.
//!
//! `cargo run --release --example run -- <rom.gb> [seconds] [dmg|cgb] [--ppm <file>]`
//!
//! `--ppm` also writes the last frame as a binary PPM (RGB565 unpacked).

use std::{env, fs};

use retroflux_gb::{GameBoy, Model, ModelPreference};

fn main() {
    let mut args = env::args().skip(1);
    let rom = fs::read(args.next().expect("rom path")).expect("read rom");
    let ppm = env::args()
        .position(|a| a == "--ppm")
        .map(|i| env::args().nth(i + 1).expect("--ppm needs a file path"));
    let seconds: u32 = args.next().map_or(2, |s| s.parse().expect("seconds"));
    let preference = match args.next().as_deref() {
        Some("cgb") => ModelPreference::Force(Model::Cgb),
        Some("dmg") | None => ModelPreference::Force(Model::Dmg),
        Some(other) => panic!("unknown model {other}"),
    };
    let mut game_boy = GameBoy::new(&rom, preference).expect("load");
    for second in 0..seconds {
        game_boy.run_cycles(4_194_304);
        eprintln!(
            "t={second} pc={:04x} halted={} ie={:02x} if={:02x} ly={:02x} lyc={:02x} stat={:02x} div={:02x} tac={:02x} tima={:02x} lcdc={:02x} scx={:02x} scy={:02x} wx={:02x} wy={:02x} key1={:02x} vbk={:02x} svbk={:02x} opri={:02x} hdma1={:02x} instr={}",
            game_boy.cpu().pc,
            game_boy.cpu().halted,
            game_boy.peek_raw(0xFFFF),
            game_boy.peek_raw(0xFF0F),
            game_boy.peek_raw(0xFF44),
            game_boy.peek_raw(0xFF45),
            game_boy.peek_raw(0xFF41),
            game_boy.peek_raw(0xFF04),
            game_boy.peek_raw(0xFF07),
            game_boy.peek_raw(0xFF05),
            game_boy.peek_raw(0xFF40),
            game_boy.peek_raw(0xFF43),
            game_boy.peek_raw(0xFF42),
            game_boy.peek_raw(0xFF4B),
            game_boy.peek_raw(0xFF4A),
            game_boy.peek_raw(0xFF4D),
            game_boy.peek_raw(0xFF4F),
            game_boy.peek_raw(0xFF70),
            game_boy.peek_raw(0xFF6C),
            game_boy.peek_raw(0xFF51),
            game_boy.cpu().instructions,
        );
    }
    if let Some(path) = ppm {
        let frame = game_boy.frame();
        let mut image = format!("P6\n{} {}\n255\n", frame[0].len(), frame.len()).into_bytes();
        for row in frame {
            for &pixel in row {
                image.extend_from_slice(&[
                    ((pixel >> 11 & 0x1F) * 255 / 31) as u8,
                    ((pixel >> 5 & 0x3F) * 255 / 63) as u8,
                    ((pixel & 0x1F) * 255 / 31) as u8,
                ]);
            }
        }
        fs::write(path, image).expect("write ppm");
    }
    let bytes = game_boy.serial_output();
    println!(
        "serial ({} bytes): {}",
        bytes.len(),
        String::from_utf8_lossy(&bytes)
    );
    for address in (0xFF80..0xFFFF).step_by(16) {
        let row: Vec<String> = (address..address + 16)
            .map(|a| format!("{:02X}", game_boy.peek_raw(a)))
            .collect();
        if row.iter().any(|b| b != "00") {
            println!("{address:04X}: {}", row.join(" "));
        }
    }
}
