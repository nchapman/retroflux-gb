//! Runs a ROM for a while and prints what it sends over the serial port.
//!
//! `cargo run --release --example run -- <rom.gb> [seconds]`

use std::{env, fs};

use retroflux_gb::{GameBoy, model::Model, model::ModelPreference};

fn main() {
    let mut args = env::args().skip(1);
    let rom = fs::read(args.next().expect("rom path")).expect("read rom");
    let seconds: u32 = args.next().map_or(2, |s| s.parse().expect("seconds"));
    let mut game_boy = GameBoy::new(&rom, ModelPreference::Force(Model::Dmg)).expect("load");
    for _ in 0..seconds {
        game_boy.run_cycles(4_194_304);
    }
    let bytes = game_boy.serial_output();
    println!("serial ({} bytes):", bytes.len());
    println!("{}", String::from_utf8_lossy(&bytes));
    // Diagnostics the ROM left in high RAM (Mooneye stores its mismatch data there).
    for address in (0xFF80..0xFFFF).step_by(16) {
        let row: Vec<String> = (address..address + 16)
            .map(|a| format!("{:02X}", game_boy.bus().peek_raw(a)))
            .collect();
        if row.iter().any(|b| b != "00") {
            println!("{address:04X}: {}", row.join(" "));
        }
    }
}
