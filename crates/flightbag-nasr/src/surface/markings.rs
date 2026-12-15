//! FAA AIM / AC 150/5340-1M surface markings: SPHPS vector glyphs, Pattern A hold-short bars,
//! ILS critical area ladders, blastpad/stopway chevrons, and outer taxiway shoulder stripes.

use std::collections::BTreeMap;

use super::fetch_faa::FaaFeature;
use super::geom::{
    IndexedEnuRing, RunwayAxisEnu, bbox_of_ring, clip_poly_rect_2d, enu_to_ll, ll_to_enu,
    near_excl, offset_polyline, point_in_any_poly, point_in_poly, poly_area_2d,
    polyline_length_enu, rect_to_surface_poly, sample_dashed_lines_along,
};
use super::types::{SurfaceMarkingLineFeature, SurfacePolygonGeom, SurfaceSpecialFeature};

type Quad = &'static [(f64, f64)];

const TOP_CAP: &[(f64, f64)] = &[(0.00, 0.835), (1.00, 0.835), (0.80, 1.00), (0.20, 1.00)];
const BOT_CAP: &[(f64, f64)] = &[(0.20, 0.00), (0.80, 0.00), (1.00, 0.165), (0.00, 0.165)];

const G_0: &[Quad] = &[
    BOT_CAP,
    TOP_CAP,
    &[(0.00, 0.165), (0.25, 0.165), (0.25, 0.835), (0.00, 0.835)],
    &[(0.75, 0.165), (1.00, 0.165), (1.00, 0.835), (0.75, 0.835)],
];
const G_1: &[Quad] = &[
    &[(0.42, 0.00), (0.78, 0.00), (0.78, 1.00), (0.42, 1.00)],
    &[(0.10, 0.72), (0.42, 0.835), (0.42, 1.00), (0.10, 0.86)],
];
const G_2: &[Quad] = &[
    TOP_CAP,
    &[(0.00, 0.72), (0.25, 0.72), (0.25, 0.835), (0.00, 0.835)],
    &[(0.75, 0.56), (1.00, 0.56), (1.00, 0.835), (0.75, 0.835)],
    &[(0.00, 0.165), (0.34, 0.165), (1.00, 0.56), (0.70, 0.56)],
    &[(0.00, 0.00), (1.00, 0.00), (1.00, 0.165), (0.00, 0.165)],
];
const G_3: &[Quad] = &[
    BOT_CAP,
    TOP_CAP,
    &[(0.00, 0.73), (0.25, 0.73), (0.25, 0.835), (0.00, 0.835)],
    &[(0.00, 0.165), (0.25, 0.165), (0.25, 0.27), (0.00, 0.27)],
    &[(0.75, 0.57), (1.00, 0.57), (1.00, 0.835), (0.75, 0.835)],
    &[(0.32, 0.43), (0.88, 0.43), (0.88, 0.57), (0.32, 0.57)],
    &[(0.75, 0.165), (1.00, 0.165), (1.00, 0.43), (0.75, 0.43)],
];
const G_4: &[Quad] = &[
    &[(0.66, 0.00), (0.92, 0.00), (0.92, 1.00), (0.66, 1.00)],
    &[(0.00, 0.27), (0.66, 0.27), (0.66, 0.44), (0.00, 0.44)],
    &[(0.92, 0.27), (1.00, 0.27), (1.00, 0.44), (0.92, 0.44)],
    &[(0.00, 0.44), (0.28, 0.44), (0.66, 1.00), (0.40, 1.00)],
];
const G_5: &[Quad] = &[
    &[(0.00, 0.835), (1.00, 0.835), (1.00, 1.00), (0.00, 1.00)],
    &[(0.00, 0.46), (0.25, 0.46), (0.25, 0.835), (0.00, 0.835)],
    &[(0.25, 0.46), (1.00, 0.46), (0.84, 0.62), (0.25, 0.62)],
    &[(0.75, 0.165), (1.00, 0.165), (1.00, 0.46), (0.75, 0.46)],
    BOT_CAP,
    &[(0.00, 0.165), (0.25, 0.165), (0.25, 0.28), (0.00, 0.28)],
];
const G_6: &[Quad] = &[
    BOT_CAP,
    TOP_CAP,
    &[(0.00, 0.165), (0.25, 0.165), (0.25, 0.835), (0.00, 0.835)],
    &[(0.75, 0.72), (1.00, 0.72), (1.00, 0.835), (0.75, 0.835)],
    &[(0.25, 0.44), (1.00, 0.44), (0.84, 0.59), (0.25, 0.59)],
    &[(0.75, 0.165), (1.00, 0.165), (1.00, 0.44), (0.75, 0.44)],
];
const G_7: &[Quad] = &[
    &[(0.00, 0.835), (1.00, 0.835), (1.00, 1.00), (0.00, 1.00)],
    &[(0.14, 0.00), (0.43, 0.00), (1.00, 0.835), (0.71, 0.835)],
];
const G_8: &[Quad] = &[
    BOT_CAP,
    TOP_CAP,
    &[(0.00, 0.57), (0.25, 0.57), (0.25, 0.835), (0.00, 0.835)],
    &[(0.75, 0.57), (1.00, 0.57), (1.00, 0.835), (0.75, 0.835)],
    &[(0.10, 0.43), (0.90, 0.43), (0.90, 0.57), (0.10, 0.57)],
    &[(0.00, 0.165), (0.25, 0.165), (0.25, 0.43), (0.00, 0.43)],
    &[(0.75, 0.165), (1.00, 0.165), (1.00, 0.43), (0.75, 0.43)],
];
const G_9: &[Quad] = &[
    BOT_CAP,
    TOP_CAP,
    &[(0.75, 0.165), (1.00, 0.165), (1.00, 0.835), (0.75, 0.835)],
    &[(0.00, 0.165), (0.25, 0.165), (0.25, 0.28), (0.00, 0.28)],
    &[(0.16, 0.41), (0.75, 0.41), (0.75, 0.56), (0.00, 0.56)],
    &[(0.00, 0.56), (0.25, 0.56), (0.25, 0.835), (0.00, 0.835)],
];
const G_L: &[Quad] = &[
    &[(0.00, 0.165), (0.28, 0.165), (0.28, 1.00), (0.00, 1.00)],
    &[(0.00, 0.00), (1.00, 0.00), (1.00, 0.165), (0.00, 0.165)],
];
const G_C: &[Quad] = &[
    BOT_CAP,
    TOP_CAP,
    &[(0.00, 0.165), (0.26, 0.165), (0.26, 0.835), (0.00, 0.835)],
    &[(0.74, 0.72), (1.00, 0.72), (1.00, 0.835), (0.74, 0.835)],
    &[(0.74, 0.165), (1.00, 0.165), (1.00, 0.28), (0.74, 0.28)],
];
const G_R: &[Quad] = &[
    &[(0.00, 0.00), (0.26, 0.00), (0.26, 1.00), (0.00, 1.00)],
    &[(0.26, 0.835), (1.00, 0.835), (0.80, 1.00), (0.26, 1.00)],
    &[(0.74, 0.57), (1.00, 0.57), (1.00, 0.835), (0.74, 0.835)],
    &[(0.26, 0.43), (0.84, 0.43), (1.00, 0.57), (0.26, 0.57)],
    &[(0.68, 0.00), (0.98, 0.00), (0.68, 0.43), (0.40, 0.43)],
];
const G_DASH: &[Quad] = &[&[(0.10, 0.41), (0.90, 0.41), (0.90, 0.59), (0.10, 0.59)]];
const G_H: &[Quad] = &[
    &[(0.00, 0.00), (0.26, 0.00), (0.26, 1.00), (0.00, 1.00)],
    &[(0.74, 0.00), (1.00, 0.00), (1.00, 1.00), (0.74, 1.00)],
    &[(0.26, 0.42), (0.74, 0.42), (0.74, 0.58), (0.26, 0.58)],
];
const G_N: &[Quad] = &[
    &[(0.00, 0.00), (0.24, 0.00), (0.24, 1.00), (0.00, 1.00)],
    &[(0.76, 0.00), (1.00, 0.00), (1.00, 1.00), (0.76, 1.00)],
    &[(0.00, 1.00), (0.24, 1.00), (1.00, 0.00), (0.76, 0.00)],
];
const G_S: &[Quad] = &[
    BOT_CAP,
    TOP_CAP,
    &[(0.00, 0.57), (0.25, 0.57), (0.25, 0.835), (0.00, 0.835)],
    &[(0.75, 0.165), (1.00, 0.165), (1.00, 0.43), (0.75, 0.43)],
    &[(0.00, 0.57), (0.25, 0.43), (1.00, 0.43), (0.75, 0.57)],
];
const G_E: &[Quad] = &[
    &[(0.00, 0.00), (0.26, 0.00), (0.26, 1.00), (0.00, 1.00)],
    &[(0.26, 0.835), (1.00, 0.835), (1.00, 1.00), (0.26, 1.00)],
    &[(0.26, 0.42), (0.82, 0.42), (0.82, 0.58), (0.26, 0.58)],
    &[(0.26, 0.00), (1.00, 0.00), (1.00, 0.165), (0.26, 0.165)],
];
const G_W: &[Quad] = &[
    &[(0.00, 0.00), (0.22, 0.00), (0.22, 1.00), (0.00, 1.00)],
    &[(0.78, 0.00), (1.00, 0.00), (1.00, 1.00), (0.78, 1.00)],
    &[(0.20, 0.00), (0.38, 0.00), (0.58, 0.68), (0.42, 0.68)],
    &[(0.42, 0.68), (0.58, 0.68), (0.80, 0.00), (0.62, 0.00)],
];

fn glyph_quads(ch: char) -> Option<(&'static [Quad], f64)> {
    let width = match ch {
        '1' => 0.38,
        '-' => 0.34,
        _ => 0.52,
    };
    let quads = match ch {
        '0' => G_0,
        '1' => G_1,
        '2' => G_2,
        '3' => G_3,
        '4' => G_4,
        '5' => G_5,
        '6' => G_6,
        '7' => G_7,
        '8' => G_8,
        '9' => G_9,
        'L' => G_L,
        'C' => G_C,
        'R' => G_R,
        '-' => G_DASH,
        'H' => G_H,
        'N' => G_N,
        'S' => G_S,
        'E' => G_E,
        'W' => G_W,
        _ => return None,
    };
    Some((quads, width))
}

/// Parameters describing one SPHPS placement anchor relative to a hold-short bar center `(bx, by)`.
pub struct SphpsAnchor<'a> {
    /// Hold-short center ENU X.
    pub bx: f64,
    /// Hold-short center ENU Y.
    pub by: f64,
    /// Unit vector pointing INTO the held runway.
    pub tx: f64,
    /// Unit vector Y component pointing INTO the held runway.
    pub ty: f64,
    /// Clear taxiway pavement width to the left of centerline (m).
    pub left_d: f64,
    /// Clear taxiway pavement width to the right of centerline (m).
    pub right_d: f64,
    /// Runway holding label (`"4L-22R"`, `"13R-31L"`, etc.).
    pub rwy_lbl: &'a str,
    /// Airport ICAO identifier.
    pub icao: &'a str,
    /// Reference origin latitude.
    pub ref_lat: f64,
    /// Reference origin longitude.
    pub ref_lon: f64,
}

/// Emits FAA AC 150/5340-1M Fig D-5 ground-painted SPHPS (`sphps_border`, `sphps_bg`, `sphps_glyph`).
pub fn emit_ground_sphps(
    anchor: &SphpsAnchor<'_>,
    runway_polys_enu: &[Vec<(f64, f64)>],
    placed_sphps: &mut Vec<(String, f64, f64)>,
    special_feats: &mut Vec<SurfaceSpecialFeature>,
) {
    let chars: Vec<(char, &'static [Quad], f64)> = anchor
        .rwy_lbl
        .to_ascii_uppercase()
        .chars()
        .filter_map(|c| glyph_quads(c).map(|(q, w)| (c, q, w)))
        .collect();
    if chars.is_empty() {
        return;
    }
    let (fx, fy) = (anchor.tx, anchor.ty);
    let (rx, ry) = (anchor.ty, -anchor.tx);
    let bar_len = anchor.left_d + anchor.right_d;
    let gap_u = 0.16;
    let pad_u = 0.28;
    let pad_v = 0.19;
    let norm_w: f64 = chars.iter().map(|c| c.2).sum::<f64>()
        + gap_u * (chars.len().saturating_sub(1) as f64)
        + 2.0 * pad_u;
    let norm_h = 1.0 + 2.0 * pad_v;
    let border_d = 0.38;
    let a_top = 2.75;

    let target_h: f64 = if bar_len >= 22.9 {
        3.20
    } else if bar_len >= 15.0 {
        2.60
    } else {
        1.95
    };
    let can_bilateral = bar_len >= 22.0 && anchor.left_d >= 7.5 && anchor.right_d >= 7.5;
    let mut chosen_specs: Vec<(bool, f64, f64)> = Vec::new();
    if can_bilateral {
        let min_avail = anchor.left_d.min(anchor.right_d);
        let shared_b = if min_avail >= 8.5 { 1.20 } else { 0.91 };
        let shared_max_w = min_avail - shared_b - border_d - 0.25;
        let shared_h = if shared_max_w >= 2.2 {
            target_h.min(shared_max_w / norm_w)
        } else {
            0.0
        };
        if shared_h >= 1.80 {
            chosen_specs.push((true, shared_h, shared_b));
            chosen_specs.push((false, shared_h, shared_b));
        }
    }
    if chosen_specs.is_empty() {
        let candidates = if anchor.left_d < 5.5 && anchor.right_d > anchor.left_d + 1.5 {
            [(false, anchor.right_d), (true, anchor.left_d)]
        } else {
            [(true, anchor.left_d), (false, anchor.right_d)]
        };
        for (is_left, avail) in candidates {
            let b_gap = if avail >= 8.5 { 1.20 } else { 0.78 };
            let max_box_w = avail - b_gap - border_d - 0.20;
            if max_box_w >= 2.2 {
                let chosen_h = (target_h.min(max_box_w / norm_w)).max(1.05);
                chosen_specs.push((is_left, chosen_h, b_gap));
                break;
            }
        }
    }

    let to_ll = |u: f64, v: f64| -> [f64; 2] {
        let ex = anchor.bx + rx * u + fx * v;
        let ey = anchor.by + ry * u + fy * v;
        enu_to_ll(ex, ey, anchor.ref_lat, anchor.ref_lon)
    };
    let rect_geom = |u0: f64, u1: f64, v0: f64, v1: f64| -> SurfacePolygonGeom {
        let p0 = to_ll(u0, v0);
        SurfacePolygonGeom {
            exterior: vec![p0, to_ll(u1, v0), to_ll(u1, v1), to_ll(u0, v1), p0],
            interiors: Vec::new(),
        }
    };

    for (is_left, char_h, b_gap) in chosen_specs {
        let box_w = char_h * norm_w;
        let box_h = char_h * norm_h;
        let (u_min, u_max) = if is_left {
            (-b_gap - box_w, -b_gap)
        } else {
            (b_gap, b_gap + box_w)
        };
        let (v_min, v_max) = (-a_top - box_h, -a_top);

        let mut touches_rwy = false;
        for cu in [u_min - border_d, u_max + border_d] {
            for cv in [v_min - border_d, v_max + border_d] {
                let cx = anchor.bx + rx * cu + fx * cv;
                let cy = anchor.by + ry * cu + fy * cv;
                if point_in_any_poly(cx, cy, runway_polys_enu) {
                    touches_rwy = true;
                }
            }
        }
        if touches_rwy {
            continue;
        }
        let (uc, vc) = (0.5 * (u_min + u_max), 0.5 * (v_min + v_max));
        let (mx, my) = (anchor.bx + rx * uc + fx * vc, anchor.by + ry * uc + fy * vc);
        let min_sep = (box_w * 0.75).max(4.2);
        if placed_sphps
            .iter()
            .any(|(_, sx, sy)| (mx - sx).hypot(my - sy) < min_sep)
        {
            continue;
        }
        placed_sphps.push((anchor.rwy_lbl.to_owned(), mx, my));

        special_feats.push(SurfaceSpecialFeature {
            kind: "sphps_border".to_owned(),
            icao: anchor.icao.to_owned(),
            label: anchor.rwy_lbl.to_owned(),
            cs_text: String::new(),
            chart_only: 0,
            polys: vec![rect_geom(
                u_min - border_d,
                u_max + border_d,
                v_min - border_d,
                v_max + border_d,
            )],
        });
        special_feats.push(SurfaceSpecialFeature {
            kind: "sphps_bg".to_owned(),
            icao: anchor.icao.to_owned(),
            label: anchor.rwy_lbl.to_owned(),
            cs_text: String::new(),
            chart_only: 0,
            polys: vec![rect_geom(u_min, u_max, v_min, v_max)],
        });

        let mut glyph_polys = Vec::new();
        let mut cur_u = u_min + pad_u * char_h;
        let glyph_v0 = v_min + pad_v * char_h;
        for (_, quads, cw_norm) in &chars {
            let cw = cw_norm * char_h;
            for quad in *quads {
                let mut ring: Vec<[f64; 2]> = quad
                    .iter()
                    .map(|&(qu, qv)| to_ll(cur_u + qu * cw, glyph_v0 + qv * char_h))
                    .collect();
                if let Some(&first) = ring.first() {
                    ring.push(first);
                }
                glyph_polys.push(SurfacePolygonGeom {
                    exterior: ring,
                    interiors: Vec::new(),
                });
            }
            cur_u += cw + gap_u * char_h;
        }
        if !glyph_polys.is_empty() {
            special_feats.push(SurfaceSpecialFeature {
                kind: "sphps_glyph".to_owned(),
                icao: anchor.icao.to_owned(),
                label: anchor.rwy_lbl.to_owned(),
                cs_text: String::new(),
                chart_only: 0,
                polys: glyph_polys,
            });
        }
    }
}

/// Emits Pattern A hold-short strokes (mid-zoom lines) and crisp high-zoom polygons.
#[allow(clippy::too_many_arguments)]
pub fn emit_pattern_a_polyline(
    pts_in: &[(f64, f64)],
    n_to_rwy: (f64, f64),
    ref_lat: f64,
    ref_lon: f64,
    icao: &str,
    rwy_label: &str,
    on_runway: i64,
    out_lines: &mut Vec<SurfaceMarkingLineFeature>,
    special_feats: &mut Vec<SurfaceSpecialFeature>,
) {
    let (Some(&p0_in), Some(&p1_in)) = (pts_in.first(), pts_in.last()) else {
        return;
    };
    let (mut dx, mut dy) = (p1_in.0 - p0_in.0, p1_in.1 - p0_in.1);
    let bar_len = dx.hypot(dy);
    if bar_len < 2.0 {
        return;
    }
    let (mut left_nx, mut left_ny) = (-dy / bar_len, dx / bar_len);
    let mut pts = pts_in.to_vec();
    if left_nx * n_to_rwy.0 + left_ny * n_to_rwy.1 < 0.0 {
        pts.reverse();
        dx = -dx;
        dy = -dy;
        left_nx = -left_nx;
        left_ny = -left_ny;
    }

    let back_ll: Vec<[f64; 2]> = offset_polyline(&pts, 0.02)
        .into_iter()
        .map(|(x, y)| enu_to_ll(x, y, ref_lat, ref_lon))
        .collect();
    out_lines.push(SurfaceMarkingLineFeature {
        kind: "hold_short_backing".to_owned(),
        icao: icao.to_owned(),
        freq: rwy_label.to_owned(),
        on_runway,
        chart_only: 0,
        lines: vec![back_ll],
    });
    for off_m in [-0.95, -0.31] {
        let s_ll: Vec<[f64; 2]> = offset_polyline(&pts, off_m)
            .into_iter()
            .map(|(x, y)| enu_to_ll(x, y, ref_lat, ref_lon))
            .collect();
        out_lines.push(SurfaceMarkingLineFeature {
            kind: "hold_short_solid".to_owned(),
            icao: icao.to_owned(),
            freq: rwy_label.to_owned(),
            on_runway,
            chart_only: 0,
            lines: vec![s_ll],
        });
    }
    let mut dash_strokes = Vec::new();
    for off_m in [0.33, 0.97] {
        dash_strokes.extend(sample_dashed_lines_along(
            &pts, off_m, 1.2, 1.0, ref_lat, ref_lon,
        ));
    }
    if !dash_strokes.is_empty() {
        out_lines.push(SurfaceMarkingLineFeature {
            kind: "hold_short_dash".to_owned(),
            icao: icao.to_owned(),
            freq: rwy_label.to_owned(),
            on_runway,
            chart_only: 0,
            lines: dash_strokes,
        });
    }

    let (ux, uy) = (dx / bar_len, dy / bar_len);
    let p0 = pts.first().copied().unwrap_or((0.0, 0.0));
    let bar_rect = |s0: f64, s1: f64, n0: f64, n1: f64| -> SurfacePolygonGeom {
        let c0 = enu_to_ll(
            p0.0 + ux * s0 + left_nx * n0,
            p0.1 + uy * s0 + left_ny * n0,
            ref_lat,
            ref_lon,
        );
        let c1 = enu_to_ll(
            p0.0 + ux * s1 + left_nx * n0,
            p0.1 + uy * s1 + left_ny * n0,
            ref_lat,
            ref_lon,
        );
        let c2 = enu_to_ll(
            p0.0 + ux * s1 + left_nx * n1,
            p0.1 + uy * s1 + left_ny * n1,
            ref_lat,
            ref_lon,
        );
        let c3 = enu_to_ll(
            p0.0 + ux * s0 + left_nx * n1,
            p0.1 + uy * s0 + left_ny * n1,
            ref_lat,
            ref_lon,
        );
        SurfacePolygonGeom {
            exterior: vec![c0, c1, c2, c3, c0],
            interiors: Vec::new(),
        }
    };

    special_feats.push(SurfaceSpecialFeature {
        kind: "hold_short_backing_poly".to_owned(),
        icao: icao.to_owned(),
        label: rwy_label.to_owned(),
        cs_text: String::new(),
        chart_only: 0,
        polys: vec![bar_rect(0.0, bar_len, -1.38, 1.38)],
    });
    special_feats.push(SurfaceSpecialFeature {
        kind: "hold_short_solid_poly".to_owned(),
        icao: icao.to_owned(),
        label: rwy_label.to_owned(),
        cs_text: String::new(),
        chart_only: 0,
        polys: vec![
            bar_rect(0.0, bar_len, -1.12, -0.78),
            bar_rect(0.0, bar_len, -0.48, -0.14),
        ],
    });
    let mut dash_polys = Vec::new();
    let mut pos = if bar_len > 2.4 { 0.20 } else { 0.0 };
    while pos + 0.45 <= bar_len - 0.10 {
        let s0 = pos;
        let s1 = (pos + 1.20).min(bar_len - 0.10);
        if s1 - s0 >= 0.45 {
            dash_polys.push(bar_rect(s0, s1, 0.16, 0.50));
            dash_polys.push(bar_rect(s0, s1, 0.80, 1.14));
        }
        pos += 2.20;
    }
    if !dash_polys.is_empty() {
        special_feats.push(SurfaceSpecialFeature {
            kind: "hold_short_dash_poly".to_owned(),
            icao: icao.to_owned(),
            label: rwy_label.to_owned(),
            cs_text: String::new(),
            chart_only: 0,
            polys: dash_polys,
        });
    }
}

/// Emits FAA AIM FIG 2-3-16 Detail 2 ILS Critical Area Holding Position ladder polygons & line.
pub fn emit_ils_ladder_marking(
    p0: (f64, f64),
    p1: (f64, f64),
    ref_lat: f64,
    ref_lon: f64,
    icao: &str,
    marking_lines: &mut Vec<SurfaceMarkingLineFeature>,
    special_feats: &mut Vec<SurfaceSpecialFeature>,
) {
    let (dx, dy) = (p1.0 - p0.0, p1.1 - p0.1);
    let bar_len = dx.hypot(dy);
    if bar_len < 3.0 {
        return;
    }
    let (lx, ly) = (dx / bar_len, dy / bar_len);
    let (tx, ty) = (ly, -lx);
    let ar_quad = |s0: f64, s1: f64, d0: f64, d1: f64| -> SurfacePolygonGeom {
        let c0 = enu_to_ll(
            p0.0 + lx * s0 + tx * d0,
            p0.1 + ly * s0 + ty * d0,
            ref_lat,
            ref_lon,
        );
        let c1 = enu_to_ll(
            p0.0 + lx * s1 + tx * d0,
            p0.1 + ly * s1 + ty * d0,
            ref_lat,
            ref_lon,
        );
        let c2 = enu_to_ll(
            p0.0 + lx * s1 + tx * d1,
            p0.1 + ly * s1 + ty * d1,
            ref_lat,
            ref_lon,
        );
        let c3 = enu_to_ll(
            p0.0 + lx * s0 + tx * d1,
            p0.1 + ly * s0 + ty * d1,
            ref_lat,
            ref_lon,
        );
        SurfacePolygonGeom {
            exterior: vec![c0, c1, c2, c3, c0],
            interiors: Vec::new(),
        }
    };

    marking_lines.push(SurfaceMarkingLineFeature {
        kind: "ils_hold_line".to_owned(),
        icao: icao.to_owned(),
        freq: String::new(),
        on_runway: 0,
        chart_only: 0,
        lines: vec![vec![
            enu_to_ll(p0.0, p0.1, ref_lat, ref_lon),
            enu_to_ll(p1.0, p1.1, ref_lat, ref_lon),
        ]],
    });
    special_feats.push(SurfaceSpecialFeature {
        kind: "ils_hold_backing_poly".to_owned(),
        icao: icao.to_owned(),
        label: String::new(),
        cs_text: String::new(),
        chart_only: 0,
        polys: vec![ar_quad(0.0, bar_len, -0.78, 0.78)],
    });
    for (d0, d1) in [(-0.56, -0.28), (0.28, 0.56)] {
        special_feats.push(SurfaceSpecialFeature {
            kind: "ils_hold_yellow_poly".to_owned(),
            icao: icao.to_owned(),
            label: String::new(),
            cs_text: String::new(),
            chart_only: 0,
            polys: vec![ar_quad(0.0, bar_len, d0, d1)],
        });
    }
    let mut pair_x = 0.90;
    while pair_x + 0.82 <= bar_len - 0.30 {
        for (rx0, rx1) in [(pair_x, pair_x + 0.26), (pair_x + 0.56, pair_x + 0.82)] {
            special_feats.push(SurfaceSpecialFeature {
                kind: "ils_hold_yellow_poly".to_owned(),
                icao: icao.to_owned(),
                label: String::new(),
                cs_text: String::new(),
                chart_only: 0,
                polys: vec![ar_quad(rx0, rx1, -0.32, 0.32)],
            });
        }
        pair_x += 3.05;
    }
}

struct StopwayPolyItem {
    end_pt: (f64, f64),
    fx: f64,
    fy: f64,
    rx: f64,
    ry: f64,
    disp_m: f64,
    ring_ar: Vec<(f64, f64)>,
    min_a: f64,
    max_a: f64,
    min_r: f64,
    max_r: f64,
}

/// Emits crisp FAA AIM §2-3-3 & AC 150/5340-1M §2.10 filled blastpad/stopway chevrons & demarcation bars.
pub fn emit_stopway_chevrons(
    icao: &str,
    stopway_feats: &[FaaFeature],
    runway_axes_enu: &[RunwayAxisEnu],
    ref_lat: f64,
    ref_lon: f64,
    special_feats: &mut Vec<SurfaceSpecialFeature>,
) {
    if runway_axes_enu.is_empty() || stopway_feats.is_empty() {
        return;
    }
    let mut groups = BTreeMap::<(usize, u8), Vec<StopwayPolyItem>>::new();
    for feat in stopway_feats {
        for poly in feat.geometry.polygons() {
            let ring_enu: Vec<(f64, f64)> = poly
                .exterior
                .iter()
                .map(|p| ll_to_enu(p[1], p[0], ref_lat, ref_lon))
                .collect();
            if ring_enu.len() < 4 {
                continue;
            }
            let cx = ring_enu.iter().map(|p| p.0).sum::<f64>() / (ring_enu.len() as f64);
            let cy = ring_enu.iter().map(|p| p.1).sum::<f64>() / (ring_enu.len() as f64);
            let mut best = None;
            let mut best_d = 450.0;
            for (ax_idx, ax) in runway_axes_enu.iter().enumerate() {
                for (slot, end_pt, fwd, disp_m) in [
                    (0u8, ax.p1, (ax.ux, ax.uy), ax.disp1_m),
                    (1u8, ax.p2, (-ax.ux, -ax.uy), ax.disp2_m),
                ] {
                    let d = (cx - end_pt.0).hypot(cy - end_pt.1);
                    if d < best_d {
                        best_d = d;
                        best = Some((ax_idx, slot, end_pt, fwd, disp_m));
                    }
                }
            }
            let Some((ax_idx, slot, end_pt, (fx, fy), disp_m)) = best else {
                continue;
            };
            let (rx, ry) = (fy, -fx);
            let ring_ar: Vec<(f64, f64)> = ring_enu
                .iter()
                .map(|&(px, py)| {
                    (
                        (px - end_pt.0) * fx + (py - end_pt.1) * fy,
                        (px - end_pt.0) * rx + (py - end_pt.1) * ry,
                    )
                })
                .collect();
            let (min_a, max_a, min_r, max_r) = bbox_of_ring(&ring_ar);
            if max_a - min_a < 8.0 || max_r - min_r < 8.0 {
                continue;
            }
            groups
                .entry((ax_idx, slot))
                .or_default()
                .push(StopwayPolyItem {
                    end_pt,
                    fx,
                    fy,
                    rx,
                    ry,
                    disp_m,
                    ring_ar,
                    min_a,
                    max_a,
                    min_r,
                    max_r,
                });
        }
    }

    for grp in groups.into_values() {
        let group_max_a = grp
            .iter()
            .map(|i| i.max_a)
            .fold(f64::NEG_INFINITY, f64::max);
        let group_min_a = grp.iter().map(|i| i.min_a).fold(f64::INFINITY, f64::min);
        let group_len = group_max_a - group_min_a;
        let group_w = grp
            .iter()
            .map(|i| i.max_r - i.min_r)
            .fold(0.0_f64, f64::max);
        let step_a = if group_len >= 76.2 && group_w >= 30.0 {
            30.48
        } else if group_len >= 38.0 {
            15.24
        } else {
            10.0
        };

        for it in &grp {
            emit_single_stopway_chevrons(
                icao,
                it,
                group_max_a,
                step_a,
                ref_lat,
                ref_lon,
                special_feats,
            );
        }
    }
}

fn emit_single_stopway_chevrons(
    icao: &str,
    it: &StopwayPolyItem,
    group_max_a: f64,
    step_a: f64,
    ref_lat: f64,
    ref_lon: f64,
    special_feats: &mut Vec<SurfaceSpecialFeature>,
) {
    let pad_w = it.max_r - it.min_r;
    let center_r = 0.5 * (it.min_r + it.max_r);
    let perp_w = (pad_w * 0.040).clamp(0.91, 2.65);
    let hb = 0.5 * perp_w * std::f64::consts::SQRT_2;
    let side_margin = (pad_w * 0.015).clamp(0.45, 0.95);
    let arm_r = (0.5 * pad_w - side_margin).max(3.0);
    let s_nom = (arm_r - 0.5 * hb).max(1.0);

    let emit_ar_poly =
        |poly_ar: &[(f64, f64)], rotate_to_apex: bool, out: &mut Vec<SurfaceSpecialFeature>| {
            if poly_ar.len() < 3 || poly_area_2d(poly_ar).abs() < 1.5 {
                return;
            }
            let mut rotated;
            let pts = if rotate_to_apex {
                let apex_idx = poly_ar
                    .iter()
                    .enumerate()
                    .max_by(|a, b| a.1.0.total_cmp(&b.1.0))
                    .map_or(0, |(idx, _)| idx);
                rotated = Vec::with_capacity(poly_ar.len());
                rotated.extend_from_slice(poly_ar.get(apex_idx..).unwrap_or(&[]));
                rotated.extend_from_slice(poly_ar.get(..apex_idx).unwrap_or(&[]));
                rotated.as_slice()
            } else {
                poly_ar
            };
            let mc_a = pts.iter().map(|p| p.0).sum::<f64>() / (pts.len() as f64);
            let mc_r = pts.iter().map(|p| p.1).sum::<f64>() / (pts.len() as f64);
            if !point_in_poly(mc_a, mc_r, &it.ring_ar) {
                return;
            }
            let mut ring_ll: Vec<[f64; 2]> = pts
                .iter()
                .map(|&(pa, pr)| {
                    enu_to_ll(
                        it.end_pt.0 + it.fx * pa + it.rx * pr,
                        it.end_pt.1 + it.fy * pa + it.ry * pr,
                        ref_lat,
                        ref_lon,
                    )
                })
                .collect();
            if let Some(&f) = ring_ll.first() {
                ring_ll.push(f);
            }
            out.push(SurfaceSpecialFeature {
                kind: "stopway_chevron".to_owned(),
                icao: icao.to_owned(),
                label: String::new(),
                cs_text: String::new(),
                chart_only: 0,
                polys: vec![SurfacePolygonGeom {
                    exterior: ring_ll,
                    interiors: Vec::new(),
                }],
            });
        };

    let clip_a0 = it.min_a;
    let mut clip_a1 = it.max_a;
    if it.disp_m > 1.0 && (it.max_a - group_max_a).abs() <= 2.5 {
        let bar_mid_a = it.max_a - 0.5;
        let mut rs_cross = Vec::new();
        for pair in it.ring_ar.windows(2) {
            if let [p1, p2] = pair
                && ((p1.0 <= bar_mid_a && bar_mid_a <= p2.0)
                    || (p2.0 <= bar_mid_a && bar_mid_a <= p1.0))
                && (p2.0 - p1.0).abs() > 1e-6
            {
                rs_cross.push(p1.1 + (bar_mid_a - p1.0) / (p2.0 - p1.0) * (p2.1 - p1.1));
            }
        }
        let br0 = if rs_cross.len() >= 2 {
            rs_cross.iter().copied().fold(f64::INFINITY, f64::min) + 0.3
        } else {
            it.min_r + 0.3
        };
        let br1 = if rs_cross.len() >= 2 {
            rs_cross.iter().copied().fold(f64::NEG_INFINITY, f64::max) - 0.3
        } else {
            it.max_r - 0.3
        };
        if br1 - br0 >= 4.0 {
            let bar = [
                (it.max_a - 1.0, br0),
                (it.max_a, br0),
                (it.max_a, br1),
                (it.max_a - 1.0, br1),
            ];
            emit_ar_poly(&bar, false, special_feats);
        }
        clip_a1 = it.max_a - 1.0;
    }

    let inset_m = (side_margin * 0.8).min(0.65);
    let mut apex_a = group_max_a + 0.5 * step_a;
    let mut c_idx = 0usize;
    while apex_a >= clip_a0 + 6.0 && c_idx < 24 {
        let s_r = safe_leg_s(
            apex_a,
            center_r,
            hb,
            s_nom,
            1.0,
            clip_a0,
            clip_a1,
            &it.ring_ar,
            inset_m,
        );
        let s_l = safe_leg_s(
            apex_a,
            center_r,
            hb,
            s_nom,
            -1.0,
            clip_a0,
            clip_a1,
            &it.ring_ar,
            inset_m,
        );
        if apex_a + hb <= clip_a1 + 0.05
            && apex_a - hb >= clip_a0 - 0.05
            && s_r >= 2.0
            && s_l >= 2.0
        {
            let raw_v = [
                (apex_a + hb, center_r),
                (apex_a - s_r + 0.5 * hb, center_r + s_r + 0.5 * hb),
                (apex_a - s_r - 0.5 * hb, center_r + s_r - 0.5 * hb),
                (apex_a - hb, center_r),
                (apex_a - s_l - 0.5 * hb, center_r - s_l + 0.5 * hb),
                (apex_a - s_l + 0.5 * hb, center_r - s_l - 0.5 * hb),
            ];
            let clipped = clip_poly_rect_2d(&raw_v, clip_a0, clip_a1, -1e9, 1e9);
            emit_ar_poly(&clipped, true, special_feats);
        } else {
            if s_r >= 2.0 {
                let quad_r = [
                    (apex_a + hb, center_r),
                    (apex_a - s_r + 0.5 * hb, center_r + s_r + 0.5 * hb),
                    (apex_a - s_r - 0.5 * hb, center_r + s_r - 0.5 * hb),
                    (apex_a - hb, center_r),
                ];
                let clipped = clip_poly_rect_2d(&quad_r, clip_a0, clip_a1, -1e9, 1e9);
                emit_ar_poly(&clipped, false, special_feats);
            }
            if s_l >= 2.0 {
                let quad_l = [
                    (apex_a + hb, center_r),
                    (apex_a - hb, center_r),
                    (apex_a - s_l - 0.5 * hb, center_r - s_l + 0.5 * hb),
                    (apex_a - s_l + 0.5 * hb, center_r - s_l - 0.5 * hb),
                ];
                let clipped = clip_poly_rect_2d(&quad_l, clip_a0, clip_a1, -1e9, 1e9);
                emit_ar_poly(&clipped, false, special_feats);
            }
        }
        apex_a -= step_a;
        c_idx += 1;
    }
}

fn poly_edge_dist_2d(px: f64, py: f64, poly_ar: &[(f64, f64)]) -> f64 {
    let mut best_d2 = 1e18_f64;
    for pair in poly_ar.windows(2) {
        if let [a, b] = pair {
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            let l2 = dx * dx + dy * dy;
            let t = if l2 < 1e-9 {
                0.0
            } else {
                (((px - a.0) * dx + (py - a.1) * dy) / l2).clamp(0.0, 1.0)
            };
            let d2 = (px - (a.0 + t * dx)).powi(2) + (py - (a.1 + t * dy)).powi(2);
            best_d2 = best_d2.min(d2);
        }
    }
    best_d2.sqrt()
}

#[allow(clippy::too_many_arguments)]
fn safe_leg_s(
    apex_a: f64,
    center_r: f64,
    hb: f64,
    s_max: f64,
    sign_r: f64,
    clip_a0: f64,
    clip_a1: f64,
    ring_ar: &[(f64, f64)],
    inset_m: f64,
) -> f64 {
    let tips_ok = |s_val: f64| -> bool {
        for (a_off, r_off) in [(0.5 * hb, 0.5 * hb), (-0.5 * hb, -0.5 * hb)] {
            let ta = apex_a - s_val + a_off;
            let tr = center_r + sign_r * (s_val + r_off);
            if ta > clip_a1 - 0.5 || ta < clip_a0 + 0.5 {
                continue;
            }
            if !point_in_poly(ta, tr, ring_ar) || poly_edge_dist_2d(ta, tr, ring_ar) < inset_m {
                return false;
            }
        }
        true
    };
    if tips_ok(s_max) {
        return s_max;
    }
    let mut lo = if apex_a > clip_a1 {
        ((apex_a - clip_a1) + hb + 1.0).max(0.5)
    } else {
        0.5
    };
    if lo >= s_max || !tips_ok(lo) {
        lo = 0.5;
    }
    let mut hi = s_max;
    for _ in 0..12 {
        let mid = 0.5 * (lo + hi);
        if tips_ok(mid) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    lo
}

/// Emits FAA AIM FIG 2-3-10 outer taxiway edge lines & perpendicular yellow shoulder stripes.
pub fn emit_taxiway_shoulders_and_edges(
    by_icao_twy: &BTreeMap<String, Vec<SurfacePolygonGeom>>,
    by_icao_excl: &BTreeMap<String, Vec<Vec<[f64; 2]>>>,
    runway_polys_by_icao: &BTreeMap<String, Vec<Vec<[f64; 2]>>>,
    markings_line: &mut Vec<SurfaceMarkingLineFeature>,
    special_feats: &mut Vec<SurfaceSpecialFeature>,
) {
    for (icao, twy_polys_ll) in by_icao_twy {
        let Some(first_pt) = twy_polys_ll.first().and_then(|p| p.exterior.first()) else {
            continue;
        };
        let (ref_lon, ref_lat) = (first_pt[0], first_pt[1]);
        let mut twy_ext_enu = Vec::new();
        let mut all_rings_enu = Vec::new();

        for poly in twy_polys_ll {
            let ext_enu: Vec<(f64, f64)> = poly
                .exterior
                .iter()
                .map(|p| ll_to_enu(p[1], p[0], ref_lat, ref_lon))
                .collect();
            twy_ext_enu.push((bbox_of_ring(&ext_enu), ext_enu.clone()));
            all_rings_enu.push(ext_enu);
            for hole in &poly.interiors {
                if hole.len() >= 4 {
                    all_rings_enu.push(
                        hole.iter()
                            .map(|p| ll_to_enu(p[1], p[0], ref_lat, ref_lon))
                            .collect(),
                    );
                }
            }
        }

        let mut excl_items = Vec::new();
        if let Some(ex) = by_icao_excl.get(icao) {
            for r_ll in ex {
                let r_enu: Vec<(f64, f64)> = r_ll
                    .iter()
                    .map(|p| ll_to_enu(p[1], p[0], ref_lat, ref_lon))
                    .collect();
                if r_enu.len() >= 3 {
                    excl_items.push((bbox_of_ring(&r_enu), r_enu));
                }
            }
        }
        if let Some(rwy_rings) = runway_polys_by_icao.get(icao) {
            for r_ll in rwy_rings {
                let r_enu: Vec<(f64, f64)> = r_ll
                    .iter()
                    .map(|p| ll_to_enu(p[1], p[0], ref_lat, ref_lon))
                    .collect();
                if r_enu.len() >= 3 {
                    excl_items.push((bbox_of_ring(&r_enu), r_enu));
                }
            }
        }

        for ring_enu in all_rings_enu {
            if ring_enu.len() < 4 {
                continue;
            }
            let pts = ring_enu.get(..ring_enu.len() - 1).unwrap_or(&[]);
            let n_seg = pts.len();
            if n_seg == 0 {
                continue;
            }
            let mut excl_flags = Vec::with_capacity(n_seg);
            for k in 0..n_seg {
                let (Some(&pa), Some(&pb)) = (pts.get(k), pts.get((k + 1) % n_seg)) else {
                    excl_flags.push(true);
                    continue;
                };
                let (mx, my) = (0.5 * (pa.0 + pb.0), 0.5 * (pa.1 + pb.1));
                excl_flags.push(near_excl(mx, my, 3.5, &excl_items));
            }
            let rot = excl_flags
                .iter()
                .position(|&f| f)
                .map_or(0, |k| (k + 1) % n_seg);

            let mut runs: Vec<Vec<(f64, f64)>> = Vec::new();
            let mut cur_run: Vec<(f64, f64)> = Vec::new();
            for step in 0..n_seg {
                let k = (rot + step) % n_seg;
                if !excl_flags.get(k).copied().unwrap_or(true)
                    && let (Some(&pa), Some(&pb)) = (pts.get(k), pts.get((k + 1) % n_seg))
                {
                    if cur_run.is_empty() {
                        cur_run = vec![pa, pb];
                    } else {
                        cur_run.push(pb);
                    }
                } else if !cur_run.is_empty() {
                    runs.push(std::mem::take(&mut cur_run));
                }
            }
            if !cur_run.is_empty() {
                runs.push(cur_run);
            }

            for run in runs {
                if polyline_length_enu(&run) < 12.0 {
                    continue;
                }
                markings_line.push(SurfaceMarkingLineFeature {
                    kind: "taxiway_edge".to_owned(),
                    icao: icao.clone(),
                    freq: String::new(),
                    on_runway: 0,
                    chart_only: 0,
                    lines: vec![
                        run.iter()
                            .map(|&(x, y)| enu_to_ll(x, y, ref_lat, ref_lon))
                            .collect(),
                    ],
                });
                emit_stripes_along_edge(
                    icao,
                    &run,
                    &twy_ext_enu,
                    &excl_items,
                    ref_lat,
                    ref_lon,
                    special_feats,
                );
            }
        }
    }
}

fn emit_stripes_along_edge(
    icao: &str,
    run: &[(f64, f64)],
    twy_ext_enu: &[IndexedEnuRing],
    excl_items: &[IndexedEnuRing],
    ref_lat: f64,
    ref_lon: f64,
    special_feats: &mut Vec<SurfaceSpecialFeature>,
) {
    struct SegMeta {
        a0: f64,
        a1: f64,
        pa: (f64, f64),
        tx: f64,
        ty: f64,
        nx: f64,
        ny: f64,
    }
    let in_twy = |x: f64, y: f64| -> bool {
        twy_ext_enu.iter().any(|((x0, x1, y0, y1), ring)| {
            *x0 <= x && x <= *x1 && *y0 <= y && y <= *y1 && point_in_poly(x, y, ring)
        })
    };

    let mut seg_meta = Vec::new();
    let mut acc = 0.0;
    for pair in run.windows(2) {
        let [pa, pb] = pair else { continue };
        let sl = (pb.0 - pa.0).hypot(pb.1 - pa.1);
        if sl < 0.2 {
            continue;
        }
        let (tx, ty) = ((pb.0 - pa.0) / sl, (pb.1 - pa.1) / sl);
        let (nlx, nly) = (-ty, tx);
        let (mx, my) = (0.5 * (pa.0 + pb.0), 0.5 * (pa.1 + pb.1));
        let (nx, ny) = if in_twy(mx + nlx * 1.1, my + nly * 1.1) {
            (-nlx, -nly)
        } else {
            (nlx, nly)
        };
        seg_meta.push(SegMeta {
            a0: acc,
            a1: acc + sl,
            pa: *pa,
            tx,
            ty,
            nx,
            ny,
        });
        acc += sl;
    }
    if seg_meta.is_empty() {
        return;
    }

    let mut s_cur = 7.0;
    while s_cur <= acc - 5.0 {
        let Some((idx_s, seg)) = seg_meta
            .iter()
            .enumerate()
            .find(|(_, s)| s.a0 <= s_cur && s_cur <= s.a1)
        else {
            break;
        };
        let curved = seg_meta.get(idx_s + 1).is_some_and(|nxt| {
            let dot = (seg.tx * nxt.tx + seg.ty * nxt.ty).clamp(-1.0, 1.0);
            dot < 0.978
        });
        let ds = s_cur - seg.a0;
        let (px, py) = (seg.pa.0 + seg.tx * ds, seg.pa.1 + seg.ty * ds);
        if !near_excl(px + seg.nx * 1.6, py + seg.ny * 1.6, 1.5, excl_items)
            && !in_twy(px + seg.nx * 2.8, py + seg.ny * 2.8)
        {
            let hw = 0.455;
            let (d_in, d_out) = (0.25, 2.35);
            let q = [
                (
                    px - seg.tx * hw + seg.nx * d_in,
                    py - seg.ty * hw + seg.ny * d_in,
                ),
                (
                    px + seg.tx * hw + seg.nx * d_in,
                    py + seg.ty * hw + seg.ny * d_in,
                ),
                (
                    px + seg.tx * hw + seg.nx * d_out,
                    py + seg.ty * hw + seg.ny * d_out,
                ),
                (
                    px - seg.tx * hw + seg.nx * d_out,
                    py - seg.ty * hw + seg.ny * d_out,
                ),
            ];
            special_feats.push(SurfaceSpecialFeature {
                kind: "taxiway_shoulder_stripe".to_owned(),
                icao: icao.to_owned(),
                label: String::new(),
                cs_text: String::new(),
                chart_only: 0,
                polys: vec![rect_to_surface_poly(&q, ref_lat, ref_lon)],
            });
        }
        s_cur += if curved { 15.2 } else { 30.5 };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bilateral_sphps_emits_equal_height_left_and_right_boxes() {
        let anchor = SphpsAnchor {
            bx: 0.0,
            by: 0.0,
            tx: 0.0,
            ty: 1.0,
            left_d: 12.0,
            right_d: 12.0,
            rwy_lbl: "4L-22R",
            icao: "KEWR",
            ref_lat: 40.69,
            ref_lon: -74.17,
        };
        let mut placed = Vec::new();
        let mut special = Vec::new();
        emit_ground_sphps(&anchor, &[], &mut placed, &mut special);
        let bgs: Vec<_> = special.iter().filter(|f| f.kind == "sphps_bg").collect();
        assert_eq!(bgs.len(), 2, "wide taxiway must produce bilateral SPHPS");
        let lats0: Vec<f64> = bgs[0].polys[0].exterior.iter().map(|p| p[1]).collect();
        let lats1: Vec<f64> = bgs[1].polys[0].exterior.iter().map(|p| p[1]).collect();
        let h0 = lats0.iter().copied().fold(f64::NEG_INFINITY, f64::max)
            - lats0.iter().copied().fold(f64::INFINITY, f64::min);
        let h1 = lats1.iter().copied().fold(f64::NEG_INFINITY, f64::max)
            - lats1.iter().copied().fold(f64::INFINITY, f64::min);
        assert!((h0 - h1).abs() < 1e-6);
    }
}
