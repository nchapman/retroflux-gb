//! SP offset expectations follow Gambatte's `libgambatte/src/cpu.cpp` at c29be25.
//! Copyright (C) 2007 by sinamas `<sinamas at users.sourceforge.net>`, GPL-2.0-only.

use super::{FLAG_C, FLAG_H, FLAG_N, FLAG_Z};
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
    gb.bus.write(gb.cpu.hl(), 0x81);
    gb
}

#[test]
fn illegal_bytes_only_fetch_and_retire() {
    for model in [Model::Dmg, Model::Cgb] {
        for opcode in [
            0xd3, 0xdb, 0xdd, 0xe3, 0xe4, 0xeb, 0xec, 0xed, 0xf4, 0xfc, 0xfd,
        ] {
            let mut gb = machine(model, &[opcode, 0x76]);
            let mut expected = gb.cpu.clone();
            expected.pc += 1;
            expected.instructions += 1;
            let dots = gb.bus.dots();
            gb.cpu.step(&mut gb.bus);
            assert_eq!(gb.cpu, expected, "{model:?} {opcode:02x}");
            assert_eq!(gb.bus.dots() - dots, 4, "{model:?} {opcode:02x}");
        }
    }
}

#[test]
fn pop_af_discards_the_low_nibble() {
    let mut gb = machine(Model::Dmg, &[0xf1]);
    gb.bus.write(gb.cpu.sp, 0xab);
    gb.bus.write(gb.cpu.sp + 1, 0x01);
    gb.cpu.step(&mut gb.bus);
    assert_eq!((gb.cpu.af(), gb.cpu.sp), (0x01a0, 0xc9fb));
}

#[test]
fn decimal_adjust_after_addition_and_subtraction() {
    for (a, f, result, flags) in [
        (0x45, 0, 0x45, 0),
        (0x9c, 0, 0x02, FLAG_C),
        (0x0a, 0, 0x10, 0),
        (0x9a, FLAG_H, 0, FLAG_Z | FLAG_C),
        (0, FLAG_Z, 0, FLAG_Z),
        (0x0e, FLAG_N | FLAG_H, 0x08, FLAG_N),
        (0x6d, FLAG_N | FLAG_C, 0x0d, FLAG_N | FLAG_C),
        (0x06, FLAG_N | FLAG_H, 0, FLAG_Z | FLAG_N),
        (0x0e, FLAG_N, 0x0e, FLAG_N),
    ] {
        let mut gb = machine(Model::Dmg, &[0x27]);
        gb.cpu.a = a;
        gb.cpu.f = f;
        gb.cpu.step(&mut gb.bus);
        assert_eq!(
            (gb.cpu.a, gb.cpu.f),
            (result, flags),
            "DAA {a:02x} F={f:02x}"
        );
    }
}

#[test]
fn decimal_adjust_for_every_accumulator_and_flag_combination() {
    let mut gb = machine(Model::Dmg, &[]);
    for a in 0..=255u8 {
        for f in (0..=0xf0).step_by(16) {
            // Signed BCD corrections indexed by N,H,C. For addition only,
            // an out-of-range digit also requests correction (Gambatte c29be25).
            let mut index = (f >> 4) & 7;
            if f & FLAG_N == 0 {
                if a % 16 >= 10 {
                    index |= 2;
                }
                if a >= 0x9a {
                    index |= 1;
                }
            }
            let adjustment = [0, 96, 6, 102, 0, -96, -6, -102][index as usize];
            let expected = a.wrapping_add_signed(adjustment);
            let flags = (f & FLAG_N) | ((index & 1) << 4) | if expected == 0 { FLAG_Z } else { 0 };
            gb.cpu.a = a;
            gb.cpu.f = f;
            gb.bus.begin_instruction();
            gb.cpu.dispatch(0x27, &mut gb.bus);
            assert_eq!(
                (gb.cpu.a, gb.cpu.f),
                (expected, flags),
                "DAA {a:02x} F={f:02x}"
            );
        }
    }
}

#[test]
fn rotate_shift_and_inc_dec_flag_boundaries() {
    // Accumulator rotates clear Z, CB shifts test the result. Only RL/RR
    // shift in the old carry; INC/DEC leave it untouched.
    for (code, a, f, result, flags) in [
        (&[0x07][..], 0x80, 0xe0, 0x01, FLAG_C),
        (&[0x1f], 0x01, FLAG_C, 0x80, FLAG_C),
        (&[0x1f], 0x01, 0, 0, FLAG_C),
        (&[0xcb, 0x17], 0x01, FLAG_C, 0x03, 0),
        (&[0xcb, 0x27], 0x80, FLAG_C | FLAG_Z, 0, FLAG_Z | FLAG_C),
        (&[0xcb, 0x2f], 0x81, 0, 0xc0, FLAG_C),
        (&[0xcb, 0x37], 0xf0, FLAG_C, 0x0f, 0),
        (&[0x3c], 0x0f, FLAG_C | FLAG_Z, 0x10, FLAG_C | FLAG_H),
        (&[0x3d], 0, FLAG_C, 0xff, FLAG_C | FLAG_N | FLAG_H),
        (&[0x3d], 0x10, FLAG_C, 0x0f, FLAG_C | FLAG_N | FLAG_H),
    ] {
        let mut gb = machine(Model::Dmg, code);
        gb.cpu.a = a;
        gb.cpu.f = f;
        gb.cpu.step(&mut gb.bus);
        assert_eq!((gb.cpu.a, gb.cpu.f), (result, flags), "{code:02x?}");
    }
}

#[test]
fn add_hl_preserves_zero_and_carries_from_bits_11_and_15() {
    let mut gb = machine(Model::Dmg, &[0x09]); // ADD HL,BC
    for (lhs, rhs, sum, flags) in [
        (0x00ff, 1, 0x0100, 0),
        (0x0fff, 1, 0x1000, FLAG_H),
        (0x8000, 0x8000, 0, FLAG_C),
        (0xffff, 1, 0, FLAG_H | FLAG_C),
    ] {
        for f in [0, 0xf0] {
            gb.cpu.pc = 0x100;
            gb.cpu.set_hl(lhs);
            gb.cpu.set_bc(rhs);
            gb.cpu.f = f;
            gb.cpu.step(&mut gb.bus);
            assert_eq!((gb.cpu.hl(), gb.cpu.f), (sum, flags | (f & FLAG_Z)));
        }
    }
}

#[test]
fn signed_sp_offsets_use_unsigned_byte_flags_for_both_destinations() {
    for opcode in [0xe8, 0xf8] {
        let mut gb = machine(Model::Dmg, &[]);
        // Execute from WRAM to vary the displacement without rebuilding the bus.
        gb.bus.write(0xc000, opcode);
        for (lo, disp, f) in retroflux_cpu::byte_cases([0, 0xf0]) {
            let sp = u16::from_le_bytes([lo, if disp < 128 { 0xff } else { 0 }]);
            let signed = i16::from(disp as i8);
            let sum = (i32::from(sp) + i32::from(signed)) as u16;
            // Gambatte's sp_plus_n tests carries into bits 4 and 8 by XOR.
            let carries = sp ^ signed as u16 ^ sum;
            let flags = (if carries & 16 != 0 { FLAG_H } else { 0 })
                | (if carries & 256 != 0 { FLAG_C } else { 0 });
            gb.bus.write(0xc001, disp);
            gb.cpu.pc = 0xc000;
            gb.cpu.sp = sp;
            gb.cpu.set_hl(0x1234);
            gb.cpu.f = f;
            gb.cpu.step(&mut gb.bus);
            let expected = if opcode == 0xe8 {
                (sum, 0x1234, flags)
            } else {
                (sp, sum, flags)
            };
            assert_eq!(
                (gb.cpu.sp, gb.cpu.hl(), gb.cpu.f),
                expected,
                "{opcode:02x} SP={sp:04x} disp={signed}"
            );
        }
    }
}

#[test]
fn inc_dec_preserve_carry_and_detect_nibble_wrap() {
    for (opcode, delta, n) in [(0x3c, 1, 0), (0x3d, -1, FLAG_N)] {
        let mut gb = machine(Model::Dmg, &[opcode]);
        for a in 0..=255u8 {
            for f in [0, 0xf0] {
                gb.cpu.pc = 0x100;
                gb.cpu.a = a;
                gb.cpu.f = f;
                gb.cpu.step(&mut gb.bus);
                let result = a.wrapping_add_signed(delta);
                let zero = if result == 0 { FLAG_Z } else { 0 };
                let half = if a / 16 != result / 16 { FLAG_H } else { 0 };
                assert_eq!(
                    (gb.cpu.a, gb.cpu.f),
                    (result, zero | n | half | (f & FLAG_C)),
                    "{opcode:02x} A={a:02x} F={f:02x}"
                );
            }
        }
    }
}

#[test]
fn cb_shifts_and_accumulator_rotates_for_every_byte_and_carry() {
    let mut gb = machine(Model::Dmg, &[]);
    for a in 0..=255u8 {
        for f in [0, 0xf0] {
            let incoming = u8::from(f & FLAG_C != 0);
            let left = a.wrapping_mul(2);
            let right = a / 2;
            let high = a / 128;
            let low = a % 2;
            let cases = [
                (left + high, high),
                (right + low * 128, low),
                (left + incoming, high),
                (right + incoming * 128, low),
                (left, high),
                (right + high * 128, low),
                (a % 16 * 16 + a / 16, 0),
                (right, low),
            ];
            for (op, (result, outgoing)) in cases.into_iter().enumerate() {
                let opcode = (op as u8) * 8 + 7;
                let carry = outgoing * FLAG_C;
                let zero = if result == 0 { FLAG_Z } else { 0 };
                gb.cpu.f = f;
                let write = gb.cpu.execute_cb(opcode, a);
                assert_eq!(
                    (write, gb.cpu.f),
                    (Some(result), zero | carry),
                    "CB {opcode:02x} A={a:02x} F={f:02x}"
                );
                if op < 4 {
                    gb.cpu.a = a;
                    gb.cpu.f = f;
                    gb.bus.begin_instruction();
                    gb.cpu.dispatch(opcode, &mut gb.bus);
                    assert_eq!(
                        (gb.cpu.a, gb.cpu.f),
                        (result, carry),
                        "{opcode:02x} A={a:02x} F={f:02x}"
                    );
                }
            }
        }
    }
}

#[test]
fn cb_bit_tests_preserve_carry_and_writes_preserve_all_flags() {
    let mut cpu = super::Cpu::default();
    for a in 0..=255u8 {
        for bit in 0..8 {
            let mask = 1 << bit;
            let set = a & mask != 0;
            let zero = if set { 0 } else { FLAG_Z };
            for f in (0..=0xf0).step_by(16) {
                cpu.f = f;
                let test = cpu.execute_cb(0x47 + bit * 8, a);
                assert_eq!((test, cpu.f), (None, zero | FLAG_H | (f & FLAG_C)));
                cpu.f = f;
                let reset = cpu.execute_cb(0x87 + bit * 8, a);
                assert_eq!((reset, cpu.f), (Some(if set { a - mask } else { a }), f));
                let write = cpu.execute_cb(0xc7 + bit * 8, a);
                assert_eq!((write, cpu.f), (Some(if set { a } else { a + mask }), f));
            }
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

// Widen before arithmetic and check the carry across bit 3 by XOR, not
// with Word's masked arithmetic. Each entry is the expected (A,F) pair.
fn alu_cases(a: u8, b: u8, f: u8) -> [(u8, u8); 8] {
    let zero = |v| if v == 0 { FLAG_Z } else { 0 };
    let arithmetic = |wide: i16, n: u8| {
        let result = wide as u8;
        let half = if (a ^ b ^ result) & 16 != 0 {
            FLAG_H
        } else {
            0
        };
        let carry = if (0..=255).contains(&wide) { 0 } else { FLAG_C };
        (result, zero(result) | n | half | carry)
    };
    let sum = i16::from(a) + i16::from(b);
    let diff = i16::from(a) - i16::from(b);
    let carry = i16::from(f & FLAG_C != 0);
    let sub = arithmetic(diff, FLAG_N);
    [
        arithmetic(sum, 0),
        arithmetic(sum + carry, 0),
        sub,
        arithmetic(diff - carry, FLAG_N),
        (a & b, zero(a & b) | FLAG_H),
        (a ^ b, zero(a ^ b)),
        (a | b, zero(a | b)),
        (a, sub.1),
    ]
}

#[test]
fn direct_and_recorded_accumulator_for_every_byte_pair_and_carry() {
    use retroflux_cpu::{Word, record::Expr};
    let mut gb = machine(Model::Dmg, &[]);
    for op in 0..8u8 {
        let opcode = 0x80 | op << 3; // B is independent of A.
        let carry_in = Expr::Input(2).rotate_left(3).high_bit();
        let out = super::accumulator(op, Expr::Input(0), Expr::Input(1), carry_in);
        for (a, b, f) in retroflux_cpu::byte_cases([0, 0xf0]) {
            let expected = alu_cases(a, b, f)[op as usize];
            gb.cpu.a = a;
            gb.cpu.b = b;
            gb.cpu.f = f;
            gb.bus.begin_instruction();
            gb.cpu.dispatch(opcode, &mut gb.bus);
            assert_eq!(
                (gb.cpu.a, gb.cpu.f),
                expected,
                "opcode={opcode:02x} {a} {b} {f}"
            );

            let read = |i: usize| [a, b, f][i];
            let recorded = out.write.as_ref().map_or(a, |result| result.eval(read));
            let flags = super::flags(
                out.zero.eval(read),
                out.subtract,
                out.half.eval(read),
                out.carry.eval(read),
            );
            assert_eq!(
                (recorded, flags),
                expected,
                "recorded {opcode:02x} {a} {b} {f}"
            );
        }
    }
}

fn pending_vblank(model: Model, code: &[u8]) -> GameBoy {
    let mut gb = machine(model, code);
    gb.bus.write(0xffff, 1);
    gb.bus.write(0xff0f, 1);
    gb
}

#[test]
fn pending_halt_repeats_the_next_byte_only_on_dmg() {
    for model in [Model::Dmg, Model::Cgb] {
        let mut gb = pending_vblank(model, &[0x76, 0x06, 0xa5]);
        let dots = gb.bus.dots();
        gb.cpu.step(&mut gb.bus);
        assert!(!gb.cpu.halted);
        assert_eq!(gb.cpu.halt_bug, model == Model::Dmg);
        gb.cpu.step(&mut gb.bus);
        let expected = if model.is_cgb() {
            (0xa5, 0x103, 16)
        } else {
            (0x06, 0x102, 12)
        };
        assert_eq!((gb.cpu.b, gb.cpu.pc, gb.bus.dots() - dots), expected);
    }
}

#[test]
fn second_ei_does_not_postpone_interrupt_and_reti_restores_pc() {
    for model in [Model::Dmg, Model::Cgb] {
        let mut gb = pending_vblank(model, &[0xfb, 0xfb, 0xf3]);
        gb.cpu.step(&mut gb.bus);
        assert!(gb.cpu.ime && std::mem::take(&mut gb.cpu.ei_defer));
        gb.cpu.step(&mut gb.bus);
        assert!(gb.cpu.ime && !gb.cpu.ei_defer);
        let vector = gb.bus.acknowledge_interrupt().unwrap();
        gb.cpu.service_interrupt(&mut gb.bus, vector);
        assert_eq!(gb.cpu.pc, 0x40);
        gb.cpu.step(&mut gb.bus);
        assert_eq!(gb.cpu.pc, 0x102);
        assert!(gb.cpu.ime && !gb.cpu.ei_defer);
        gb.cpu.step(&mut gb.bus);
        assert!(!gb.cpu.ime);
    }
}

#[cfg(feature = "trace")]
mod traced {
    use super::{Model, machine, pending_vblank};
    use crate::trace::Probe;
    use retroflux_trace::sm83::bus::Kind::{self, Fetch, Read, Write};

    fn events(probe: &Probe) -> Vec<(u64, Kind, u16, u8)> {
        probe
            .events
            .iter()
            .map(|e| (e.ticks, e.kind, e.address, e.data))
            .collect()
    }

    // Fixed vectors for 0x81 with carry clear and set. BIT preserves C,
    // RES/SET preserve F, and SWAP is the only shift here that clears C.
    fn cb_result(opcode: u8, f: u8) -> (Option<u8>, u8) {
        let bit = (opcode >> 3) & 7;
        let shifts = if f == 0 {
            [3, 0xc0, 2, 0x40, 2, 0xc0, 0x18, 0x40]
        } else {
            [3, 0xc0, 3, 0xc0, 2, 0xc0, 0x18, 0x40]
        };
        match opcode >> 6 {
            0 => (Some(shifts[bit as usize]), if bit == 6 { 0 } else { 0x10 }),
            1 => (
                None,
                (f & 0x10) | if matches!(bit, 0 | 7) { 0x20 } else { 0xa0 },
            ),
            2 => (Some(0x81 & !(1 << bit)), f),
            _ => (Some(0x81 | (1 << bit)), f),
        }
    }

    #[test]
    fn every_cb_byte_fetches_twice_and_only_bit_skips_memory_writeback() {
        for model in [Model::Dmg, Model::Cgb] {
            for opcode in 0..=255 {
                for f in [0, 0xf0] {
                    let mut gb = machine(model, &[0xcb, opcode]);
                    let dst = usize::from(opcode & 7);
                    if dst != 6 {
                        gb.cpu.set_bc(0x8181);
                        gb.cpu.set_de(0x8181);
                        gb.cpu.set_hl(0x8181);
                        gb.cpu.a = 0x81;
                    }
                    gb.cpu.f = f;
                    gb.bus.probe = Some(Probe::default());
                    gb.cpu.step(&mut gb.bus);
                    let probe = gb.bus.probe.as_ref().unwrap();
                    let mut expected = vec![(0, Fetch, 0x100, 0xcb), (4, Fetch, 0x101, opcode)];
                    let (write, flags) = cb_result(opcode, f);
                    let cpu = &gb.cpu;
                    assert_eq!(cpu.f, flags, "{model:?} CB {opcode:02x} F={f:02x}");
                    if dst == 6 {
                        expected.push((8, Read, 0xc023, 0x81));
                        if let Some(data) = write {
                            expected.push((12, Write, 0xc023, data));
                        }
                    } else {
                        let mut registers = [0x81; 8];
                        registers[dst] = write.unwrap_or(0x81);
                        let actual = [
                            cpu.b,
                            cpu.c,
                            cpu.d,
                            cpu.e,
                            cpu.h,
                            cpu.l,
                            gb.bus.peek_raw(0xc023),
                            cpu.a,
                        ];
                        assert_eq!(actual, registers, "{model:?} CB {opcode:02x} F={f:02x}");
                    }
                    assert_eq!(
                        events(probe),
                        expected,
                        "{model:?} CB {opcode:02x} F={f:02x}"
                    );
                    assert_eq!(probe.ticks, expected.len() as u64 * 4);
                }
            }
        }
    }

    #[test]
    fn conditional_call_reads_both_operands_before_any_stack_writes() {
        for model in [Model::Dmg, Model::Cgb] {
            for (opcode, mask, set) in [
                (0xc4, 0x80, false),
                (0xcc, 0x80, true),
                (0xd4, 0x10, false),
                (0xdc, 0x10, true),
            ] {
                for f in [0, 0x10, 0x80, 0x90] {
                    let mut gb = machine(model, &[opcode, 0xe7, 0xc3]);
                    gb.cpu.f = f;
                    gb.bus.probe = Some(Probe::default());
                    gb.cpu.step(&mut gb.bus);
                    let probe = gb.bus.probe.unwrap();
                    let mut expected = vec![
                        (0, Fetch, 0x100, opcode),
                        (4, Read, 0x101, 0xe7),
                        (8, Read, 0x102, 0xc3),
                    ];
                    if (f & mask != 0) == set {
                        expected.extend([(16, Write, 0xc9f8, 1), (20, Write, 0xc9f7, 3)]);
                        assert_eq!((gb.cpu.pc, gb.cpu.sp, probe.ticks), (0xc3e7, 0xc9f7, 24));
                    } else {
                        assert_eq!((gb.cpu.pc, gb.cpu.sp, probe.ticks), (0x103, 0xc9f9, 12));
                    }
                    assert_eq!(
                        events(&probe),
                        expected,
                        "{model:?} CALL {opcode:02x} F={f:02x}"
                    );
                }
            }
        }
    }

    #[test]
    fn stop_switches_speed_and_skips_padding_without_reading_it() {
        let mut gb = pending_vblank(Model::Cgb, &[0x10, 0xff, 0xcb, 0x06, 0x10, 0xff]);
        for (pc, double) in [(0x102, true), (0x106, false)] {
            gb.bus.write(0xff4d, 1);
            gb.bus.probe = Some(Probe::default());
            gb.cpu.step(&mut gb.bus);
            assert_eq!(gb.cpu.pc, pc);
            assert!(!gb.cpu.halted);
            assert_eq!(gb.bus.probe.as_ref().unwrap().events.len(), 1);
            let dots = gb.bus.dots();
            let ticks = gb.bus.probe.as_ref().unwrap().ticks;
            gb.cpu.step(&mut gb.bus);
            // RLC (HL) at double speed, then NOP back at normal speed.
            let elapsed = (
                gb.bus.dots() - dots,
                gb.bus.probe.as_ref().unwrap().ticks - ticks,
            );
            assert_eq!(elapsed, if double { (8, 16) } else { (4, 4) });
        }
    }
}
