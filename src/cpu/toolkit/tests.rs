use crate::{GameBoy, Model, ModelPreference};

fn machine(model: Model, code: &[u8]) -> GameBoy {
    let mut rom = vec![0; 32768];
    rom[0x40] = 0xd9; // VBlank handler: RETI
    rom[0x100..0x100 + code.len()].copy_from_slice(code);
    rom[0x14d] = 0xe7;
    let mut gb = GameBoy::new(&rom, ModelPreference::Force(model)).unwrap();
    gb.cpu.set_af(0x8ff0);
    gb.cpu.set_bc(0xc1af);
    gb.cpu.set_de(0xc280);
    gb.cpu.set_hl(0xc023);
    gb.cpu.sp = 0xc9f9;
    // Independent indirect sources, HRAM for LDH, and a nonzero low
    // nibble on the stack to exercise the POP AF mask.
    for (address, byte) in [
        (gb.cpu.bc(), 0x42),
        (gb.cpu.de(), 0x19),
        (gb.cpu.hl(), 0x81),
        (0xc3e7, 0x5a),
        (0xffaf, 0x34),
        (0xffe7, 0x56),
        (gb.cpu.sp, 0xab),
        (gb.cpu.sp + 1, 0x01),
    ] {
        gb.bus.write(address, byte);
    }
    gb
}

#[test]
fn decimal_adjust_matches_stock_for_every_accumulator_and_flag_combination() {
    let mut stock = machine(Model::Dmg, &[]);
    let mut toolkit = stock.clone();
    for a in 0..=255 {
        for f in (0..=0xf0).step_by(16) {
            for gb in [&mut stock, &mut toolkit] {
                gb.cpu.a = a;
                gb.cpu.f = f;
                gb.bus.begin_instruction();
            }
            stock.cpu.dispatch::<false>(0x27, &mut stock.bus);
            toolkit.cpu.dispatch::<true>(0x27, &mut toolkit.bus);
            assert_eq!(stock.cpu.af(), toolkit.cpu.af(), "DAA {a:02x} F={f:02x}");
        }
    }
}

#[test]
fn recorded_rotation_rebinds_the_input() {
    use retroflux_cpu::record::Expr;
    let (rotated, shifted) = super::rlc(Expr::Input(0));
    for a in 0..=255u8 {
        let read = |_: usize| a;
        assert_eq!(rotated.eval(read), a.rotate_left(1));
        assert_eq!(shifted.eval(read), a >= 128);
    }
}

#[test]
fn accumulator_matches_stock_for_every_byte_pair_and_carry() {
    use retroflux_cpu::{Word, record::Expr};
    let mut stock = machine(Model::Dmg, &[]);
    let mut toolkit = machine(Model::Dmg, &[]);
    for op in 0..8u8 {
        let opcode = 0x80 | op << 3; // B is independent of A.
        // One recording per operation. Bind F at evaluation time, not at
        // decode time, so consecutive executions can have different carries.
        let carry_in = Expr::Input(2).rotate_left(3).high_bit();
        let out = super::accumulator(u32::from(op), Expr::Input(0), Expr::Input(1), carry_in);
        for a in 0..=255 {
            for b in 0..=255 {
                for f in [0, 0xf0] {
                    for gb in [&mut stock, &mut toolkit] {
                        gb.cpu.a = a;
                        gb.cpu.b = b;
                        gb.cpu.f = f;
                        gb.bus.begin_instruction();
                    }
                    stock.cpu.dispatch::<false>(opcode, &mut stock.bus);
                    toolkit.cpu.dispatch::<true>(opcode, &mut toolkit.bus);
                    assert_eq!(
                        stock.cpu.af(),
                        toolkit.cpu.af(),
                        "opcode={opcode:02x} {a} {b} {f}"
                    );

                    let read = |i: usize| [a, b, f][i];
                    let recorded = out.write.as_ref().map_or(a, |result| result.eval(read));
                    let flags = super::super::flags(
                        out.zero.eval(read),
                        out.subtract,
                        out.half.eval(read),
                        out.carry.eval(read),
                    );
                    assert_eq!(
                        stock.cpu.af(),
                        u16::from_be_bytes([recorded, flags]),
                        "recorded {opcode:02x} {a} {b} {f}"
                    );
                }
            }
        }
    }
}

// Never run the instruction-boundary differential with a reduced set of checks.
#[cfg(feature = "trace")]
mod traced {
    use super::{GameBoy, Model, machine};
    use crate::trace::Probe;

    fn with_flags(initial: &GameBoy, f: u8) -> GameBoy {
        let mut gb = initial.clone();
        gb.cpu.f = f;
        gb.cpu.ime = f != 0;
        if f == 0 {
            gb.cpu.a = 0x9a;
            gb.bus.write(gb.cpu.hl(), 0xff);
            gb.cpu.e = 0; // Zero input for register shifts; DE stays in WRAM.
        }
        gb.bus.probe = Some(Probe::default());
        gb
    }

    fn snapshot(gb: &GameBoy) -> Vec<u8> {
        let mut bytes = vec![0; GameBoy::SAVE_STATE_BYTES];
        gb.save_state(&mut bytes).unwrap();
        bytes
    }

    fn compare(stock: &GameBoy, toolkit: &GameBoy, case: &str) {
        let reference = stock.bus.probe.as_ref().unwrap();
        let candidate = toolkit.bus.probe.as_ref().unwrap();
        assert!(!reference.events.is_empty(), "{case}");
        assert_eq!(
            reference.events, candidate.events,
            "{case}: ordered bus events"
        );
        // Count entries in both handwritten decoders, not just claims in
        // the toolkit's encoding map. A misrouted step would match itself.
        let fetches = reference
            .events
            .iter()
            .filter(|event| event.kind == retroflux_trace::sm83::bus::Kind::Fetch)
            .count();
        assert_eq!(reference.stock_decodes, fetches, "{case}: stock path");
        assert_eq!(candidate.stock_decodes, 0, "{case}: stock fallback");
        assert_eq!(reference.ticks, candidate.ticks, "{case}");
        assert_eq!(stock.bus.dots(), toolkit.bus.dots(), "{case}");
        assert_eq!(stock.cpu, toolkit.cpu, "{case}");
        assert!(
            snapshot(stock) == snapshot(toolkit),
            "{case}: machine state differs"
        );
    }

    fn step(stock: &mut GameBoy, toolkit: &mut GameBoy, case: &str) {
        stock.cpu.step_with::<false>(&mut stock.bus);
        toolkit.cpu.step(&mut toolkit.bus);
        compare(stock, toolkit, case);
    }

    #[test]
    fn every_base_byte_matches_stock_including_invalid_nops() {
        for model in [Model::Dmg, Model::Cgb] {
            for opcode in 0..=255 {
                // Negative relative offset, HRAM offset, or WRAM address.
                let initial = machine(model, &[opcode, 0xe7, 0xc3]);
                let flags: &[_] = match opcode {
                    // Vary Z and C independently for JR, RET, JP and CALL.
                    0x20 | 0x28 | 0x30 | 0x38 | 0xc0 | 0xc2 | 0xc4 | 0xc8 | 0xca | 0xcc | 0xd0
                    | 0xd2 | 0xd4 | 0xd8 | 0xda | 0xdc => &[0, 0x10, 0x80, 0x90],
                    0x27 => &[0, 0x10, 0x20, 0x30, 0x40, 0x50, 0x60, 0x70], // DAA
                    _ => &[0, 0xf0],
                };
                for &f in flags {
                    let mut stock = with_flags(&initial, f);
                    let mut toolkit = stock.clone();
                    step(
                        &mut stock,
                        &mut toolkit,
                        &format!("{model:?} base {opcode:02x} F={f:02x}"),
                    );
                }
            }
        }
    }

    #[test]
    fn every_cb_byte_matches_stock_with_and_without_carry() {
        for model in [Model::Dmg, Model::Cgb] {
            for opcode in 0..=255 {
                let initial = machine(model, &[0xcb, opcode]);
                for f in [0, 0xf0] {
                    let mut stock = with_flags(&initial, f);
                    let mut toolkit = stock.clone();
                    step(
                        &mut stock,
                        &mut toolkit,
                        &format!("{model:?} CB {opcode:02x} F={f:02x}"),
                    );
                    if f == 0xf0 {
                        check_cb_accesses(opcode, toolkit.bus.probe.as_ref().unwrap());
                    }
                }
            }
        }
    }

    // Check the bus contract independently of the stock implementation.
    fn check_cb_accesses(opcode: u8, probe: &Probe) {
        use retroflux_trace::sm83::bus::Kind::{Fetch, Read, Write};
        let events = &probe.events;
        let expected: &[_] = match (opcode & 7, opcode >> 6) {
            (6, 1) => &[Fetch, Fetch, Read],
            (6, _) => &[Fetch, Fetch, Read, Write],
            _ => &[Fetch, Fetch],
        };
        assert!(
            events.iter().map(|e| e.kind).eq(expected.iter().copied()),
            "CB {opcode:02x}: {events:?}"
        );
        assert_eq!(probe.ticks, expected.len() as u64 * 4);
        if opcode & 7 == 6 {
            assert_eq!((events[2].address, events[2].data), (0xc023, 0x81));
            let bit = (opcode >> 3) & 7;
            // Fixed vectors for 0x81 with carry set, independent of shift().
            let expected = match opcode >> 6 {
                0 => [0x03, 0xc0, 0x03, 0xc0, 0x02, 0xc0, 0x18, 0x40][bit as usize],
                1 => return,
                2 => 0x81 & !(1 << bit),
                _ => 0x81 | (1 << bit),
            };
            assert_eq!((events[3].address, events[3].data), (0xc023, expected));
        }
    }

    fn pending_vblank(model: Model, code: &[u8]) -> GameBoy {
        let mut gb = machine(model, code);
        gb.bus.write(0xffff, 1);
        gb.bus.write(0xff0f, 1);
        gb.bus.probe = Some(Probe::default());
        gb
    }

    #[test]
    fn pending_halt_repeats_the_next_byte_only_on_dmg() {
        // Gambatte c29be25 cpu.cpp: DMG sets skip_; CGB spends a wake cycle.
        for model in [Model::Dmg, Model::Cgb] {
            let mut stock = pending_vblank(model, &[0x76, 0x06, 0xa5]);
            let mut toolkit = stock.clone();
            step(&mut stock, &mut toolkit, "HALT");
            assert!(!toolkit.cpu.halted);
            assert_eq!(toolkit.cpu.halt_bug, model == Model::Dmg);
            step(&mut stock, &mut toolkit, "LD B,d8 after HALT");
            let expected = if model.is_cgb() {
                (0xa5, 0x103, 16)
            } else {
                (0x06, 0x102, 12)
            };
            assert_eq!(
                (
                    toolkit.cpu.b,
                    toolkit.cpu.pc,
                    toolkit.bus.probe.unwrap().ticks
                ),
                expected
            );
        }
    }

    #[test]
    fn second_ei_does_not_postpone_interrupt_and_reti_restores_pc() {
        for model in [Model::Dmg, Model::Cgb] {
            let mut stock = pending_vblank(model, &[0xfb, 0xfb, 0xf3]);
            let mut toolkit = stock.clone();
            step(&mut stock, &mut toolkit, "EI");
            for gb in [&mut stock, &mut toolkit] {
                assert!(gb.cpu.ime && std::mem::take(&mut gb.cpu.ei_defer));
            }
            step(&mut stock, &mut toolkit, "second EI");
            for gb in [&mut stock, &mut toolkit] {
                assert!(gb.cpu.ime && !gb.cpu.ei_defer);
                let vector = gb.bus.acknowledge_interrupt().unwrap();
                gb.cpu.service_interrupt(&mut gb.bus, vector);
                assert_eq!(gb.cpu.pc, 0x40);
            }
            compare(&stock, &toolkit, "interrupt entry");
            step(&mut stock, &mut toolkit, "RETI");
            assert_eq!(toolkit.cpu.pc, 0x102);
            assert!(toolkit.cpu.ime && !toolkit.cpu.ei_defer);
            step(&mut stock, &mut toolkit, "DI");
            assert!(!toolkit.cpu.ime);
        }
    }

    #[test]
    fn stop_switches_speed_and_skips_padding_without_reading_it() {
        let mut stock = pending_vblank(Model::Cgb, &[0x10, 0xff, 0xcb, 0x06, 0x10, 0xff]);
        let mut toolkit = stock.clone();
        for (pc, double) in [(0x102, true), (0x106, false)] {
            for gb in [&mut stock, &mut toolkit] {
                gb.bus.write(0xff4d, 1);
                gb.bus.probe = Some(Probe::default());
            }
            step(
                &mut stock,
                &mut toolkit,
                "armed STOP with pending interrupt",
            );
            assert_eq!(toolkit.cpu.pc, pc);
            assert!(!toolkit.cpu.halted);
            assert_eq!(toolkit.bus.probe.as_ref().unwrap().events.len(), 1);
            let dots = toolkit.bus.dots();
            let ticks = toolkit.bus.probe.as_ref().unwrap().ticks;
            step(&mut stock, &mut toolkit, "after speed switch");
            // RLC (HL) at double speed, then NOP back at normal speed.
            let elapsed = (
                toolkit.bus.dots() - dots,
                toolkit.bus.probe.as_ref().unwrap().ticks - ticks,
            );
            assert_eq!(elapsed, if double { (8, 16) } else { (4, 4) });
        }
    }

    #[test]
    #[should_panic(expected = "ordered bus events")]
    fn checker_rejects_reordered_accesses_even_with_identical_final_state() {
        let mut stock = with_flags(&machine(Model::Dmg, &[0xcb, 0x06]), 0xf0);
        let mut toolkit = stock.clone();
        stock.cpu.step_with::<false>(&mut stock.bus);
        toolkit.cpu.step(&mut toolkit.bus);
        // Reverse the (HL) read and write without changing the elapsed clocks.
        toolkit.bus.probe.as_mut().unwrap().events.swap(2, 3);
        compare(&stock, &toolkit, "fault injection");
    }
}
