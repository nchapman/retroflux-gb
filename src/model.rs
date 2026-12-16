//! Console model selection. The cartridge header decides unless the user
//! overrides it through the `retroflux_gb_model` core option.

/// Which console the machine behaves as. SGB and AGB differences are not
/// modelled yet; SGB-enhanced cartridges run as DMG.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Model {
    Dmg,
    Cgb,
}

impl Model {
    /// The CPU clock in T-cycles per second is the same for both models; CGB
    /// doubles its effective speed through KEY1 rather than a new rate.
    pub fn is_cgb(self) -> bool {
        self == Self::Cgb
    }
}

/// How the model is chosen for a cartridge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelPreference {
    /// CGB when the header asks for it (`$143 = $80` or `$C0`), else DMG.
    Auto,
    Force(Model),
}

impl ModelPreference {
    pub const AUTO_KEY: &'static str = "Auto";
    pub const DMG_KEY: &'static str = "DMG";
    pub const CGB_KEY: &'static str = "CGB";
    pub const CHOICES: &'static [&'static str] = &[Self::AUTO_KEY, Self::DMG_KEY, Self::CGB_KEY];

    pub fn parse(key: &str) -> Option<Self> {
        match key {
            Self::AUTO_KEY => Some(Self::Auto),
            Self::DMG_KEY => Some(Self::Force(Model::Dmg)),
            Self::CGB_KEY => Some(Self::Force(Model::Cgb)),
            _ => None,
        }
    }

    /// Resolve against the cartridge header's CGB flag (`$143`).
    pub fn resolve(self, header_cgb_flag: u8) -> Model {
        match self {
            Self::Auto if header_cgb_flag == 0x80 || header_cgb_flag == 0xC0 => Model::Cgb,
            Self::Auto => Model::Dmg,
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
