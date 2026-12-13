//! Global aerodrome and runway model (`SIMAPT01`), spatial globe grid,
//! code lookup, free-text search, and surveyed landing geometry.

pub mod geometry;
pub mod lighting;
mod model;
pub mod pack;
mod record;
mod search;
mod spatial;
pub mod surveyed;

#[cfg(test)]
mod tests;

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::cmp::Ordering;

use crate::FlightbagError;

pub use geometry::{MEAN_EARTH_RADIUS_M, bearing_and_distance, central_angle_rad, offset_deg};
pub use lighting::{
    AirportLightingPolicy, ApproachLightSystem, DEFAULT_VGSI_AZIMUTH_DEG, LightGroupMask,
    LightingSchedule, RunwayEdgeLightIntensity, VgsiSide, VgsiSystem,
};
pub use model::{
    AerodromeTier, AirportFrequency, AirportIds, AirportIdx, AirportRecord, CompactCode,
    FrequencyRole, RunwayEndRecord, RunwayRecord, RunwaySurfaceKind, facility_code_of,
    magnetic_heading_deg,
};
pub use record::LandingRunwayGeometry;
pub use spatial::{CELL_DEG, LAT_CELLS, LON_CELLS, globe_visible_radius_deg};

use search::{CodeIndex, build_search_keys};
use spatial::GlobeGrid;

/// Built-in aerodromes every globe view keeps when they are on the visible
/// hemisphere.
const FEATURED_CODES: [&str; 3] = ["47N", "KEWR", "KDOV"];

/// Airport records with a 2° globe grid, a code index, and lower-cased search keys.
#[derive(Debug, Clone, Default)]
pub struct AirportDatabase {
    records: Vec<AirportRecord>,
    grid: GlobeGrid,
    codes: CodeIndex,
    search_keys: Vec<Box<str>>,
    featured: Vec<AirportIdx>,
}

impl AirportDatabase {
    /// Indexes `records`, keeping their order.
    #[must_use]
    pub fn from_records(records: Vec<AirportRecord>) -> Self {
        let grid = GlobeGrid::build(&records);
        let codes = CodeIndex::build(&records);
        let search_keys = build_search_keys(&records);
        let mut database = Self {
            records,
            grid,
            codes,
            search_keys,
            featured: Vec::new(),
        };
        database.featured = FEATURED_CODES
            .iter()
            .filter_map(|code| database.by_code(code).map(|(idx, _)| idx))
            .collect();
        database
    }

    /// Decodes and indexes a `SIMAPT01` pack buffer.
    ///
    /// # Errors
    ///
    /// Returns [`FlightbagError::InvalidAirportPack`] if the buffer fails validation.
    pub fn decode_pack(bytes: &[u8]) -> Result<Self, FlightbagError> {
        Ok(Self::from_records(pack::decode_records(bytes)?))
    }

    /// Alias for [`Self::decode_pack`].
    ///
    /// # Errors
    ///
    /// Returns [`FlightbagError::InvalidAirportPack`] if the buffer fails validation.
    pub fn from_pack_bytes(bytes: &[u8]) -> Result<Self, FlightbagError> {
        Self::decode_pack(bytes)
    }

    /// Encodes the records as a `SIMAPT01` pack.
    ///
    /// # Errors
    ///
    /// Returns [`FlightbagError::InvalidAirportPack`] if counts or lengths overflow pack limits.
    pub fn to_pack_bytes(&self) -> Result<Vec<u8>, FlightbagError> {
        pack::encode_records(&self.records)
    }

    /// Every record, in index order.
    #[must_use]
    pub fn records(&self) -> &[AirportRecord] {
        &self.records
    }

    /// The record `idx` names.
    #[must_use]
    pub fn get(&self, idx: AirportIdx) -> Option<&AirportRecord> {
        self.records.get(idx.index())
    }

    /// How many airports the database holds.
    #[must_use]
    pub fn len(&self) -> usize {
        self.records.len()
    }

    /// Whether the database holds no airport.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// How many runways all airports hold.
    #[must_use]
    pub fn runway_count(&self) -> usize {
        self.records.iter().map(|record| record.runways.len()).sum()
    }

    /// The airports whose reference point lies in grid cell `(lat_band, lon_band)` of the
    /// 2° globe grid.
    pub fn airports_in_cell(
        &self,
        lat_band: usize,
        lon_band: usize,
    ) -> impl Iterator<Item = (AirportIdx, &AirportRecord)> + '_ {
        self.grid
            .cell(lat_band, lon_band)
            .iter()
            .filter_map(|&idx| Some((idx, self.get(idx)?)))
    }

    /// Handles of every record, in index order.
    pub fn indices(&self) -> impl Iterator<Item = AirportIdx> + '_ {
        (0..self.records.len()).filter_map(|i| u32::try_from(i).ok().map(AirportIdx))
    }

    /// Inserts `record`, or replaces an existing record sharing its primary code in place,
    /// rebuilding the spatial, code, and free-text search indexes.
    pub fn upsert(&mut self, mut record: AirportRecord) -> Option<AirportIdx> {
        record.classify();
        let pos = if let Some(existing) = self
            .records
            .iter()
            .position(|r| r.ids.primary == record.ids.primary)
        {
            if let Some(slot) = self.records.get_mut(existing) {
                *slot = record;
            }
            existing
        } else {
            let idx = self.records.len();
            self.records.push(record);
            idx
        };
        self.grid = GlobeGrid::build(&self.records);
        self.codes = CodeIndex::build(&self.records);
        self.search_keys = build_search_keys(&self.records);
        self.featured = FEATURED_CODES
            .iter()
            .filter_map(|code| self.by_code(code).map(|(idx, _)| idx))
            .collect();
        u32::try_from(pos).ok().map(AirportIdx)
    }

    /// Orders two records by prominence: tier, then longest runway, then
    /// primary code.
    fn rank(&self, a: AirportIdx, b: AirportIdx) -> Ordering {
        match (self.get(a), self.get(b)) {
            (Some(a), Some(b)) => rank_records(a, b),
            _ => a.cmp(&b),
        }
    }
}

/// Prominence order: tier, then longest runway descending, then code.
pub(crate) fn rank_records(a: &AirportRecord, b: &AirportRecord) -> Ordering {
    a.tier
        .cmp(&b.tier)
        .then(b.longest_runway_m.total_cmp(&a.longest_runway_m))
        .then(a.ids.primary.cmp(&b.ids.primary))
}
