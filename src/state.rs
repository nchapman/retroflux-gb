//! Save-state format: a fixed-size, versioned, little-endian image of the
//! machine. Every component writes exactly its [`StateValue::SIZE`] bytes in
//! a fixed order, so a host can allocate the size once and buffers of any
//! other length are rejected. Battery RAM is not part of the image; hosts
//! persist it through their own channel.
//!
//! When changing a section, update its byte count, writer and reader together.
//! Decoders must reject values that would break device invariants before the
//! staged machine becomes live. Derived caches can be rebuilt; state that
//! changes future output (such as a partially fetched tile) must survive.

use std::fmt;

/// Byte marker at the start of every image.
pub const MAGIC: [u8; 4] = *b"RFGB";
/// Bumped whenever the layout changes; older images are then refused.
pub const VERSION: u16 = 8;
/// Magic, version, the cartridge identity and the remaining CGB switch wait in M-cycles.
pub const HEADER_BYTES: usize = MAGIC.len() + u16::SIZE + blake3::OUT_LEN + 2;

/// Why writing or restoring a snapshot failed. A rejected restore leaves
/// the live machine untouched.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StateError {
    /// The buffer is not the fixed image size.
    WrongSize {
        /// Required number of bytes for the current format.
        expected: usize,
        /// Number of bytes supplied by the caller.
        actual: usize,
    },
    /// The leading bytes are not the format marker.
    BadMagic,
    /// Written by a different layout version.
    UnsupportedVersion(u16),
    /// Written for a cartridge other than the one loaded.
    DifferentCartridge,
    /// Written for the other console model.
    DifferentModel,
    /// A section is truncated or contains invalid machine state.
    Corrupt,
}

impl fmt::Display for StateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WrongSize { expected, actual } => {
                write!(f, "save state is {actual} bytes, expected {expected}")
            }
            Self::BadMagic => write!(f, "not a Retroflux GB save state"),
            Self::UnsupportedVersion(version) => {
                write!(f, "save state version {version} is unsupported")
            }
            Self::DifferentCartridge => write!(f, "save state belongs to another cartridge"),
            Self::DifferentModel => write!(f, "save state belongs to the other console model"),
            Self::Corrupt => write!(f, "save state is corrupt"),
        }
    }
}

impl std::error::Error for StateError {}

/// The caller has already checked the image size. A write past the end
/// indicates a layout bug, not invalid user input.
pub struct Writer<'a>(retroflux_state::Writer<'a>);

impl<'a> Writer<'a> {
    pub fn new(bytes: &'a mut [u8]) -> Self {
        Self(retroflux_state::Writer::new(bytes))
    }

    pub fn put<T: StateValue>(&mut self, value: T) {
        value.write(self);
    }

    pub fn put_slice(&mut self, values: &[u8]) {
        self.0.bytes(values).expect("state buffer too small");
    }

    pub fn put_zeros(&mut self, count: usize) {
        self.0.zeros(count).expect("state buffer too small");
    }

    pub fn position(&self) -> usize {
        self.0.position()
    }

    pub fn finish(self) -> Result<(), StateError> {
        self.0.finish().map_err(|_| StateError::Corrupt)
    }
}

/// Reads a section in the same order it was written.
pub struct Reader<'a>(retroflux_state::Reader<'a>);

impl<'a> Reader<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self(retroflux_state::Reader::new(bytes))
    }

    pub fn get<T: StateValue>(&mut self) -> Result<T, StateError> {
        T::read(self)
    }

    pub fn get_slice(&mut self, count: usize) -> Result<&'a [u8], StateError> {
        self.0.bytes(count).map_err(|_| StateError::Corrupt)
    }

    #[cfg(test)]
    pub fn position(&self) -> usize {
        self.0.position()
    }

    pub fn finish(self) -> Result<(), StateError> {
        self.0.finish().map_err(|_| StateError::Corrupt)
    }
}

/// GB records keep their own tag and device validation. The shared codec
/// supplies the wire representation of primitives and fixed arrays.
pub trait StateValue: Sized {
    const SIZE: usize;
    fn write(&self, writer: &mut Writer<'_>);
    fn read(reader: &mut Reader<'_>) -> Result<Self, StateError>;
}

impl<T: retroflux_state::State> StateValue for T {
    const SIZE: usize = T::SIZE;

    fn write(&self, writer: &mut Writer<'_>) {
        writer.0.write(self).expect("state buffer too small");
    }

    fn read(reader: &mut Reader<'_>) -> Result<Self, StateError> {
        reader.0.read().map_err(|_| StateError::Corrupt)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_must_be_zero_or_one() {
        assert_eq!(Reader::new(&[2]).get::<bool>(), Err(StateError::Corrupt));
    }

    #[test]
    fn primitives_and_arrays_round_trip_in_fixed_space() {
        let size = u8::SIZE + u16::SIZE + u64::SIZE + bool::SIZE + <[u16; 3]>::SIZE;
        let mut bytes = vec![0u8; size];
        {
            let mut writer = Writer::new(&mut bytes);
            writer.put(0x12u8);
            writer.put(0x3456u16);
            writer.put(0x789ABCDEFEDCBA98u64);
            writer.put(true);
            writer.put([1u16, 2, 3]);
            assert_eq!(writer.position(), size, "the sizes add up");
        }
        let mut reader = Reader::new(&bytes);
        assert_eq!(reader.get::<u8>().unwrap(), 0x12);
        assert_eq!(reader.get::<u16>().unwrap(), 0x3456);
        assert_eq!(reader.get::<u64>().unwrap(), 0x789ABCDEFEDCBA98);
        assert!(reader.get::<bool>().unwrap());
        assert_eq!(reader.get::<[u16; 3]>().unwrap(), [1, 2, 3]);
        assert_eq!(
            reader.get::<u8>(),
            Err(StateError::Corrupt),
            "reading past the end fails"
        );
    }

    #[test]
    fn errors_are_described() {
        assert_eq!(
            StateError::WrongSize {
                expected: 10,
                actual: 9
            }
            .to_string(),
            "save state is 9 bytes, expected 10"
        );
        assert_eq!(
            StateError::UnsupportedVersion(7).to_string(),
            "save state version 7 is unsupported"
        );
    }
}
