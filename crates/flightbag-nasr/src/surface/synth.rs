//! Per-airport deterministic surface geometry synthesis combining FAA AIS, Overture, and NASR.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use super::fetch_faa::{FaaAisDataset, FaaFeature, FaaFeatureProps};
use super::fetch_overture::{OvertureAirportFeature, OvertureSpatialIndex};
use super::geom::{
    RunwayAxisEnu, circle_poly_enu, clip_polyline_inside_polys, clip_runway_crossings_enu,
    densify_polyline_enu, dissolve_pavement_and_add_shoulders, enu_to_ll,
    extend_taxiway_runway_stubs_enu, extract_subpolyline, fillet_polyline_enu, is_deice_apron_name,
    ll_to_enu, normalize_rwy_label, oriented_rect_enu, point_in_any_poly, point_in_poly,
    point_to_axis_dist, poly_area_2d, poly_interior_point, polyline_length_enu,
    rect_to_surface_poly, sample_dashed_lines_along, sample_polyline_at, seg_intersect_params,
    seg_to_seg_dist, shorten_stand_label,
};
use super::markings::{
    SphpsAnchor, emit_ground_sphps, emit_ils_ladder_marking, emit_pattern_a_polyline,
    emit_stopway_chevrons, emit_taxiway_shoulders_and_edges,
};
use super::nasr_inputs::{NasrIlsEntry, NasrSurfaceInputs};
use super::types::{
    AirportSurfaceCounts, AirportSurfaceDataset, AirportSurfaceSources, GeoJsonGeom, SurfaceError,
    SurfaceLabelFeature, SurfaceMarkingLineFeature, SurfaceOverrides, SurfacePavementFeature,
    SurfacePolygonGeom, SurfaceSpecialFeature, SurfaceStandFeature,
};

const OVERRIDES_JSON: &str = include_str!("../../../../styles/airport_surface_overrides.json");

const PRIORITY_AIRPORTS: &[&str] = &[
    "KEWR", "KJFK", "KLGA", "KTEB", "KMMU", "KCDW", "KSMQ", "KLDJ", "KHPN", "KFRG", "KTTN", "KBLM",
    "47N", "N51", "KDOV", "KPHL", "KORF", "KSNA", "KDCA", "KIAD", "KBWI", "KADW", "KWAL", "KSEA",
    "KCOS", "KBOS", "KATL", "KORD", "KDFW", "KDEN", "KLAX", "KSFO", "KSLC", "KMIA",
];

const MILITARY_OWNERSHIP: &[&str] = &["MA", "MN", "MR", "CG"];

#[derive(Default)]
struct AirportSynthOutput {
    pavement: Vec<SurfacePavementFeature>,
    markings_line: Vec<SurfaceMarkingLineFeature>,
    special: Vec<SurfaceSpecialFeature>,
    stands: Vec<SurfaceStandFeature>,
    labels: Vec<SurfaceLabelFeature>,
    runway_polys_ll: Vec<Vec<[f64; 2]>>,
}

/// Synthesizes all target US airports from FAA AIS, Overture, and NASR inputs deterministically.
///
/// # Errors
///
/// Returns [`SurfaceError::Json`] if embedded `airport_surface_overrides.json` cannot be decoded.
pub fn synthesize_surface_dataset(
    faa: &FaaAisDataset,
    overture: &OvertureSpatialIndex,
    nasr: &NasrSurfaceInputs,
    overture_release: &str,
    airport_filter: Option<&[String]>,
) -> Result<AirportSurfaceDataset, SurfaceError> {
    let overrides: SurfaceOverrides =
        serde_json::from_str(OVERRIDES_JSON).map_err(|e| SurfaceError::Json(e.to_string()))?;

    let mut all_icaos = BTreeSet::<String>::new();
    for &p in PRIORITY_AIRPORTS {
        all_icaos.insert(p.to_owned());
    }
    for code in &faa.icaos {
        all_icaos.insert(code.clone());
    }
    for (code, meta) in &nasr.apt_meta {
        if MILITARY_OWNERSHIP.contains(&meta.ownership.as_str())
            || meta.towered
            || (meta.has_hard && meta.longest_ft >= 3500.0)
        {
            all_icaos.insert(code.clone());
        }
    }

    let target_icaos: Vec<String> = if let Some(filter) = airport_filter {
        let wanted: BTreeSet<String> = filter
            .iter()
            .map(|s| s.trim().to_ascii_uppercase())
            .filter(|s| !s.is_empty())
            .collect();
        wanted.into_iter().collect()
    } else {
        all_icaos.into_iter().collect()
    };

    tracing::info!(
        airports = target_icaos.len(),
        "synthesizing airport surface geometry in pure Rust"
    );

    let per_airport: Vec<AirportSynthOutput> = synthesize_parallel(&target_icaos, |icao| {
        process_airport(icao, faa, overture, nasr, &overrides)
    });

    let mut raw_pavement = Vec::new();
    let mut markings_line = Vec::new();
    let mut special = Vec::new();
    let mut stands = Vec::new();
    let mut labels = Vec::new();
    let mut runway_polys_by_icao = BTreeMap::<String, Vec<Vec<[f64; 2]>>>::new();

    for (icao, out) in target_icaos.iter().zip(per_airport) {
        raw_pavement.extend(out.pavement);
        markings_line.extend(out.markings_line);
        special.extend(out.special);
        stands.extend(out.stands);
        labels.extend(out.labels);
        if !out.runway_polys_ll.is_empty() {
            runway_polys_by_icao.insert(icao.clone(), out.runway_polys_ll);
        }
    }

    tracing::info!("dissolving pavement seams and expanding outer taxiway shoulders via i_overlay");
    let (pavement, by_icao_twy, by_icao_excl) = dissolve_pavement_and_add_shoulders(raw_pavement);

    tracing::info!("emitting AIM FIG 2-3-10 outer taxiway edges & shoulder stripes");
    emit_taxiway_shoulders_and_edges(
        &by_icao_twy,
        &by_icao_excl,
        &runway_polys_by_icao,
        &mut markings_line,
        &mut special,
    );

    let counts = AirportSurfaceCounts {
        airports: target_icaos.len(),
        pavement: pavement.len(),
        markings_line: markings_line.len(),
        special: special.len(),
        stands: stands.len(),
        labels: labels.len(),
    };

    Ok(AirportSurfaceDataset {
        pavement,
        markings_line,
        special,
        stands,
        labels,
        counts,
        sources: AirportSurfaceSources {
            faa_ais_sha256_hex: faa.aggregate_sha256_hex.clone(),
            overture_release: overture_release.to_owned(),
            overture_sha256_hex: overture.sha256_hex.clone(),
        },
    })
}

fn synthesize_parallel<F>(icaos: &[String], worker: F) -> Vec<AirportSynthOutput>
where
    F: Fn(&str) -> AirportSynthOutput + Sync,
{
    let workers = std::thread::available_parallelism()
        .map_or(4, std::num::NonZeroUsize::get)
        .clamp(1, 8);
    let chunk_size = (icaos.len() / workers).max(1);
    let mut results = Vec::with_capacity(icaos.len());
    std::thread::scope(|scope| {
        let handles: Vec<_> = icaos
            .chunks(chunk_size)
            .map(|slice| {
                let w = &worker;
                scope.spawn(move || slice.iter().map(|c| w(c)).collect::<Vec<_>>())
            })
            .collect();
        for h in handles {
            if let Ok(chunk_res) = h.join() {
                results.extend(chunk_res);
            }
        }
    });
    results
}

fn faa_layer<'a>(faa: &'a FaaAisDataset, layer: &str, icao: &str) -> &'a [FaaFeature] {
    faa.by_layer_icao
        .get(layer)
        .and_then(|m| m.get(icao))
        .map_or(&[], Vec::as_slice)
}

fn process_airport(
    icao: &str,
    faa: &FaaAisDataset,
    overture: &OvertureSpatialIndex,
    nasr: &NasrSurfaceInputs,
    overrides: &SurfaceOverrides,
) -> AirportSynthOutput {
    let mut sample_pts: Vec<(f64, f64)> = Vec::new();
    if let Some(&coord) = nasr.apt_coords.get(icao) {
        sample_pts.push(coord);
    }
    if let Some(rwys) = nasr.runways.get(icao) {
        for rinfo in rwys.values() {
            for &(_, ll, _) in &rinfo.ends {
                sample_pts.push(ll);
            }
        }
    }
    for lyr in [
        "AM_Runway",
        "AM_Taxiway",
        "AM_Apron",
        "AM_Hotspot",
        "AM_Stopway",
    ] {
        for f in faa_layer(faa, lyr, icao) {
            for p in f.geometry.polygons() {
                let step = (p.exterior.len() / 4).max(1);
                for pt in p.exterior.iter().step_by(step) {
                    sample_pts.push((pt[1], pt[0]));
                }
            }
        }
    }
    if sample_pts.is_empty() {
        return AirportSynthOutput::default();
    }

    let ref_lat = sample_pts.iter().map(|p| p.0).sum::<f64>() / (sample_pts.len() as f64);
    let ref_lon = sample_pts.iter().map(|p| p.1).sum::<f64>() / (sample_pts.len() as f64);
    let (mut min_lat, mut max_lat, mut min_lon, mut max_lon) = (
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
    );
    for &(la, lo) in &sample_pts {
        min_lat = min_lat.min(la);
        max_lat = max_lat.max(la);
        min_lon = min_lon.min(lo);
        max_lon = max_lon.max(lo);
    }
    let q_bbox = (
        min_lon - 0.018,
        min_lat - 0.014,
        max_lon + 0.018,
        max_lat + 0.014,
    );
    let ov_feats = overture.query_bbox(q_bbox);

    let mut out = AirportSynthOutput::default();
    let (runway_polys_enu, runway_axes_enu) =
        build_runway_geometry(icao, faa, nasr, ref_lat, ref_lon);

    let mut faa_twy_polys_enu = Vec::new();
    let mut faa_primary_twy_polys_enu = Vec::new();
    let mut faa_apron_polys_enu = Vec::new();
    let mut faa_bldg_pts_enu = Vec::new();

    collect_faa_pavement(
        icao,
        faa,
        &runway_axes_enu,
        ref_lat,
        ref_lon,
        &mut out,
        &mut faa_twy_polys_enu,
        &mut faa_primary_twy_polys_enu,
        &mut faa_apron_polys_enu,
        &mut faa_bldg_pts_enu,
    );

    let (ov_apron_polys_enu, ov_gates) =
        collect_overture_aprons_and_gates(&ov_feats, ref_lat, ref_lon);

    let has_faa_apron = !faa_layer(faa, "AM_Apron", icao).is_empty();
    let has_faa_twy = !faa_layer(faa, "AM_Taxiway", icao).is_empty();
    let max_rw_w = runway_axes_enu
        .iter()
        .map(|ax| ax.w)
        .fold(22.0_f64, f64::max);
    let fallback_twy_hw = if max_rw_w < 25.0 {
        5.5
    } else if max_rw_w < 40.0 {
        7.5
    } else {
        11.5
    };

    let mut fallback_twy_polys_enu = Vec::new();
    if !has_faa_apron && !has_faa_twy {
        emit_fallback_pavement(
            icao,
            &runway_axes_enu,
            &runway_polys_enu,
            &ov_feats,
            fallback_twy_hw,
            ref_lat,
            ref_lon,
            &mut out.pavement,
            &mut fallback_twy_polys_enu,
        );
    }

    emit_deice_overrides_hotspots_and_freqs(icao, faa, nasr, overrides, &mut out);

    let (twy_polylines_enu, taxilane_segs_enu, twy_ref_lines) = emit_centerlines(
        icao,
        &ov_feats,
        &ov_gates,
        &runway_axes_enu,
        &runway_polys_enu,
        &faa_twy_polys_enu,
        &faa_primary_twy_polys_enu,
        &faa_apron_polys_enu,
        &ov_apron_polys_enu,
        has_faa_twy,
        fallback_twy_hw,
        ref_lat,
        ref_lon,
        &mut out.markings_line,
    );

    emit_taxiway_labels(
        icao,
        faa,
        has_faa_twy,
        &twy_ref_lines,
        &runway_polys_enu,
        ref_lat,
        ref_lon,
        &mut out.labels,
    );

    let pave_polys = if has_faa_twy {
        &faa_twy_polys_enu
    } else {
        &fallback_twy_polys_enu
    };
    emit_hold_shorts_and_ils(
        icao,
        nasr,
        has_faa_twy,
        pave_polys,
        fallback_twy_hw,
        &faa_twy_polys_enu,
        &runway_polys_enu,
        &runway_axes_enu,
        &twy_polylines_enu,
        ref_lat,
        ref_lon,
        &mut out.markings_line,
        &mut out.special,
    );

    emit_stands(
        icao,
        &ov_gates,
        &faa_bldg_pts_enu,
        &taxilane_segs_enu,
        ref_lat,
        ref_lon,
        &mut out.stands,
        &mut out.labels,
    );

    out.runway_polys_ll = runway_polys_enu
        .iter()
        .map(|r| {
            r.iter()
                .map(|&(x, y)| enu_to_ll(x, y, ref_lat, ref_lon))
                .collect()
        })
        .collect();
    out
}

fn build_runway_geometry(
    icao: &str,
    faa: &FaaAisDataset,
    nasr: &NasrSurfaceInputs,
    ref_lat: f64,
    ref_lon: f64,
) -> (Vec<Vec<(f64, f64)>>, Vec<RunwayAxisEnu>) {
    let mut runway_polys_enu = Vec::new();
    let mut runway_axes_enu = Vec::new();
    for f in faa_layer(faa, "AM_Runway", icao) {
        for poly in f.geometry.polygons() {
            let ring: Vec<(f64, f64)> = poly
                .exterior
                .iter()
                .map(|pt| ll_to_enu(pt[1], pt[0], ref_lat, ref_lon))
                .collect();
            if ring.len() >= 3 {
                runway_polys_enu.push(ring);
            }
        }
    }
    if let Some(rwys) = nasr.runways.get(icao) {
        for (rname, rinfo) in rwys {
            let (Some((end1, (lat1, lon1), disp1_m)), Some((end2, (lat2, lon2), disp2_m))) =
                (rinfo.ends.first(), rinfo.ends.get(1))
            else {
                continue;
            };
            let p1 = ll_to_enu(*lat1, *lon1, ref_lat, ref_lon);
            let p2 = ll_to_enu(*lat2, *lon2, ref_lat, ref_lon);
            let (dx, dy) = (p2.0 - p1.0, p2.1 - p1.1);
            let len = dx.hypot(dy);
            if len < 50.0 {
                continue;
            }
            let (ux, uy) = (dx / len, dy / len);
            let w = rinfo.width_m.max(22.0);
            runway_polys_enu.push(oriented_rect_enu(
                0.5 * (p1.0 + p2.0),
                0.5 * (p1.1 + p2.1),
                ux,
                uy,
                len * 0.5 + 2.0,
                w * 0.5 + 2.5,
            ));
            runway_axes_enu.push(RunwayAxisEnu {
                name: rname.clone(),
                p1,
                p2,
                ux,
                uy,
                len,
                w,
                end1: end1.to_ascii_uppercase(),
                end2: end2.to_ascii_uppercase(),
                disp1_m: *disp1_m,
                disp2_m: *disp2_m,
            });
        }
    }
    (runway_polys_enu, runway_axes_enu)
}

#[allow(clippy::too_many_arguments)]
fn collect_faa_pavement(
    icao: &str,
    faa: &FaaAisDataset,
    runway_axes_enu: &[RunwayAxisEnu],
    ref_lat: f64,
    ref_lon: f64,
    out: &mut AirportSynthOutput,
    faa_twy_polys_enu: &mut Vec<Vec<(f64, f64)>>,
    faa_primary_twy_polys_enu: &mut Vec<Vec<(f64, f64)>>,
    faa_apron_polys_enu: &mut Vec<Vec<(f64, f64)>>,
    faa_bldg_pts_enu: &mut Vec<(f64, f64)>,
) {
    let mut add_layer = |layer: &str,
                         kind_fn: fn(&FaaFeatureProps) -> Option<&'static str>,
                         mut record_rings: Option<&mut Vec<Vec<(f64, f64)>>>,
                         record_primary: bool| {
        for feat in faa_layer(faa, layer, icao) {
            let Some(kind) = kind_fn(&feat.properties) else {
                continue;
            };
            let raw_name = {
                let d = FaaFeatureProps::opt_str(&feat.properties.designator);
                if !d.is_empty() {
                    d
                } else {
                    let re = FaaFeatureProps::opt_str(&feat.properties.rwy_end);
                    if !re.is_empty() {
                        re
                    } else {
                        FaaFeatureProps::opt_str(&feat.properties.hot_id)
                    }
                }
            };
            let polys = feat.geometry.polygons();
            if polys.is_empty() {
                continue;
            }
            let is_prim = record_primary
                && !raw_name.is_empty()
                && raw_name != "UNK"
                && !raw_name.contains('_')
                && raw_name.len() <= 3;
            if record_rings.is_some() || is_prim {
                for poly in &polys {
                    let ring_enu: Vec<(f64, f64)> = poly
                        .exterior
                        .iter()
                        .map(|pt| ll_to_enu(pt[1], pt[0], ref_lat, ref_lon))
                        .collect();
                    if let Some(rec) = record_rings.as_deref_mut() {
                        rec.push(ring_enu.clone());
                    }
                    if is_prim {
                        faa_primary_twy_polys_enu.push(ring_enu);
                    }
                }
            }
            out.pavement.push(SurfacePavementFeature {
                kind: kind.to_owned(),
                icao: icao.to_owned(),
                name: if raw_name == "UNK" {
                    String::new()
                } else {
                    raw_name
                },
                surface: FaaFeatureProps::opt_str(&feat.properties.surface),
                chart_only: 0,
                polys,
            });
        }
    };

    add_layer(
        "AM_Apron",
        |_| Some("apron"),
        Some(faa_apron_polys_enu),
        false,
    );
    add_layer(
        "AM_Taxiway",
        |_| Some("taxiway"),
        Some(faa_twy_polys_enu),
        true,
    );
    add_layer("AM_Building", |_| Some("building"), None, false);
    for feat in faa_layer(faa, "AM_Building", icao) {
        for poly in feat.geometry.polygons() {
            let step = (poly.exterior.len() / 8).max(1);
            for pt in poly.exterior.iter().step_by(step) {
                faa_bldg_pts_enu.push(ll_to_enu(pt[1], pt[0], ref_lat, ref_lon));
            }
        }
    }
    add_layer(
        "AM_Special_Movement",
        |p| {
            if FaaFeatureProps::opt_str(&p.move_type) == "03" {
                Some("island")
            } else {
                None
            }
        },
        None,
        false,
    );
    let stopway_feats = faa_layer(faa, "AM_Stopway", icao);
    add_layer(
        "AM_Stopway",
        |p| match FaaFeatureProps::opt_str(&p.stp_type).as_str() {
            "02" => Some("emas"),
            "03" => Some("blastpad"),
            _ => Some("stopway"),
        },
        None,
        false,
    );
    emit_stopway_chevrons(
        icao,
        stopway_feats,
        runway_axes_enu,
        ref_lat,
        ref_lon,
        &mut out.special,
    );
}

type OvGateItem = (String, f64, f64, f64, f64);
type EnuSegment = ((f64, f64), (f64, f64));

fn collect_overture_aprons_and_gates(
    ov_feats: &[&OvertureAirportFeature],
    ref_lat: f64,
    ref_lon: f64,
) -> (Vec<Vec<(f64, f64)>>, Vec<OvGateItem>) {
    let mut ov_aprons = Vec::new();
    let mut ov_gates = Vec::new();
    for &ov in ov_feats {
        if ov.class_name == "apron" {
            for poly in ov.geometry.polygons() {
                if poly.exterior.len() >= 3 {
                    ov_aprons.push(
                        poly.exterior
                            .iter()
                            .map(|pt| ll_to_enu(pt[1], pt[0], ref_lat, ref_lon))
                            .collect(),
                    );
                }
            }
        } else if ov.class_name == "airport_gate"
            && let GeoJsonGeom::Point([glon, glat]) = ov.geometry
        {
            let (gx, gy) = ll_to_enu(glat, glon, ref_lat, ref_lon);
            if gx.hypot(gy) <= 6500.0 {
                let short = ov
                    .ref_tag
                    .as_deref()
                    .map_or_else(String::new, shorten_stand_label);
                ov_gates.push((short, glat, glon, gx, gy));
            }
        }
    }
    (ov_aprons, ov_gates)
}

#[allow(clippy::too_many_arguments)]
fn emit_fallback_pavement(
    icao: &str,
    runway_axes_enu: &[RunwayAxisEnu],
    runway_polys_enu: &[Vec<(f64, f64)>],
    ov_feats: &[&OvertureAirportFeature],
    fallback_twy_hw: f64,
    ref_lat: f64,
    ref_lon: f64,
    pavement: &mut Vec<SurfacePavementFeature>,
    fallback_twy_polys_enu: &mut Vec<Vec<(f64, f64)>>,
) {
    for ax in runway_axes_enu {
        let rect = oriented_rect_enu(
            0.5 * (ax.p1.0 + ax.p2.0),
            0.5 * (ax.p1.1 + ax.p2.1),
            ax.ux,
            ax.uy,
            ax.len * 0.5,
            ax.w * 0.5,
        );
        pavement.push(SurfacePavementFeature {
            kind: "runway_fallback".to_owned(),
            icao: icao.to_owned(),
            name: ax.name.clone(),
            surface: "1".to_owned(),
            chart_only: 0,
            polys: vec![rect_to_surface_poly(&rect, ref_lat, ref_lon)],
        });
    }
    for &ov in ov_feats {
        if ov.class_name == "apron" {
            for poly in ov.geometry.polygons() {
                if poly.exterior.len() >= 3 {
                    let pts_enu: Vec<(f64, f64)> = poly
                        .exterior
                        .iter()
                        .map(|pt| ll_to_enu(pt[1], pt[0], ref_lat, ref_lon))
                        .collect();
                    if let Some((ix, iy)) = poly_interior_point(&pts_enu, &[])
                        && !point_in_any_poly(ix, iy, runway_polys_enu)
                    {
                        pavement.push(SurfacePavementFeature {
                            kind: "apron".to_owned(),
                            icao: icao.to_owned(),
                            name: String::new(),
                            surface: "1".to_owned(),
                            chart_only: 0,
                            polys: vec![poly],
                        });
                    }
                }
            }
        } else if ov.class_name == "taxiway" {
            for line in ov.geometry.lines() {
                let pts_ll: Vec<(f64, f64)> = line
                    .iter()
                    .map(|pt| ll_to_enu(pt[1], pt[0], ref_lat, ref_lon))
                    .collect();
                let pts_raw = extend_taxiway_runway_stubs_enu(&pts_ll, runway_axes_enu);
                let pts_enu =
                    fillet_polyline_enu(&pts_raw, (fallback_twy_hw * 1.4).max(8.0), 20.0, 6);
                for pair in pts_enu.windows(2) {
                    if let [a, b] = pair {
                        let d = (b.0 - a.0).hypot(b.1 - a.1);
                        if d < 0.8 {
                            continue;
                        }
                        let rect = oriented_rect_enu(
                            0.5 * (a.0 + b.0),
                            0.5 * (a.1 + b.1),
                            (b.0 - a.0) / d,
                            (b.1 - a.1) / d,
                            d * 0.5,
                            fallback_twy_hw,
                        );
                        pavement.push(SurfacePavementFeature {
                            kind: "taxiway".to_owned(),
                            icao: icao.to_owned(),
                            name: String::new(),
                            surface: "1".to_owned(),
                            chart_only: 0,
                            polys: vec![rect_to_surface_poly(&rect, ref_lat, ref_lon)],
                        });
                        fallback_twy_polys_enu.push(rect);
                    }
                }
                for &(vx, vy) in &pts_enu {
                    let disc = circle_poly_enu(vx, vy, fallback_twy_hw, 12);
                    pavement.push(SurfacePavementFeature {
                        kind: "taxiway".to_owned(),
                        icao: icao.to_owned(),
                        name: String::new(),
                        surface: "1".to_owned(),
                        chart_only: 0,
                        polys: vec![rect_to_surface_poly(&disc, ref_lat, ref_lon)],
                    });
                    fallback_twy_polys_enu.push(disc);
                }
            }
        }
    }
}

fn emit_deice_overrides_hotspots_and_freqs(
    icao: &str,
    faa: &FaaAisDataset,
    nasr: &NasrSurfaceInputs,
    overrides: &SurfaceOverrides,
    out: &mut AirportSynthOutput,
) {
    for feat in faa_layer(faa, "AM_Apron", icao) {
        let des = FaaFeatureProps::opt_str(&feat.properties.designator);
        if is_deice_apron_name(&des) {
            let polys = feat.geometry.polygons();
            if !polys.is_empty() {
                out.special.push(SurfaceSpecialFeature {
                    kind: "deicing_pad".to_owned(),
                    icao: icao.to_owned(),
                    label: des,
                    cs_text: String::new(),
                    chart_only: 1,
                    polys,
                });
            }
        }
    }

    let apt_ovr = overrides.airports.get(icao);
    if let Some(ovr) = apt_ovr {
        for pad in &ovr.deicing_pads {
            out.special.push(SurfaceSpecialFeature {
                kind: "deicing_pad".to_owned(),
                icao: icao.to_owned(),
                label: pad.name.clone(),
                cs_text: String::new(),
                chart_only: 1,
                polys: vec![SurfacePolygonGeom {
                    exterior: pad.polygon.clone(),
                    interiors: Vec::new(),
                }],
            });
            out.markings_line.push(SurfaceMarkingLineFeature {
                kind: "deice_bay_line".to_owned(),
                icao: icao.to_owned(),
                freq: String::new(),
                on_runway: 0,
                chart_only: 1,
                lines: vec![pad.polygon.clone()],
            });
            for div in &pad.dividers {
                out.markings_line.push(SurfaceMarkingLineFeature {
                    kind: "deice_bay_line".to_owned(),
                    icao: icao.to_owned(),
                    freq: String::new(),
                    on_runway: 0,
                    chart_only: 1,
                    lines: vec![div.clone()],
                });
            }
            for bay in &pad.bays {
                out.labels.push(SurfaceLabelFeature {
                    kind: "deice".to_owned(),
                    icao: icao.to_owned(),
                    name: bay.label.clone(),
                    badge_id: String::new(),
                    on_runway: 0,
                    chart_only: 1,
                    cs_text: String::new(),
                    lon: bay.lon,
                    lat: bay.lat,
                });
            }
            out.labels.push(SurfaceLabelFeature {
                kind: "deice".to_owned(),
                icao: icao.to_owned(),
                name: pad.short_label.clone().unwrap_or_else(|| pad.name.clone()),
                badge_id: String::new(),
                on_runway: 0,
                chart_only: 1,
                cs_text: String::new(),
                lon: pad.label_lon,
                lat: pad.label_lat,
            });
        }
        for sec in &ovr.ramp_sectors {
            out.markings_line.push(SurfaceMarkingLineFeature {
                kind: "ramp_sector_line".to_owned(),
                icao: icao.to_owned(),
                freq: sec.freq.clone(),
                on_runway: 0,
                chart_only: 1,
                lines: vec![sec.boundary.clone()],
            });
            for lbl in &sec.labels {
                out.labels.push(SurfaceLabelFeature {
                    kind: "ramp_freq".to_owned(),
                    icao: icao.to_owned(),
                    name: sec.freq.clone(),
                    badge_id: format!("ramp|{}", sec.freq),
                    on_runway: 0,
                    chart_only: 1,
                    cs_text: sec.name.clone(),
                    lon: lbl.lon,
                    lat: lbl.lat,
                });
            }
        }
    }

    let has_ramp_override = apt_ovr.is_some_and(|o| !o.ramp_sectors.is_empty());
    if !has_ramp_override
        && let Some(freq_list) = nasr.freqs.get(icao)
        && let Some(first_apron) = faa_layer(faa, "AM_Apron", icao).first()
        && let Some(first_poly) = first_apron.geometry.polygons().first()
        && !first_poly.exterior.is_empty()
    {
        let n = first_poly.exterior.len() as f64;
        let cx = first_poly.exterior.iter().map(|p| p[0]).sum::<f64>() / n;
        let cy = first_poly.exterior.iter().map(|p| p[1]).sum::<f64>() / n;
        let mut seen = Vec::new();
        for f in freq_list {
            if f.use_kind.contains("RAMP") && !seen.iter().any(|s| s == &f.freq) {
                seen.push(f.freq.clone());
            }
        }
        for (idx_f, freq_str) in seen.into_iter().take(2).enumerate() {
            out.labels.push(SurfaceLabelFeature {
                kind: "ramp_freq".to_owned(),
                icao: icao.to_owned(),
                badge_id: format!("ramp|{freq_str}"),
                name: freq_str,
                on_runway: 0,
                chart_only: 1,
                cs_text: "NASR Ramp Control".to_owned(),
                lon: cx + (idx_f as f64) * 0.0008,
                lat: cy,
            });
        }
    }

    for feat in faa_layer(faa, "AM_Hotspot", icao) {
        let mut hid = FaaFeatureProps::opt_str(&feat.properties.hot_id);
        if hid.is_empty() {
            hid = "?".to_owned();
        }
        let cs_text = FaaFeatureProps::opt_str(&feat.properties.cs_text);
        let lbl = format!("HS{hid}");
        let polys = feat.geometry.polygons();
        if let Some(first_poly) = polys.first()
            && !first_poly.exterior.is_empty()
        {
            let n = first_poly.exterior.len() as f64;
            let cx = first_poly.exterior.iter().map(|p| p[0]).sum::<f64>() / n;
            let cy = first_poly.exterior.iter().map(|p| p[1]).sum::<f64>() / n;
            out.labels.push(SurfaceLabelFeature {
                kind: "hotspot".to_owned(),
                icao: icao.to_owned(),
                name: lbl.clone(),
                badge_id: format!("hs|{hid}"),
                on_runway: 0,
                chart_only: 1,
                cs_text: cs_text.clone(),
                lon: cx,
                lat: cy,
            });
        }
        if !polys.is_empty() {
            out.special.push(SurfaceSpecialFeature {
                kind: "hotspot".to_owned(),
                icao: icao.to_owned(),
                label: lbl,
                cs_text,
                chart_only: 1,
                polys,
            });
        }
    }

    for feat in faa_layer(faa, "AM_Special_Movement", icao) {
        let mt = FaaFeatureProps::opt_str(&feat.properties.move_type);
        if matches!(mt.as_str(), "02" | "04") {
            let polys = feat.geometry.polygons();
            if !polys.is_empty() {
                out.special.push(SurfaceSpecialFeature {
                    kind: "special_movement".to_owned(),
                    icao: icao.to_owned(),
                    label: if mt == "04" {
                        "CLOSED".to_owned()
                    } else {
                        "RESTRICTED".to_owned()
                    },
                    cs_text: FaaFeatureProps::opt_str(&feat.properties.cs_text),
                    chart_only: 1,
                    polys,
                });
            }
        }
    }
}

type CenterlineOutputs = (
    Vec<Vec<(f64, f64)>>,
    Vec<EnuSegment>,
    Vec<(String, Vec<(f64, f64)>)>,
);

#[allow(clippy::too_many_arguments)]
fn emit_centerlines(
    icao: &str,
    ov_feats: &[&OvertureAirportFeature],
    ov_gates: &[OvGateItem],
    runway_axes_enu: &[RunwayAxisEnu],
    runway_polys_enu: &[Vec<(f64, f64)>],
    faa_twy_polys_enu: &[Vec<(f64, f64)>],
    faa_primary_twy_polys_enu: &[Vec<(f64, f64)>],
    faa_apron_polys_enu: &[Vec<(f64, f64)>],
    ov_apron_polys_enu: &[Vec<(f64, f64)>],
    has_faa_twy: bool,
    fallback_twy_hw: f64,
    ref_lat: f64,
    ref_lon: f64,
    marking_lines: &mut Vec<SurfaceMarkingLineFeature>,
) -> CenterlineOutputs {
    let mut twy_polylines_enu = Vec::new();
    let mut taxilane_segs_enu = Vec::new();
    let mut twy_ref_lines = Vec::new();

    let mut open_pave_union = Vec::with_capacity(
        faa_twy_polys_enu.len() + faa_apron_polys_enu.len() + runway_polys_enu.len(),
    );
    open_pave_union.extend_from_slice(faa_twy_polys_enu);
    open_pave_union.extend_from_slice(faa_apron_polys_enu);
    open_pave_union.extend_from_slice(runway_polys_enu);

    let mut all_aprons = Vec::with_capacity(faa_apron_polys_enu.len() + ov_apron_polys_enu.len());
    all_aprons.extend_from_slice(faa_apron_polys_enu);
    all_aprons.extend_from_slice(ov_apron_polys_enu);

    for &ov in ov_feats {
        if !matches!(ov.class_name.as_str(), "taxiway" | "taxilane") {
            continue;
        }
        let ref_s = ov.ref_tag.as_deref().unwrap_or("").trim().to_owned();
        for line in ov.geometry.lines() {
            if line.len() < 2 {
                continue;
            }
            let enu_line: Vec<(f64, f64)> = line
                .iter()
                .map(|pt| ll_to_enu(pt[1], pt[0], ref_lat, ref_lon))
                .collect();
            let pts_raw = extend_taxiway_runway_stubs_enu(&enu_line, runway_axes_enu);
            let (Some(first_p), Some(last_p)) = (pts_raw.first(), pts_raw.last()) else {
                continue;
            };
            if first_p.0.hypot(first_p.1) > 7000.0 && last_p.0.hypot(last_p.1) > 7000.0 {
                continue;
            }
            let fillet_r = if ov.class_name == "taxilane" {
                5.0
            } else if !has_faa_twy {
                (fallback_twy_hw * 1.35).max(7.5)
            } else {
                9.5
            };
            let pts_enu = fillet_polyline_enu(&pts_raw, fillet_r, 20.0, 6);
            let clipped_runs = if has_faa_twy {
                clip_polyline_inside_polys(&pts_enu, &open_pave_union)
            } else {
                vec![pts_enu]
            };

            for run_enu in clipped_runs {
                if run_enu.len() < 2 {
                    continue;
                }
                let mid = run_enu
                    .get(run_enu.len() / 2)
                    .copied()
                    .unwrap_or((0.0, 0.0));
                let run_len_m = polyline_length_enu(&run_enu);
                let mut is_taxilane = ov.class_name == "taxilane";
                if !is_taxilane
                    && !all_aprons.is_empty()
                    && point_in_any_poly(mid.0, mid.1, &all_aprons)
                    && !point_in_any_poly(mid.0, mid.1, faa_twy_polys_enu)
                {
                    is_taxilane = true;
                }
                if !is_taxilane
                    && !has_faa_twy
                    && ref_s.is_empty()
                    && run_len_m < 85.0
                    && !ov_gates.is_empty()
                    && ov_gates
                        .iter()
                        .any(|&(_, _, _, gx, gy)| (mid.0 - gx).hypot(mid.1 - gy) < 35.0)
                {
                    is_taxilane = true;
                }

                let kind = if is_taxilane {
                    "apron_taxilane"
                } else if !ref_s.is_empty()
                    || run_len_m >= 110.0
                    || (has_faa_twy
                        && point_in_any_poly(mid.0, mid.1, faa_primary_twy_polys_enu)
                        && run_len_m >= 45.0)
                {
                    "taxiway_centerline_primary"
                } else {
                    "taxiway_centerline_secondary"
                };

                for draw_run in clip_runway_crossings_enu(&run_enu, runway_axes_enu) {
                    if draw_run.len() < 2 || polyline_length_enu(&draw_run) < 1.5 {
                        continue;
                    }
                    marking_lines.push(SurfaceMarkingLineFeature {
                        kind: kind.to_owned(),
                        icao: icao.to_owned(),
                        freq: if ref_s.len() <= 6 {
                            ref_s.clone()
                        } else {
                            String::new()
                        },
                        on_runway: 0,
                        chart_only: 0,
                        lines: vec![
                            draw_run
                                .into_iter()
                                .map(|(x, y)| enu_to_ll(x, y, ref_lat, ref_lon))
                                .collect(),
                        ],
                    });
                }

                if is_taxilane {
                    for pair in run_enu.windows(2) {
                        if let [a, b] = pair {
                            taxilane_segs_enu.push((*a, *b));
                        }
                    }
                } else {
                    if !ref_s.is_empty() && ref_s.len() <= 6 && !ref_s.contains('_') {
                        twy_ref_lines.push((ref_s.clone(), run_enu.clone()));
                    }
                    twy_polylines_enu.push(run_enu);
                }
            }
        }
    }

    (twy_polylines_enu, taxilane_segs_enu, twy_ref_lines)
}

#[allow(clippy::too_many_arguments)]
fn emit_taxiway_labels(
    icao: &str,
    faa: &FaaAisDataset,
    has_faa_twy: bool,
    twy_ref_lines: &[(String, Vec<(f64, f64)>)],
    runway_polys_enu: &[Vec<(f64, f64)>],
    ref_lat: f64,
    ref_lon: f64,
    labels: &mut Vec<SurfaceLabelFeature>,
) {
    let mut placed: Vec<(String, f64, f64)> = Vec::new();
    let push_label = |placed: &mut Vec<(String, f64, f64)>,
                      labels: &mut Vec<SurfaceLabelFeature>,
                      des: &str,
                      mx: f64,
                      my: f64| {
        placed.push((des.to_owned(), mx, my));
        let [lon, lat] = enu_to_ll(mx, my, ref_lat, ref_lon);
        labels.push(SurfaceLabelFeature {
            kind: "taxiway".to_owned(),
            icao: icao.to_owned(),
            name: des.to_owned(),
            badge_id: format!("twy|{des}"),
            on_runway: 0,
            chart_only: 1,
            cs_text: String::new(),
            lon,
            lat,
        });
    };

    if has_faa_twy {
        let mut candidates = Vec::new();
        for feat in faa_layer(faa, "AM_Taxiway", icao) {
            let des = FaaFeatureProps::opt_str(&feat.properties.designator);
            if des.is_empty() || des == "UNK" || des.contains('_') || des.len() > 6 {
                continue;
            }
            for poly in feat.geometry.polygons() {
                let ring_enu: Vec<(f64, f64)> = poly
                    .exterior
                    .iter()
                    .map(|pt| ll_to_enu(pt[1], pt[0], ref_lat, ref_lon))
                    .collect();
                let holes_enu: Vec<Vec<(f64, f64)>> = poly
                    .interiors
                    .iter()
                    .map(|h| {
                        h.iter()
                            .map(|pt| ll_to_enu(pt[1], pt[0], ref_lat, ref_lon))
                            .collect()
                    })
                    .collect();
                let area = poly_area_2d(&ring_enu).abs();
                if let Some((mx, my)) = poly_interior_point(&ring_enu, &holes_enu)
                    && !point_in_any_poly(mx, my, runway_polys_enu)
                {
                    candidates.push((area, des.clone(), mx, my));
                }
            }
        }
        candidates.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        for (_, des, mx, my) in candidates {
            if placed
                .iter()
                .any(|(nm, px, py)| nm == &des && (mx - px).hypot(my - py) < 75.0)
            {
                continue;
            }
            if placed
                .iter()
                .any(|(_, px, py)| (mx - px).hypot(my - py) < 22.0)
            {
                continue;
            }
            push_label(&mut placed, labels, &des, mx, my);
        }
    } else {
        let mut by_des = BTreeMap::<String, Vec<Vec<(f64, f64)>>>::new();
        for (des, pts) in twy_ref_lines {
            by_des.entry(des.clone()).or_default().push(pts.clone());
        }
        for (des, mut poly_list) in by_des {
            poly_list.sort_by(|a, b| polyline_length_enu(b).total_cmp(&polyline_length_enu(a)));
            for pts in poly_list {
                let t_len = polyline_length_enu(&pts);
                if t_len < 320.0 {
                    let mut done = false;
                    for thresh in [24.0, 12.0] {
                        for frac in [0.50, 0.28, 0.72, 0.16, 0.84, 0.08, 0.92] {
                            let cand = sample_polyline_at(&pts, t_len * frac);
                            if point_in_any_poly(cand.0, cand.1, runway_polys_enu) {
                                continue;
                            }
                            if placed.iter().any(|(nm, px, py)| {
                                nm == &des && (cand.0 - px).hypot(cand.1 - py) < 85.0
                            }) {
                                continue;
                            }
                            if placed
                                .iter()
                                .any(|(_, px, py)| (cand.0 - px).hypot(cand.1 - py) < thresh)
                            {
                                continue;
                            }
                            push_label(&mut placed, labels, &des, cand.0, cand.1);
                            done = true;
                            break;
                        }
                        if done {
                            break;
                        }
                    }
                } else {
                    let mut s_cur = 150.0;
                    let mut added = 0usize;
                    while s_cur <= t_len - 90.0 {
                        let cand = sample_polyline_at(&pts, s_cur);
                        s_cur += 260.0;
                        if point_in_any_poly(cand.0, cand.1, runway_polys_enu) {
                            continue;
                        }
                        if placed.iter().any(|(nm, px, py)| {
                            nm == &des && (cand.0 - px).hypot(cand.1 - py) < 180.0
                        }) {
                            continue;
                        }
                        if placed
                            .iter()
                            .any(|(_, px, py)| (cand.0 - px).hypot(cand.1 - py) < 28.0)
                        {
                            continue;
                        }
                        push_label(&mut placed, labels, &des, cand.0, cand.1);
                        added += 1;
                    }
                    if added == 0 {
                        for frac in [0.50, 0.25, 0.75] {
                            let cand = sample_polyline_at(&pts, t_len * frac);
                            if !point_in_any_poly(cand.0, cand.1, runway_polys_enu)
                                && !placed.iter().any(|(nm, px, py)| {
                                    nm == &des && (cand.0 - px).hypot(cand.1 - py) < 85.0
                                })
                            {
                                push_label(&mut placed, labels, &des, cand.0, cand.1);
                                break;
                            }
                        }
                    }
                }
            }
        }
    }
}

struct PlacedTwyHold {
    rwy_idx: usize,
    bx: f64,
    by: f64,
    tx: f64,
    ty: f64,
    bar0: (f64, f64),
    bar1: (f64, f64),
}

struct ForkWalkItem {
    pi: usize,
    start_vi: usize,
    step_dir: isize,
    min_setback: f64,
    prefix_trace: Vec<(f64, f64)>,
    visited_polys: BTreeSet<usize>,
}

#[allow(clippy::too_many_arguments)]
fn emit_hold_shorts_and_ils(
    icao: &str,
    nasr: &NasrSurfaceInputs,
    has_faa_twy: bool,
    pave_polys: &[Vec<(f64, f64)>],
    fallback_twy_hw: f64,
    faa_twy_polys_enu: &[Vec<(f64, f64)>],
    runway_polys_enu: &[Vec<(f64, f64)>],
    runway_axes_enu: &[RunwayAxisEnu],
    twy_polylines_enu: &[Vec<(f64, f64)>],
    ref_lat: f64,
    ref_lon: f64,
    marking_lines: &mut Vec<SurfaceMarkingLineFeature>,
    special_feats: &mut Vec<SurfaceSpecialFeature>,
) {
    let min_dist_other = |x: f64, y: f64, exclude: Option<usize>| -> f64 {
        let mut best = 1e9_f64;
        for (idx, ax) in runway_axes_enu.iter().enumerate() {
            if exclude == Some(idx) {
                continue;
            }
            best = best.min(point_to_axis_dist(x, y, ax) - ax.w * 0.5);
        }
        best
    };

    let probe_bounds = |bx: f64, by: f64, lx: f64, ly: f64| -> (f64, f64) {
        let fallback_half = if has_faa_twy {
            10.5
        } else {
            (fallback_twy_hw - 0.25).max(4.5)
        };
        if pave_polys.is_empty() {
            return (fallback_half, fallback_half);
        }
        let mut left_d = 0.0;
        let mut right_d = 0.0;
        for step in 1..49 {
            let d = f64::from(step) * 0.5;
            if point_in_any_poly(bx + lx * d, by + ly * d, pave_polys)
                && !point_in_any_poly(bx + lx * d, by + ly * d, runway_polys_enu)
            {
                left_d = d;
            } else {
                break;
            }
        }
        for step in 1..49 {
            let d = f64::from(step) * 0.5;
            if point_in_any_poly(bx - lx * d, by - ly * d, pave_polys)
                && !point_in_any_poly(bx - lx * d, by - ly * d, runway_polys_enu)
            {
                right_d = d;
            } else {
                break;
            }
        }
        let l_out = if left_d >= 2.0 {
            (left_d - 0.25).clamp(3.5, 22.0)
        } else {
            fallback_half
        };
        let r_out = if right_d >= 2.0 {
            (right_d - 0.25).clamp(3.5, 22.0)
        } else {
            fallback_half
        };
        (l_out, r_out)
    };

    let elev_bonus_m = (nasr.apt_meta.get(icao).map_or(0.0, |m| m.elev_ft) * 0.003048).max(0.0);
    let apt_ils = nasr.ils.get(icao).map_or(&[][..], Vec::as_slice);
    let densified: Vec<Vec<(f64, f64)>> = twy_polylines_enu
        .iter()
        .map(|raw| densify_polyline_enu(raw, 4.0))
        .filter(|p| p.len() >= 2)
        .collect();

    let mut vert_bins = BTreeMap::<(i32, i32), Vec<(usize, usize)>>::new();
    for (pi, dpts) in densified.iter().enumerate() {
        for (vi, &(vx, vy)) in dpts.iter().enumerate() {
            vert_bins
                .entry(((vx / 5.0).floor() as i32, (vy / 5.0).floor() as i32))
                .or_default()
                .push((pi, vi));
        }
    }

    let nearby_verts = |pi_cur: usize, x: f64, y: f64, radius: f64| -> Vec<(usize, usize)> {
        let cx = (x / 5.0).floor() as i32;
        let cy = (y / 5.0).floor() as i32;
        let r2 = radius * radius;
        let mut out_v = Vec::new();
        for bxc in (cx - 1)..=(cx + 1) {
            for byc in (cy - 1)..=(cy + 1) {
                if let Some(items) = vert_bins.get(&(bxc, byc)) {
                    for &(pj, vj) in items {
                        if pj == pi_cur {
                            continue;
                        }
                        if let Some(&(qx, qy)) = densified.get(pj).and_then(|v| v.get(vj))
                            && (qx - x).powi(2) + (qy - y).powi(2) <= r2
                        {
                            out_v.push((pj, vj));
                        }
                    }
                }
            }
        }
        out_v
    };

    let mut placed_twy_holds: Vec<PlacedTwyHold> = Vec::new();
    let mut placed_sphps: Vec<(String, f64, f64)> = Vec::new();
    let mut enh_strokes: Vec<Vec<[f64; 2]>> = Vec::new();

    for (r_idx, ax) in runway_axes_enu.iter().enumerate() {
        let rwy_w = ax.w;
        let has_cat23 = apt_ils
            .iter()
            .any(|it| (it.rwy_end == ax.end1 || it.rwy_end == ax.end2) && it.cat.contains("II"));
        let base_setback = if rwy_w >= 58.0 || has_cat23 {
            85.34
        } else if rwy_w >= 44.0 {
            76.20
        } else if rwy_w >= 29.0 {
            61.0
        } else {
            38.1
        };
        let setback_cl = (base_setback + elev_bonus_m).max(rwy_w * 0.5 + 22.0);
        let enter_thresh = rwy_w * 0.5 + 8.0;
        let rwy_lbl = normalize_rwy_label(&ax.name);
        let all_dists: Vec<Vec<f64>> = densified
            .iter()
            .map(|dpts| {
                dpts.iter()
                    .map(|&(px, py)| point_to_axis_dist(px, py, ax))
                    .collect()
            })
            .collect();

        let mut queue = VecDeque::new();
        let mut spawned_forks = BTreeSet::<(usize, isize)>::new();
        for (pi, dists) in all_dists.iter().enumerate() {
            let in_flags: Vec<bool> = dists.iter().map(|&d| d <= enter_thresh).collect();
            if !in_flags.iter().any(|&b| b) {
                continue;
            }
            let n = dists.len();
            let mut k = 0;
            while k < n {
                if !in_flags.get(k).copied().unwrap_or(false) {
                    k += 1;
                    continue;
                }
                let mut end_k = k;
                while end_k + 1 < n && in_flags.get(end_k + 1).copied().unwrap_or(false) {
                    end_k += 1;
                }
                for (start_i, step_dir) in [(k, -1isize), (end_k, 1isize)] {
                    let mut vis = BTreeSet::new();
                    vis.insert(pi);
                    queue.push_back(ForkWalkItem {
                        pi,
                        start_vi: start_i,
                        step_dir,
                        min_setback: setback_cl,
                        prefix_trace: Vec::new(),
                        visited_polys: vis,
                    });
                    spawned_forks.insert((pi, step_dir));
                }
                k = end_k + 1;
            }
        }

        while let Some(item) = queue.pop_front() {
            let Some(pts) = densified.get(item.pi) else {
                continue;
            };
            let Some(dists) = all_dists.get(item.pi) else {
                continue;
            };
            let n = pts.len();
            let mut cur_i = item.start_vi as isize;
            let mut walk_trace = item.prefix_trace;
            let mut emitted_trunk = false;
            let is_fork_branch = item.visited_polys.len() > 1;

            while let Some(nxt_u) = usize::try_from(cur_i + item.step_dir).ok()
                && nxt_u < n
            {
                let cur_u = cur_i as usize;
                let (Some(&p0), Some(&p1)) = (pts.get(cur_u), pts.get(nxt_u)) else {
                    break;
                };
                let (Some(&d0), Some(&d1)) = (dists.get(cur_u), dists.get(nxt_u)) else {
                    break;
                };
                if walk_trace
                    .last()
                    .is_none_or(|t| (t.0 - p0.0).hypot(t.1 - p0.1) > 0.5)
                {
                    walk_trace.push(p0);
                }

                if item.visited_polys.len() == 1
                    && d0 >= rwy_w * 0.5 + 14.0
                    && d0 <= setback_cl + 18.0
                {
                    let t_look = if item.step_dir > 0 {
                        (cur_u + 8).min(n - 1)
                    } else {
                        cur_u.saturating_sub(8)
                    };
                    let t_pt = pts.get(t_look).copied().unwrap_or(p0);
                    let (tdx_c, tdy_c) = (t_pt.0 - p0.0, t_pt.1 - p0.1);
                    let tl_c = tdx_c.hypot(tdy_c).max(1e-6);
                    for (pj, vj) in nearby_verts(item.pi, p0.0, p0.1, 5.0) {
                        if item.visited_polys.contains(&pj) {
                            continue;
                        }
                        let (Some(b_pts), Some(b_dists)) = (densified.get(pj), all_dists.get(pj))
                        else {
                            continue;
                        };
                        for b_dir in [-1isize, 1isize] {
                            if spawned_forks.contains(&(pj, b_dir)) {
                                continue;
                            }
                            let raw_look = (vj as isize) + b_dir * 9;
                            let look_i = if raw_look >= 0 && (raw_look as usize) < b_pts.len() {
                                raw_look as usize
                            } else if b_dir > 0 {
                                b_pts.len().saturating_sub(1)
                            } else {
                                0
                            };
                            if look_i == vj {
                                continue;
                            }
                            let b_end_i = if b_dir > 0 {
                                b_pts.len().saturating_sub(1)
                            } else {
                                0
                            };
                            let dl = b_dists.get(look_i).copied().unwrap_or(0.0);
                            let de = b_dists.get(b_end_i).copied().unwrap_or(0.0);
                            if dl <= d0 + 6.0 || de - d0 < 14.0 {
                                continue;
                            }
                            let (Some(&bp_l), Some(&bp_v)) = (b_pts.get(look_i), b_pts.get(vj))
                            else {
                                continue;
                            };
                            let (bdx, bdy) = (bp_l.0 - bp_v.0, bp_l.1 - bp_v.1);
                            let bl = bdx.hypot(bdy).max(1e-6);
                            let dot_chord =
                                (bdx / bl) * (tdx_c / tl_c) + (bdy / bl) * (tdy_c / tl_c);
                            let perp_out = ((bdx / bl) * (-ax.uy) + (bdy / bl) * ax.ux).abs();
                            if dot_chord < 0.96 && perp_out >= 0.35 {
                                spawned_forks.insert((pj, b_dir));
                                let mut next_vis = item.visited_polys.clone();
                                next_vis.insert(pj);
                                queue.push_back(ForkWalkItem {
                                    pi: pj,
                                    start_vi: vj,
                                    step_dir: b_dir,
                                    min_setback: setback_cl.max(d0 + 22.0),
                                    prefix_trace: walk_trace.clone(),
                                    visited_polys: next_vis,
                                });
                            }
                        }
                    }
                }

                if !emitted_trunk && d1 >= item.min_setback {
                    let frac = if (d1 - d0).abs() < 1e-6 {
                        0.0
                    } else {
                        ((item.min_setback - d0) / (d1 - d0)).clamp(0.0, 1.0)
                    };
                    let bx = p0.0 + (p1.0 - p0.0) * frac;
                    let by = p0.1 + (p1.1 - p0.1) * frac;
                    let (tdx, tdy) = (p0.0 - p1.0, p0.1 - p1.1);
                    let tl = tdx.hypot(tdy);
                    if tl >= 0.2 {
                        let (tx, ty) = (tdx / tl, tdy / tl);
                        let (lx, ly) = (-ty, tx);
                        let (left_d, right_d) = probe_bounds(bx, by, lx, ly);
                        let bar0 = (bx - lx * right_d, by - ly * right_d);
                        let bar1 = (bx + lx * left_d, by + ly * left_d);
                        let min_sep = if is_fork_branch { 16.0 } else { 10.0 };
                        let overlaps = placed_twy_holds
                            .iter()
                            .any(|h| seg_to_seg_dist(bar0, bar1, h.bar0, h.bar1) < min_sep);
                        let hard_blocked = point_in_any_poly(bx, by, runway_polys_enu)
                            || min_dist_other(bx, by, Some(r_idx)) < 14.0
                            || (has_faa_twy && !point_in_any_poly(bx, by, faa_twy_polys_enu))
                            || placed_twy_holds.iter().any(|h| {
                                let d = (bx - h.bx).hypot(by - h.by);
                                d < 14.0
                                    || (h.rwy_idx == r_idx
                                        && d < 25.0
                                        && (tx * h.tx + ty * h.ty).abs() > 0.85)
                            });
                        if hard_blocked && !is_fork_branch {
                            emitted_trunk = true;
                        } else if !hard_blocked
                            && overlaps
                            && is_fork_branch
                            && d1 <= setback_cl + 65.0
                        {
                            // continue advancing along diverging Y-fork
                        } else {
                            emitted_trunk = true;
                            if !hard_blocked && !overlaps {
                                placed_twy_holds.push(PlacedTwyHold {
                                    rwy_idx: r_idx,
                                    bx,
                                    by,
                                    tx,
                                    ty,
                                    bar0,
                                    bar1,
                                });
                                emit_pattern_a_polyline(
                                    &[bar0, bar1],
                                    (tx, ty),
                                    ref_lat,
                                    ref_lon,
                                    icao,
                                    &rwy_lbl,
                                    0,
                                    marking_lines,
                                    special_feats,
                                );
                                let mut enh_trace = vec![(bx, by)];
                                enh_trace.extend(extract_subpolyline(
                                    pts,
                                    nxt_u,
                                    item.step_dir,
                                    45.7,
                                ));
                                for side_m in [-0.45, 0.45] {
                                    enh_strokes.extend(sample_dashed_lines_along(
                                        &enh_trace, side_m, 2.74, 0.91, ref_lat, ref_lon,
                                    ));
                                }
                                emit_ground_sphps(
                                    &SphpsAnchor {
                                        bx,
                                        by,
                                        tx,
                                        ty,
                                        left_d,
                                        right_d,
                                        rwy_lbl: &rwy_lbl,
                                        icao,
                                        ref_lat,
                                        ref_lon,
                                    },
                                    runway_polys_enu,
                                    &mut placed_sphps,
                                    special_feats,
                                );
                            }
                        }
                    } else {
                        emitted_trunk = true;
                    }
                }
                let max_walk = setback_cl + if is_fork_branch { 65.0 } else { 28.0 };
                if emitted_trunk && d0 > max_walk {
                    break;
                }
                cur_i += item.step_dir;
            }
        }
    }

    emit_ils_ladders(
        icao,
        apt_ils,
        has_faa_twy,
        faa_twy_polys_enu,
        runway_polys_enu,
        runway_axes_enu,
        &densified,
        &placed_twy_holds,
        &min_dist_other,
        &probe_bounds,
        ref_lat,
        ref_lon,
        marking_lines,
        special_feats,
    );

    if !enh_strokes.is_empty() {
        marking_lines.push(SurfaceMarkingLineFeature {
            kind: "enhanced_centerline".to_owned(),
            icao: icao.to_owned(),
            freq: String::new(),
            on_runway: 0,
            chart_only: 0,
            lines: enh_strokes,
        });
    }

    emit_runway_runway_holds(
        icao,
        runway_axes_enu,
        ref_lat,
        ref_lon,
        marking_lines,
        special_feats,
    );
}

#[allow(clippy::too_many_arguments)]
fn emit_ils_ladders(
    icao: &str,
    apt_ils: &[NasrIlsEntry],
    has_faa_twy: bool,
    faa_twy_polys_enu: &[Vec<(f64, f64)>],
    runway_polys_enu: &[Vec<(f64, f64)>],
    runway_axes_enu: &[RunwayAxisEnu],
    densified: &[Vec<(f64, f64)>],
    placed_twy_holds: &[PlacedTwyHold],
    min_dist_other: &dyn Fn(f64, f64, Option<usize>) -> f64,
    probe_bounds: &dyn Fn(f64, f64, f64, f64) -> (f64, f64),
    ref_lat: f64,
    ref_lon: f64,
    marking_lines: &mut Vec<SurfaceMarkingLineFeature>,
    special_feats: &mut Vec<SurfaceSpecialFeature>,
) {
    let mut ils_rects: Vec<Vec<(f64, f64)>> = Vec::new();
    for item in apt_ils {
        let mut matched = None;
        for ax in runway_axes_enu {
            if ax.end1 == item.rwy_end {
                matched = Some((ax.p1, ax.ux, ax.uy, ax.len));
                break;
            }
            if ax.end2 == item.rwy_end {
                matched = Some((ax.p2, -ax.ux, -ax.uy, ax.len));
                break;
            }
        }
        let Some((p_thr, ux, uy, rlen)) = matched else {
            continue;
        };
        let (rx, ry) = (uy, -ux);
        let is_cat23 = item.cat.contains("II");
        let box_ar = |a0: f64, a1: f64, r0: f64, r1: f64| -> Vec<(f64, f64)> {
            vec![
                (p_thr.0 + ux * a0 + rx * r0, p_thr.1 + uy * a0 + ry * r0),
                (p_thr.0 + ux * a1 + rx * r0, p_thr.1 + uy * a1 + ry * r0),
                (p_thr.0 + ux * a1 + rx * r1, p_thr.1 + uy * a1 + ry * r1),
                (p_thr.0 + ux * a0 + rx * r1, p_thr.1 + uy * a0 + ry * r1),
            ]
        };
        if let Some((glat, glon)) = item.gs_ll {
            let (gx, gy) = ll_to_enu(glat, glon, ref_lat, ref_lon);
            let a_gs = (gx - p_thr.0) * ux + (gy - p_thr.1) * uy;
            let r_gs = (gx - p_thr.0) * rx + (gy - p_thr.1) * ry;
            if (10.0..=240.0).contains(&r_gs.abs()) && (-200.0..=rlen + 200.0).contains(&a_gs) {
                let gs_fwd = if is_cat23 { 396.0 } else { 244.0 };
                let side = if r_gs >= 0.0 { 1.0 } else { -1.0 };
                let r_out = side * (r_gs.abs() + 30.5);
                ils_rects.push(box_ar(
                    a_gs - gs_fwd,
                    a_gs + 30.5,
                    r_out.min(0.0),
                    r_out.max(0.0),
                ));
            }
        }
        if let Some((llat, llon)) = item.loc_ll {
            let (lx_p, ly_p) = ll_to_enu(llat, llon, ref_lat, ref_lon);
            let a_loc = (lx_p - p_thr.0) * ux + (ly_p - p_thr.1) * uy;
            let loc_hw = if is_cat23 { 122.0 } else { 61.0 };
            ils_rects.push(box_ar(a_loc - 610.0, a_loc + 15.0, -loc_hw, loc_hw));
        }
    }

    let mut placed_ils: Vec<(f64, f64)> = Vec::new();
    for box_poly in &ils_rects {
        for dpts in densified {
            let in_flags: Vec<bool> = dpts
                .iter()
                .map(|&(px, py)| point_in_poly(px, py, box_poly))
                .collect();
            if !in_flags.iter().any(|&b| b) {
                continue;
            }
            for si in 0..dpts.len().saturating_sub(1) {
                let f0 = in_flags.get(si).copied().unwrap_or(false);
                let f1 = in_flags.get(si + 1).copied().unwrap_or(false);
                if f0 == f1 {
                    continue;
                }
                let (Some(&p0), Some(&p1)) = (dpts.get(si), dpts.get(si + 1)) else {
                    continue;
                };
                let (mut lo_u, mut hi_u) = (0.0, 1.0);
                for _ in 0..5 {
                    let mid_u = 0.5 * (lo_u + hi_u);
                    let mx = p0.0 + (p1.0 - p0.0) * mid_u;
                    let my = p0.1 + (p1.1 - p0.1) * mid_u;
                    if point_in_poly(mx, my, box_poly) == f0 {
                        lo_u = mid_u;
                    } else {
                        hi_u = mid_u;
                    }
                }
                let uc = 0.5 * (lo_u + hi_u);
                let bx = p0.0 + (p1.0 - p0.0) * uc;
                let by = p0.1 + (p1.1 - p0.1) * uc;
                let (tdx, tdy) = (p1.0 - p0.0, p1.1 - p0.1);
                let tl = tdx.hypot(tdy);
                if tl < 0.2 {
                    continue;
                }
                let (tx, ty) = (tdx / tl, tdy / tl);
                if point_in_any_poly(bx, by, runway_polys_enu)
                    || min_dist_other(bx, by, None) < 35.0
                    || (has_faa_twy && !point_in_any_poly(bx, by, faa_twy_polys_enu))
                    || placed_twy_holds
                        .iter()
                        .any(|h| (bx - h.bx).hypot(by - h.by) < 18.0)
                    || placed_ils
                        .iter()
                        .any(|&(hx, hy)| (bx - hx).hypot(by - hy) < 24.0)
                {
                    continue;
                }
                placed_ils.push((bx, by));
                let (lx, ly) = (-ty, tx);
                let (left_d, right_d) = probe_bounds(bx, by, lx, ly);
                emit_ils_ladder_marking(
                    (bx - lx * right_d, by - ly * right_d),
                    (bx + lx * left_d, by + ly * left_d),
                    ref_lat,
                    ref_lon,
                    icao,
                    marking_lines,
                    special_feats,
                );
            }
        }
    }
}

fn emit_runway_runway_holds(
    icao: &str,
    runway_axes_enu: &[RunwayAxisEnu],
    ref_lat: f64,
    ref_lon: f64,
    marking_lines: &mut Vec<SurfaceMarkingLineFeature>,
    special_feats: &mut Vec<SurfaceSpecialFeature>,
) {
    let mut placed_rwy_holds: Vec<(f64, f64)> = Vec::new();
    for (i, ra) in runway_axes_enu.iter().enumerate() {
        for rb in runway_axes_enu.get(i + 1..).unwrap_or(&[]) {
            let Some((ta, tb)) = seg_intersect_params(ra.p1, ra.p2, rb.p1, rb.p2) else {
                continue;
            };
            if !((0.02..0.98).contains(&ta) && (0.02..0.98).contains(&tb)) {
                continue;
            }
            if (ra.ux * rb.uy - ra.uy * rb.ux).abs() < 0.20 {
                continue;
            }
            let ix = ra.p1.0 + (ra.p2.0 - ra.p1.0) * ta;
            let iy = ra.p1.1 + (ra.p2.1 - ra.p1.1) * ta;
            for (held, crossed) in [(ra, rb), (rb, ra)] {
                let setback = crossed.w * 0.5
                    + if held.w.max(crossed.w) >= 30.0 {
                        76.2
                    } else {
                        38.1
                    };
                for sgn in [-1.0_f64, 1.0_f64] {
                    let proj_end = if sgn > 0.0 {
                        (held.p2.0 - ix) * held.ux + (held.p2.1 - iy) * held.uy
                    } else {
                        -((held.p1.0 - ix) * held.ux + (held.p1.1 - iy) * held.uy)
                    };
                    if proj_end < setback + 20.0 {
                        continue;
                    }
                    let (bx, by) = (ix + held.ux * sgn * setback, iy + held.uy * sgn * setback);
                    let (ux, uy) = (-sgn * held.ux, -sgn * held.uy);
                    if placed_rwy_holds
                        .iter()
                        .any(|&(hx, hy)| (bx - hx).hypot(by - hy) < 25.0)
                    {
                        continue;
                    }
                    placed_rwy_holds.push((bx, by));
                    let (lx, ly) = (-uy * held.w * 0.5, ux * held.w * 0.5);
                    emit_pattern_a_polyline(
                        &[(bx - lx, by - ly), (bx + lx, by + ly)],
                        (ux, uy),
                        ref_lat,
                        ref_lon,
                        icao,
                        &normalize_rwy_label(&crossed.name),
                        1,
                        marking_lines,
                        special_feats,
                    );
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_stands(
    icao: &str,
    ov_gates: &[OvGateItem],
    faa_bldg_pts_enu: &[(f64, f64)],
    taxilane_segs_enu: &[EnuSegment],
    ref_lat: f64,
    ref_lon: f64,
    stands: &mut Vec<SurfaceStandFeature>,
    labels: &mut Vec<SurfaceLabelFeature>,
) {
    for (idx, (short, glat, glon, sx, sy)) in ov_gates.iter().enumerate() {
        let mut min_nbr = 999.0_f64;
        for (jdx, &(_, _, _, nx, ny)) in ov_gates.iter().enumerate() {
            if idx != jdx {
                min_nbr = min_nbr.min((sx - nx).hypot(sy - ny));
            }
        }
        let eff_w = (min_nbr * 0.88).clamp(12.0, 33.0);
        let eff_l = (eff_w * 1.1).clamp(14.0, 34.0);

        let (mut ux, mut uy) = (0.0, 1.0);
        let mut best_bd = 90.0;
        for &(bx, by) in faa_bldg_pts_enu {
            let d = (bx - sx).hypot(by - sy);
            if d > 1.0 && d < best_bd {
                best_bd = d;
                ux = (sx - bx) / d;
                uy = (sy - by) / d;
            }
        }
        if best_bd >= 90.0 && !taxilane_segs_enu.is_empty() {
            let mut best_td = 120.0;
            for &(s0, s1) in taxilane_segs_enu {
                let (mx, my) = (0.5 * (s0.0 + s1.0), 0.5 * (s0.1 + s1.1));
                let d = (mx - sx).hypot(my - sy);
                if d > 1.0 && d < best_td {
                    best_td = d;
                    ux = (mx - sx) / d;
                    uy = (my - sy) / d;
                }
            }
        }

        let bay = oriented_rect_enu(*sx, *sy, ux, uy, eff_l * 0.5, eff_w * 0.5);
        stands.push(SurfaceStandFeature {
            icao: icao.to_owned(),
            name: short.clone(),
            icao_code: "C".to_owned(),
            chart_only: 0,
            poly: rect_to_surface_poly(&bay, ref_lat, ref_lon),
        });
        if !short.is_empty() {
            labels.push(SurfaceLabelFeature {
                kind: "stand".to_owned(),
                icao: icao.to_owned(),
                badge_id: format!("stand|{short}"),
                name: short.clone(),
                on_runway: 0,
                chart_only: 1,
                cs_text: String::new(),
                lon: *glon,
                lat: *glat,
            });
        }
    }
}
