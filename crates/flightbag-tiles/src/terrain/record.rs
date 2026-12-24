//! The published record of one terrain pack (`terrain.<slug>.json`) and the rolling-manifest
//! entries made from the records of the listed edition.

use std::fs;
use std::path::Path;

use super::regions::TerrainPack;
use super::sanity::ElevationCheck;
use super::{GLOBAL_AUTHORITY, REGION_AUTHORITY, TerrainError};
use crate::ipfs::ArtifactStorage;
use crate::manifest::RollingEntry;

/// Start of every pack record's file name.
pub const TERRAIN_RECORD_PREFIX: &str = "terrain.";

/// Credit the upstream requires wherever its tiles are shown.
pub const TERRAIN_ATTRIBUTION: &str = "© Mapterhorn (https://mapterhorn.com/attribution): \
Copernicus GLO-30 © DLR e.V. 2010-2014 and © Airbus Defence and Space GmbH 2014-2018, provided \
under COPERNICUS by the European Union and ESA; USGS 3DEP; and the national elevation datasets \
listed at https://mapterhorn.com/attribution";

/// Years an edition stays valid. Terrain does not expire with an aeronautical cycle: a newer
/// edition replaces it, and the window only bounds how long a superseded copy is trusted.
const VALID_YEARS: i32 = 5;

/// How a terrain pack's tiles encode elevation, and whom they credit.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TerrainEncoding {
    /// Tile image format (`"webp"`).
    pub tile_format: String,
    /// Tile edge in pixels.
    pub tile_size: u32,
    /// Elevation encoding (`"terrarium"`: metres = R·256 + G + B/256 − 32768).
    pub encoding: String,
    /// Required attribution.
    pub attribution: String,
}

impl TerrainEncoding {
    /// The encoding of every pack copied from the upstream planet.
    pub fn upstream() -> Self {
        Self {
            tile_format: "webp".to_owned(),
            tile_size: 512,
            encoding: "terrarium".to_owned(),
            attribution: TERRAIN_ATTRIBUTION.to_owned(),
        }
    }
}

/// The upstream posting a pack was copied from.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TerrainUpstream {
    /// Archive URL.
    pub url: String,
    /// `ETag` every read was checked against.
    pub etag: String,
    /// `Last-Modified` of the posting.
    pub last_modified: String,
    /// Byte length of the upstream archive.
    pub size_bytes: u64,
    /// SHA-256 of the upstream header and root directory, which identify the posting.
    pub posting_sha256_hex: String,
}

/// Record of one published pack.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PublishedTerrainPack {
    /// Record schema version (`1`).
    pub schema_version: u32,
    /// Manifest authority.
    pub authority: String,
    /// Pack slug.
    pub slug: String,
    /// Human label.
    pub title: String,
    /// Edition date (`YYYY-MM-DD`), the upstream posting's date.
    pub effective_date: String,
    /// Last day of the validity window (`YYYY-MM-DD`).
    pub expires_date: String,
    /// Inclusive UTC start of validity.
    pub effective_from_utc: String,
    /// Exclusive UTC end of validity.
    pub effective_until_utc: String,
    /// Pack file name.
    pub file: String,
    /// Download URL of the pack.
    pub url: String,
    /// Byte length of the pack.
    pub size_bytes: u64,
    /// SHA-256 of the pack.
    pub sha256_hex: String,
    /// CIDv1 of the pack under the manifest's import parameters.
    pub ipfs_cid: String,
    /// Tiles the pack addresses.
    pub tiles: u64,
    /// Lowest zoom.
    pub min_zoom: u8,
    /// Highest zoom.
    pub max_zoom: u8,
    /// `[min_lon, min_lat, max_lon, max_lat]`.
    pub bounds: [f64; 4],
    /// Upstream posting.
    pub upstream: TerrainUpstream,
    /// Decoded elevations of the tiles sampled at build time.
    pub elevation_check: ElevationCheck,
    /// Tile encoding and attribution.
    #[serde(flatten)]
    pub encoding: TerrainEncoding,
}

/// What a pack record says about the built pack beyond the table.
pub struct BuiltPack<'a> {
    /// Edition date (`YYYY-MM-DD`).
    pub effective_date: &'a str,
    /// Download URL.
    pub url: String,
    /// Byte length.
    pub size_bytes: u64,
    /// SHA-256.
    pub sha256_hex: String,
    /// CIDv1.
    pub ipfs_cid: String,
    /// Tiles addressed.
    pub tiles: u64,
    /// Upstream posting.
    pub upstream: TerrainUpstream,
    /// Decoded elevations of the sampled tiles.
    pub elevation_check: ElevationCheck,
}

impl PublishedTerrainPack {
    /// The record of `pack` built as `built`.
    ///
    /// # Errors
    ///
    /// Returns [`TerrainError::Json`] if the edition date is not `YYYY-MM-DD`.
    pub fn new(pack: &TerrainPack, built: BuiltPack<'_>) -> Result<Self, TerrainError> {
        let until = years_later(built.effective_date, VALID_YEARS)?;
        Ok(Self {
            schema_version: 1,
            authority: if pack.is_global() {
                GLOBAL_AUTHORITY
            } else {
                REGION_AUTHORITY
            }
            .to_owned(),
            slug: pack.slug.clone(),
            title: pack.title.clone(),
            effective_date: built.effective_date.to_owned(),
            expires_date: until.clone(),
            effective_from_utc: format!("{}T00:00:00Z", built.effective_date),
            effective_until_utc: format!("{until}T00:00:00Z"),
            file: pack.file(),
            url: built.url,
            size_bytes: built.size_bytes,
            sha256_hex: built.sha256_hex,
            ipfs_cid: built.ipfs_cid,
            tiles: built.tiles,
            min_zoom: pack.min_zoom,
            max_zoom: pack.max_zoom,
            bounds: pack.bounds(),
            upstream: built.upstream,
            elevation_check: built.elevation_check,
            encoding: TerrainEncoding::upstream(),
        })
    }

    /// File name of the record.
    pub fn record_file(&self) -> String {
        format!("{TERRAIN_RECORD_PREFIX}{}.json", self.slug)
    }

    fn into_entry(self) -> RollingEntry {
        RollingEntry {
            authority: self.authority,
            effective_date: self.effective_date,
            expires_date: self.expires_date,
            airac_code: String::new(),
            effective_from_utc: self.effective_from_utc,
            effective_until_utc: self.effective_until_utc,
            file: self.file,
            url: self.url,
            storage: ArtifactStorage::ReleaseOnly,
            ipfs_cid: Some(self.ipfs_cid),
            mirror_urls: Vec::new(),
            size_bytes: self.size_bytes,
            sha256_hex: self.sha256_hex,
            upstream_sha256_hex: self.upstream.posting_sha256_hex,
            min_zoom: self.min_zoom,
            max_zoom: self.max_zoom,
            bounds: self.bounds,
            coverage: Vec::new(),
            title: Some(self.title),
            correction: None,
            states: Vec::new(),
            terrain: Some(self.encoding),
        }
    }
}

/// `PMTiles` metadata of `pack`: what a map client shows and how it decodes the tiles.
pub fn pack_metadata(pack: &TerrainPack) -> String {
    let encoding = TerrainEncoding::upstream();
    serde_json::json!({
        "name": format!("Terrain — {}", pack.title),
        "attribution": encoding.attribution,
        "encoding": encoding.encoding,
        "tile_size": encoding.tile_size,
    })
    .to_string()
}

/// One entry per pack record (`terrain.<slug>.json`) in `dir`, in file-name order.
///
/// # Errors
///
/// Returns [`TerrainError`] if `dir` or a record is unreadable.
pub fn read_terrain_entries(dir: &Path) -> Result<Vec<RollingEntry>, TerrainError> {
    let io = |source| TerrainError::Io {
        path: dir.to_path_buf(),
        source,
    };
    let mut paths = Vec::new();
    for item in fs::read_dir(dir).map_err(io)? {
        let path = item.map_err(io)?.path();
        let is_record = path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with(TERRAIN_RECORD_PREFIX) && n.ends_with(".json"));
        if is_record {
            paths.push(path);
        }
    }
    paths.sort();
    let mut entries = Vec::with_capacity(paths.len());
    for path in paths {
        let bytes = fs::read(&path).map_err(|source| TerrainError::Io {
            path: path.clone(),
            source,
        })?;
        let record: PublishedTerrainPack = serde_json::from_slice(&bytes)
            .map_err(|e| TerrainError::Json(format!("{}: {e}", path.display())))?;
        entries.push(record.into_entry());
    }
    Ok(entries)
}

/// `date` (`YYYY-MM-DD`) moved `years` later; 29 February becomes 28 February.
fn years_later(date: &str, years: i32) -> Result<String, TerrainError> {
    let invalid = || TerrainError::Json(format!("edition date '{date}' is not YYYY-MM-DD"));
    let mut parts = date.splitn(3, '-');
    let year: i32 = parts
        .next()
        .and_then(|y| y.parse().ok())
        .ok_or_else(invalid)?;
    let month: u8 = parts
        .next()
        .and_then(|m| m.parse().ok())
        .ok_or_else(invalid)?;
    let day: u8 = parts
        .next()
        .and_then(|d| d.parse().ok())
        .ok_or_else(invalid)?;
    if date.len() != 10 || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return Err(invalid());
    }
    let year = year + years;
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let day = if month == 2 && day == 29 && !leap {
        28
    } else {
        day
    };
    Ok(format!("{year:04}-{month:02}-{day:02}"))
}

#[cfg(test)]
mod tests;
