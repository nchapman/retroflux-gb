//! Run a cartridge and print each instruction's registers, for debugging.
//!
//! ```sh
//! cargo run --release --example trace -- <rom> [instructions|cycles<N>] [every<K>] [until=<pc>]
//! ```
//!
//! With `until=`, stop when the CPU reaches that pc and print the preceding
//! instructions from a ring buffer instead of sampling.

use std::{collections::VecDeque, env, fs};

use retroflux_gb::{GameBoy, model::Model, model::ModelPreference};

const COLUMNS: usize = 13;

fn main() {
    let mut args = env::args().skip(1);
    let path = args
        .next()
        .expect("usage: trace <rom> [instructions|cycles<N>] [every<K>] [until=<pc>]");
    let budget = args.next().map_or(60_000_000, |arg| {
        arg.strip_prefix("cycles").map_or_else(
            || arg.parse::<u64>().expect("instruction count").max(1) * 24,
            |n| n.parse().expect("cycle count"),
        )
    });
    let every: u64 = args
        .next()
        .map_or(1, |arg| arg.parse().expect("print period"));
    let until: Option<u16> = args.next().and_then(|arg| {
        arg.strip_prefix("until=")
            .map(|pc| u16::from_str_radix(pc, 16).expect("hex pc"))
    });

    let rom = fs::read(&path).expect("read cartridge");
    let mut game_boy =
        GameBoy::new(&rom, ModelPreference::Force(Model::Dmg)).expect("load cartridge");

    let mut recent = VecDeque::new();
    while game_boy.bus().dots() < budget {
        game_boy.run_cycles(1);
        if let Some(target) = until {
            let line = describe(&game_boy);
            if recent.len() == 80 {
                recent.pop_front();
            }
            recent.push_back(line);
            if game_boy.cpu().pc == target {
                break;
            }
        } else if (game_boy.bus().dots() / 4).is_multiple_of(every) {
            println!("{}", describe(&game_boy));
        }
    }
    for line in recent {
        println!("{line}");
    }
    println!("serial: {:02x?}", game_boy.serial_output());
}

fn describe(game_boy: &GameBoy) -> String {
    let cpu = game_boy.cpu();
    let bus = game_boy.bus();
    let opcode = bus.peek_raw(cpu.pc);
    format!(
        "{:>9} {:02x} pc={:04x} a={:02x} f={:02x} bc={:04x} de={:04x} hl={:04x} sp={:04x} ly={:3} mode={} if={:02x} ie={:02x}",
        bus.dots(),
        opcode,
        cpu.pc,
        cpu.a,
        cpu.f,
        cpu.bc(),
        cpu.de(),
        cpu.hl(),
        cpu.sp,
        bus.ppu.read(0x44),
        bus.ppu.read(0x41) & 3,
        bus.interrupts().flagged,
        bus.interrupts().enabled,
    )
    .chars()
    .take(200)
    .collect()
}

#[allow(dead_code)]
fn columns() -> usize {
    COLUMNS
}
