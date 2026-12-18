//! Zero-dependency `ACTYP01` FAA Order JO 7360.1 aircraft type designator catalog.
//!
//! > **Warning — Experimental Prototype (Not for Navigation or Flight):**
//! > Derived from FAA Order JO 7360.1 (U.S. Government Public Domain); never use
//! > as a substitute for official preflight planning or ATC directives.

#![no_std]

extern crate alloc;

#[cfg(feature = "std")]
extern crate std;

mod matcher;
mod model;
mod pack;

#[cfg(test)]
mod tests;

use core::fmt;

#[cfg(feature = "std")]
use std::path::Path;
#[cfg(feature = "std")]
use std::sync::OnceLock;

pub use model::{
    AircraftClass, AircraftModelEntry, AircraftTypeDatabase, AircraftTypeMatch,
    AircraftTypePackMetadata, AircraftTypeRecord, EngineType, FaaWeightClass, IcaoWtc,
    ManufacturerAlias,
};

/// Embedded `ACTYP01` binary aircraft type pack (`aircraft_types.bin`).
pub const BUILTIN_PACK: &[u8] = include_bytes!("../data/aircraft_types.bin");

/// Error returned when decoding or encoding an `ACTYP01` aircraft type pack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AircraftPackError(pub &'static str);

impl fmt::Display for AircraftPackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl core::error::Error for AircraftPackError {}

/// Decodes the embedded `ACTYP01` pack afresh.
///
/// # Errors
///
/// Returns [`AircraftPackError`] if the embedded pack is invalid.
pub fn decode_builtin() -> Result<AircraftTypeDatabase, AircraftPackError> {
    AircraftTypeDatabase::from_bytes(BUILTIN_PACK)
}

/// Failure reading or decoding an external `ACTYP01` pack file.
#[cfg(feature = "std")]
#[derive(Debug)]
pub enum AircraftPackLoadError {
    /// I/O error reading the pack file.
    Io(std::io::Error),
    /// Pack bytes failed `ACTYP01` validation.
    Pack(AircraftPackError),
}

#[cfg(feature = "std")]
impl fmt::Display for AircraftPackLoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "failed to read aircraft pack: {err}"),
            Self::Pack(err) => write!(f, "invalid aircraft pack: {err}"),
        }
    }
}

#[cfg(feature = "std")]
impl std::error::Error for AircraftPackLoadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            Self::Pack(err) => Some(err),
        }
    }
}

/// Reads and decodes an external `ACTYP01` pack file from disk.
///
/// # Errors
///
/// Returns [`AircraftPackLoadError`] if the file cannot be read or decoded.
#[cfg(feature = "std")]
pub fn from_pack_file(path: &Path) -> Result<AircraftTypeDatabase, AircraftPackLoadError> {
    let bytes = std::fs::read(path).map_err(AircraftPackLoadError::Io)?;
    AircraftTypeDatabase::from_bytes(&bytes).map_err(AircraftPackLoadError::Pack)
}

/// Cached process-wide aircraft type designator catalog decoded from [`BUILTIN_PACK`].
#[cfg(feature = "std")]
#[must_use]
pub fn builtin() -> &'static AircraftTypeDatabase {
    static BUILTIN: OnceLock<AircraftTypeDatabase> = OnceLock::new();
    BUILTIN.get_or_init(|| decode_builtin().unwrap_or_default())
}
