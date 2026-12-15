//! Shared domain types, geometry containers, and error definitions for airport surface synthesis.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Canonical Overture Maps release used when no `--overture-release` override is supplied.
pub const DEFAULT_OVERTURE_RELEASE: &str = "2026-11-18.0";

/// Geographic US bounding box `(min_lon, min_lat, max_lon, max_lat)` for airport surface data.
pub const US_SURFACE_BBOX: (f64, f64, f64, f64) = (-179.9, 17.5, -64.0, 71.6);

/// Polygon geometry represented as `(exterior, interiors)` rings of `[lon, lat]` WGS-84 points.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SurfacePolygonGeom {
    /// Exterior contour ring (`[lon, lat]`).
    pub exterior: Vec<[f64; 2]>,
    /// Interior hole contours (`[lon, lat]`).
    pub interiors: Vec<Vec<[f64; 2]>>,
}

/// Multi-polygon geometry container (`Vec<SurfacePolygonGeom>`).
pub type SurfaceMultiPolygonGeom = Vec<SurfacePolygonGeom>;

/// Synthesized polygon feature in the `"pavement"` MVT layer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SurfacePavementFeature {
    /// Polygon category (`"shoulder"`, `"apron"`, `"taxiway"`, `"runway_fallback"`, `"island"`,
    /// `"stopway"`, `"emas"`, `"blastpad"`, `"building"`).
    pub kind: String,
    /// Airport ICAO or FAA identifier.
    pub icao: String,
    /// Designator / runway / hotspot identifier.
    pub name: String,
    /// Surface composition code from FAA AIS or fallback.
    pub surface: String,
    /// Visibility flag (`0` = diagram + 3D, `1` = chart-only).
    pub chart_only: i64,
    /// Multi-polygon components in WGS-84 `(lon, lat)`.
    pub polys: SurfaceMultiPolygonGeom,
}

/// Synthesized polyline feature in the `"markings_line"` MVT layer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SurfaceMarkingLineFeature {
    /// Marking category (`"apron_taxilane"`, `"taxiway_centerline_primary"`, `"taxiway_edge"`,
    /// `"hold_short_backing"`, `"hold_short_solid"`, `"hold_short_dash"`, `"enhanced_centerline"`,
    /// `"ils_hold_line"`, `"deice_bay_line"`, `"ramp_sector_line"`, etc.).
    pub kind: String,
    /// Airport ICAO or FAA identifier.
    pub icao: String,
    /// Associated frequency, taxiway ref, or runway designator.
    pub freq: String,
    /// `1` when located on an active runway (e.g. runway-runway hold-short), else `0`.
    pub on_runway: i64,
    /// Visibility flag (`0` = diagram + 3D, `1` = chart-only).
    pub chart_only: i64,
    /// One or more coordinate polylines in WGS-84 `(lon, lat)`.
    pub lines: Vec<Vec<[f64; 2]>>,
}

/// Synthesized polygon feature in the `"special"` MVT layer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SurfaceSpecialFeature {
    /// Special feature category (`"stopway_chevron"`, `"deicing_pad"`, `"special_movement"`,
    /// `"hotspot"`, `"taxiway_shoulder_stripe"`, `"hold_short_backing_poly"`,
    /// `"hold_short_solid_poly"`, `"hold_short_dash_poly"`, `"ils_hold_backing_poly"`,
    /// `"ils_hold_yellow_poly"`, `"sphps_border"`, `"sphps_bg"`, `"sphps_glyph"`).
    pub kind: String,
    /// Airport ICAO or FAA identifier.
    pub icao: String,
    /// Sign, hotspot, or pad label.
    pub label: String,
    /// Additional description text (e.g. hotspot narrative).
    pub cs_text: String,
    /// Visibility flag (`0` = diagram + 3D, `1` = chart-only).
    pub chart_only: i64,
    /// Multi-polygon components in WGS-84 `(lon, lat)`.
    pub polys: SurfaceMultiPolygonGeom,
}

/// Synthesized stand / gate bay polygon feature in the `"stands"` MVT layer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SurfaceStandFeature {
    /// Airport ICAO or FAA identifier.
    pub icao: String,
    /// Shortened stand / gate label.
    pub name: String,
    /// ICAO ADG / wingspan code (`"C"`).
    pub icao_code: String,
    /// Visibility flag (`0`).
    pub chart_only: i64,
    /// Stand bay polygon geometry in WGS-84 `(lon, lat)`.
    pub poly: SurfacePolygonGeom,
}

/// Synthesized point label feature in the `"labels"` MVT layer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SurfaceLabelFeature {
    /// Label category (`"taxiway"`, `"ramp_freq"`, `"hotspot"`, `"deice"`, `"stand"`).
    pub kind: String,
    /// Airport ICAO or FAA identifier.
    pub icao: String,
    /// Displayed badge / frequency / identifier text.
    pub name: String,
    /// Stable collision/icon identifier.
    pub badge_id: String,
    /// `1` if on a runway, else `0`.
    pub on_runway: i64,
    /// Visibility flag (`1`).
    pub chart_only: i64,
    /// Extended callout text (ramp sector name or hotspot description).
    pub cs_text: String,
    /// WGS-84 longitude in degrees.
    pub lon: f64,
    /// WGS-84 latitude in degrees.
    pub lat: f64,
}

/// Deterministic feature counts emitted across the compiled airport surface dataset.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AirportSurfaceCounts {
    /// Number of target airports processed.
    pub airports: usize,
    /// Number of polygon features in the `pavement` layer.
    pub pavement: usize,
    /// Number of line features in the `markings_line` layer.
    pub markings_line: usize,
    /// Number of polygon features in the `special` layer.
    pub special: usize,
    /// Number of stand polygons in the `stands` layer.
    pub stands: usize,
    /// Number of point labels in the `labels` layer.
    pub labels: usize,
}

/// Provenance hashes and release identifiers recorded during synthesis.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AirportSurfaceSources {
    /// Deterministic SHA-256 hex digest aggregated across the 7 FAA AIS FeatureServer caches.
    pub faa_ais_sha256_hex: String,
    /// Overture Maps release identifier (e.g. `"2026-11-18.0"`).
    pub overture_release: String,
    /// Lowercase SHA-256 hex digest of the deterministic US Overture airport cache JSON.
    pub overture_sha256_hex: String,
}

/// Complete synthesized airport surface dataset ready for `PMTiles` compilation.
#[derive(Clone, Debug)]
pub struct AirportSurfaceDataset {
    /// `pavement` layer features (seam-dissolved + outer `shoulder` rings included).
    pub pavement: Vec<SurfacePavementFeature>,
    /// `markings_line` layer features.
    pub markings_line: Vec<SurfaceMarkingLineFeature>,
    /// `special` layer features.
    pub special: Vec<SurfaceSpecialFeature>,
    /// `stands` layer features.
    pub stands: Vec<SurfaceStandFeature>,
    /// `labels` layer features.
    pub labels: Vec<SurfaceLabelFeature>,
    /// Summary counts.
    pub counts: AirportSurfaceCounts,
    /// Upstream provenance hashes.
    pub sources: AirportSurfaceSources,
}

/// Generic 2D geometry decoded from GeoJSON or GeoParquet WKB.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "coordinates")]
pub enum GeoJsonGeom {
    /// Single 2D point `[lon, lat]`.
    Point([f64; 2]),
    /// Polyline `[[lon, lat], ...]`.
    LineString(Vec<[f64; 2]>),
    /// Multi-polyline `[[[lon, lat], ...], ...]`.
    MultiLineString(Vec<Vec<[f64; 2]>>),
    /// Polygon `[exterior, hole1, ...]`.
    Polygon(Vec<Vec<[f64; 2]>>),
    /// Multi-polygon `[poly1, poly2, ...]`.
    MultiPolygon(Vec<Vec<Vec<[f64; 2]>>>),
}

impl GeoJsonGeom {
    /// Extracts all polygon components `(exterior, interiors)` represented by this geometry.
    pub fn polygons(&self) -> Vec<SurfacePolygonGeom> {
        match self {
            Self::Polygon(rings) => polygon_from_rings(rings).into_iter().collect(),
            Self::MultiPolygon(polys) => {
                polys.iter().filter_map(|r| polygon_from_rings(r)).collect()
            }
            Self::Point(_) | Self::LineString(_) | Self::MultiLineString(_) => Vec::new(),
        }
    }

    /// Extracts all polylines represented by this geometry.
    pub fn lines(&self) -> Vec<&[[f64; 2]]> {
        match self {
            Self::LineString(pts) => vec![pts.as_slice()],
            Self::MultiLineString(lines) => lines.iter().map(Vec::as_slice).collect(),
            Self::Point(_) | Self::Polygon(_) | Self::MultiPolygon(_) => Vec::new(),
        }
    }
}

fn polygon_from_rings(rings: &[Vec<[f64; 2]>]) -> Option<SurfacePolygonGeom> {
    let exterior = rings.first()?.clone();
    if exterior.len() < 3 {
        return None;
    }
    let interiors = rings
        .get(1..)
        .unwrap_or(&[])
        .iter()
        .filter(|h| h.len() >= 3)
        .cloned()
        .collect();
    Some(SurfacePolygonGeom {
        exterior,
        interiors,
    })
}

/// Root JSON structure for `styles/airport_surface_overrides.json`.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct SurfaceOverrides {
    /// Per-ICAO structured overrides keyed deterministically by airport code.
    #[serde(default)]
    pub airports: BTreeMap<String, AirportOverride>,
}

/// Per-airport override definitions (de-icing bays and ramp control frequency sectors).
#[derive(Clone, Debug, Default, Deserialize)]
pub struct AirportOverride {
    /// De-icing bay polygons, dividers, and bay labels.
    #[serde(default)]
    pub deicing_pads: Vec<DeicingPadOverride>,
    /// Ramp control frequency boundary lines and text labels.
    #[serde(default)]
    pub ramp_sectors: Vec<RampSectorOverride>,
}

/// Structured override describing a de-icing pad apron zone.
#[derive(Clone, Debug, Deserialize)]
pub struct DeicingPadOverride {
    /// Pad display name.
    pub name: String,
    /// Optional compact multiline label.
    #[serde(default)]
    pub short_label: Option<String>,
    /// Pad boundary polygon ring `[lon, lat]`.
    pub polygon: Vec<[f64; 2]>,
    /// Optional interior bay divider lines.
    #[serde(default)]
    pub dividers: Vec<Vec<[f64; 2]>>,
    /// Individual de-ice spot labels inside the pad.
    #[serde(default)]
    pub bays: Vec<BayLabelOverride>,
    /// Pad summary label longitude.
    pub label_lon: f64,
    /// Pad summary label latitude.
    pub label_lat: f64,
}

/// One de-ice spot label placement.
#[derive(Clone, Debug, Deserialize)]
pub struct BayLabelOverride {
    /// Spot identifier text.
    pub label: String,
    /// Spot longitude.
    pub lon: f64,
    /// Spot latitude.
    pub lat: f64,
}

/// Structured override describing a ramp control frequency sector.
#[derive(Clone, Debug, Deserialize)]
pub struct RampSectorOverride {
    /// Ramp frequency string (e.g. `"123.85"`).
    pub freq: String,
    /// Human-readable sector name.
    pub name: String,
    /// Sector boundary polyline `[lon, lat]`.
    pub boundary: Vec<[f64; 2]>,
    /// Label anchor positions along/inside the sector.
    #[serde(default)]
    pub labels: Vec<LonLatPoint>,
}

/// Coordinate point `{ lon, lat }` used in override configs.
#[derive(Clone, Debug, Deserialize)]
pub struct LonLatPoint {
    /// Longitude in degrees.
    pub lon: f64,
    /// Latitude in degrees.
    pub lat: f64,
}

/// Errors returned while fetching upstream surface datasets or synthesizing geometry.
#[derive(Debug, Error)]
pub enum SurfaceError {
    /// Underlying NASR archive fetch failure.
    #[error("NASR fetch failed: {0}")]
    NasrFetch(#[from] crate::FetchError),
    /// Cycle resolution error.
    #[error("AIRAC cycle resolution failed: {0}")]
    Cycle(#[from] crate::cycles::NasrCycleError),
    /// Network or HTTP failure against FAA AIS or Overture S3.
    #[error("HTTP request failed for {url}: {reason}")]
    Http {
        /// Request URL.
        url: String,
        /// Explanation.
        reason: String,
    },
    /// Unexpected HTTP status code.
    #[error("HTTP {status} from {url}")]
    HttpStatus {
        /// Request URL.
        url: String,
        /// HTTP status code.
        status: u16,
    },
    /// Filesystem I/O failure.
    #[error("I/O error at {path}: {source}")]
    Io {
        /// Path involved.
        path: PathBuf,
        /// OS error.
        #[source]
        source: std::io::Error,
    },
    /// Zip container or CSV parsing failure.
    #[error("NASR CSV archive parse error: {0}")]
    ZipCsv(String),
    /// GeoParquet / WKB decoding error.
    #[error("Overture Parquet error: {0}")]
    Parquet(String),
    /// JSON serialization or deserialization error.
    #[error("JSON error: {0}")]
    Json(String),
    /// Missing required upstream listing or dataset.
    #[error("upstream surface dataset missing: {0}")]
    MissingUpstream(String),
}
