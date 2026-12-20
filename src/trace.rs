//! Native SM83 instruction and bus recordings (feature `trace`).
//!
//! Use instruction records to compare registers *before* each opcode.
//! Bus records instead describe individual CPU fetches, reads and writes.
//! For example, a CB-prefixed instruction produces two fetches but only
//! one instruction record. Interrupt entry can write to the stack without
//! a fetch when waking from HALT.
//!
//! Timestamps count CPU T-cycles from the first fetch, not base-clock dots.
//! A movie adds one-based frontend step numbers. Starting the trace late
//! does not rebase time or bypass earlier input.

pub mod registers;
mod watch;

use std::io::{self, Write};
use std::time::{Duration, Instant};

use retroflux_trace::sm83::{
    self, Format, Instruction, Model, Record,
    bus::{self, Event, Kind},
    recording::{self, Recording},
};

use crate::cpu::Cpu;
use crate::{Buttons, DOTS_PER_FRAME, GameBoy, ModelPreference};

const FRAME: u64 = DOTS_PER_FRAME as u64;
const MAX_DOTS: u64 = 1200 * FRAME;

/// Installed only during capture. Reuse one instruction's worth of storage,
/// including any interrupt pushes before control returns to the run loop.
#[derive(Clone, Debug, Default)]
pub(crate) struct Probe {
    pub ticks: u64,
    pub fetch: bool,
    pub(crate) events: Vec<Event>,
    #[cfg(all(test, feature = "cpu-toolkit"))]
    pub(crate) stock_decodes: usize,
    registers: Option<registers::Rows>,
}

impl Probe {
    pub fn read(&mut self, ticks: u64, address: u16, data: u8) {
        let kind = if std::mem::take(&mut self.fetch) {
            Kind::Fetch
        } else {
            Kind::Read
        };
        self.observe(Event {
            ticks,
            address,
            data,
            kind,
        });
    }

    pub fn write(&mut self, address: u16, data: u8) {
        self.observe(Event {
            ticks: self.ticks,
            address,
            data,
            kind: Kind::Write,
        });
    }

    fn observe(&mut self, event: Event) {
        if let Some(rows) = &mut self.registers {
            registers::observe(rows, event);
        } else {
            self.events.push(event);
        }
    }

    fn emit(
        &self,
        before: &Cpu,
        format: Format,
        remaining: &mut u32,
        mut push: impl FnMut(Record) -> io::Result<()>,
    ) -> io::Result<()> {
        match format {
            Format::Instructions => {
                if let Some(i) = self.instruction(before) {
                    push(Record::Instruction(i))?;
                    *remaining -= 1;
                }
            }
            Format::Bus => {
                for &event in self.events.iter().take(*remaining as usize) {
                    push(Record::Bus(event))?;
                    *remaining -= 1;
                }
            }
        }
        Ok(())
    }

    fn instruction(&self, cpu: &Cpu) -> Option<Instruction> {
        let first = self.events.first()?;
        if first.kind != Kind::Fetch {
            return None; // HALT wake-up with interrupt entry, not an instruction.
        }
        let opcode = if first.data == 0xcb {
            debug_assert_eq!(self.events[1].kind, Kind::Fetch);
            0xcb00 | u16::from(self.events[1].data)
        } else {
            u16::from(first.data)
        };
        Some(Instruction {
            ticks: first.ticks,
            pc: cpu.pc,
            opcode,
            sp: cpu.sp,
            a: cpu.a,
            f: cpu.f,
            b: cpu.b,
            c: cpu.c,
            d: cpu.d,
            e: cpu.e,
            h: cpu.h,
            l: cpu.l,
        })
    }
}

/// Open a recording using the default SDK input settings, including turbo during pre-roll.
///
/// `first` is the first step to **record**, counting from one. Playback still
/// starts at step one. The ROM must be the exact image used by the movie.
///
/// # Errors
///
/// Returns an I/O error for an unreadable or invalid recording, mismatched
/// content or a starting step outside the movie.
pub fn open_movie(path: &std::path::Path, rom: &[u8], first: u32) -> io::Result<Recording> {
    let mut input = crate::sdk::Input::default();
    Recording::open_with_mapper(path, rom, first, |mask| {
        let buttons = input.map(retroflux_sdk::Joypad(mask));
        buttons.actions | (buttons.directions << 4)
    })
}

/// Start a fresh machine in the requested model and stream exactly `count`
/// records, including a trace header before the first record.
///
/// With no movie, input is neutral. Use [`open_movie`] for native input
/// semantics. The default [`Recording::open`] maps turbo buttons and opposing
/// directions as Gambatte does.
///
/// # Errors
///
/// The count must be in `1..=10_000_000`. Invalid ROMs, mismatched movies,
/// write errors, an exhausted movie or a timeout can all prevent completion.
/// Discard the output on error: it may contain a header and partial records.
pub fn capture<W: Write>(
    out: W,
    rom: &[u8],
    model: Model,
    format: Format,
    count: u32,
    movie: Option<&Recording>,
) -> io::Result<()> {
    if !(1..=10_000_000).contains(&count) {
        return Err(io::Error::other("expected 1 to 10000000 records"));
    }
    let machine = match model {
        Model::Dmg => crate::Model::Dmg,
        Model::Cgb => crate::Model::Cgb,
    };
    let gb = GameBoy::new(rom, ModelPreference::Force(machine)).map_err(io::Error::other)?;
    if let Some(movie) = movie {
        let header = movie.header(format, model, count);
        if header.rom_hash != sm83::TraceHeader::new(format, model, rom, count).rom_hash {
            return Err(io::Error::other("movie belongs to a different ROM"));
        }
        let first = header
            .recording
            .ok_or_else(|| io::Error::other("missing movie window"))?
            .first;
        let mut writer = recording::Writer::new(out, movie, format, model, count)?;
        run(
            gb,
            format,
            count,
            Some(movie.buttons()),
            first,
            |step, record| writer.push(step, record),
        )?;
        writer.finish()?;
    } else {
        match format {
            Format::Instructions => {
                let mut writer = sm83::Writer::new(out, model, rom, count)?;
                run(gb, format, count, None, 1, |_, record| {
                    let Record::Instruction(i) = record else {
                        unreachable!()
                    };
                    writer.push(i)
                })?;
                writer.finish()?;
            }
            Format::Bus => {
                let mut writer = bus::Writer::new(out, model, rom, count)?;
                run(gb, format, count, None, 1, |_, record| {
                    let Record::Bus(e) = record else {
                        unreachable!()
                    };
                    writer.push(e)
                })?;
                writer.finish()?;
            }
        }
    }
    Ok(())
}

fn run(
    mut gb: GameBoy,
    format: Format,
    mut remaining: u32,
    buttons: Option<&[u8]>,
    first: u32,
    mut push: impl FnMut(u32, Record) -> io::Result<()>,
) -> io::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(30);
    gb.bus.probe = Some(Probe::default());
    let mut next_check = 0;
    for step in 1..=buttons.map_or(1, |b| b.len() as u32) {
        let start = if let Some(buttons) = buttons {
            let mask = buttons[step as usize - 1];
            let Some(start) = gb.begin_frame(Buttons {
                actions: mask & 15,
                directions: mask >> 4,
            }) else {
                continue;
            };
            Some(start)
        } else {
            None
        };
        while start.is_some() || gb.bus.dots() < MAX_DOTS {
            if gb.bus.dots() >= next_check {
                if Instant::now() >= deadline {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "trace deadline exceeded",
                    ));
                }
                next_check += FRAME;
            }
            let before = gb.cpu.clone();
            let finished = match start {
                Some(start) => gb.run_frame_unit(start),
                None => {
                    gb.run_one(MAX_DOTS);
                    false
                }
            };
            let probe = gb
                .bus
                .probe
                .as_mut()
                .ok_or_else(|| io::Error::other("trace probe detached during capture"))?;
            if step >= first {
                probe.emit(&before, format, &mut remaining, |record| push(step, record))?;
                if remaining == 0 {
                    return Ok(());
                }
            }
            probe.events.clear();
            if finished {
                break;
            }
        }
    }
    if buttons.is_none() {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            format!("emulation budget exhausted ({remaining} records missing)"),
        ));
    }
    Err(io::Error::new(
        io::ErrorKind::UnexpectedEof,
        format!("movie ended with {remaining} records missing"),
    ))
}

#[cfg(test)]
mod tests;
