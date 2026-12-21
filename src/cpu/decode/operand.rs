//! SM83 operand encodings following Gambatte's `libgambatte/src/cpu.cpp` at c29be25.
//! Copyright (C) 2007 by sinamas `<sinamas at users.sourceforge.net>`, GPL-2.0-only.

use super::{Bus, Cpu};

/// Selection alone never touches the bus. In particular, the two `(HL)`
/// selectors in HALT do not imply a read or a write.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Operand {
    B,
    C,
    D,
    E,
    H,
    L,
    IndirectHl,
    A,
}

impl Operand {
    #[inline(always)]
    pub(super) fn decode(bits: u8) -> Self {
        match bits {
            0 => Self::B,
            1 => Self::C,
            2 => Self::D,
            3 => Self::E,
            4 => Self::H,
            5 => Self::L,
            6 => Self::IndirectHl,
            7 => Self::A,
            _ => unreachable!("three-bit operand selector"),
        }
    }

    #[inline(always)]
    pub(super) fn read(self, cpu: &Cpu, bus: &mut Bus) -> u8 {
        match self {
            Self::B => cpu.b,
            Self::C => cpu.c,
            Self::D => cpu.d,
            Self::E => cpu.e,
            Self::H => cpu.h,
            Self::L => cpu.l,
            Self::IndirectHl => Cpu::read(bus, cpu.hl()),
            Self::A => cpu.a,
        }
    }

    #[inline(always)]
    pub(super) fn write(self, cpu: &mut Cpu, bus: &mut Bus, value: u8) {
        match self {
            Self::B => cpu.b = value,
            Self::C => cpu.c = value,
            Self::D => cpu.d = value,
            Self::E => cpu.e = value,
            Self::H => cpu.h = value,
            Self::L => cpu.l = value,
            Self::IndirectHl => Cpu::write(bus, cpu.hl(), value),
            Self::A => cpu.a = value,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Pair {
    Bc,
    De,
    Hl,
    Sp,
    Af,
}

impl Pair {
    pub(super) const GENERAL: [Self; 4] = [Self::Bc, Self::De, Self::Hl, Self::Sp];
    pub(super) const STACK: [Self; 4] = [Self::Bc, Self::De, Self::Hl, Self::Af];

    #[inline(always)]
    pub(super) fn read(self, cpu: &Cpu) -> u16 {
        match self {
            Self::Bc => cpu.bc(),
            Self::De => cpu.de(),
            Self::Hl => cpu.hl(),
            Self::Sp => cpu.sp,
            Self::Af => cpu.af(),
        }
    }

    #[inline(always)]
    pub(super) fn write(self, cpu: &mut Cpu, value: u16) {
        match self {
            Self::Bc => cpu.set_bc(value),
            Self::De => cpu.set_de(value),
            Self::Hl => cpu.set_hl(value),
            Self::Sp => cpu.sp = value,
            Self::Af => cpu.set_af(value),
        }
    }
}
