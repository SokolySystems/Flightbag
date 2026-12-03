//! Offline terrain: Terrarium-encoded elevation tiles copied from an upstream `PMTiles` planet
//! into one global pack (z0–z7) and a fixed table of regional packs (z8–z11), each a separate
//! download. Tiles are copied byte for byte, so a pack decodes exactly like the upstream.

mod extract;
#[cfg(test)]
mod fixture;
mod record;
mod regions;
mod sanity;
mod seams;
mod source;

use std::path::PathBuf;

use thiserror::Error;

pub use extract::{
    PackPlan, TerrainPlan, WrittenPack, check_upstream, pack_ranges, plan_packs, write_pack,
};
pub use record::{
    BuiltPack, PublishedTerrainPack, TERRAIN_ATTRIBUTION, TERRAIN_RECORD_PREFIX, TerrainEncoding,
    TerrainUpstream, pack_metadata, read_terrain_entries,
};
pub use regions::{GLOBAL_SLUG, TerrainPack, terrain_pack, terrain_packs, tile_bounds};
pub use sanity::{ElevationCheck, MAX_ELEVATION_M, MIN_ELEVATION_M, SAMPLE_TILES, TILE_SIZE};
pub use seams::{
    EDGE_TOLERANCE_M, ElevationGrid, KNOWN_GAP_LAT, SeamFailure, SeamPack, SeamReport,
    ZOOM_TOLERANCE_M, check_seams,
};
pub use source::{Archive, ArchiveHeader, FileRangeSource, HEADER_BYTES, RangeSource, TileRun};

/// Manifest authority of the global pack.
pub const GLOBAL_AUTHORITY: &str = "world_terrain_dem";
/// Manifest authority of the regional packs.
pub const REGION_AUTHORITY: &str = "world_terrain_dem_region";
/// Highest zoom of the global pack.
pub const GLOBAL_MAX_ZOOM: u8 = 7;
/// Lowest zoom of a regional pack.
pub const REGION_MIN_ZOOM: u8 = 8;
/// Highest zoom of a regional pack.
pub const REGION_MAX_ZOOM: u8 = 11;
/// Largest pack that is published, 1.8 GiB: Release assets stop at 2 GiB, and a download
/// that size still finishes on a mobile connection.
pub const MAX_PACK_BYTES: u64 = (18 << 30) / 10;

/// Errors of reading an upstream archive or writing a pack.
#[derive(Debug, Error)]
pub enum TerrainError {
    /// File system failure.
    #[error("terrain I/O failed at {path}: {source}")]
    Io {
        /// Path involved.
        path: PathBuf,
        /// Underlying error.
        #[source]
        source: std::io::Error,
    },
    /// The upstream could not deliver a range.
    #[error("terrain upstream: {0}")]
    Source(String),
    /// The upstream archive is not what a pack can be copied from.
    #[error("terrain upstream format: {0}")]
    Format(String),
    /// The pack table does not partition the upstream tiles.
    #[error("terrain pack table: {0}")]
    Table(String),
    /// Upstream holds no tile of the pack.
    #[error("terrain pack {0} has no upstream tile")]
    Empty(String),
    /// A pack outgrew the per-file limit.
    #[error("terrain pack {slug} is {size_bytes} bytes, more than {max_bytes}")]
    TooLarge {
        /// Pack slug.
        slug: String,
        /// Size written.
        size_bytes: u64,
        /// Limit.
        max_bytes: u64,
    },
    /// The `pmtiles` writer failed.
    #[error("terrain pack writer failed at {path}: {reason}")]
    Writer {
        /// Output path.
        path: PathBuf,
        /// Explanation from `pmtiles`.
        reason: String,
    },
    /// A sampled tile is not a plausible elevation tile.
    #[error("terrain pack {slug} tile {tile} {reason}")]
    Elevation {
        /// Pack slug.
        slug: String,
        /// `z/x/y` of the tile.
        tile: String,
        /// What is wrong with it.
        reason: String,
    },
    /// A written pack does not hold exactly the upstream tiles it was copied from.
    #[error("terrain copy: {0}")]
    Copy(String),
    /// A record could not be read or written.
    #[error("terrain record: {0}")]
    Json(String),
}
