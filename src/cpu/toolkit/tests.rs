use crate::{GameBoy, Model, ModelPreference};

fn machine(model: Model, code: &[u8]) -> GameBoy {
    let mut rom = vec![0; 32768];
    rom[0x100..0x100 + code.len()].copy_from_slice(code);
    rom[0x14d] = 0xe7;
    let mut gb = GameBoy::new(&rom, ModelPreference::Force(model)).unwrap();
    gb.cpu.set_af(0x8ff0);
    gb.cpu.set_bc(0x0071);
    gb.cpu.set_de(0x0180);
    gb.cpu.set_hl(0xc023);
    gb.bus.write(gb.cpu.hl(), 0x81);
    gb
}

fn assert_dispatch(code: &[u8], hit: bool, expected: bool) {
    let path = |hit| if hit { "pilot" } else { "stock fallback" };
    assert!(
        hit == expected,
        "opcode={code:02x?}: expected {}, got {}",
        path(expected),
        path(hit)
    );
}

// Parity alone cannot distinguish an unimplemented instruction from a correct one.
#[test]
fn pilot_claims_exactly_its_base_and_cb_encodings() {
    for opcode in 0..=255 {
        for (code, expected) in [
            (
                [opcode, 0xff],
                matches!(
                    opcode,
                    0x06 | 0x80..=0xbf | 0xc6 | 0xce | 0xd6 | 0xde | 0xe6 | 0xee | 0xf6 | 0xfe
                ),
            ),
            ([0xcb, opcode], opcode <= 7),
        ] {
            let mut gb = machine(Model::Dmg, &code);
            let hit = gb.cpu.step_with::<true>(&mut gb.bus);
            assert_dispatch(&code, hit, expected);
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
    let mut pilot = machine(Model::Dmg, &[]);
    for op in 0..8u8 {
        let opcode = 0x80 | op << 3; // B is independent of A.
        // One recording per operation. Bind F at evaluation time, not at
        // decode time, so consecutive executions can have different carries.
        let carry_in = Expr::Input(2).rotate_left(3).high_bit();
        let out = super::accumulator(u32::from(op), Expr::Input(0), Expr::Input(1), carry_in);
        for a in 0..=255 {
            for b in 0..=255 {
                for f in [0, 0xf0] {
                    for gb in [&mut stock, &mut pilot] {
                        gb.cpu.a = a;
                        gb.cpu.b = b;
                        gb.cpu.f = f;
                    }
                    stock.cpu.dispatch::<false>(opcode, &mut stock.bus);
                    assert!(pilot.cpu.dispatch::<true>(opcode, &mut pilot.bus));
                    assert_eq!(
                        stock.cpu.af(),
                        pilot.cpu.af(),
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
    use super::{GameBoy, Model, assert_dispatch, machine};

    fn traced_machine(model: Model, code: &[u8]) -> GameBoy {
        let mut gb = machine(model, code);
        gb.bus.probe = Some(crate::trace::Probe::default());
        gb
    }

    fn snapshot(gb: &GameBoy) -> Vec<u8> {
        let mut bytes = vec![0; GameBoy::SAVE_STATE_BYTES];
        gb.save_state(&mut bytes).unwrap();
        bytes
    }

    fn compare(stock: &GameBoy, pilot: &GameBoy) {
        assert_eq!(stock.cpu, pilot.cpu);
        assert_eq!(stock.bus.dots(), pilot.bus.dots());
        let reference = stock.bus.probe.as_ref().unwrap();
        let candidate = pilot.bus.probe.as_ref().unwrap();
        assert_eq!(reference.ticks, candidate.ticks);
        assert!(!reference.events.is_empty());
        assert_eq!(reference.events, candidate.events, "ordered bus events");
        assert!(snapshot(stock) == snapshot(pilot), "machine state differs");
    }

    fn check(code: &[u8], expect_hit: bool, clocks: u64) {
        for model in [Model::Dmg, Model::Cgb] {
            let mut stock = traced_machine(model, code);
            let mut pilot = traced_machine(model, code);
            let start = pilot.bus.dots();
            stock.cpu.step_with::<false>(&mut stock.bus);
            let actual = pilot.cpu.step_with::<true>(&mut pilot.bus);
            assert_dispatch(code, actual, expect_hit);
            assert_eq!(pilot.bus.dots() - start, clocks, "{model:?} {code:02x?}");
            compare(&stock, &pilot);
        }
    }

    #[test]
    fn implemented_rows_execute_without_fallback() {
        check(&[0x06, 0xa5], true, 8);
        for r in 0..8 {
            check(&[0xc6 | r << 3, 0xff], true, 8);
            for op in 0..8 {
                check(&[0x80 | op << 3 | r], true, if r == 6 { 8 } else { 4 });
            }
            check(&[0xcb, r], true, if r == 6 { 16 } else { 8 });
        }
    }

    // On fallback stock reuses the pilot’s read. Check the bus contract
    // directly as well as comparing the two paths.
    #[test]
    fn cb_reads_once_and_only_bit_omits_writeback() {
        use retroflux_trace::sm83::bus::Kind::{Fetch, Read, Write};
        for opcode in 0..=255 {
            let mut stock = traced_machine(Model::Dmg, &[0xcb, opcode]);
            let mut pilot = traced_machine(Model::Dmg, &[0xcb, opcode]);
            stock.cpu.step_with::<false>(&mut stock.bus);
            pilot.cpu.step_with::<true>(&mut pilot.bus);
            compare(&stock, &pilot);
            let events = &stock.bus.probe.as_ref().unwrap().events;
            let expected: &[_] = match (opcode & 7, opcode >> 6) {
                (6, 1) => &[Fetch, Fetch, Read],
                (6, _) => &[Fetch, Fetch, Read, Write],
                _ => &[Fetch, Fetch],
            };
            assert!(
                events.iter().map(|e| e.kind).eq(expected.iter().copied()),
                "CB {opcode:02x}: {events:?}"
            );
            if opcode & 7 == 6 {
                assert_eq!((events[2].address, events[2].data), (0xc023, 0x81));
                let bit = (opcode >> 3) & 7;
                // Fixed vectors for 0x81 with carry set, independent of shift().
                let expected = match opcode >> 6 {
                    0 => [0x03, 0xc0, 0x03, 0xc0, 0x02, 0xc0, 0x18, 0x40][bit as usize],
                    1 => continue,
                    2 => 0x81 & !(1 << bit),
                    _ => 0x81 | (1 << bit),
                };
                assert_eq!((events[3].address, events[3].data), (0xc023, expected));
            }
        }
    }

    #[test]
    fn fallback_resumes_after_the_last_opcode_fetch() {
        check(&[0x0e, 0xcb], false, 8); // LD C,d8
        check(&[0x78], false, 4); // LD A,B
        check(&[0xcb, 0x08], false, 8); // RRC B
        check(&[0xcb, 0x46], false, 12); // BIT 0,(HL)
    }

    #[test]
    #[should_panic(expected = "ordered bus events")]
    fn checker_rejects_reordered_accesses_even_with_identical_final_state() {
        let mut stock = traced_machine(Model::Dmg, &[0xcb, 0x06]);
        let mut pilot = traced_machine(Model::Dmg, &[0xcb, 0x06]);
        stock.cpu.step_with::<false>(&mut stock.bus);
        pilot.cpu.step(&mut pilot.bus);
        // Reverse the (HL) read and write without changing the elapsed clocks.
        pilot.bus.probe.as_mut().unwrap().events.swap(2, 3);
        compare(&stock, &pilot);
    }
}
