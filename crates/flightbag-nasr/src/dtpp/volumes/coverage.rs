//! Where a volume pack's plates are: one `[west, south, east, north]` box per state or
//! territory, around the airports whose plates the pack holds, so a client can draw each
//! volume instead of one box over the whole country.

use std::collections::BTreeMap;

use super::{DtppVolume, DtppVolumeRecord};
use crate::waypoints::CompiledWaypoints;
use crate::waypoints::codes::{KIND_AIRPORT, KIND_HELIPORT, KIND_SEAPLANE};

/// Margin around the outermost airports of a state, in degrees (about 20 km), so an airport on
/// the edge of a box is not drawn on its border.
pub const COVERAGE_PAD_DEG: f64 = 0.2;

/// Boxes are rounded outward to thousandths of a degree, so the manifest stays short and stable.
const COVERAGE_STEPS_PER_DEG: f64 = 1000.0;

/// Where a landing facility is: latitude and longitude in degrees, and its two-letter state.
type Position = (f64, f64, String);

/// Position of each landing facility by its NASR waypoint identifier: the ICAO code where it
/// has one (`"PADK"`), else the FAA identifier (`"Z13"`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AirportPositions(BTreeMap<String, Position>);

impl AirportPositions {
    /// Airports, heliports and seaplane bases of a compiled NASR waypoint set.
    #[must_use]
    pub fn from_waypoints(waypoints: &CompiledWaypoints) -> Self {
        let facilities = waypoints
            .records
            .iter()
            .filter(|r| matches!(r.kind, KIND_AIRPORT | KIND_HELIPORT | KIND_SEAPLANE));
        Self(
            facilities
                .filter_map(|r| {
                    let text = |bytes: &[u8]| {
                        std::str::from_utf8(bytes)
                            .ok()
                            .map(|s| s.trim_end_matches('\0').to_owned())
                    };
                    let degrees = |e6: i32| f64::from(e6) / 1e6;
                    let at = (degrees(r.lat_e6), degrees(r.lon_e6), text(&r.state)?);
                    Some((text(&r.ident)?, at))
                })
                .collect(),
        )
    }

    /// Positions from `(ident, latitude, longitude, state)`.
    pub fn from_entries<'a>(
        entries: impl IntoIterator<Item = (&'a str, f64, f64, &'a str)>,
    ) -> Self {
        Self(
            entries
                .into_iter()
                .map(|(ident, lat, lon, state)| (ident.to_owned(), (lat, lon, state.to_owned())))
                .collect(),
        )
    }

    /// Where the airport a plate belongs to is: looked up by its ICAO code, then by its FAA
    /// identifier, and only taken when NASR files it in the same state (Midway and Wake, `QM`
    /// and `QW` in NASR, as `UM`), so an identifier another airport uses elsewhere is not
    /// mistaken for it.
    fn locate(&self, rec: &DtppVolumeRecord) -> Option<(f64, f64)> {
        [&rec.record.icao_ident, &rec.record.faa_ident]
            .into_iter()
            .filter(|ident| !ident.is_empty())
            .filter_map(|ident| self.0.get(ident.as_str()))
            .find(|(_, _, state)| state.is_empty() || as_dtpp_state(state) == rec.state)
            .map(|&(lat, lon, _)| (lat, lon))
    }

    /// Number of facilities with a position.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether no facility has a position.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// A NASR state code as [`super::airport_state`] gives it for d-TPP records.
fn as_dtpp_state(nasr: &str) -> &str {
    match nasr {
        "QM" | "QW" => "UM",
        code => code,
    }
}

/// The boxes of one pack and their overall extent.
#[derive(Clone, Debug, PartialEq)]
pub struct VolumeCoverage {
    /// Boxes ordered by state code, then west to east; none crosses the antimeridian.
    pub boxes: Vec<[f64; 4]>,
    /// `[west, south, east, north]` around every box, never with `west > east`: where the
    /// boxes lie both sides of the antimeridian it spans every longitude.
    pub bounds: [f64; 4],
    /// Identifiers (ICAO where there is one) of the pack's airports without a position, sorted.
    pub unplaced: Vec<String>,
}

/// Coverage of `volume`'s airports, `None` when none of them has a position.
#[must_use]
pub fn volume_coverage(
    volume: &DtppVolume,
    positions: &AirportPositions,
) -> Option<VolumeCoverage> {
    let mut by_state: BTreeMap<&str, BTreeMap<&str, (f64, f64)>> = BTreeMap::new();
    let mut unplaced = std::collections::BTreeSet::new();
    for rec in &volume.records {
        let ident = rec.record.airport_ident.as_str();
        match positions.locate(rec) {
            Some(at) => {
                by_state
                    .entry(rec.state.as_str())
                    .or_default()
                    .insert(ident, at);
            }
            None => {
                unplaced.insert(ident.to_owned());
            }
        }
    }
    let boxes: Vec<[f64; 4]> = by_state
        .values()
        .flat_map(|airports| state_boxes(airports.values().copied()))
        .collect();
    let bounds = boxes.iter().copied().reduce(|a, b| {
        [
            a[0].min(b[0]),
            a[1].min(b[1]),
            a[2].max(b[2]),
            a[3].max(b[3]),
        ]
    })?;
    Some(VolumeCoverage {
        boxes,
        bounds,
        unplaced: unplaced.into_iter().collect(),
    })
}

/// The padded box around `points` (`(latitude, longitude)`), as two boxes when the narrowest
/// span of longitude holding them all crosses the antimeridian.
fn state_boxes(points: impl Iterator<Item = (f64, f64)>) -> Vec<[f64; 4]> {
    let (mut lats, mut lons): (Vec<f64>, Vec<f64>) = points.unzip();
    if lats.is_empty() {
        return Vec::new();
    }
    lats.sort_by(f64::total_cmp);
    lons.sort_by(f64::total_cmp);
    let (Some(&lat_min), Some(&lat_max)) = (lats.first(), lats.last()) else {
        return Vec::new();
    };
    let (west, east) = narrowest_span(&lons);
    let south = outward(lat_min - COVERAGE_PAD_DEG, f64::floor).max(-90.0);
    let north = outward(lat_max + COVERAGE_PAD_DEG, f64::ceil).min(90.0);
    let (west, east) = (
        outward(west - COVERAGE_PAD_DEG, f64::floor),
        outward(east + COVERAGE_PAD_DEG, f64::ceil),
    );
    if east - west >= 360.0 {
        return vec![[-180.0, south, 180.0, north]];
    }
    if west < -180.0 {
        return vec![
            [west + 360.0, south, 180.0, north],
            [-180.0, south, east, north],
        ];
    }
    if east > 180.0 {
        return vec![
            [west, south, 180.0, north],
            [-180.0, south, east - 360.0, north],
        ];
    }
    vec![[west, south, east, north]]
}

/// The shortest run of longitude, `(west, east)` with `east` possibly past 180, that holds every
/// one of the sorted `lons`: the circle less its widest gap between neighbours.
fn narrowest_span(lons: &[f64]) -> (f64, f64) {
    let (Some(&first), Some(&last)) = (lons.first(), lons.last()) else {
        return (0.0, 0.0);
    };
    // The gap from the easternmost point round past the antimeridian to the westernmost.
    let mut widest = (last, first + 360.0);
    let mut wraps = true;
    for pair in lons.windows(2) {
        if let [a, b] = *pair
            && b - a > widest.1 - widest.0
        {
            widest = (a, b);
            wraps = false;
        }
    }
    if wraps {
        (first, last)
    } else {
        // The span runs east from the gap's east side, round to its west side.
        (widest.1, widest.0 + 360.0)
    }
}

/// `value` rounded with `round` to a step of [`COVERAGE_STEPS_PER_DEG`].
fn outward(value: f64, round: fn(f64) -> f64) -> f64 {
    // Settling the scaled value first keeps `0.1 + 0.2`-style noise from moving a whole step,
    // and dividing at the end gives the double nearest the decimal.
    let steps = (value * COVERAGE_STEPS_PER_DEG * 1e6).round() / 1e6;
    round(steps) / COVERAGE_STEPS_PER_DEG
}

#[cfg(test)]
mod tests;
