//! Pure-Rust FAA 28-day NASR waypoint, navaid, and airport index compiler (`SIMWPT02`).
//!
//! Reads `APT_BASE.csv`, `APT_RWY.csv`, `APT_RWY_END.csv`, `NAV_BASE.csv`, and `FIX_BASE.csv`
//! from the nested `CSV_Data/*_CSV.zip` archive inside
//! `28DaySubscription_Effective_YYYY-MM-DD.zip` and writes a sorted, memory-mapped `SIMWPT02`
//! binary index (`nasr_waypoints.bin`) alongside its `.sha256` sidecar and
//! `waypoints_faa_nasr_waypoints.json` manifest.
//!
//! The layout is a 16-byte header (`b"SIMWPT02"`, version `2`, record count, little-endian),
//! then 32-byte records (`ident[8]`, kind, detail length, `state[2]`, `lat_e6`, `lon_e6`,
//! pool offset, flags `u32`, `aux0` `u16`, `aux1` `u16`) sorted by `(ident, kind, state)`, then
//! the deduplicated detail string pool. Selection, flags and `aux` fields reproduce the
//! FlightDeck reference builder byte for byte.

mod airports;
pub use flightbag_core::waypoints as codes;
pub(crate) mod csv_table;
mod fixes;
mod navaids;
mod pack;
mod text;

#[cfg(test)]
mod tests;

use std::fs::File;
use std::io::{BufReader, Cursor, Read, Seek};
use std::path::{Path, PathBuf};

use thiserror::Error;

pub use flightbag_core::waypoints::{RECORD_BYTES, SIMWPT02_MAGIC, SIMWPT02_VERSION};
pub use pack::{encode_waypoints_binary, write_waypoints_pack};

const DISCLAIMER: &str = "EXPERIMENTAL PROTOTYPE — NOT FOR NAVIGATION OR FLIGHT. \
Unverified research and visualization output; never use for real-world navigation, flight planning, \
or operational aviation decisions.";

/// Record counts compiled from `APT_BASE.csv`, `NAV_BASE.csv`, and `FIX_BASE.csv`.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WaypointsCounts {
    /// Listed airports, heliports and seaplane bases (`APT_BASE.csv`).
    pub airports: usize,
    /// Operational VHF, TACAN, DME and NDB navaids (`NAV_BASE.csv`).
    pub navaids: usize,
    /// Enroute IFR & VFR fixes (`FIX_BASE.csv`).
    pub fixes: usize,
    /// Total compiled navigation points (`airports + navaids + fixes`).
    pub total: usize,
}

/// One encoded navigation point entry before string-pool packing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WaypointRecord {
    /// Uppercase ASCII alphanumeric identifier (`1..=7` chars, NUL-padded).
    pub ident: [u8; 8],
    /// Numeric point classification ([`codes`] `KIND_*`).
    pub kind: u8,
    /// Two-letter US state/territory code (NUL-padded).
    pub state: [u8; 2],
    /// WGS-84 latitude in micro-degrees (`1e-6` deg).
    pub lat_e6: i32,
    /// WGS-84 longitude in micro-degrees (`1e-6` deg).
    pub lon_e6: i32,
    /// Clean ASCII description stored in the deduplicated string pool.
    pub detail: Vec<u8>,
    /// Operational bits ([`codes::ALL_FLAGS`]): airport bits 0-10, fix bits 16-20.
    pub flags: u32,
    /// Airport runway alignment (`(secondary_step & 0x7F) << 9 | primary_heading`), navaid
    /// magnetic variation plus 180, or [`codes::AUX_NONE`].
    pub aux0: u16,
    /// Airport longest runway in hundreds of feet; 0 for other kinds.
    pub aux1: u16,
}

/// Complete compiled `SIMWPT02` navigation waypoint dataset for one 28-day AIRAC cycle.
#[derive(Clone, Debug)]
pub struct CompiledWaypoints {
    /// Sorted waypoint records (`(ident, kind, state)` ascending).
    pub records: Vec<WaypointRecord>,
    /// Geographic bounding box `[min_lon, min_lat, max_lon, max_lat]`.
    pub bounds: [f64; 4],
    /// Category and total counts.
    pub counts: WaypointsCounts,
    /// Optional compiled NASR communication frequencies (`FBCOMM01`), when `FRQ.csv` is present.
    pub comms: Option<flightbag_core::CommIndex>,
}

/// Artifact metadata for `nasr_waypoints.bin`.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct WaypointsBinaryArtifact {
    /// Relative filename (`"nasr_waypoints.bin"`).
    pub file: String,
    /// Exact byte size of `nasr_waypoints.bin`.
    pub size_bytes: u64,
    /// Lowercase 64-char SHA-256 hex digest of `nasr_waypoints.bin`.
    pub sha256_hex: String,
    /// Geographic bounds `[min_lon, min_lat, max_lon, max_lat]`.
    pub bounds: [f64; 4],
}

/// Published JSON cycle manifest (`waypoints_faa_nasr_waypoints.json`) written alongside `nasr_waypoints.bin`.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PublishedWaypointsManifest {
    /// Manifest schema version (`1`).
    pub schema_version: u32,
    /// Mandatory non-navigational disclaimer.
    pub disclaimer: String,
    /// Edition identifier (`"flightbag-us-waypoints-YYYY-MM-DD"`).
    pub edition_id: String,
    /// Authority slug (`"faa_nasr_waypoints"`).
    pub authority: String,
    /// Governing 4-digit AIRAC code (`"2612"`).
    pub airac_code: String,
    /// Cycle index from AIRAC `2001` (`2020-01-02`).
    pub cycle_index: i32,
    /// Effective date (`YYYY-MM-DD`).
    pub effective_date: String,
    /// Expiration date (`YYYY-MM-DD`, 28 days after `effective_date`).
    pub expires_date: String,
    /// Inclusive UTC activation timestamp (`YYYY-MM-DDT09:01:00Z`).
    pub effective_from_utc: String,
    /// Exclusive UTC expiration timestamp (`YYYY-MM-DDT09:01:00Z`).
    pub effective_until_utc: String,
    /// Official FAA NASR `.zip` URL.
    pub upstream_url: String,
    /// Lowercase SHA-256 hex digest of `28DaySubscription_Effective_YYYY-MM-DD.zip`.
    pub upstream_sha256_hex: String,
    /// Set when this edition replaces a faulty one of the same cycle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub correction: Option<crate::corrections::Correction>,
    /// Compiled `nasr_waypoints.bin` metadata.
    pub waypoints_binary: WaypointsBinaryArtifact,
    /// Compiled waypoint counts.
    pub counts: WaypointsCounts,
}

/// Errors raised while reading NASR CSV tables or encoding `nasr_waypoints.bin`.
#[derive(Debug, Error)]
pub enum WaypointsCompileError {
    /// Filesystem I/O failure.
    #[error("NASR waypoints I/O error at {path}: {source}")]
    Io {
        /// Affected path.
        path: PathBuf,
        /// Underlying OS error.
        #[source]
        source: std::io::Error,
    },
    /// Missing or corrupt outer/inner ZIP container.
    #[error("invalid NASR waypoints zip ({context}): {reason}")]
    Zip {
        /// Container or entry context.
        context: String,
        /// Failure explanation.
        reason: String,
    },
    /// Required CSV header column missing or stream unreadable.
    #[error("invalid NASR CSV table {entry}: {reason}")]
    Csv {
        /// CSV filename.
        entry: String,
        /// Failure explanation.
        reason: String,
    },
    /// Binary table overflow or manifest validation error.
    #[error("NASR waypoints encoding error: {0}")]
    Encode(String),
}

impl CompiledWaypoints {
    /// Number of records carrying every bit of `flag`.
    #[must_use]
    pub fn flag_count(&self, flag: u32) -> usize {
        self.records
            .iter()
            .filter(|r| r.flags & flag == flag)
            .count()
    }
}

/// Compiles the airport, runway, navaid and fix tables of `nasr_zip_path`.
///
/// # Errors
///
/// Returns [`WaypointsCompileError`] if the archive or its nested CSV ZIP cannot be read or parsed.
pub fn compile_nasr_waypoints_zip(
    nasr_zip_path: &Path,
) -> Result<CompiledWaypoints, WaypointsCompileError> {
    let file = File::open(nasr_zip_path).map_err(|source| WaypointsCompileError::Io {
        path: nasr_zip_path.to_path_buf(),
        source,
    })?;
    let mut outer = zip::ZipArchive::new(file).map_err(|err| WaypointsCompileError::Zip {
        context: nasr_zip_path.display().to_string(),
        reason: err.to_string(),
    })?;

    let csv_zip_name = (0..outer.len())
        .filter_map(|i| {
            outer
                .by_index(i)
                .ok()?
                .name()
                .ok()
                .map(|name| name.into_owned())
        })
        .find(|name| name.starts_with("CSV_Data/") && name.ends_with("_CSV.zip"))
        .ok_or_else(|| WaypointsCompileError::Zip {
            context: nasr_zip_path.display().to_string(),
            reason: "no CSV_Data/*_CSV.zip entry found".to_owned(),
        })?;

    let inner_bytes = {
        let mut entry = outer
            .by_name(&csv_zip_name)
            .map_err(|err| WaypointsCompileError::Zip {
                context: csv_zip_name.clone(),
                reason: err.to_string(),
            })?;
        let mut buf = Vec::with_capacity(usize::try_from(entry.size()).unwrap_or(0));
        entry
            .read_to_end(&mut buf)
            .map_err(|err| WaypointsCompileError::Zip {
                context: csv_zip_name.clone(),
                reason: err.to_string(),
            })?;
        buf
    };

    let mut inner = zip::ZipArchive::new(Cursor::new(inner_bytes)).map_err(|err| {
        WaypointsCompileError::Zip {
            context: csv_zip_name,
            reason: err.to_string(),
        }
    })?;
    compile_csv_tables(&mut inner)
}

fn open_table<'a, R: Read + Seek>(
    inner: &'a mut zip::ZipArchive<R>,
    name: &str,
) -> Result<BufReader<zip::read::ZipFile<'a, R>>, WaypointsCompileError> {
    inner
        .by_name(name)
        .map(BufReader::new)
        .map_err(|err| WaypointsCompileError::Zip {
            context: name.to_owned(),
            reason: err.to_string(),
        })
}

/// Reads the tables in the reference builder's order (airports, navaids, fixes), which the
/// stable sort keeps for equal keys and so decides the string-pool layout.
fn compile_csv_tables<R: Read + Seek>(
    inner: &mut zip::ZipArchive<R>,
) -> Result<CompiledWaypoints, WaypointsCompileError> {
    let headings = airports::load_runway_headings(open_table(inner, "APT_RWY_END.csv")?)?;
    let site_runways = airports::load_site_runways(open_table(inner, "APT_RWY.csv")?, &headings)?;

    let mut records = Vec::new();
    let mut bounds = BoundsTracker::default();
    let mut counts = WaypointsCounts::default();
    airports::parse_apt_csv(
        open_table(inner, "APT_BASE.csv")?,
        &site_runways,
        &mut records,
        &mut bounds,
        &mut counts,
    )?;
    navaids::parse_nav_csv(
        open_table(inner, "NAV_BASE.csv")?,
        &mut records,
        &mut bounds,
        &mut counts,
    )?;
    fixes::parse_fix_csv(
        open_table(inner, "FIX_BASE.csv")?,
        &mut records,
        &mut bounds,
        &mut counts,
    )?;

    records.sort_by(|a, b| {
        a.ident
            .cmp(&b.ident)
            .then_with(|| a.kind.cmp(&b.kind))
            .then_with(|| a.state.cmp(&b.state))
    });
    counts.total = records.len();
    let comms = crate::comms::compile_comms_from_csv_zip(inner)?;

    Ok(CompiledWaypoints {
        records,
        bounds: bounds.finish(),
        counts,
        comms,
    })
}

#[derive(Default)]
struct BoundsTracker {
    any: bool,
    min_lon: f64,
    min_lat: f64,
    max_lon: f64,
    max_lat: f64,
}

impl BoundsTracker {
    fn observe(&mut self, lat: f64, lon: f64) {
        if !self.any {
            self.min_lon = lon;
            self.max_lon = lon;
            self.min_lat = lat;
            self.max_lat = lat;
            self.any = true;
        } else {
            self.min_lon = self.min_lon.min(lon);
            self.max_lon = self.max_lon.max(lon);
            self.min_lat = self.min_lat.min(lat);
            self.max_lat = self.max_lat.max(lat);
        }
    }

    fn finish(self) -> [f64; 4] {
        if self.any {
            [self.min_lon, self.min_lat, self.max_lon, self.max_lat]
        } else {
            [-180.0, -14.58, 180.0, 82.0]
        }
    }
}
