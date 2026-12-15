//! Pure-Rust `PMTiles` v3 + MVT 2.1 decoder and airport surface QA invariant verifier.

use std::collections::{BTreeMap, BTreeSet};
use std::f64::consts::PI;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use flate2::read::GzDecoder;
use pmtiles::{TileCoord, TileId};
use thiserror::Error;

use super::PublishedAirportSurfaceManifest;
use crate::clip::lon_lat_to_mercator01;

const ZOOM_QA: u8 = 15;
const PMTILES_HEADER_LEN: usize = 127;

/// Summary metrics emitted when `verify_airport_surface_pmtiles` passes all checks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SurfaceVerificationSummary {
    /// Number of `KEWR` stands verified.
    pub kewr_stands: usize,
    /// Number of `KEWR` stopway chevrons verified.
    pub kewr_chevs: usize,
    /// Number of `KEWR` taxiway-runway hold-shorts verified.
    pub kewr_twy_holds: usize,
    /// Number of `KEWR` runway-runway hold-shorts verified.
    pub kewr_rwy_holds: usize,
    /// Number of `KEWR` HS1 ROI hold-shorts verified.
    pub kewr_hs1_holds: usize,
    /// Number of `KJFK` 13R-31L hold-shorts verified.
    pub jfk_13r_holds: usize,
    /// Number of `KJFK` MD junction hold-shorts verified.
    pub jfk_md_holds: usize,
    /// Number of `KDOV` marking lines verified.
    pub kdov_lines: usize,
}

/// Errors reported by the pure-Rust airport surface QA verifier.
#[derive(Debug, Error)]
pub enum SurfaceVerifyError {
    /// Filesystem I/O failure.
    #[error("I/O error at {path}: {source}")]
    Io {
        /// File path.
        path: PathBuf,
        /// OS error.
        #[source]
        source: std::io::Error,
    },
    /// Invalid `PMTiles` binary header, directory, or tile payload.
    #[error("invalid PMTiles/MVT binary in {path}: {reason}")]
    Binary {
        /// Archive path.
        path: PathBuf,
        /// Explanation.
        reason: String,
    },
    /// Manifest JSON or provenance failure.
    #[error("invalid airport surface manifest: {0}")]
    Manifest(String),
    /// Spatial or FAA marking QA invariant violation.
    #[error("QA invariant failed: {0}")]
    Assertion(String),
}

/// Verifies `airport_surface.pmtiles` and `airport_surface_faa_airport_surface.json` against all
/// spatial, FAA marking, naming, and source invariants (`KEWR`, `KJFK`, `KIAD`, `KADW`, `KWAL`,
/// `47N`, `KDOV`, `KWRI`).
///
/// # Errors
///
/// Returns [`SurfaceVerifyError`] on I/O, binary decoding, manifest, or QA invariant failures.
pub fn verify_airport_surface_pmtiles(
    pmtiles_path: &Path,
    manifest_path: &Path,
) -> Result<SurfaceVerificationSummary, SurfaceVerifyError> {
    let manifest_bytes = fs::read(manifest_path).map_err(|source| SurfaceVerifyError::Io {
        path: manifest_path.to_path_buf(),
        source,
    })?;
    let manifest: PublishedAirportSurfaceManifest = serde_json::from_slice(&manifest_bytes)
        .map_err(|e| SurfaceVerifyError::Manifest(e.to_string()))?;

    if manifest.authority != "faa_airport_surface" {
        return Err(SurfaceVerifyError::Manifest(format!(
            "unexpected authority: {}",
            manifest.authority
        )));
    }
    if manifest
        .overture_release
        .to_ascii_lowercase()
        .contains("gateway")
        || manifest
            .upstream_url
            .to_ascii_lowercase()
            .contains("gateway")
    {
        return Err(SurfaceVerifyError::Manifest(
            "forbidden Gateway source in manifest".to_owned(),
        ));
    }
    if manifest.overture_release.is_empty()
        || manifest.overture_sha256_hex.len() != 64
        || manifest.faa_ais_sha256_hex.len() != 64
    {
        return Err(SurfaceVerifyError::Manifest(
            "missing Overture or FAA AIS provenance digest".to_owned(),
        ));
    }

    let archive = PmTilesArchive::read_file(pmtiles_path)?;

    let summary = verify_reference_airports(&archive)?;
    Ok(summary)
}

#[derive(Clone, Debug)]
pub(crate) struct DecodedFeature {
    id: u64,
    props: BTreeMap<String, PropVal>,
    points: Vec<[f64; 2]>,
    lines: Vec<Vec<[f64; 2]>>,
    polys: Vec<Vec<[f64; 2]>>,
}

#[derive(Clone, Debug)]
pub(crate) enum PropVal {
    Str(String),
    Int(i64),
    Bool(bool),
    Float(f64),
}

impl PropVal {
    fn as_str(&self) -> String {
        match self {
            Self::Str(s) => s.clone(),
            Self::Int(i) => i.to_string(),
            Self::Bool(b) => b.to_string(),
            Self::Float(f) => f.to_string(),
        }
    }

    fn as_i64(&self) -> i64 {
        match self {
            Self::Int(i) => *i,
            Self::Bool(b) => i64::from(*b),
            Self::Float(f) => *f as i64,
            Self::Str(s) => s.parse().unwrap_or(0),
        }
    }
}

impl DecodedFeature {
    fn prop_str(&self, key: &str) -> String {
        self.props
            .get(key)
            .map_or_else(String::new, PropVal::as_str)
    }

    fn prop_i64(&self, key: &str) -> i64 {
        self.props.get(key).map_or(0, PropVal::as_i64)
    }
}

fn verify_reference_airports(
    archive: &PmTilesArchive,
) -> Result<SurfaceVerificationSummary, SurfaceVerifyError> {
    let kewr = query_airport(archive, "KEWR", (-74.20, 40.66, -74.14, 40.72))?;
    let (kewr_stands, kewr_chevs, kewr_twy_holds, kewr_rwy_holds, kewr_hs1_holds) =
        check_kewr(&kewr)?;

    let kiad = query_airport(archive, "KIAD", (-77.49, 38.91, -77.42, 38.98))?;
    check_kiad(&kiad)?;

    for (code, bbox) in [
        ("KADW", (-76.89, 38.78, -76.84, 38.84)),
        ("KWAL", (-75.49, 37.92, -75.44, 37.96)),
    ] {
        let mil = query_airport(archive, code, bbox)?;
        check_military(code, &mil)?;
    }

    let n47 = query_airport(archive, "47N", (-74.62, 40.50, -74.57, 40.54))?;
    check_47n(&n47)?;

    let kdov = query_airport(archive, "KDOV", (-75.50, 39.10, -75.44, 39.16))?;
    let kdov_lines = check_kdov(&kdov)?;

    let kjfk = query_airport(archive, "KJFK", (-73.83, 40.61, -73.74, 40.67))?;
    let (jfk_13r_holds, jfk_md_holds) = check_kjfk(&kjfk)?;

    let kwri = query_airport(archive, "KWRI", (-74.63, 39.99, -74.55, 40.04))?;
    check_kwri(&kwri)?;

    Ok(SurfaceVerificationSummary {
        kewr_stands,
        kewr_chevs,
        kewr_twy_holds,
        kewr_rwy_holds,
        kewr_hs1_holds,
        jfk_13r_holds,
        jfk_md_holds,
        kdov_lines,
    })
}

type AirportLayers = BTreeMap<String, Vec<DecodedFeature>>;

pub(crate) fn query_airport(
    archive: &PmTilesArchive,
    icao: &str,
    bbox: (f64, f64, f64, f64),
) -> Result<AirportLayers, SurfaceVerifyError> {
    let [min_mx, max_my] = lon_lat_to_mercator01(bbox.0, bbox.1);
    let [max_mx, min_my] = lon_lat_to_mercator01(bbox.2, bbox.3);
    let n = 1_u32 << ZOOM_QA;
    let nf = f64::from(n);
    let x0 = ((min_mx * nf).floor() as i64).clamp(0, i64::from(n) - 1) as u32;
    let x1 = ((max_mx * nf).floor() as i64).clamp(0, i64::from(n) - 1) as u32;
    let y0 = ((min_my * nf).floor() as i64).clamp(0, i64::from(n) - 1) as u32;
    let y1 = ((max_my * nf).floor() as i64).clamp(0, i64::from(n) - 1) as u32;

    let mut by_layer_id = BTreeMap::<String, BTreeMap<u64, DecodedFeature>>::new();
    for tx in x0..=x1 {
        for ty in y0..=y1 {
            let Some(raw) = archive.get_tile(ZOOM_QA, tx, ty)? else {
                continue;
            };
            for (layer_name, feats) in decode_mvt_layers(&raw, ZOOM_QA, tx, ty)? {
                let bucket = by_layer_id.entry(layer_name).or_default();
                for feat in feats {
                    if feat.prop_str("icao") != icao {
                        continue;
                    }
                    let replace = match bucket.get(&feat.id) {
                        None => true,
                        Some(existing) => feat_score(&feat) > feat_score(existing),
                    };
                    if replace {
                        bucket.insert(feat.id, feat);
                    }
                }
            }
        }
    }

    let mut out = BTreeMap::new();
    for (layer, map) in by_layer_id {
        out.insert(layer, map.into_values().collect());
    }
    Ok(out)
}

fn feat_score(f: &DecodedFeature) -> f64 {
    if !f.polys.is_empty() {
        return f
            .polys
            .iter()
            .map(|ring| {
                let mut a = 0.0_f64;
                if let Some(mut prev) = ring.last().copied() {
                    for &cur in ring {
                        a += prev[0] * cur[1] - cur[0] * prev[1];
                        prev = cur;
                    }
                }
                0.5 * a.abs()
            })
            .sum();
    }
    if !f.lines.is_empty() {
        return f
            .lines
            .iter()
            .flat_map(|l| l.windows(2))
            .map(|w| match w {
                [a, b] => (b[0] - a[0]).hypot(b[1] - a[1]),
                _ => 0.0,
            })
            .sum();
    }
    f.points.len() as f64
}

fn layer_slice<'a>(layers: &'a AirportLayers, name: &str) -> &'a [DecodedFeature] {
    layers.get(name).map_or(&[], Vec::as_slice)
}

fn check_kewr(
    layers: &AirportLayers,
) -> Result<(usize, usize, usize, usize, usize), SurfaceVerifyError> {
    let labels = layer_slice(layers, "labels");
    let label_kinds: BTreeSet<_> = labels.iter().map(|f| f.prop_str("kind")).collect();
    if label_kinds.contains("sphps") {
        return Err(SurfaceVerifyError::Assertion(
            "KEWR labels must not contain retired billboard sphps points".to_owned(),
        ));
    }
    for req in ["taxiway", "hotspot", "ramp_freq", "deice", "stand"] {
        if !label_kinds.contains(req) {
            return Err(SurfaceVerifyError::Assertion(format!(
                "KEWR labels missing kind={req}"
            )));
        }
    }
    let twy_names: BTreeSet<_> = labels
        .iter()
        .filter(|f| f.prop_str("kind") == "taxiway")
        .map(|f| f.prop_str("name"))
        .collect();
    if !twy_names.contains("Z7") {
        return Err(SurfaceVerifyError::Assertion(
            "KEWR missing FAA taxiway label Z7".to_owned(),
        ));
    }
    if twy_names.contains("ZA") {
        return Err(SurfaceVerifyError::Assertion(
            "KEWR contains stale ZA label".to_owned(),
        ));
    }
    let freqs: BTreeSet<_> = labels
        .iter()
        .filter(|f| f.prop_str("kind") == "ramp_freq")
        .map(|f| f.prop_str("name"))
        .collect();
    for expected in ["123.85", "130.375", "132.45"] {
        if !freqs.contains(expected) {
            return Err(SurfaceVerifyError::Assertion(format!(
                "KEWR missing ramp frequency {expected}"
            )));
        }
    }
    let has_hs1 = labels.iter().any(|f| {
        f.prop_str("kind") == "hotspot"
            && f.prop_str("name") == "HS1"
            && f.prop_str("cs_text").contains("Zulu")
    });
    if !has_hs1 {
        return Err(SurfaceVerifyError::Assertion(
            "KEWR HS1 missing or incomplete".to_owned(),
        ));
    }

    let stands = layer_slice(layers, "stands").len();
    if stands < 80 {
        return Err(SurfaceVerifyError::Assertion(format!(
            "KEWR stands count too low: {stands}"
        )));
    }
    let pave_kinds: BTreeSet<_> = layer_slice(layers, "pavement")
        .iter()
        .map(|f| f.prop_str("kind"))
        .collect();
    if !pave_kinds.contains("shoulder") || !pave_kinds.contains("taxiway") {
        return Err(SurfaceVerifyError::Assertion(
            "KEWR pavement missing shoulder or taxiway".to_owned(),
        ));
    }

    let ml = layer_slice(layers, "markings_line");
    let ml_kinds: BTreeSet<_> = ml.iter().map(|f| f.prop_str("kind")).collect();
    for req in [
        "taxiway_centerline_primary",
        "taxiway_centerline_secondary",
        "apron_taxilane",
        "hold_short_solid",
        "hold_short_dash",
        "enhanced_centerline",
    ] {
        if !ml_kinds.contains(req) {
            return Err(SurfaceVerifyError::Assertion(format!(
                "KEWR markings_line missing {req}"
            )));
        }
    }

    let holds: Vec<_> = ml
        .iter()
        .filter(|f| f.prop_str("kind") == "hold_short_backing")
        .collect();
    let twy_holds = holds
        .iter()
        .filter(|f| f.prop_i64("on_runway") == 0)
        .count();
    let rwy_holds = holds
        .iter()
        .filter(|f| f.prop_i64("on_runway") == 1)
        .count();
    if twy_holds < 12 || rwy_holds < 2 {
        return Err(SurfaceVerifyError::Assertion(format!(
            "KEWR holds too few: twy={twy_holds}, rwy={rwy_holds}"
        )));
    }
    let hs1_holds = holds
        .iter()
        .filter(|f| {
            f.lines.first().and_then(|l| l.first()).is_some_and(|p| {
                (40.7010..=40.7042).contains(&p[1]) && (-74.1665..=-74.1605).contains(&p[0])
            })
        })
        .count();
    if !(2..=14).contains(&hs1_holds) {
        return Err(SurfaceVerifyError::Assertion(format!(
            "KEWR HS1 hold-short count abnormal: {hs1_holds}"
        )));
    }

    let sp = layer_slice(layers, "special");
    let sp_kinds: BTreeSet<_> = sp.iter().map(|f| f.prop_str("kind")).collect();
    for req in [
        "stopway_chevron",
        "sphps_border",
        "sphps_bg",
        "sphps_glyph",
        "hold_short_backing_poly",
        "hold_short_solid_poly",
        "hold_short_dash_poly",
    ] {
        if !sp_kinds.contains(req) {
            return Err(SurfaceVerifyError::Assertion(format!(
                "KEWR special missing {req}"
            )));
        }
    }

    check_bilateral_sphps(sp)?;
    let chevs = check_kewr_north_chevrons(sp)?;
    Ok((stands, chevs, twy_holds, rwy_holds, hs1_holds))
}

fn check_bilateral_sphps(sp: &[DecodedFeature]) -> Result<(), SurfaceVerifyError> {
    let mut boxes = Vec::new();
    for f in sp {
        if f.prop_str("kind") != "sphps_bg" {
            continue;
        }
        let Some(ring) = f.polys.first() else {
            continue;
        };
        let n = ring.len().saturating_sub(1);
        if n < 4 {
            continue;
        }
        let cos_lat = ring.first().map_or(0.75, |p| p[1].to_radians().cos());
        let to_m = |p: [f64; 2]| (p[0] * 111_320.0 * cos_lat, p[1] * 111_320.0);
        let pts_m: Vec<_> = ring.iter().take(4).copied().map(to_m).collect();
        let mut edges = [0.0_f64; 4];
        for k in 0..4 {
            if let (Some(&a), Some(&b)) = (pts_m.get(k), pts_m.get((k + 1) % 4))
                && let Some(slot) = edges.get_mut(k)
            {
                *slot = (b.0 - a.0).hypot(b.1 - a.1);
            }
        }
        let cx = pts_m.iter().map(|p| p.0).sum::<f64>() / 4.0;
        let cy = pts_m.iter().map(|p| p.1).sum::<f64>() / 4.0;
        let p0 = pts_m.first().copied().unwrap_or((0.0, 0.0));
        let p1 = pts_m.get(1).copied().unwrap_or((1.0, 0.0));
        let (dx, dy) = (p1.0 - p0.0, p1.1 - p0.1);
        let el = dx.hypot(dy).max(1e-6);
        let min_e = edges.iter().copied().fold(f64::INFINITY, f64::min);
        let max_e = edges.iter().copied().fold(0.0_f64, f64::max);
        boxes.push((f.prop_str("label"), cx, cy, min_e, max_e, dx / el, dy / el));
    }
    for (i, a) in boxes.iter().enumerate() {
        for b in boxes.get(i + 1..).unwrap_or(&[]) {
            if a.0 == b.0 && a.4 >= 5.3 && b.4 >= 5.3 && (a.1 - b.1).hypot(a.2 - b.2) <= 17.5 {
                let aligned =
                    (a.5 * b.5 + a.6 * b.6).abs() > 0.96 || (a.5 * b.6 - a.6 * b.5).abs() > 0.96;
                if aligned {
                    let ratio = a.3.max(b.3) / a.3.min(b.3).max(1e-6);
                    if ratio > 1.08 {
                        return Err(SurfaceVerifyError::Assertion(format!(
                            "KEWR bilateral SPHPS '{}' mismatched heights: {:.2}m vs {:.2}m (ratio={ratio:.2})",
                            a.0, a.3, b.3
                        )));
                    }
                }
            }
        }
    }
    Ok(())
}

fn check_kewr_north_chevrons(sp: &[DecodedFeature]) -> Result<usize, SurfaceVerifyError> {
    let chevs: Vec<_> = sp
        .iter()
        .filter(|f| f.prop_str("kind") == "stopway_chevron")
        .collect();
    if chevs.len() < 8 {
        return Err(SurfaceVerifyError::Assertion(format!(
            "KEWR filled stopway_chevron count too low: {}",
            chevs.len()
        )));
    }
    let mut north_full = 0usize;
    let mut north_partial = 0usize;
    let mut max_span = 0.0_f64;
    for f in &chevs {
        let Some(ring) = f.polys.first() else {
            continue;
        };
        if ring.is_empty() {
            continue;
        }
        let unique_verts =
            ring.len()
                .saturating_sub(if ring.first() == ring.last() { 1 } else { 0 });
        let avg_lon = ring.iter().map(|p| p[0]).sum::<f64>() / (ring.len() as f64);
        let avg_lat = ring.iter().map(|p| p[1]).sum::<f64>() / (ring.len() as f64);
        if avg_lat > 40.7025 && (-74.164..=-74.160).contains(&avg_lon) {
            if unique_verts <= 4 {
                north_partial += 1;
                continue;
            }
            if unique_verts < 5 {
                continue;
            }
            let min_lat = ring.iter().map(|p| p[1]).fold(f64::INFINITY, f64::min);
            let max_lat = ring.iter().map(|p| p[1]).fold(f64::NEG_INFINITY, f64::max);
            let min_lon = ring.iter().map(|p| p[0]).fold(f64::INFINITY, f64::min);
            let max_lon = ring.iter().map(|p| p[0]).fold(f64::NEG_INFINITY, f64::max);
            // KEWR 22R points SW (~219°), so trailing wing tips sit at min/max lon & north of apex.
            let west_wing_lat = ring
                .iter()
                .min_by(|a, b| a[0].total_cmp(&b[0]))
                .map_or(avg_lat, |p| p[1]);
            let east_wing_lat = ring
                .iter()
                .max_by(|a, b| a[0].total_cmp(&b[0]))
                .map_or(avg_lat, |p| p[1]);
            let south_vertex_lon = ring
                .iter()
                .min_by(|a, b| a[1].total_cmp(&b[1]))
                .map_or(avg_lon, |p| p[0]);
            if !(max_lat - min_lat > 0.0001
                && 0.5 * (west_wing_lat + east_wing_lat) > avg_lat
                && south_vertex_lon > min_lon
                && south_vertex_lon < max_lon)
            {
                return Err(SurfaceVerifyError::Assertion(format!(
                    "KEWR 22R chevron must point south-west into runway (centroid=({avg_lon},{avg_lat}))"
                )));
            }
            let span_m = ((max_lon - min_lon) * 111_320.0 * avg_lat.to_radians().cos())
                .hypot((max_lat - min_lat) * 111_320.0);
            max_span = max_span.max(span_m);
            north_full += 1;
        }
    }
    if north_full < 3 || north_partial < 2 || max_span < 34.0 {
        return Err(SurfaceVerifyError::Assertion(format!(
            "KEWR 22R north blastpad invalid: full={north_full}, partial={north_partial}, span={max_span:.1}m"
        )));
    }
    Ok(chevs.len())
}

fn check_kiad(layers: &AirportLayers) -> Result<(), SurfaceVerifyError> {
    let sp = layer_slice(layers, "special");
    let sphps_bg: Vec<_> = sp
        .iter()
        .filter(|f| f.prop_str("kind") == "sphps_bg")
        .map(|f| f.prop_str("label"))
        .collect();
    if sphps_bg.is_empty() || !sp.iter().any(|f| f.prop_str("kind") == "sphps_glyph") {
        return Err(SurfaceVerifyError::Assertion(
            "KIAD missing ground-painted sphps_bg or sphps_glyph".to_owned(),
        ));
    }
    if sphps_bg
        .iter()
        .any(|lbl| lbl.contains("CAT") || lbl.contains("APCH"))
    {
        return Err(SurfaceVerifyError::Assertion(format!(
            "KIAD leaked CAT/APCH sign: {sphps_bg:?}"
        )));
    }
    Ok(())
}

fn check_military(code: &str, layers: &AirportLayers) -> Result<(), SurfaceVerifyError> {
    let pave = layer_slice(layers, "pavement");
    if !pave.iter().any(|f| f.prop_str("kind") == "taxiway")
        || !pave.iter().any(|f| f.prop_str("kind") == "runway_fallback")
    {
        return Err(SurfaceVerifyError::Assertion(format!(
            "{code} missing taxiway or runway_fallback pavement"
        )));
    }
    let ml = layer_slice(layers, "markings_line");
    if !ml
        .iter()
        .any(|f| f.prop_str("kind") == "taxiway_centerline_primary")
        || !ml.iter().any(|f| f.prop_str("kind") == "hold_short_solid")
    {
        return Err(SurfaceVerifyError::Assertion(format!(
            "{code} missing primary centerline or hold_short_solid"
        )));
    }
    let sp = layer_slice(layers, "special");
    if !sp.iter().any(|f| f.prop_str("kind") == "sphps_bg") {
        return Err(SurfaceVerifyError::Assertion(format!(
            "{code} missing ground-painted sphps_bg"
        )));
    }
    Ok(())
}

fn check_47n(layers: &AirportLayers) -> Result<(), SurfaceVerifyError> {
    let ml = layer_slice(layers, "markings_line");
    if !ml
        .iter()
        .any(|f| f.prop_str("kind") == "taxiway_centerline_primary")
    {
        return Err(SurfaceVerifyError::Assertion(
            "47N missing taxiway_centerline_primary".to_owned(),
        ));
    }
    let holds: Vec<_> = ml
        .iter()
        .filter(|f| f.prop_str("kind") == "hold_short_backing" && f.prop_i64("on_runway") == 0)
        .collect();
    if holds.is_empty() {
        return Err(SurfaceVerifyError::Assertion(
            "47N missing hold-shorts".to_owned(),
        ));
    }
    for h in holds {
        if let Some(pts) = h.lines.first()
            && let (Some(a), Some(b)) = (pts.first(), pts.last())
        {
            let hl_m = ((b[0] - a[0]) * 111_320.0 * a[1].to_radians().cos())
                .hypot((b[1] - a[1]) * 111_320.0);
            if hl_m > 14.0 {
                return Err(SurfaceVerifyError::Assertion(format!(
                    "47N narrow hold-short overhung edge: {hl_m:.1}m"
                )));
            }
        }
    }
    let sp = layer_slice(layers, "special");
    if !sp.iter().any(|f| f.prop_str("kind") == "sphps_bg")
        || !sp.iter().any(|f| f.prop_str("kind") == "sphps_glyph")
    {
        return Err(SurfaceVerifyError::Assertion(
            "47N missing ground-painted SPHPS".to_owned(),
        ));
    }
    if !layer_slice(layers, "pavement")
        .iter()
        .any(|f| f.prop_str("kind") == "taxiway")
    {
        return Err(SurfaceVerifyError::Assertion(
            "47N missing taxiway pavement".to_owned(),
        ));
    }
    Ok(())
}

fn check_kdov(layers: &AirportLayers) -> Result<usize, SurfaceVerifyError> {
    let ml = layer_slice(layers, "markings_line");
    if !ml.iter().any(|f| f.prop_str("kind") == "hold_short_solid") {
        return Err(SurfaceVerifyError::Assertion(
            "KDOV missing Pattern A hold-short".to_owned(),
        ));
    }
    Ok(ml.len())
}

fn check_kjfk(layers: &AirportLayers) -> Result<(usize, usize), SurfaceVerifyError> {
    let twy: BTreeSet<_> = layer_slice(layers, "labels")
        .iter()
        .filter(|f| f.prop_str("kind") == "taxiway")
        .map(|f| f.prop_str("name"))
        .collect();
    if !twy.contains("G") || !twy.contains("B") {
        return Err(SurfaceVerifyError::Assertion(
            "KJFK missing FAA G/B labels".to_owned(),
        ));
    }
    let sp = layer_slice(layers, "special");
    if !sp
        .iter()
        .any(|f| f.prop_str("kind") == "ils_hold_yellow_poly")
    {
        return Err(SurfaceVerifyError::Assertion(
            "KJFK missing AIM FIG 2-3-16 ILS hold ladder".to_owned(),
        ));
    }
    let stripes = sp
        .iter()
        .filter(|f| f.prop_str("kind") == "taxiway_shoulder_stripe")
        .count();
    if stripes < 10 {
        return Err(SurfaceVerifyError::Assertion(
            "KJFK missing AIM FIG 2-3-10 taxiway shoulder stripes".to_owned(),
        ));
    }

    let ml = layer_slice(layers, "markings_line");
    let cos_j = 40.64_f64.to_radians().cos();
    let p0 = (
        -73.816_714_72 * 111_320.0 * cos_j,
        40.648_361_33 * 111_320.0,
    );
    let p1 = (
        -73.771_780_75 * 111_320.0 * cos_j,
        40.627_994_41 * 111_320.0,
    );
    let rl = (p1.0 - p0.0).hypot(p1.1 - p0.1);
    let (rux, ruy) = ((p1.0 - p0.0) / rl, (p1.1 - p0.1) / rl);

    let mut holds_13r = 0usize;
    let mut md_holds = 0usize;
    let mut holds_31r_y = 0usize;
    for f in ml {
        if f.prop_str("kind") != "hold_short_backing" || f.prop_i64("on_runway") != 0 {
            continue;
        }
        let Some(pts) = f.lines.first() else {
            continue;
        };
        let (Some(a), Some(b)) = (pts.first(), pts.last()) else {
            continue;
        };
        let mlon = 0.5 * (a[0] + b[0]);
        let mlat = 0.5 * (a[1] + b[1]);
        let rwy = f.prop_str("freq");
        if rwy.contains("13R") {
            let mx = mlon * 111_320.0 * cos_j;
            let my = mlat * 111_320.0;
            let perp = ((mx - p0.0) * (-ruy) + (my - p0.1) * rux).abs();
            if perp < 82.0 {
                return Err(SurfaceVerifyError::Assertion(format!(
                    "KJFK 13R-31L hold-short setback too close ({perp:.1}m < 82m)"
                )));
            }
            holds_13r += 1;
            if (40.6408..=40.6442).contains(&mlat) && (-73.8035..=-73.7995).contains(&mlon) {
                md_holds += 1;
            }
        }
        if (rwy.contains("13L") || rwy.contains("31R"))
            && (40.6438..=40.6472).contains(&mlat)
            && (-73.7660..=-73.7600).contains(&mlon)
        {
            holds_31r_y += 1;
        }
    }
    if holds_13r == 0 || md_holds < 2 || holds_31r_y < 2 {
        return Err(SurfaceVerifyError::Assertion(format!(
            "KJFK holds incomplete: 13r={holds_13r}, md={md_holds}, 31r_y={holds_31r_y}"
        )));
    }

    let cos_31r = 40.65_f64.to_radians().cos();
    let r13l_p0 = (
        -73.790_239_05 * 111_320.0 * cos_31r,
        40.657_764_44 * 111_320.0,
    );
    let r31r_p1 = (
        -73.759_272_72 * 111_320.0 * cos_31r,
        40.643_724_58 * 111_320.0,
    );
    let r31r_len = (r31r_p1.0 - r13l_p0.0).hypot(r31r_p1.1 - r13l_p0.1);
    let (u31x, u31y) = (
        (r31r_p1.0 - r13l_p0.0) / r31r_len,
        (r31r_p1.1 - r13l_p0.1) / r31r_len,
    );
    let mut y_inside_31r = 0usize;
    let mut lead_inside_31r = 0usize;
    for f in ml {
        if !f.prop_str("kind").starts_with("taxiway_centerline") {
            continue;
        }
        for line in &f.lines {
            for pair in line.windows(2) {
                if let [a, b] = pair {
                    let mx = 0.5 * (a[0] + b[0]) * 111_320.0 * cos_31r - r13l_p0.0;
                    let my = 0.5 * (a[1] + b[1]) * 111_320.0 - r13l_p0.1;
                    let s = mx * u31x + my * u31y;
                    let t = -mx * u31y + my * u31x;
                    if (2550.0..=2960.0).contains(&s) && t.abs() < 18.0 {
                        if f.prop_str("freq") == "Y" {
                            y_inside_31r += 1;
                        } else {
                            lead_inside_31r += 1;
                        }
                    }
                }
            }
        }
    }
    if y_inside_31r != 0 || lead_inside_31r == 0 {
        return Err(SurfaceVerifyError::Assertion(format!(
            "KJFK 31R x Y crossing check failed: y_inside={y_inside_31r}, lead={lead_inside_31r}"
        )));
    }
    Ok((holds_13r, md_holds))
}

fn check_kwri(layers: &AirportLayers) -> Result<(), SurfaceVerifyError> {
    let twy: Vec<_> = layer_slice(layers, "labels")
        .iter()
        .filter(|f| f.prop_str("kind") == "taxiway")
        .map(|f| f.prop_str("name"))
        .collect();
    let cnt = |name: &str| twy.iter().filter(|s| s.as_str() == name).count();
    if cnt("K") == 0 || cnt("D") == 0 || cnt("L") < 3 || cnt("H") < 3 {
        return Err(SurfaceVerifyError::Assertion(format!(
            "KWRI taxiway labels incomplete: K={}, D={}, L={}, H={}",
            cnt("K"),
            cnt("D"),
            cnt("L"),
            cnt("H")
        )));
    }
    let has_d_hold = layer_slice(layers, "markings_line").iter().any(|f| {
        f.prop_str("kind") == "hold_short_backing"
            && f.prop_i64("on_runway") == 0
            && f.prop_str("freq").contains("6-24")
            && f.lines.first().and_then(|l| l.first()).is_some_and(|p| {
                (40.021..=40.027).contains(&p[1]) && (-74.578..=-74.568).contains(&p[0])
            })
    });
    if !has_d_hold {
        return Err(SurfaceVerifyError::Assertion(
            "KWRI taxiway D missing hold-short at RWY 06/24".to_owned(),
        ));
    }
    Ok(())
}

// --- Minimal PMTiles v3 & MVT 2.1 Binary Readers -------------------------------------------

struct PmDirEntry {
    tile_id: u64,
    offset: u64,
    length: u32,
    run_length: u32,
}

pub(crate) struct PmTilesArchive {
    path: PathBuf,
    data: Vec<u8>,
    root_dir: Vec<PmDirEntry>,
    leaf_dirs_offset: u64,
    tile_data_offset: u64,
}

impl PmTilesArchive {
    pub(crate) fn read_file(path: &Path) -> Result<Self, SurfaceVerifyError> {
        let data = fs::read(path).map_err(|source| SurfaceVerifyError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        if data.len() < PMTILES_HEADER_LEN || data.get(..8) != Some(b"PMTiles\x03") {
            return Err(SurfaceVerifyError::Binary {
                path: path.to_path_buf(),
                reason: "not a PMTiles v3 file".to_owned(),
            });
        }
        let root_off = read_u64_le(&data, 8, path)? as usize;
        let root_len = read_u64_le(&data, 16, path)? as usize;
        let leaf_dirs_offset = read_u64_le(&data, 40, path)?;
        let tile_data_offset = read_u64_le(&data, 56, path)?;
        let root_slice = data
            .get(root_off..root_off.saturating_add(root_len))
            .ok_or_else(|| SurfaceVerifyError::Binary {
                path: path.to_path_buf(),
                reason: "root directory out of bounds".to_owned(),
            })?;
        let root_raw = gunzip(root_slice, path)?;
        let root_dir = parse_directory(&root_raw, path)?;
        Ok(Self {
            path: path.to_path_buf(),
            data,
            root_dir,
            leaf_dirs_offset,
            tile_data_offset,
        })
    }

    fn get_tile(&self, zoom: u8, x: u32, y: u32) -> Result<Option<Vec<u8>>, SurfaceVerifyError> {
        let coord = TileCoord::new(zoom, x, y).map_err(|_| SurfaceVerifyError::Binary {
            path: self.path.clone(),
            reason: format!("invalid coord {zoom}/{x}/{y}"),
        })?;
        let target_id = u64::from(TileId::from(coord));
        let mut entries = &self.root_dir[..];
        let mut leaf_buf: Vec<PmDirEntry>;
        for _ in 0..4 {
            let Some(entry) = find_dir_entry(entries, target_id) else {
                return Ok(None);
            };
            if entry.run_length > 0 {
                let start = (self.tile_data_offset + entry.offset) as usize;
                let end = start + (entry.length as usize);
                let compressed =
                    self.data
                        .get(start..end)
                        .ok_or_else(|| SurfaceVerifyError::Binary {
                            path: self.path.clone(),
                            reason: "tile payload out of bounds".to_owned(),
                        })?;
                return Ok(Some(gunzip(compressed, &self.path)?));
            }
            let l_start = (self.leaf_dirs_offset + entry.offset) as usize;
            let l_end = l_start + (entry.length as usize);
            let l_comp =
                self.data
                    .get(l_start..l_end)
                    .ok_or_else(|| SurfaceVerifyError::Binary {
                        path: self.path.clone(),
                        reason: "leaf directory out of bounds".to_owned(),
                    })?;
            let l_raw = gunzip(l_comp, &self.path)?;
            leaf_buf = parse_directory(&l_raw, &self.path)?;
            entries = &leaf_buf;
        }
        Ok(None)
    }
}

fn find_dir_entry(entries: &[PmDirEntry], target_id: u64) -> Option<&PmDirEntry> {
    let idx = entries.partition_point(|e| e.tile_id <= target_id);
    if idx == 0 {
        return None;
    }
    let cand = entries.get(idx - 1)?;
    if cand.run_length == 0 || target_id < cand.tile_id + u64::from(cand.run_length) {
        Some(cand)
    } else {
        None
    }
}

fn parse_directory(raw: &[u8], path: &Path) -> Result<Vec<PmDirEntry>, SurfaceVerifyError> {
    let mut pos = 0usize;
    let n = read_varint(raw, &mut pos, path)? as usize;
    let mut tile_ids = Vec::with_capacity(n);
    let mut last_id = 0u64;
    for _ in 0..n {
        last_id += read_varint(raw, &mut pos, path)?;
        tile_ids.push(last_id);
    }
    let mut run_lengths = Vec::with_capacity(n);
    for _ in 0..n {
        run_lengths.push(read_varint(raw, &mut pos, path)? as u32);
    }
    let mut lengths = Vec::with_capacity(n);
    for _ in 0..n {
        lengths.push(read_varint(raw, &mut pos, path)? as u32);
    }
    let mut out = Vec::with_capacity(n);
    let mut prev_end = 0u64;
    for i in 0..n {
        let raw_off = read_varint(raw, &mut pos, path)?;
        let offset = if raw_off == 0 { prev_end } else { raw_off - 1 };
        let length = lengths.get(i).copied().unwrap_or(0);
        prev_end = offset + u64::from(length);
        out.push(PmDirEntry {
            tile_id: tile_ids.get(i).copied().unwrap_or(0),
            offset,
            length,
            run_length: run_lengths.get(i).copied().unwrap_or(0),
        });
    }
    Ok(out)
}

fn decode_mvt_layers(
    bytes: &[u8],
    zoom: u8,
    tx: u32,
    ty: u32,
) -> Result<Vec<(String, Vec<DecodedFeature>)>, SurfaceVerifyError> {
    let dummy_path = Path::new("<mvt>");
    let mut pos = 0usize;
    let mut out = Vec::new();
    while pos < bytes.len() {
        let tag = read_varint(bytes, &mut pos, dummy_path)?;
        let field = tag >> 3;
        let wire = tag & 0x7;
        if field == 3 && wire == 2 {
            let len = read_varint(bytes, &mut pos, dummy_path)? as usize;
            let slice = bytes.get(pos..pos.saturating_add(len)).ok_or_else(|| {
                SurfaceVerifyError::Binary {
                    path: dummy_path.to_path_buf(),
                    reason: "truncated MVT layer".to_owned(),
                }
            })?;
            pos += len;
            out.push(decode_mvt_layer(slice, zoom, tx, ty)?);
        } else {
            skip_field(bytes, &mut pos, wire, dummy_path)?;
        }
    }
    Ok(out)
}

fn decode_mvt_layer(
    bytes: &[u8],
    zoom: u8,
    tx: u32,
    ty: u32,
) -> Result<(String, Vec<DecodedFeature>), SurfaceVerifyError> {
    let dummy_path = Path::new("<mvt-layer>");
    let mut name = String::new();
    let mut extent = 4096u32;
    let mut keys = Vec::new();
    let mut values = Vec::new();
    let mut raw_feats = Vec::new();

    let mut pos = 0usize;
    while pos < bytes.len() {
        let tag = read_varint(bytes, &mut pos, dummy_path)?;
        let field = tag >> 3;
        let wire = tag & 0x7;
        match (field, wire) {
            (1, 2) => name = read_str(bytes, &mut pos, dummy_path)?,
            (2, 2) => raw_feats.push(read_bytes(bytes, &mut pos, dummy_path)?),
            (3, 2) => keys.push(read_str(bytes, &mut pos, dummy_path)?),
            (4, 2) => values.push(decode_mvt_value(read_bytes(bytes, &mut pos, dummy_path)?)?),
            (5, 0) => extent = read_varint(bytes, &mut pos, dummy_path)? as u32,
            _ => skip_field(bytes, &mut pos, wire, dummy_path)?,
        }
    }

    let mut decoded = Vec::with_capacity(raw_feats.len());
    for rf in raw_feats {
        decoded.push(decode_mvt_feature(
            rf, &keys, &values, extent, zoom, tx, ty,
        )?);
    }
    Ok((name, decoded))
}

fn decode_mvt_value(bytes: &[u8]) -> Result<PropVal, SurfaceVerifyError> {
    let dummy_path = Path::new("<mvt-val>");
    let mut pos = 0usize;
    let mut out = PropVal::Str(String::new());
    while pos < bytes.len() {
        let tag = read_varint(bytes, &mut pos, dummy_path)?;
        let field = tag >> 3;
        let wire = tag & 0x7;
        match (field, wire) {
            (1, 2) => out = PropVal::Str(read_str(bytes, &mut pos, dummy_path)?),
            (2, 5) => {
                let b: [u8; 4] = bytes
                    .get(pos..pos + 4)
                    .and_then(|s| s.try_into().ok())
                    .ok_or_else(|| SurfaceVerifyError::Binary {
                        path: dummy_path.to_path_buf(),
                        reason: "truncated MVT float".to_owned(),
                    })?;
                pos += 4;
                out = PropVal::Float(f64::from(f32::from_le_bytes(b)));
            }
            (3, 1) => {
                let b: [u8; 8] = bytes
                    .get(pos..pos + 8)
                    .and_then(|s| s.try_into().ok())
                    .ok_or_else(|| SurfaceVerifyError::Binary {
                        path: dummy_path.to_path_buf(),
                        reason: "truncated MVT double".to_owned(),
                    })?;
                pos += 8;
                out = PropVal::Float(f64::from_le_bytes(b));
            }
            (4, 0) => out = PropVal::Int(read_varint(bytes, &mut pos, dummy_path)? as i64),
            (5, 0) => out = PropVal::Int(read_varint(bytes, &mut pos, dummy_path)? as i64),
            (6, 0) => {
                let u = read_varint(bytes, &mut pos, dummy_path)?;
                let signed = ((u >> 1) as i64) ^ (-((u & 1) as i64));
                out = PropVal::Int(signed);
            }
            (7, 0) => out = PropVal::Bool(read_varint(bytes, &mut pos, dummy_path)? != 0),
            _ => skip_field(bytes, &mut pos, wire, dummy_path)?,
        }
    }
    Ok(out)
}

fn decode_mvt_feature(
    bytes: &[u8],
    keys: &[String],
    values: &[PropVal],
    extent: u32,
    zoom: u8,
    tx: u32,
    ty: u32,
) -> Result<DecodedFeature, SurfaceVerifyError> {
    let dummy_path = Path::new("<mvt-feat>");
    let mut id = 0u64;
    let mut geom_type = 0u8;
    let mut tags = Vec::new();
    let mut cmds = Vec::new();

    let mut pos = 0usize;
    while pos < bytes.len() {
        let tag = read_varint(bytes, &mut pos, dummy_path)?;
        let field = tag >> 3;
        let wire = tag & 0x7;
        match (field, wire) {
            (1, 0) => id = read_varint(bytes, &mut pos, dummy_path)?,
            (2, 2) => {
                let b = read_bytes(bytes, &mut pos, dummy_path)?;
                let mut p2 = 0;
                while p2 < b.len() {
                    tags.push(read_varint(b, &mut p2, dummy_path)? as usize);
                }
            }
            (3, 0) => geom_type = read_varint(bytes, &mut pos, dummy_path)? as u8,
            (4, 2) => {
                let b = read_bytes(bytes, &mut pos, dummy_path)?;
                let mut p2 = 0;
                while p2 < b.len() {
                    cmds.push(read_varint(b, &mut p2, dummy_path)? as u32);
                }
            }
            _ => skip_field(bytes, &mut pos, wire, dummy_path)?,
        }
    }

    let mut props = BTreeMap::new();
    for pair in tags.as_chunks::<2>().0 {
        if let (Some(k), Some(v)) = (keys.get(pair[0]), values.get(pair[1])) {
            props.insert(k.clone(), v.clone());
        }
    }

    let mut points = Vec::new();
    let mut lines = Vec::new();
    let mut polys = Vec::new();
    let to_ll = |ix: i32, iy: i32| -> [f64; 2] {
        let n = f64::from(1u32 << zoom);
        let mx = (f64::from(tx) + f64::from(ix) / f64::from(extent)) / n;
        let my = (f64::from(ty) + f64::from(iy) / f64::from(extent)) / n;
        let lon = mx * 360.0 - 180.0;
        let lat = (PI * (1.0 - 2.0 * my)).sinh().atan().to_degrees();
        [lon, lat]
    };

    let (mut cx, mut cy, mut i) = (0i32, 0i32, 0usize);
    let mut cur_seq: Vec<[f64; 2]> = Vec::new();
    while let Some(&cmd) = cmds.get(i) {
        i += 1;
        let cid = cmd & 0x7;
        let count = (cmd >> 3) as usize;
        match cid {
            1 => {
                if !cur_seq.is_empty() {
                    if geom_type == 2 {
                        lines.push(std::mem::take(&mut cur_seq));
                    } else if geom_type == 3 {
                        polys.push(std::mem::take(&mut cur_seq));
                    } else {
                        cur_seq.clear();
                    }
                }
                for _ in 0..count {
                    let (Some(&dx_u), Some(&dy_u)) = (cmds.get(i), cmds.get(i + 1)) else {
                        break;
                    };
                    i += 2;
                    cx += unzigzag(dx_u);
                    cy += unzigzag(dy_u);
                    let pt = to_ll(cx, cy);
                    if geom_type == 1 {
                        points.push(pt);
                    } else {
                        cur_seq.push(pt);
                    }
                }
            }
            2 => {
                for _ in 0..count {
                    let (Some(&dx_u), Some(&dy_u)) = (cmds.get(i), cmds.get(i + 1)) else {
                        break;
                    };
                    i += 2;
                    cx += unzigzag(dx_u);
                    cy += unzigzag(dy_u);
                    cur_seq.push(to_ll(cx, cy));
                }
            }
            7 if geom_type == 3 && !cur_seq.is_empty() => {
                if let Some(&f) = cur_seq.first() {
                    cur_seq.push(f);
                }
                polys.push(std::mem::take(&mut cur_seq));
            }
            _ => {}
        }
    }
    if !cur_seq.is_empty() {
        if geom_type == 2 {
            lines.push(cur_seq);
        } else if geom_type == 3 {
            polys.push(cur_seq);
        }
    }

    Ok(DecodedFeature {
        id,
        props,
        points,
        lines,
        polys,
    })
}

#[inline]
fn unzigzag(n: u32) -> i32 {
    ((n >> 1) as i32) ^ (-((n & 1) as i32))
}

fn gunzip(bytes: &[u8], path: &Path) -> Result<Vec<u8>, SurfaceVerifyError> {
    let mut dec = GzDecoder::new(bytes);
    let mut out = Vec::new();
    dec.read_to_end(&mut out)
        .map_err(|e| SurfaceVerifyError::Binary {
            path: path.to_path_buf(),
            reason: format!("gzip decompress failed: {e}"),
        })?;
    Ok(out)
}

fn read_u64_le(bytes: &[u8], off: usize, path: &Path) -> Result<u64, SurfaceVerifyError> {
    let b: [u8; 8] = bytes
        .get(off..off + 8)
        .and_then(|s| s.try_into().ok())
        .ok_or_else(|| SurfaceVerifyError::Binary {
            path: path.to_path_buf(),
            reason: "truncated header u64".to_owned(),
        })?;
    Ok(u64::from_le_bytes(b))
}

fn read_varint(bytes: &[u8], pos: &mut usize, path: &Path) -> Result<u64, SurfaceVerifyError> {
    let mut val = 0u64;
    let mut shift = 0u32;
    loop {
        let &byte = bytes.get(*pos).ok_or_else(|| SurfaceVerifyError::Binary {
            path: path.to_path_buf(),
            reason: "truncated varint".to_owned(),
        })?;
        *pos += 1;
        val |= u64::from(byte & 0x7f) << shift;
        if (byte & 0x80) == 0 {
            return Ok(val);
        }
        shift += 7;
        if shift >= 64 {
            return Err(SurfaceVerifyError::Binary {
                path: path.to_path_buf(),
                reason: "varint overflow".to_owned(),
            });
        }
    }
}

fn read_bytes<'a>(
    bytes: &'a [u8],
    pos: &mut usize,
    path: &Path,
) -> Result<&'a [u8], SurfaceVerifyError> {
    let len = read_varint(bytes, pos, path)? as usize;
    let slice =
        bytes
            .get(*pos..pos.saturating_add(len))
            .ok_or_else(|| SurfaceVerifyError::Binary {
                path: path.to_path_buf(),
                reason: "truncated length-delimited field".to_owned(),
            })?;
    *pos += len;
    Ok(slice)
}

fn read_str(bytes: &[u8], pos: &mut usize, path: &Path) -> Result<String, SurfaceVerifyError> {
    let b = read_bytes(bytes, pos, path)?;
    Ok(String::from_utf8_lossy(b).into_owned())
}

fn skip_field(
    bytes: &[u8],
    pos: &mut usize,
    wire: u64,
    path: &Path,
) -> Result<(), SurfaceVerifyError> {
    match wire {
        0 => {
            let _ = read_varint(bytes, pos, path)?;
        }
        1 => {
            *pos = pos
                .checked_add(8)
                .filter(|&p| p <= bytes.len())
                .ok_or_else(|| SurfaceVerifyError::Binary {
                    path: path.to_path_buf(),
                    reason: "truncated 64-bit field".to_owned(),
                })?;
        }
        2 => {
            let _ = read_bytes(bytes, pos, path)?;
        }
        5 => {
            *pos = pos
                .checked_add(4)
                .filter(|&p| p <= bytes.len())
                .ok_or_else(|| SurfaceVerifyError::Binary {
                    path: path.to_path_buf(),
                    reason: "truncated 32-bit field".to_owned(),
                })?;
        }
        _ => {
            return Err(SurfaceVerifyError::Binary {
                path: path.to_path_buf(),
                reason: format!("unsupported wire type {wire}"),
            });
        }
    }
    Ok(())
}
