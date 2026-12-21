//! Instruction expectations follow Gambatte's `libgambatte/src/cpu.cpp` at c29be25.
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
fn immediate_pairs_select_sp_not_af_and_wrap_as_words() {
    for (index, load, inc, dec) in [
        (0, 0x01, 0x03, 0x0b),
        (1, 0x11, 0x13, 0x1b),
        (2, 0x21, 0x23, 0x2b),
        (3, 0x31, 0x33, 0x3b),
    ] {
        let mut gb = machine(Model::Dmg, &[load, 0xff, 0xff, inc, dec]);
        let mut expected = [0xc1af, 0xc280, 0xc023, 0xc9f9];
        for value in [0xffff, 0, 0xffff] {
            gb.cpu.step(&mut gb.bus);
            expected[index] = value;
            let cpu = &gb.cpu;
            assert_eq!([cpu.bc(), cpu.de(), cpu.hl(), cpu.sp], expected);
            assert_eq!(cpu.af(), 0x8ff0);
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
    let values = [0u16, 1, 0x00ff, 0x0fff, 0x1000, 0x7fff, 0x8000, 0xffff];
    for opcode in [0x09, 0x19, 0x29, 0x39] {
        let mut gb = machine(Model::Dmg, &[opcode]);
        for (lhs, rhs, f) in retroflux_cpu::operand_cases(values, [0, FLAG_Z, 0x70, 0xf0]) {
            gb.cpu.pc = 0x100;
            gb.cpu.set_hl(lhs);
            gb.cpu.f = f;
            match opcode {
                0x09 => gb.cpu.set_bc(rhs),
                0x19 => gb.cpu.set_de(rhs),
                0x29 if rhs != lhs => continue, // ADD HL,HL reads the original pair twice.
                0x29 => {}
                0x39 => gb.cpu.sp = rhs,
                _ => unreachable!(),
            }
            let wide = u32::from(lhs) + u32::from(rhs);
            let carries = lhs ^ rhs ^ wide as u16;
            let mut expected = gb.cpu.clone();
            expected.set_hl(wide as u16);
            expected.f = (f & FLAG_Z)
                | (if carries & 0x1000 != 0 { FLAG_H } else { 0 })
                | (if wide > 0xffff { FLAG_C } else { 0 });
            expected.pc += 1;
            expected.instructions += 1;
            gb.cpu.step(&mut gb.bus);
            assert_eq!(
                gb.cpu, expected,
                "{opcode:02x} HL={lhs:04x} rhs={rhs:04x} F={f:02x}"
            );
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
        // Rebind C independently of Z/N/H at carry and borrow boundaries.
        let edges = [0, 1, 0x0f, 0x10, 0x7f, 0x80, 0xff];
        let split_flags = retroflux_cpu::operand_cases(edges, [FLAG_C, FLAG_Z | FLAG_N | FLAG_H]);
        for (a, b, f) in retroflux_cpu::byte_cases([0, 0xf0]).chain(split_flags) {
            let expected = alu_cases(a, b, f)[op as usize];
            gb.cpu.a = a;
            gb.cpu.b = b;
            gb.cpu.f = f;
            gb.bus.begin_instruction();
            gb.cpu.dispatch(opcode, &mut gb.bus);
            assert_eq!(
                (gb.cpu.a, gb.cpu.f),
                expected,
                "direct {opcode:02x} A={a:02x} B={b:02x} F={f:02x}"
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
                "recorded {opcode:02x} A={a:02x} B={b:02x} F={f:02x}"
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
        let start = gb.bus.dots();
        gb.cpu.run_until(&mut gb.bus, start + 4);
        assert_eq!(gb.cpu.pc, 0x101);
        assert!(gb.cpu.ime && !gb.cpu.ei_defer);
        gb.cpu.run_until(&mut gb.bus, start + 8);
        assert_eq!(
            (gb.cpu.pc, gb.cpu.sp, gb.bus.dots() - start),
            (0x40, 0xc9f7, 28)
        );
        assert!(!gb.cpu.ime && !gb.cpu.ei_defer);
        gb.cpu.step_and_dispatch(&mut gb.bus); // RETI
        assert_eq!((gb.cpu.pc, gb.cpu.sp), (0x102, 0xc9f9));
        assert!(gb.cpu.ime && !gb.cpu.ei_defer);
        gb.cpu.step_and_dispatch(&mut gb.bus); // DI
        assert!(!gb.cpu.ime);
    }
}

#[test]
fn di_cancels_ei_and_an_illegal_byte_retires_before_interrupt_entry() {
    let mut gb = pending_vblank(Model::Dmg, &[0xfb, 0xf3, 0xfb, 0xd3]);
    let start = gb.bus.dots();
    gb.cpu.run_until(&mut gb.bus, start + 8);
    assert_eq!((gb.cpu.pc, gb.bus.interrupts().pending()), (0x102, 1));
    assert!(!gb.cpu.ime && !gb.cpu.ei_defer);
    gb.cpu.run_until(&mut gb.bus, start + 16);
    assert_eq!(
        (gb.cpu.pc, gb.cpu.instructions, gb.bus.dots() - start),
        (0x40, 4, 36)
    );
    assert_eq!(gb.bus.peek_raw(gb.cpu.sp), 4);
    assert_eq!(gb.bus.interrupts().pending(), 0);
}

#[test]
fn interrupt_ends_halt_or_stop_without_fetching_the_next_instruction() {
    for model in [Model::Dmg, Model::Cgb] {
        for (opcode, next, wait) in [(0x76, 0x101, 0), (0x10, 0x102, 0x8000)] {
            let mut gb = machine(model, &[opcode, 0xff, 0xff]);
            gb.cpu.ime = true;
            gb.run_one(u64::MAX);
            assert!(gb.cpu.halted);
            assert_eq!((gb.cpu.pc, gb.cpu.switch_wait), (next, wait));
            gb.bus.write(0xffff, 1);
            gb.bus.write(0xff0f, 1);
            let start = gb.bus.dots();
            gb.run_one(u64::MAX);
            assert_eq!(gb.bus.dots() - start, if model.is_cgb() { 28 } else { 24 });
            assert!(!gb.cpu.halted && !gb.cpu.ime && !gb.cpu.halt_bug);
            assert_eq!(
                (gb.cpu.pc, gb.cpu.switch_wait, gb.cpu.instructions),
                (0x40, 0, 1)
            );
            gb.run_one(u64::MAX); // RETI
            assert_eq!((gb.cpu.pc, gb.cpu.instructions), (next, 2));
        }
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

    fn step_events(gb: &mut crate::GameBoy) -> Vec<(u64, Kind, u16, u8)> {
        gb.bus.probe = Some(Probe::default());
        gb.cpu.step(&mut gb.bus);
        events(&gb.bus.probe.take().unwrap())
    }

    #[test]
    fn move_matrix_uses_the_original_hl_and_halt_has_no_operand_access() {
        let initial = [0xc1, 0xaf, 0xc2, 0x80, 0xc0, 0x23, 0x81, 0x8f];
        for opcode in 0x40..=0x7f {
            let mut gb = machine(Model::Dmg, &[opcode]);
            let mut expected = initial;
            let mut traffic = vec![(0, Fetch, 0x100, opcode)];
            if opcode != 0x76 {
                let src = usize::from(opcode & 7);
                let dst = usize::from((opcode >> 3) & 7);
                expected[dst] = initial[src];
                if src == 6 {
                    traffic.push((4, Read, 0xc023, initial[src]));
                } else if dst == 6 {
                    traffic.push((4, Write, 0xc023, initial[src]));
                }
            }
            assert_eq!(step_events(&mut gb), traffic, "opcode {opcode:02x}");
            let cpu = &gb.cpu;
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
            assert_eq!(actual, expected, "opcode {opcode:02x}");
            assert_eq!(cpu.halted, opcode == 0x76);
            assert_eq!(cpu.f, 0xf0);
        }
    }

    #[test]
    fn indirect_a_uses_the_old_address_before_updating_hl() {
        for (store, load, address, hl) in [
            (0x02, 0x0a, 0xc1af, 0xc023),
            (0x12, 0x1a, 0xc280, 0xc023),
            (0x22, 0x2a, 0xc023, 0xc024),
            (0x32, 0x3a, 0xc023, 0xc022),
        ] {
            for opcode in [store, load] {
                let mut gb = machine(Model::Dmg, &[opcode]);
                gb.bus.write(address, 0x52);
                let (kind, data) = if opcode == store {
                    (Write, 0x8f)
                } else {
                    (Read, 0x52)
                };
                assert_eq!(
                    step_events(&mut gb),
                    [(0, Fetch, 0x100, opcode), (4, kind, address, data)]
                );
                assert_eq!((gb.cpu.hl(), gb.cpu.a), (hl, data));
                assert_eq!((gb.cpu.bc(), gb.cpu.de()), (0xc1af, 0xc280));
            }
        }
        for (opcode, address, next) in [(0x22, 0xffff, 0), (0x32, 0, 0xffff)] {
            let mut gb = machine(Model::Dmg, &[opcode]);
            gb.cpu.set_hl(address);
            assert_eq!(
                step_events(&mut gb),
                [(0, Fetch, 0x100, opcode), (4, Write, address, 0x8f)]
            );
            assert_eq!(gb.cpu.hl(), next);
        }
    }

    #[test]
    fn high_and_absolute_transfers_read_only_the_required_immediates() {
        for (store, load, operands, address) in [
            (0xe2, 0xf2, &[][..], 0xffaf),
            (0xe0, 0xf0, &[0x92], 0xff92),
            (0xea, 0xfa, &[0x64, 0xc3], 0xc364),
        ] {
            for opcode in [store, load] {
                let mut code = vec![opcode];
                code.extend_from_slice(operands);
                let mut gb = machine(Model::Cgb, &code);
                gb.bus.write(address, 0x42);
                let mut expected = vec![(0, Fetch, 0x100, opcode)];
                for (i, &byte) in operands.iter().enumerate() {
                    expected.push((4 + i as u64 * 4, Read, 0x101 + i as u16, byte));
                }
                let (kind, data) = if opcode == store {
                    (Write, 0x8f)
                } else {
                    (Read, 0x42)
                };
                expected.push((code.len() as u64 * 4, kind, address, data));
                assert_eq!(step_events(&mut gb), expected);
                assert_eq!((gb.cpu.pc, gb.cpu.a), (0x100 + code.len() as u16, data));
            }
        }
    }

    #[test]
    fn memory_immediate_and_read_modify_write_have_distinct_read_cycles() {
        for (opcode, address, input, output) in [
            (0x36, 0x101, 0x57, 0x57),
            (0x34, 0xc023, 0x81, 0x82),
            (0x35, 0xc023, 0x81, 0x80),
        ] {
            let mut gb = machine(Model::Dmg, &[opcode, 0x57]);
            assert_eq!(
                step_events(&mut gb),
                [
                    (0, Fetch, 0x100, opcode),
                    (4, Read, address, input),
                    (8, Write, 0xc023, output),
                ]
            );
        }
    }

    #[test]
    fn store_sp_wraps_the_second_write() {
        let mut gb = machine(Model::Dmg, &[0x08, 0xff, 0xff]);
        assert_eq!(
            step_events(&mut gb),
            [
                (0, Fetch, 0x100, 8),
                (4, Read, 0x101, 0xff),
                (8, Read, 0x102, 0xff),
                (12, Write, 0xffff, 0xf9),
                (16, Write, 0, 0xc9),
            ]
        );
    }

    #[test]
    fn stack_pairs_push_high_first_and_pop_low_first() {
        for (index, push, pop, hi, lo) in [
            (0, 0xc5, 0xc1, 0xc1, 0xaf),
            (1, 0xd5, 0xd1, 0xc2, 0x80),
            (2, 0xe5, 0xe1, 0xc0, 0x23),
            (3, 0xf5, 0xf1, 0x8f, 0xf0),
        ] {
            let mut gb = machine(Model::Dmg, &[push, pop]);
            assert_eq!(
                step_events(&mut gb),
                [
                    (0, Fetch, 0x100, push),
                    (8, Write, 0xc9f8, hi),
                    (12, Write, 0xc9f7, lo),
                ]
            );
            gb.cpu.set_bc(0);
            gb.cpu.set_de(0);
            gb.cpu.set_hl(0);
            gb.cpu.set_af(0);
            assert_eq!(
                step_events(&mut gb),
                [
                    (0, Fetch, 0x101, pop),
                    (4, Read, 0xc9f7, lo),
                    (8, Read, 0xc9f8, hi),
                ]
            );
            let mut expected = [0; 4];
            expected[index] = u16::from_be_bytes([hi, lo]);
            let cpu = &gb.cpu;
            assert_eq!([cpu.bc(), cpu.de(), cpu.hl(), cpu.af()], expected);
            assert_eq!(cpu.sp, 0xc9f9);
        }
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
    fn restart_vectors_push_the_post_fetch_pc_high_byte_first() {
        for (opcode, vector) in [
            (0xc7, 0x00),
            (0xcf, 0x08),
            (0xd7, 0x10),
            (0xdf, 0x18),
            (0xe7, 0x20),
            (0xef, 0x28),
            (0xf7, 0x30),
            (0xff, 0x38),
        ] {
            let mut gb = machine(Model::Dmg, &[]);
            // Cross a page so both return bytes differ from the opcode address.
            gb.cpu.pc = 0xc0ff;
            gb.bus.write(0xc0ff, opcode);
            let mut expected = gb.cpu.clone();
            expected.pc = vector;
            expected.sp -= 2;
            expected.instructions += 1;
            let traffic = step_events(&mut gb);
            assert_eq!(
                traffic,
                [
                    (0, Fetch, 0xc0ff, opcode),
                    (8, Write, 0xc9f8, 0xc1),
                    (12, Write, 0xc9f7, 0x00),
                ],
                "RST {opcode:02x} vector={vector:04x}"
            );
            assert_eq!(gb.cpu, expected, "RST {opcode:02x} events={traffic:02x?}");
        }
    }

    #[test]
    fn conditional_jumps_always_read_the_target_but_only_taken_returns_touch_the_stack() {
        for (jr, jp, ret, mask, set) in [
            (0x20, 0xc2, 0xc0, 0x80, false),
            (0x28, 0xca, 0xc8, 0x80, true),
            (0x30, 0xd2, 0xd0, 0x10, false),
            (0x38, 0xda, 0xd8, 0x10, true),
        ] {
            for f in [0, 0x10, 0x80, 0x90] {
                let taken = (f & mask != 0) == set;
                let mut gb = machine(Model::Dmg, &[jr, 0x80]);
                gb.cpu.f = f;
                assert_eq!(
                    step_events(&mut gb),
                    [(0, Fetch, 0x100, jr), (4, Read, 0x101, 0x80)]
                );
                assert_eq!(gb.cpu.pc, if taken { 0x82 } else { 0x102 });

                let mut gb = machine(Model::Dmg, &[jp, 0x12, 0x34]);
                gb.cpu.f = f;
                assert_eq!(
                    step_events(&mut gb),
                    [
                        (0, Fetch, 0x100, jp),
                        (4, Read, 0x101, 0x12),
                        (8, Read, 0x102, 0x34),
                    ]
                );
                assert_eq!(gb.cpu.pc, if taken { 0x3412 } else { 0x103 });

                let mut gb = machine(Model::Dmg, &[ret]);
                gb.cpu.f = f;
                gb.bus.write(0xc9f9, 0x12);
                gb.bus.write(0xc9fa, 0x34);
                let mut expected = vec![(0, Fetch, 0x100, ret)];
                if taken {
                    expected.extend([(8, Read, 0xc9f9, 0x12), (12, Read, 0xc9fa, 0x34)]);
                }
                assert_eq!(step_events(&mut gb), expected);
                assert_eq!(
                    (gb.cpu.pc, gb.cpu.sp),
                    if taken {
                        (0x3412, 0xc9fb)
                    } else {
                        (0x101, 0xc9f9)
                    }
                );
            }
        }
    }

    #[test]
    fn halt_bug_reuses_the_prefix_as_the_cb_opcode_only_once() {
        let mut gb = pending_vblank(Model::Dmg, &[0x76, 0xcb, 0x00]);
        gb.cpu.e = 0;
        gb.bus.probe = Some(Probe::default());
        let limit = gb.bus.dots() + 16;
        gb.cpu.run_until(&mut gb.bus, limit);
        assert_eq!((gb.cpu.pc, gb.cpu.e, gb.cpu.instructions), (0x103, 2, 3)); // CB CB = SET 1,E
        assert_eq!(
            events(gb.bus.probe.as_ref().unwrap()),
            [
                (0, Fetch, 0x100, 0x76),
                (4, Fetch, 0x101, 0xcb),
                (8, Fetch, 0x101, 0xcb),
                (12, Fetch, 0x102, 0),
            ]
        );
    }

    #[test]
    fn ei_call_then_reti_dispatches_the_remaining_request_before_the_target_fetch() {
        let mut gb = machine(Model::Dmg, &[0xfb, 0xcd, 0x34, 0x12]);
        gb.bus.write(0xffff, 5);
        gb.bus.write(0xff0f, 5);
        gb.bus.probe = Some(Probe::default());
        let start = gb.bus.dots();
        gb.cpu.run_until(&mut gb.bus, start + 28);
        assert_eq!((gb.cpu.pc, gb.bus.interrupts().pending()), (0x40, 4));
        gb.cpu.step_and_dispatch(&mut gb.bus); // RETI into an already pending timer
        assert_eq!(
            (gb.cpu.pc, gb.cpu.sp, gb.cpu.instructions),
            (0x50, 0xc9f5, 3)
        );
        assert_eq!(gb.bus.interrupts().pending(), 0);
        let probe = gb.bus.probe.unwrap();
        assert_eq!(probe.ticks, 84);
        assert_eq!(
            events(&probe),
            [
                (0, Fetch, 0x100, 0xfb),
                (4, Fetch, 0x101, 0xcd),
                (8, Read, 0x102, 0x34),
                (12, Read, 0x103, 0x12),
                (20, Write, 0xc9f8, 1),
                (24, Write, 0xc9f7, 4),
                (36, Write, 0xc9f6, 0x12),
                (40, Write, 0xc9f5, 0x34),
                (48, Fetch, 0x40, 0xd9),
                (52, Read, 0xc9f5, 0x34),
                (56, Read, 0xc9f6, 0x12),
                (72, Write, 0xc9f6, 0x12),
                (76, Write, 0xc9f5, 0x34),
            ]
        );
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
