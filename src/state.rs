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

/// Writes into a pre-sized buffer; every method panics if the buffer is too
/// small, which only a layout bug can cause.
pub struct Writer<'a> {
    bytes: &'a mut [u8],
    position: usize,
}

impl<'a> Writer<'a> {
    pub fn new(bytes: &'a mut [u8]) -> Self {
        Self { bytes, position: 0 }
    }

    pub fn put<T: StateValue>(&mut self, value: T) {
        assert!(
            self.position + T::SIZE <= self.bytes.len(),
            "state buffer too small"
        );
        value.write(self);
    }

    pub fn put_slice(&mut self, values: &[u8]) {
        let end = self.position + values.len();
        self.bytes[self.position..end].copy_from_slice(values);
        self.position = end;
    }

    fn byte(&mut self, value: u8) {
        self.bytes[self.position] = value;
        self.position += 1;
    }

    pub fn position(&self) -> usize {
        self.position
    }
}

/// Reads a section in the same order it was written.
pub struct Reader<'a> {
    bytes: &'a [u8],
    position: usize,
}

impl<'a> Reader<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, position: 0 }
    }

    pub fn get<T: StateValue>(&mut self) -> Result<T, StateError> {
        T::read(self)
    }

    pub fn get_slice(&mut self, count: usize) -> Result<&'a [u8], StateError> {
        let end = self
            .position
            .checked_add(count)
            .ok_or(StateError::Corrupt)?;
        let slice = self
            .bytes
            .get(self.position..end)
            .ok_or(StateError::Corrupt)?;
        self.position = end;
        Ok(slice)
    }

    fn byte(&mut self) -> Result<u8, StateError> {
        let value = *self.bytes.get(self.position).ok_or(StateError::Corrupt)?;
        self.position += 1;
        Ok(value)
    }

    pub fn position(&self) -> usize {
        self.position
    }
}

/// A value with a fixed image size.
pub trait StateValue: Sized {
    const SIZE: usize;
    fn write(&self, writer: &mut Writer<'_>);
    fn read(reader: &mut Reader<'_>) -> Result<Self, StateError>;
}

macro_rules! primitive {
    ($($ty:ty),*) => {$(
        impl StateValue for $ty {
            const SIZE: usize = core::mem::size_of::<$ty>();
            fn write(&self, writer: &mut Writer<'_>) {
                for byte in self.to_le_bytes() {
                    writer.byte(byte);
                }
            }
            fn read(reader: &mut Reader<'_>) -> Result<Self, StateError> {
                let mut bytes = [0u8; core::mem::size_of::<$ty>()];
                for byte in &mut bytes {
                    *byte = reader.byte()?;
                }
                Ok(<$ty>::from_le_bytes(bytes))
            }
        }
    )*};
}

primitive!(u8, u16, u32, u64, i16, i32, i64);

impl StateValue for bool {
    const SIZE: usize = 1;
    fn write(&self, writer: &mut Writer<'_>) {
        writer.put(u8::from(*self));
    }
    fn read(reader: &mut Reader<'_>) -> Result<Self, StateError> {
        match reader.get::<u8>()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(StateError::Corrupt),
        }
    }
}

impl<T: StateValue + Copy + Default, const N: usize> StateValue for [T; N] {
    const SIZE: usize = T::SIZE * N;
    fn write(&self, writer: &mut Writer<'_>) {
        for item in self {
            writer.put(*item);
        }
    }
    fn read(reader: &mut Reader<'_>) -> Result<Self, StateError> {
        let mut items = [T::default(); N];
        for item in &mut items {
            *item = reader.get()?;
        }
        Ok(items)
    }
}

impl<T: StateValue + Copy> StateValue for Option<T> {
    const SIZE: usize = 1 + T::SIZE;
    fn write(&self, writer: &mut Writer<'_>) {
        writer.put(self.is_some());
        if let Some(value) = self {
            writer.put(*value);
        } else {
            for _ in 0..T::SIZE {
                writer.byte(0);
            }
        }
    }
    fn read(reader: &mut Reader<'_>) -> Result<Self, StateError> {
        let some = reader.get::<bool>()?;
        let value = reader.get::<T>()?;
        Ok(some.then_some(value))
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
        let size =
            u8::SIZE + u16::SIZE + u64::SIZE + bool::SIZE + <[u16; 3]>::SIZE + <Option<u16>>::SIZE;
        let mut bytes = vec![0u8; size];
        {
            let mut writer = Writer::new(&mut bytes);
            writer.put(0x12u8);
            writer.put(0x3456u16);
            writer.put(0x789ABCDEFEDCBA98u64);
            writer.put(true);
            writer.put([1u16, 2, 3]);
            writer.put(Some(0xBEEFu16));
            assert_eq!(writer.position(), size, "the sizes add up");
        }
        let mut reader = Reader::new(&bytes);
        assert_eq!(reader.get::<u8>().unwrap(), 0x12);
        assert_eq!(reader.get::<u16>().unwrap(), 0x3456);
        assert_eq!(reader.get::<u64>().unwrap(), 0x789ABCDEFEDCBA98);
        assert!(reader.get::<bool>().unwrap());
        assert_eq!(reader.get::<[u16; 3]>().unwrap(), [1, 2, 3]);
        assert_eq!(reader.get::<Option<u16>>().unwrap(), Some(0xBEEF));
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
