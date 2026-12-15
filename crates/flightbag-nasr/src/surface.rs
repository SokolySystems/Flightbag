//! Pure-Rust US airport surface synthesizer (`FAA AIS` + `Overture Maps` + `FAA 28-day NASR`).
//!
//! Replaces the legacy Python + GDAL (`build-airport-surface.py`) pipeline with deterministic,
//! single-binary compilation of airport pavement seams, Pattern A hold-short bars, bilateral
//! ground-painted SPHPS signage, ILS ladders, stopway chevrons, stands, and taxiway labels.

pub mod fetch_faa;
pub mod fetch_overture;
pub mod geom;
pub mod markings;
pub mod nasr_inputs;
pub mod synth;
pub mod types;

use std::path::Path;

pub use fetch_faa::{FAA_AIS_LAYERS, FaaAisDataset, fetch_faa_ais_layers, probe_faa_ais};
pub use fetch_overture::{
    OvertureAirportFeature, OvertureSpatialIndex, fetch_overture_airport_infra, parse_wkb,
    probe_overture_release,
};
pub use nasr_inputs::{NasrSurfaceInputs, load_nasr_surface_inputs};
pub use synth::synthesize_surface_dataset;
pub use types::{
    AirportSurfaceCounts, AirportSurfaceDataset, AirportSurfaceSources, DEFAULT_OVERTURE_RELEASE,
    GeoJsonGeom, SurfaceError, SurfaceLabelFeature, SurfaceMarkingLineFeature,
    SurfaceMultiPolygonGeom, SurfacePavementFeature, SurfacePolygonGeom, SurfaceSpecialFeature,
    SurfaceStandFeature, US_SURFACE_BBOX,
};

use crate::cycles::ResolvedCycle;
use crate::fetch::{NasrArchiveFingerprint, UreqTransport, fetch_nasr_zip};

/// Downloads/reuses NASR, FAA AIS, and Overture inputs and synthesizes a deterministic
/// [`AirportSurfaceDataset`] for `cycle`.
///
/// # Errors
///
/// Returns [`SurfaceError`] if upstream fetch, archive decoding, or JSON parsing fails.
pub fn build_surface_dataset_for_cycle(
    cycle: &ResolvedCycle,
    cache_root: &Path,
    overture_release: &str,
    refresh_faa: bool,
    refresh_overture: bool,
    airport_filter: Option<&[String]>,
) -> Result<(AirportSurfaceDataset, NasrArchiveFingerprint), SurfaceError> {
    let transport = UreqTransport::new();
    let nasr_zip = fetch_nasr_zip(&transport, cycle, cache_root)?;
    let faa_cache = cache_root.join("faa_ais").join(&cycle.effective_date);
    let ov_cache = cache_root.join("overture");

    let faa = fetch_faa_ais_layers(&faa_cache, refresh_faa)?;
    let overture = fetch_overture_airport_infra(&ov_cache, overture_release, refresh_overture)?;
    let nasr = load_nasr_surface_inputs(&nasr_zip.path)?;
    let dataset =
        synthesize_surface_dataset(&faa, &overture, &nasr, overture_release, airport_filter)?;
    Ok((dataset, nasr_zip))
}
