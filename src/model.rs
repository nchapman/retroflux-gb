//! Console model selection. The cartridge header decides unless the user
//! overrides it through the `retroflux_gb_model` core option.

/// Console hardware to emulate. SGB palette choices do not select a
/// different machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Model {
    /// Original Game Boy.
    Dmg,
    /// Game Boy Color, including CPU speed switching.
    Cgb,
}

impl Model {
    /// Whether Color hardware is selected, regardless of current CPU speed.
    pub fn is_cgb(self) -> bool {
        self == Self::Cgb
    }
}

/// How the model is chosen for a cartridge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelPreference {
    /// CGB when bit 7 of header byte `$143` is set, else DMG.
    Auto,
    /// Override the header, even for a cartridge that requests Color hardware.
    Force(Model),
    /// Follow the header and expose the GBA startup signature to Color games.
    Gba,
}

impl ModelPreference {
    /// SDK option value for [`Self::Auto`].
    pub const AUTO_KEY: &'static str = "Auto";
    /// SDK option value for forcing [`Model::Dmg`].
    pub const DMG_KEY: &'static str = "DMG";
    /// SDK option value for forcing [`Model::Cgb`].
    pub const CGB_KEY: &'static str = "CGB";
    /// SDK option value for Game Boy Advance enhancements in Color games.
    pub const GBA_KEY: &'static str = "GBA";
    /// Accepted values of [`crate::MODEL_OPTION`], default first.
    pub const CHOICES: &'static [&'static str] =
        &[Self::AUTO_KEY, Self::DMG_KEY, Self::CGB_KEY, Self::GBA_KEY];

    /// Parse a case-sensitive SDK option value. Unknown values return `None`.
    pub fn parse(key: &str) -> Option<Self> {
        match key {
            Self::AUTO_KEY => Some(Self::Auto),
            Self::GBA_KEY => Some(Self::Gba),
            Self::DMG_KEY => Some(Self::Force(Model::Dmg)),
            Self::CGB_KEY => Some(Self::Force(Model::Cgb)),
            _ => None,
        }
    }

    /// Resolve against the cartridge header's CGB flag (`$143`).
    pub fn resolve(self, header_cgb_flag: u8) -> Model {
        match self {
            Self::Auto | Self::Gba if header_cgb_flag & 0x80 != 0 => Model::Cgb,
            Self::Auto | Self::Gba => Model::Dmg,
            Self::Force(model) => model,
        }
    }
}

impl crate::state::StateValue for Model {
    const SIZE: usize = 1;
    fn write(&self, writer: &mut crate::state::Writer<'_>) {
        writer.put(u8::from(*self == Self::Cgb));
    }
    fn read(reader: &mut crate::state::Reader<'_>) -> Result<Self, crate::state::StateError> {
        match reader.get::<u8>()? {
            0 => Ok(Self::Dmg),
            1 => Ok(Self::Cgb),
            _ => Err(crate::state::StateError::Corrupt),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_uses_only_bit_seven_even_for_nonstandard_flags() {
        for flag in 0..=u8::MAX {
            let expected = if flag < 0x80 { Model::Dmg } else { Model::Cgb };
            assert_eq!(ModelPreference::Auto.resolve(flag), expected, "{flag:#04x}");
            for model in [Model::Dmg, Model::Cgb] {
                assert_eq!(ModelPreference::Force(model).resolve(flag), model);
            }
        }
    }
}
