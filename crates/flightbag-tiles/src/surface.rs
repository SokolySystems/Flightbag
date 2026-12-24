//! Pure-Rust airport surface `PMTiles` compiler and binary verifier (`z11..=15`, `8192` extent).

pub mod clip;
pub mod verify;

use std::path::Path;

use flightbag_nasr::surface::{
    AirportSurfaceCounts, AirportSurfaceDataset, AirportSurfaceSources, US_SURFACE_BBOX,
};
use flightbag_nasr::{Correction, ResolvedCycle, correction_of};

use crate::archive::{ArchiveError, write_vector_pmtiles_archive};
use crate::ipfs::ArtifactStorage;
use crate::manifest::{RollingEntry, expand_url_template};
use crate::{PROTOTYPE_DISCLAIMER, PublishedArtifactRecord};

pub use verify::{SurfaceVerificationSummary, SurfaceVerifyError, verify_airport_surface_pmtiles};

/// Minimum zoom level stored in `airport_surface.pmtiles`.
pub const AIRPORT_SURFACE_MIN_ZOOM: u8 = 11;
/// Maximum zoom level stored in `airport_surface.pmtiles`.
pub const AIRPORT_SURFACE_MAX_ZOOM: u8 = 15;
/// Geographic bounds `[min_lon, min_lat, max_lon, max_lat]` for `airport_surface.pmtiles`.
pub const AIRPORT_SURFACE_BOUNDS: [f64; 4] = [
    US_SURFACE_BBOX.0,
    US_SURFACE_BBOX.1,
    US_SURFACE_BBOX.2,
    US_SURFACE_BBOX.3,
];

/// Output statistics from compiling `airport_surface.pmtiles`.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AirportSurfaceArchiveStats {
    /// Total encoded MVT tiles across `z11..=15`.
    pub tile_count: usize,
    /// Minimum zoom level (`11`).
    pub min_zoom: u8,
    /// Maximum zoom level (`15`).
    pub max_zoom: u8,
    /// Geographic bounds `[min_lon, min_lat, max_lon, max_lat]`.
    pub bounds: [f64; 4],
    /// Final `.pmtiles` byte length.
    pub size_bytes: u64,
    /// Lowercase 64-character SHA-256 hex digest of `airport_surface.pmtiles`.
    pub sha256_hex: String,
}

/// Compiles `dataset` into a Hilbert-ordered, gzip-compressed `PMTiles` v3 archive at `out_pmtiles`
/// along with a `.sha256` sidecar.
///
/// # Errors
///
/// Returns [`ArchiveError`] if tile archive creation, compression, or I/O fails.
pub fn build_airport_surface_pmtiles(
    dataset: &AirportSurfaceDataset,
    cycle: &ResolvedCycle,
    out_pmtiles: &Path,
) -> Result<AirportSurfaceArchiveStats, ArchiveError> {
    let tiles = clip::compile_surface_tiles(dataset);
    let tile_count = tiles.len();
    let metadata = surface_tilejson_metadata(&cycle.effective_date, &cycle.airac_code);
    let (size_bytes, sha256_hex) = write_vector_pmtiles_archive(
        &tiles,
        US_SURFACE_BBOX,
        (AIRPORT_SURFACE_MIN_ZOOM, AIRPORT_SURFACE_MAX_ZOOM, 13),
        &metadata.to_string(),
        out_pmtiles,
    )?;

    Ok(AirportSurfaceArchiveStats {
        tile_count,
        min_zoom: AIRPORT_SURFACE_MIN_ZOOM,
        max_zoom: AIRPORT_SURFACE_MAX_ZOOM,
        bounds: AIRPORT_SURFACE_BOUNDS,
        size_bytes,
        sha256_hex,
    })
}

/// Published per-cycle metadata sidecar (`airport_surface_faa_airport_surface.json`).
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct PublishedAirportSurfaceManifest {
    /// Manifest schema version (`1`).
    pub schema_version: u32,
    /// Mandatory non-navigational disclaimer.
    pub disclaimer: String,
    /// Edition identifier (`"flightbag-us-airport-surface-YYYY-MM-DD"`).
    pub edition_id: String,
    /// Authority slug (`"faa_airport_surface"`).
    pub authority: String,
    /// Four-digit AIRAC code (`YYCC`).
    pub airac_code: String,
    /// Cycle index from AIRAC `2001`.
    pub cycle_index: i32,
    /// Effective date (`YYYY-MM-DD`).
    pub effective_date: String,
    /// Expiration date (`YYYY-MM-DD`).
    pub expires_date: String,
    /// Inclusive UTC activation timestamp (`YYYY-MM-DDT09:01:00Z`).
    pub effective_from_utc: String,
    /// Exclusive UTC expiration timestamp (`YYYY-MM-DDT09:01:00Z`).
    pub effective_until_utc: String,
    /// Upstream NASR zip URL anchoring the 28-day cycle.
    pub upstream_url: String,
    /// Upstream NASR SHA-256 hex digest.
    pub upstream_sha256_hex: String,
    /// Overture Maps release tag.
    pub overture_release: String,
    /// Overture Maps US airport cache SHA-256 hex digest.
    pub overture_sha256_hex: String,
    /// Aggregate FAA AIS layer cache SHA-256 hex digest.
    pub faa_ais_sha256_hex: String,
    /// Set when this edition replaces a faulty one of the same cycle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub correction: Option<Correction>,
    /// Compiled `airport_surface.pmtiles` artifact metadata.
    pub airport_surface_pmtiles: PublishedArtifactRecord,
    /// Synthesized airport & layer feature counts.
    pub counts: AirportSurfaceCounts,
}

/// Writes `airport_surface_faa_airport_surface.json` alongside `airport_surface.pmtiles`.
///
/// # Errors
///
/// Returns [`ArchiveError`] if JSON formatting or writing fails.
pub fn write_airport_surface_manifest(
    cycle: &ResolvedCycle,
    upstream_url: &str,
    upstream_sha256_hex: &str,
    sources: &AirportSurfaceSources,
    counts: &AirportSurfaceCounts,
    stats: &AirportSurfaceArchiveStats,
    manifest_path: &Path,
) -> Result<PublishedAirportSurfaceManifest, ArchiveError> {
    let manifest = PublishedAirportSurfaceManifest {
        schema_version: 1,
        disclaimer: PROTOTYPE_DISCLAIMER.to_owned(),
        edition_id: format!("flightbag-us-airport-surface-{}", cycle.effective_date),
        authority: "faa_airport_surface".to_owned(),
        airac_code: cycle.airac_code.clone(),
        cycle_index: cycle.cycle_index,
        effective_date: cycle.effective_date.clone(),
        expires_date: cycle.expires_date.clone(),
        effective_from_utc: cycle.effective_from_utc.clone(),
        effective_until_utc: cycle.effective_until_utc.clone(),
        correction: correction_of("faa_airport_surface", &cycle.effective_date),
        upstream_url: upstream_url.to_owned(),
        upstream_sha256_hex: upstream_sha256_hex.to_owned(),
        overture_release: sources.overture_release.clone(),
        overture_sha256_hex: sources.overture_sha256_hex.clone(),
        faa_ais_sha256_hex: sources.faa_ais_sha256_hex.clone(),
        airport_surface_pmtiles: PublishedArtifactRecord {
            file: "airport_surface.pmtiles".to_owned(),
            size_bytes: stats.size_bytes,
            sha256_hex: stats.sha256_hex.clone(),
            tile_count: stats.tile_count,
            min_zoom: stats.min_zoom,
            max_zoom: stats.max_zoom,
            bounds: stats.bounds,
        },
        counts: counts.clone(),
    };
    if let Some(parent) = manifest_path.parent() {
        std::fs::create_dir_all(parent).map_err(|source| ArchiveError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    let mut json_bytes =
        serde_json::to_vec_pretty(&manifest).map_err(|e| ArchiveError::Json(e.to_string()))?;
    json_bytes.push(b'\n');
    std::fs::write(manifest_path, json_bytes).map_err(|source| ArchiveError::Io {
        path: manifest_path.to_path_buf(),
        source,
    })?;
    Ok(manifest)
}

pub(crate) fn read_rolling_surface_entry(
    cycle_dir: &Path,
    url_template: &str,
) -> Result<Option<RollingEntry>, ArchiveError> {
    let manifest_path = cycle_dir.join("airport_surface_faa_airport_surface.json");
    if !manifest_path.is_file() {
        return Ok(None);
    }
    let bytes = std::fs::read(&manifest_path).map_err(|source| ArchiveError::Io {
        path: manifest_path,
        source,
    })?;
    let surf: PublishedAirportSurfaceManifest =
        serde_json::from_slice(&bytes).map_err(|e| ArchiveError::Json(e.to_string()))?;
    let url = expand_url_template(
        url_template,
        &surf.effective_date,
        &surf.airport_surface_pmtiles.file,
    );
    Ok(Some(RollingEntry {
        title: None,
        correction: surf.correction,
        states: Vec::new(),
        terrain: None,
        authority: surf.authority,
        effective_date: surf.effective_date,
        expires_date: surf.expires_date,
        airac_code: surf.airac_code,
        effective_from_utc: surf.effective_from_utc,
        effective_until_utc: surf.effective_until_utc,
        file: surf.airport_surface_pmtiles.file,
        url,
        size_bytes: surf.airport_surface_pmtiles.size_bytes,
        sha256_hex: surf.airport_surface_pmtiles.sha256_hex,
        upstream_sha256_hex: surf.upstream_sha256_hex,
        min_zoom: surf.airport_surface_pmtiles.min_zoom,
        max_zoom: surf.airport_surface_pmtiles.max_zoom,
        bounds: surf.airport_surface_pmtiles.bounds,
        coverage: Vec::new(),
        storage: ArtifactStorage::Release,
        ipfs_cid: None,
        mirror_urls: Vec::new(),
    }))
}

fn surface_tilejson_metadata(cycle_date: &str, airac_code: &str) -> serde_json::Value {
    serde_json::json!({
        "name": format!("Flightbag US Airport Surface AIRAC {airac_code} ({cycle_date})"),
        "description": PROTOTYPE_DISCLAIMER,
        "attribution": "FAA AIS / FAA NASR / Overture Maps (Experimental Prototype — Not for Navigation or Flight)",
        "version": airac_code,
        "type": "overlay",
        "format": "pbf",
        "minzoom": AIRPORT_SURFACE_MIN_ZOOM,
        "maxzoom": AIRPORT_SURFACE_MAX_ZOOM,
        "vector_layers": [
            {
                "id": "pavement",
                "minzoom": 11,
                "maxzoom": 15,
                "fields": {
                    "kind": "String",
                    "icao": "String",
                    "name": "String",
                    "surface": "String",
                    "chart_only": "Number"
                }
            },
            {
                "id": "markings_line",
                "minzoom": 12,
                "maxzoom": 15,
                "fields": {
                    "kind": "String",
                    "icao": "String",
                    "freq": "String",
                    "on_runway": "Number",
                    "chart_only": "Number"
                }
            },
            {
                "id": "special",
                "minzoom": 12,
                "maxzoom": 15,
                "fields": {
                    "kind": "String",
                    "icao": "String",
                    "label": "String",
                    "cs_text": "String",
                    "chart_only": "Number"
                }
            },
            {
                "id": "stands",
                "minzoom": 13,
                "maxzoom": 15,
                "fields": {
                    "icao": "String",
                    "name": "String",
                    "icao_code": "String",
                    "chart_only": "Number"
                }
            },
            {
                "id": "labels",
                "minzoom": 12,
                "maxzoom": 15,
                "fields": {
                    "kind": "String",
                    "icao": "String",
                    "name": "String",
                    "badge_id": "String",
                    "on_runway": "Number",
                    "chart_only": "Number",
                    "cs_text": "String"
                }
            }
        ]
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use flightbag_nasr::cycles::{CycleSpec, resolve_cycle};
    use flightbag_nasr::surface::{
        AirportSurfaceCounts, AirportSurfaceSources, SurfaceLabelFeature,
        SurfaceMarkingLineFeature, SurfacePavementFeature, SurfacePolygonGeom,
        SurfaceSpecialFeature, SurfaceStandFeature,
    };
    use std::fs;
    use time::OffsetDateTime;

    fn sample_dataset() -> AirportSurfaceDataset {
        AirportSurfaceDataset {
            pavement: vec![SurfacePavementFeature {
                kind: "taxiway".to_owned(),
                icao: "KTEST".to_owned(),
                name: "Z7".to_owned(),
                surface: "ASPH".to_owned(),
                chart_only: 0,
                polys: vec![SurfacePolygonGeom {
                    exterior: vec![
                        [-74.165, 40.699],
                        [-74.162, 40.699],
                        [-74.162, 40.701],
                        [-74.165, 40.701],
                        [-74.165, 40.699],
                    ],
                    interiors: Vec::new(),
                }],
            }],
            markings_line: vec![SurfaceMarkingLineFeature {
                kind: "hold_short_solid".to_owned(),
                icao: "KTEST".to_owned(),
                freq: "4L-22R".to_owned(),
                on_runway: 0,
                chart_only: 0,
                lines: vec![vec![[-74.164, 40.700], [-74.163, 40.700]]],
            }],
            special: vec![SurfaceSpecialFeature {
                kind: "sphps_bg".to_owned(),
                icao: "KTEST".to_owned(),
                label: "4L-22R".to_owned(),
                cs_text: String::new(),
                chart_only: 0,
                polys: vec![SurfacePolygonGeom {
                    exterior: vec![
                        [-74.1640, 40.7001],
                        [-74.1638, 40.7001],
                        [-74.1638, 40.7002],
                        [-74.1640, 40.7002],
                        [-74.1640, 40.7001],
                    ],
                    interiors: Vec::new(),
                }],
            }],
            stands: vec![SurfaceStandFeature {
                icao: "KTEST".to_owned(),
                name: "A1".to_owned(),
                icao_code: "C".to_owned(),
                chart_only: 0,
                poly: SurfacePolygonGeom {
                    exterior: vec![
                        [-74.1645, 40.6995],
                        [-74.1643, 40.6995],
                        [-74.1643, 40.6997],
                        [-74.1645, 40.6997],
                        [-74.1645, 40.6995],
                    ],
                    interiors: Vec::new(),
                },
            }],
            labels: vec![SurfaceLabelFeature {
                kind: "taxiway".to_owned(),
                icao: "KTEST".to_owned(),
                name: "Z7".to_owned(),
                badge_id: "twy|Z7".to_owned(),
                on_runway: 0,
                chart_only: 1,
                cs_text: String::new(),
                lon: -74.1635,
                lat: 40.7000,
            }],
            counts: AirportSurfaceCounts {
                airports: 1,
                pavement: 1,
                markings_line: 1,
                special: 1,
                stands: 1,
                labels: 1,
            },
            sources: AirportSurfaceSources {
                faa_ais_sha256_hex: "0".repeat(64),
                overture_release: "2026-11-18.0".to_owned(),
                overture_sha256_hex: "1".repeat(64),
            },
        }
    }

    #[test]
    fn surface_pmtiles_build_is_byte_deterministic_and_roundtrips_all_layers() {
        let cycle = resolve_cycle(
            CycleSpec::parse("2026-11-26").expect("valid cycle"),
            OffsetDateTime::UNIX_EPOCH,
        )
        .expect("resolved cycle");
        let dir = std::env::temp_dir().join("flightbag_surface_roundtrip_test");
        if dir.exists() {
            fs::remove_dir_all(&dir).expect("clean old dir");
        }
        fs::create_dir_all(&dir).expect("temp dir");

        let ds = sample_dataset();
        let p1 = dir.join("out1.pmtiles");
        let p2 = dir.join("out2.pmtiles");
        let s1 = build_airport_surface_pmtiles(&ds, &cycle, &p1).expect("build 1");
        let s2 = build_airport_surface_pmtiles(&ds, &cycle, &p2).expect("build 2");

        assert_eq!(s1.sha256_hex, s2.sha256_hex);
        assert_eq!(s1.size_bytes, s2.size_bytes);
        assert_eq!(
            fs::read(&p1).expect("read p1"),
            fs::read(&p2).expect("read p2")
        );
        assert!(s1.tile_count >= 5);

        let arch = verify::PmTilesArchive::read_file(&p1).expect("read pmtiles");
        let decoded = verify::query_airport(&arch, "KTEST", (-74.17, 40.695, -74.16, 40.705))
            .expect("decode z15 layers");
        assert_eq!(decoded.get("pavement").map_or(0, Vec::len), 1);
        assert_eq!(decoded.get("markings_line").map_or(0, Vec::len), 1);
        assert_eq!(decoded.get("special").map_or(0, Vec::len), 1);
        assert_eq!(decoded.get("stands").map_or(0, Vec::len), 1);
        assert_eq!(decoded.get("labels").map_or(0, Vec::len), 1);

        fs::remove_dir_all(&dir).expect("cleanup temp dir");
    }
}
