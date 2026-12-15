//! 2D local ENU geometry, clipping, filleting, and `i_overlay` pavement seam dissolution.

use std::collections::BTreeMap;
use std::f64::consts::PI;

use i_overlay::core::fill_rule::FillRule;
use i_overlay::core::overlay_rule::OverlayRule;
use i_overlay::float::overlay::FloatOverlay;
use i_overlay::mesh::float::outline::offset::OutlineOffset;
use i_overlay::mesh::float::style::{LineJoin, OutlineStyle};

use super::types::{SurfacePavementFeature, SurfacePolygonGeom};

const EARTH_R_M: f64 = 6_378_137.0;
const SHOULDER_BUFFER_DEG: f64 = 0.000042;

/// Projected NASR runway centerline axis in local ENU metres.
#[derive(Clone, Debug)]
pub struct RunwayAxisEnu {
    /// Runway identifier.
    pub name: String,
    /// First threshold ENU coordinate `(x, y)`.
    pub p1: (f64, f64),
    /// Opposite threshold ENU coordinate `(x, y)`.
    pub p2: (f64, f64),
    /// Unit vector from `p1` toward `p2`.
    pub ux: f64,
    /// Unit vector Y component from `p1` toward `p2`.
    pub uy: f64,
    /// Centerline length in metres.
    pub len: f64,
    /// Runway width in metres (`>= 22.0`).
    pub w: f64,
    /// Uppercase first threshold designator (e.g. `"04L"`).
    pub end1: String,
    /// Uppercase opposite threshold designator (e.g. `"22R"`).
    pub end2: String,
    /// Displaced threshold distance at `end1` in metres.
    pub disp1_m: f64,
    /// Displaced threshold distance at `end2` in metres.
    pub disp2_m: f64,
}

/// Converts `(lat_deg, lon_deg)` to tangent-plane ENU `(x_m, y_m)` about `(ref_lat, ref_lon)`.
pub fn ll_to_enu(lat: f64, lon: f64, ref_lat: f64, ref_lon: f64) -> (f64, f64) {
    let cos_lat = ref_lat.to_radians().cos();
    let x = (lon - ref_lon).to_radians() * EARTH_R_M * cos_lat;
    let y = (lat - ref_lat).to_radians() * EARTH_R_M;
    (x, y)
}

/// Converts ENU `(x_m, y_m)` back to WGS-84 `[lon_deg, lat_deg]` rounded to 7 decimals.
pub fn enu_to_ll(x: f64, y: f64, ref_lat: f64, ref_lon: f64) -> [f64; 2] {
    let cos_lat = ref_lat.to_radians().cos().max(0.1);
    let lon = ref_lon + (x / (EARTH_R_M * cos_lat)).to_degrees();
    let lat = ref_lat + (y / EARTH_R_M).to_degrees();
    [round7(lon), round7(lat)]
}

#[inline]
pub(crate) fn round7(v: f64) -> f64 {
    (v * 1e7).round() / 1e7
}

/// Computes signed 2D shoelace area of a contour `pts` (open or closed).
pub fn poly_area_2d(pts: &[(f64, f64)]) -> f64 {
    let n = pts.len();
    if n < 3 {
        return 0.0;
    }
    let mut s = 0.0;
    let mut prev = pts.last().copied().unwrap_or((0.0, 0.0));
    for &cur in pts {
        s += prev.0 * cur.1 - cur.0 * prev.1;
        prev = cur;
    }
    0.5 * s
}

/// Computes total Euclidean length of an ENU polyline.
pub fn polyline_length_enu(pts: &[(f64, f64)]) -> f64 {
    pts.windows(2)
        .map(|w| match w {
            [a, b] => (b.0 - a.0).hypot(b.1 - a.1),
            _ => 0.0,
        })
        .sum()
}

/// Axis-aligned bounding box `(minx, maxx, miny, maxy)` of `ring`.
pub fn bbox_of_ring(ring: &[(f64, f64)]) -> (f64, f64, f64, f64) {
    let (mut x0, mut x1, mut y0, mut y1) = (
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
    );
    for &(x, y) in ring {
        x0 = x0.min(x);
        x1 = x1.max(x);
        y0 = y0.min(y);
        y1 = y1.max(y);
    }
    (x0, x1, y0, y1)
}

/// Point-in-polygon ray casting test over `ring`.
pub fn point_in_poly(x: f64, y: f64, ring: &[(f64, f64)]) -> bool {
    if ring.len() < 3 {
        return false;
    }
    let mut inside = false;
    let mut j_pt = ring.last().copied().unwrap_or((0.0, 0.0));
    for &i_pt in ring {
        let (xi, yi) = i_pt;
        let (xj, yj) = j_pt;
        if (yi > y) != (yj > y) {
            let denom = if (yj - yi).abs() < 1e-12 {
                1e-12
            } else {
                yj - yi
            };
            if x < (xj - xi) * (y - yi) / denom + xi {
                inside = !inside;
            }
        }
        j_pt = i_pt;
    }
    inside
}

/// Tests whether `(x, y)` lies inside any polygon ring of `polys`.
pub fn point_in_any_poly(x: f64, y: f64, polys: &[Vec<(f64, f64)>]) -> bool {
    polys.iter().any(|ring| point_in_poly(x, y, ring))
}

/// Axis-aligned bounding box `(minx, maxx, miny, maxy)` paired with an ENU polygon ring.
pub type IndexedEnuRing = ((f64, f64, f64, f64), Vec<(f64, f64)>);

/// Outputs of seam-dissolved pavement & outer shoulder generation.
pub type DissolvedPavementOutput = (
    Vec<SurfacePavementFeature>,
    BTreeMap<String, Vec<SurfacePolygonGeom>>,
    BTreeMap<String, Vec<Vec<[f64; 2]>>>,
);

/// Tests whether `(x, y)` lies inside or within `margin` of any bbox+ring item.
pub fn near_excl(x: f64, y: f64, margin: f64, items: &[IndexedEnuRing]) -> bool {
    let m2 = margin * margin;
    for ((x0, x1, y0, y1), ring) in items {
        if x < x0 - margin || x > x1 + margin || y < y0 - margin || y > y1 + margin {
            continue;
        }
        if point_in_poly(x, y, ring) {
            return true;
        }
        for pair in ring.windows(2) {
            if let [a, b] = pair {
                let (dx, dy) = (b.0 - a.0, b.1 - a.1);
                let l2 = dx * dx + dy * dy;
                let t = if l2 < 1e-9 {
                    0.0
                } else {
                    (((x - a.0) * dx + (y - a.1) * dy) / l2).clamp(0.0, 1.0)
                };
                let d2 = (x - (a.0 + t * dx)).powi(2) + (y - (a.1 + t * dy)).powi(2);
                if d2 <= m2 {
                    return true;
                }
            }
        }
    }
    false
}

/// Rounds sharp polyline corners (> `min_turn_deg`) with tangent circular arcs in ENU metres.
pub fn fillet_polyline_enu(
    pts: &[(f64, f64)],
    radius_m: f64,
    min_turn_deg: f64,
    arc_steps: usize,
) -> Vec<(f64, f64)> {
    let Some(&first) = pts.first() else {
        return Vec::new();
    };
    if pts.len() < 3 {
        return pts.to_vec();
    }
    let min_turn_rad = min_turn_deg.to_radians();
    let mut out = vec![first];
    for w in pts.windows(3) {
        let [a, b, c] = w else { continue };
        let d_in = (b.0 - a.0).hypot(b.1 - a.1);
        let d_out = (c.0 - b.0).hypot(c.1 - b.1);
        if d_in < 1.2 || d_out < 1.2 {
            out.push(*b);
            continue;
        }
        let (ux_in, uy_in) = ((b.0 - a.0) / d_in, (b.1 - a.1) / d_in);
        let (ux_out, uy_out) = ((c.0 - b.0) / d_out, (c.1 - b.1) / d_out);
        let dot = (ux_in * ux_out + uy_in * uy_out).clamp(-1.0, 1.0);
        let theta = dot.acos();
        if theta < min_turn_rad || theta > PI - 0.08 {
            out.push(*b);
            continue;
        }
        let tan_half = (0.5 * theta).tan();
        let trim = (radius_m * tan_half).min(0.42 * d_in).min(0.42 * d_out);
        if trim < 0.8 || tan_half < 1e-4 {
            out.push(*b);
            continue;
        }
        let r_eff = trim / tan_half;
        let (t1x, t1y) = (b.0 - ux_in * trim, b.1 - uy_in * trim);
        let (t2x, t2y) = (b.0 + ux_out * trim, b.1 + uy_out * trim);
        let cross = ux_in * uy_out - uy_in * ux_out;
        let sgn = if cross > 0.0 { 1.0 } else { -1.0 };
        let ox = t1x + (-sgn * uy_in) * r_eff;
        let oy = t1y + (sgn * ux_in) * r_eff;
        let a1 = (t1y - oy).atan2(t1x - ox);
        out.push((t1x, t1y));
        for k in 1..arc_steps {
            let ang = a1 + sgn * theta * (k as f64 / arc_steps as f64);
            out.push((ox + r_eff * ang.cos(), oy + r_eff * ang.sin()));
        }
        out.push((t2x, t2y));
    }
    if let Some(&last) = pts.last() {
        out.push(last);
    }
    out
}

/// Regular `steps`-gon approximating a circle around `(cx, cy)` with radius `radius_m`.
pub fn circle_poly_enu(cx: f64, cy: f64, radius_m: f64, steps: usize) -> Vec<(f64, f64)> {
    (0..steps)
        .map(|k| {
            let ang = 2.0 * PI * (k as f64) / (steps as f64);
            (cx + radius_m * ang.cos(), cy + radius_m * ang.sin())
        })
        .collect()
}

/// Sutherland-Hodgman polygon clip against axis-aligned `[x0, x1] x [y0, y1]`.
pub fn clip_poly_rect_2d(
    poly: &[(f64, f64)],
    x0: f64,
    x1: f64,
    y0: f64,
    y1: f64,
) -> Vec<(f64, f64)> {
    let mut pts = poly.to_vec();
    pts = clip_edge(&pts, |p| p.0 >= x0, |a, b| ix_x(x0, a, b));
    pts = clip_edge(&pts, |p| p.0 <= x1, |a, b| ix_x(x1, a, b));
    pts = clip_edge(&pts, |p| p.1 >= y0, |a, b| ix_y(y0, a, b));
    pts = clip_edge(&pts, |p| p.1 <= y1, |a, b| ix_y(y1, a, b));
    pts
}

fn clip_edge(
    pts: &[(f64, f64)],
    inside: impl Fn((f64, f64)) -> bool,
    intersect: impl Fn((f64, f64), (f64, f64)) -> (f64, f64),
) -> Vec<(f64, f64)> {
    let Some(&last) = pts.last() else {
        return Vec::new();
    };
    let mut res = Vec::with_capacity(pts.len());
    let mut prev = last;
    let mut prev_in = inside(prev);
    for &cur in pts {
        let cur_in = inside(cur);
        if cur_in {
            if !prev_in {
                res.push(intersect(prev, cur));
            }
            res.push(cur);
        } else if prev_in {
            res.push(intersect(prev, cur));
        }
        prev = cur;
        prev_in = cur_in;
    }
    res
}

fn ix_x(x_val: f64, a: (f64, f64), b: (f64, f64)) -> (f64, f64) {
    let dx = b.0 - a.0;
    let t = if dx.abs() < 1e-9 {
        0.0
    } else {
        (x_val - a.0) / dx
    };
    (x_val, a.1 + t * (b.1 - a.1))
}

fn ix_y(y_val: f64, a: (f64, f64), b: (f64, f64)) -> (f64, f64) {
    let dy = b.1 - a.1;
    let t = if dy.abs() < 1e-9 {
        0.0
    } else {
        (y_val - a.1) / dy
    };
    (a.0 + t * (b.0 - a.0), y_val)
}

/// Builds an oriented ENU rectangle around `(cx, cy)` aligned with unit vector `(ux, uy)`.
pub fn oriented_rect_enu(
    cx: f64,
    cy: f64,
    ux: f64,
    uy: f64,
    half_len: f64,
    half_wid: f64,
) -> Vec<(f64, f64)> {
    let (nx, ny) = (-uy, ux);
    vec![
        (
            cx - ux * half_len - nx * half_wid,
            cy - uy * half_len - ny * half_wid,
        ),
        (
            cx + ux * half_len - nx * half_wid,
            cy + uy * half_len - ny * half_wid,
        ),
        (
            cx + ux * half_len + nx * half_wid,
            cy + uy * half_len + ny * half_wid,
        ),
        (
            cx - ux * half_len + nx * half_wid,
            cy - uy * half_len + ny * half_wid,
        ),
    ]
}

/// Converts an open ENU contour into a closed WGS-84 `[SurfacePolygonGeom]`.
pub fn rect_to_surface_poly(
    pts_enu: &[(f64, f64)],
    ref_lat: f64,
    ref_lon: f64,
) -> SurfacePolygonGeom {
    let mut exterior: Vec<[f64; 2]> = pts_enu
        .iter()
        .map(|&(x, y)| enu_to_ll(x, y, ref_lat, ref_lon))
        .collect();
    if let Some(&first) = exterior.first() {
        exterior.push(first);
    }
    SurfacePolygonGeom {
        exterior,
        interiors: Vec::new(),
    }
}

/// Finds a guaranteed interior `(x, y)` point inside `ring` excluding `holes`.
pub fn poly_interior_point(ring: &[(f64, f64)], holes: &[Vec<(f64, f64)>]) -> Option<(f64, f64)> {
    let n = ring.len();
    if n < 3 {
        return None;
    }
    let inside =
        |x: f64, y: f64| point_in_poly(x, y, ring) && !holes.iter().any(|h| point_in_poly(x, y, h));

    let mut cx = ring.iter().map(|p| p.0).sum::<f64>() / (n as f64);
    let mut cy = ring.iter().map(|p| p.1).sum::<f64>() / (n as f64);
    let (mut area2, mut sx, mut sy) = (0.0, 0.0, 0.0);
    let mut prev = ring.last().copied()?;
    for &cur in ring {
        let cross = prev.0 * cur.1 - cur.0 * prev.1;
        area2 += cross;
        sx += (prev.0 + cur.0) * cross;
        sy += (prev.1 + cur.1) * cross;
        prev = cur;
    }
    if area2.abs() > 1e-6 {
        cx = sx / (3.0 * area2);
        cy = sy / (3.0 * area2);
    }
    if inside(cx, cy) {
        return Some((cx, cy));
    }

    let (mut y_min, mut y_max) = (f64::INFINITY, f64::NEG_INFINITY);
    for &(_, y) in ring {
        y_min = y_min.min(y);
        y_max = y_max.max(y);
    }
    let mut best = None;
    let mut best_span = -1.0;
    for k in 1..10 {
        let sy_k = y_min + (y_max - y_min) * (f64::from(k) / 10.0);
        let mut xs = Vec::new();
        for poly in std::iter::once(ring).chain(holes.iter().map(Vec::as_slice)) {
            let Some(&last_p) = poly.last() else { continue };
            let mut p0 = last_p;
            for &p1 in poly {
                if (p0.1 <= sy_k && sy_k < p1.1) || (p1.1 <= sy_k && sy_k < p0.1) {
                    xs.push(p0.0 + (sy_k - p0.1) * (p1.0 - p0.0) / (p1.1 - p0.1));
                }
                p0 = p1;
            }
        }
        xs.sort_by(f64::total_cmp);
        for &[x0, x1] in xs.as_chunks::<2>().0 {
            let span = x1 - x0;
            let xm = 0.5 * (x0 + x1);
            if span > best_span && inside(xm, sy_k) {
                best_span = span;
                best = Some((xm, sy_k));
            }
        }
    }
    best
}

/// Laterally offsets an ENU polyline by `offset_m` with clamped miters.
pub fn offset_polyline(pts: &[(f64, f64)], offset_m: f64) -> Vec<(f64, f64)> {
    let n = pts.len();
    let mut out = Vec::with_capacity(n);
    for (i, &(px, py)) in pts.iter().enumerate() {
        let (mut n0x, mut n0y, mut has0) = (0.0, 0.0, false);
        let (mut n1x, mut n1y, mut has1) = (0.0, 0.0, false);
        if i > 0
            && let Some(&(ax, ay)) = pts.get(i - 1)
        {
            let (dx, dy) = (px - ax, py - ay);
            let len = dx.hypot(dy);
            if len > 1e-4 {
                (n0x, n0y, has0) = (-dy / len, dx / len, true);
            }
        }
        if i + 1 < n
            && let Some(&(bx, by)) = pts.get(i + 1)
        {
            let (dx, dy) = (bx - px, by - py);
            let len = dx.hypot(dy);
            if len > 1e-4 {
                (n1x, n1y, has1) = (-dy / len, dx / len, true);
            }
        }
        let nx_acc = if has0 { n0x } else { 0.0 } + if has1 { n1x } else { 0.0 };
        let ny_acc = if has0 { n0y } else { 0.0 } + if has1 { n1y } else { 0.0 };
        let n_len = nx_acc.hypot(ny_acc);
        if n_len < 1e-6 {
            out.push((px, py));
        } else {
            let (ux, uy) = (nx_acc / n_len, ny_acc / n_len);
            let miter = if has0 && has1 {
                let dot = (ux * n0x + uy * n0y).max(0.55);
                (1.0 / dot).min(1.65)
            } else {
                1.0
            };
            out.push((px + ux * offset_m * miter, py + uy * offset_m * miter));
        }
    }
    out
}

/// Samples dashed WGS-84 strokes offset laterally along `pts`.
pub fn sample_dashed_lines_along(
    pts: &[(f64, f64)],
    offset_m: f64,
    dash_m: f64,
    gap_m: f64,
    ref_lat: f64,
    ref_lon: f64,
) -> Vec<Vec<[f64; 2]>> {
    let shifted_buf;
    let shifted: &[(f64, f64)] = if offset_m.abs() > 1e-4 {
        shifted_buf = offset_polyline(pts, offset_m);
        &shifted_buf
    } else {
        pts
    };
    if shifted.len() < 2 {
        return Vec::new();
    }
    let mut cum = Vec::with_capacity(shifted.len());
    cum.push(0.0);
    for pair in shifted.windows(2) {
        if let [a, b] = pair {
            let prev = cum.last().copied().unwrap_or(0.0);
            cum.push(prev + (b.0 - a.0).hypot(b.1 - a.1));
        }
    }
    let total = cum.last().copied().unwrap_or(0.0);
    if total < 0.8 {
        return Vec::new();
    }

    let interp = |s_raw: f64| -> (f64, f64) {
        let s = s_raw.clamp(0.0, total);
        for idx in 0..shifted.len().saturating_sub(1) {
            let c0 = cum.get(idx).copied().unwrap_or(0.0);
            let c1 = cum.get(idx + 1).copied().unwrap_or(total);
            if s <= c1 || idx + 2 == shifted.len() {
                let span = (c1 - c0).max(1e-6);
                let t = (s - c0) / span;
                let a = shifted.get(idx).copied().unwrap_or((0.0, 0.0));
                let b = shifted.get(idx + 1).copied().unwrap_or(a);
                return (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
            }
        }
        shifted.last().copied().unwrap_or((0.0, 0.0))
    };

    let mut strokes = Vec::new();
    let mut pos = if total > 2.5 { 0.25 } else { 0.0 };
    let step = dash_m + gap_m;
    while pos + 0.35 <= total {
        let s0 = pos;
        let s1 = (pos + dash_m).min(total);
        if s1 - s0 >= 0.4 {
            let mut sub = vec![interp(s0)];
            for idx in 1..shifted.len().saturating_sub(1) {
                let ci = cum.get(idx).copied().unwrap_or(0.0);
                if s0 < ci
                    && ci < s1
                    && let Some(&p) = shifted.get(idx)
                {
                    sub.push(p);
                }
            }
            sub.push(interp(s1));
            strokes.push(
                sub.into_iter()
                    .map(|(x, y)| enu_to_ll(x, y, ref_lat, ref_lon))
                    .collect(),
            );
        }
        pos += step;
    }
    strokes
}

/// Inserts intermediate vertices along segments longer than `max_step_m`.
pub fn densify_polyline_enu(pts: &[(f64, f64)], max_step_m: f64) -> Vec<(f64, f64)> {
    let Some(&first) = pts.first() else {
        return Vec::new();
    };
    if pts.len() < 2 {
        return pts.to_vec();
    }
    let mut out = vec![first];
    for pair in pts.windows(2) {
        let [a, b] = pair else { continue };
        let d = (b.0 - a.0).hypot(b.1 - a.1);
        if d > max_step_m {
            let steps = (d / max_step_m).ceil() as usize;
            for k in 1..steps {
                let t = k as f64 / steps as f64;
                out.push((a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t));
            }
        }
        out.push(*b);
    }
    out
}

/// Traces `max_len_m` along `pts` starting at `start_idx` in direction `step_dir` (`-1` or `+1`).
pub fn extract_subpolyline(
    pts: &[(f64, f64)],
    start_idx: usize,
    step_dir: isize,
    max_len_m: f64,
) -> Vec<(f64, f64)> {
    let Some(&start_pt) = pts.get(start_idx) else {
        return Vec::new();
    };
    let mut out = vec![start_pt];
    let mut acc = 0.0;
    let mut idx = start_idx as isize;
    while let Some(nxt_u) = usize::try_from(idx + step_dir).ok()
        && let Some(&nxt) = pts.get(nxt_u)
        && let Some(&cur) = pts.get(idx as usize)
    {
        let seg_d = (nxt.0 - cur.0).hypot(nxt.1 - cur.1);
        if seg_d < 1e-4 {
            idx += step_dir;
            continue;
        }
        if acc + seg_d >= max_len_m {
            let t = (max_len_m - acc) / seg_d;
            out.push((cur.0 + (nxt.0 - cur.0) * t, cur.1 + (nxt.1 - cur.1) * t));
            break;
        }
        out.push(nxt);
        acc += seg_d;
        idx += step_dir;
    }
    out
}

/// Returns `(x, y)` interpolated at `target_s` metres along `pts`.
pub fn sample_polyline_at(pts: &[(f64, f64)], target_s: f64) -> (f64, f64) {
    let Some(&first) = pts.first() else {
        return (0.0, 0.0);
    };
    if target_s <= 0.0 || pts.len() == 1 {
        return first;
    }
    let mut acc = 0.0;
    for pair in pts.windows(2) {
        let [a, b] = pair else { continue };
        let seg = (b.0 - a.0).hypot(b.1 - a.1);
        if acc + seg >= target_s && seg > 1e-6 {
            let frac = (target_s - acc) / seg;
            return (a.0 + (b.0 - a.0) * frac, a.1 + (b.1 - a.1) * frac);
        }
        acc += seg;
    }
    pts.last().copied().unwrap_or(first)
}

/// Line-segment intersection parameters `(t, u)` in `[0, 1]^2` if segments cross.
pub fn seg_intersect_params(
    p1: (f64, f64),
    p2: (f64, f64),
    p3: (f64, f64),
    p4: (f64, f64),
) -> Option<(f64, f64)> {
    let (dx1, dy1) = (p2.0 - p1.0, p2.1 - p1.1);
    let (dx2, dy2) = (p4.0 - p3.0, p4.1 - p3.1);
    let denom = dx1 * dy2 - dy1 * dx2;
    if denom.abs() < 1e-9 {
        return None;
    }
    let (dx3, dy3) = (p3.0 - p1.0, p3.1 - p1.1);
    let t = (dx3 * dy2 - dy3 * dx2) / denom;
    let u = (dx3 * dy1 - dy3 * dx1) / denom;
    if (0.0..=1.0).contains(&t) && (0.0..=1.0).contains(&u) {
        Some((t, u))
    } else {
        None
    }
}

/// Minimum Euclidean distance between closed segments `(a0, a1)` and `(b0, b1)`.
pub fn seg_to_seg_dist(a0: (f64, f64), a1: (f64, f64), b0: (f64, f64), b1: (f64, f64)) -> f64 {
    let pt_seg_d2 = |p: (f64, f64), s0: (f64, f64), s1: (f64, f64)| -> f64 {
        let (dx, dy) = (s1.0 - s0.0, s1.1 - s0.1);
        let l2 = dx * dx + dy * dy;
        let t = if l2 < 1e-9 {
            0.0
        } else {
            (((p.0 - s0.0) * dx + (p.1 - s0.1) * dy) / l2).clamp(0.0, 1.0)
        };
        (p.0 - (s0.0 + t * dx)).powi(2) + (p.1 - (s0.1 + t * dy)).powi(2)
    };
    let ccw = |p1: (f64, f64), p2: (f64, f64), p3: (f64, f64)| -> f64 {
        (p2.0 - p1.0) * (p3.1 - p1.1) - (p2.1 - p1.1) * (p3.0 - p1.0)
    };
    let (d1, d2, d3, d4) = (
        ccw(b0, b1, a0),
        ccw(b0, b1, a1),
        ccw(a0, a1, b0),
        ccw(a0, a1, b1),
    );
    if d1 * d2 <= 0.0 && d3 * d4 <= 0.0 && !(d1 == 0.0 && d2 == 0.0 && d3 == 0.0 && d4 == 0.0) {
        return 0.0;
    }
    pt_seg_d2(a0, b0, b1)
        .min(pt_seg_d2(a1, b0, b1))
        .min(pt_seg_d2(b0, a0, a1))
        .min(pt_seg_d2(b1, a0, a1))
        .sqrt()
}

/// Perpendicular distance from `(x, y)` to finite segment `ax.p1..ax.p2`.
pub fn point_to_axis_dist(x: f64, y: f64, ax: &RunwayAxisEnu) -> f64 {
    let (dx, dy) = (ax.p2.0 - ax.p1.0, ax.p2.1 - ax.p1.1);
    let l2 = dx * dx + dy * dy;
    if l2 < 1.0 {
        return 1e9;
    }
    let t = (((x - ax.p1.0) * dx + (y - ax.p1.1) * dy) / l2).clamp(0.0, 1.0);
    (x - (ax.p1.0 + dx * t)).hypot(y - (ax.p1.1 + dy * t))
}

/// Extends dead-end taxiway stubs stopping just outside a runway centerline.
pub fn extend_taxiway_runway_stubs_enu(
    pts: &[(f64, f64)],
    axes: &[RunwayAxisEnu],
) -> Vec<(f64, f64)> {
    if pts.len() < 2 || axes.is_empty() {
        return pts.to_vec();
    }
    let mut out = pts.to_vec();
    for is_start in [true, false] {
        let Some((p_tip, p_adj)) = (if is_start {
            out.first().zip(out.get(1))
        } else {
            out.last()
                .zip(out.len().checked_sub(2).and_then(|i| out.get(i)))
        }) else {
            continue;
        };
        let (vx, vy) = (p_tip.0 - p_adj.0, p_tip.1 - p_adj.1);
        let v_len = vx.hypot(vy);
        if v_len < 1.0 {
            continue;
        }
        let (ux, uy) = (vx / v_len, vy / v_len);
        let mut best_ext = None;
        let mut best_d = 1e9;
        for ax in axes {
            let (adx, ady) = (ax.p2.0 - ax.p1.0, ax.p2.1 - ax.p1.1);
            let al2 = adx * adx + ady * ady;
            if al2 < 1.0 {
                continue;
            }
            let t = ((p_tip.0 - ax.p1.0) * adx + (p_tip.1 - ax.p1.1) * ady) / al2;
            if !(0.01..=0.99).contains(&t) {
                continue;
            }
            let (px, py) = (ax.p1.0 + adx * t, ax.p1.1 + ady * t);
            let d_cen = (px - p_tip.0).hypot(py - p_tip.1);
            if d_cen > ax.w * 0.5 - 2.0 && d_cen <= ax.w * 0.5 + 32.0 {
                let fwd_dot = ((px - p_tip.0) * ux + (py - p_tip.1) * uy) / d_cen.max(1e-6);
                if fwd_dot > 0.35 && d_cen < best_d {
                    best_d = d_cen;
                    best_ext = Some((px, py));
                }
            }
        }
        if let Some(ext) = best_ext {
            if is_start {
                out.insert(0, ext);
            } else {
                out.push(ext);
            }
        }
    }
    out
}

/// Clips `pts` strictly inside `polys`, preserving sub-runs.
pub fn clip_polyline_inside_polys(
    pts: &[(f64, f64)],
    polys: &[Vec<(f64, f64)>],
) -> Vec<Vec<(f64, f64)>> {
    if polys.is_empty() || pts.len() < 2 {
        return vec![pts.to_vec()];
    }
    let bboxes: Vec<_> = polys
        .iter()
        .map(|r| (bbox_of_ring(r), r.as_slice()))
        .collect();
    let inside_any = |x: f64, y: f64| -> bool {
        bboxes.iter().any(|((x0, x1, y0, y1), r)| {
            *x0 <= x && x <= *x1 && *y0 <= y && y <= *y1 && point_in_poly(x, y, r)
        })
    };

    let mut runs: Vec<Vec<(f64, f64)>> = Vec::new();
    let mut cur: Vec<(f64, f64)> = Vec::new();
    for pair in pts.windows(2) {
        let [a, b] = pair else { continue };
        let mut ts = vec![0.0_f64, 1.0_f64];
        let (sx0, sx1) = (a.0.min(b.0), a.0.max(b.0));
        let (sy0, sy1) = (a.1.min(b.1), a.1.max(b.1));
        for ((x0, x1, y0, y1), ring) in &bboxes {
            if sx1 < *x0 || sx0 > *x1 || sy1 < *y0 || sy0 > *y1 {
                continue;
            }
            for j in 0..ring.len() {
                if let (Some(&p3), Some(&p4)) = (ring.get(j), ring.get((j + 1) % ring.len()))
                    && let Some((t, _)) = seg_intersect_params(*a, *b, p3, p4)
                {
                    ts.push(t);
                }
            }
        }
        ts.sort_by(f64::total_cmp);
        for tw in ts.windows(2) {
            let [t0, t1] = tw else { continue };
            if t1 - t0 < 1e-4 {
                continue;
            }
            let tm = 0.5 * (t0 + t1);
            let mx = a.0 + (b.0 - a.0) * tm;
            let my = a.1 + (b.1 - a.1) * tm;
            if inside_any(mx, my) {
                let p0 = (a.0 + (b.0 - a.0) * t0, a.1 + (b.1 - a.1) * t0);
                let p1 = (a.0 + (b.0 - a.0) * t1, a.1 + (b.1 - a.1) * t1);
                let gap = cur
                    .last()
                    .is_none_or(|c| (c.0 - p0.0).hypot(c.1 - p0.1) > 1.5);
                if gap {
                    if cur.len() >= 2 {
                        runs.push(std::mem::take(&mut cur));
                    }
                    cur = vec![p0, p1];
                } else {
                    cur.push(p1);
                }
            } else {
                if cur.len() >= 2 {
                    runs.push(std::mem::take(&mut cur));
                } else {
                    cur.clear();
                }
            }
        }
    }
    if cur.len() >= 2 {
        runs.push(cur);
    }
    runs
}

/// Suppresses straight-through runway-crossing taxiway centerlines while keeping curved lead-on/off.
pub fn clip_runway_crossings_enu(
    pts: &[(f64, f64)],
    axes: &[RunwayAxisEnu],
) -> Vec<Vec<(f64, f64)>> {
    if pts.len() < 2 {
        return Vec::new();
    }
    if axes.is_empty() {
        return vec![pts.to_vec()];
    }
    let mut runs = vec![pts.to_vec()];
    for ax in axes {
        let mut next = Vec::new();
        for r in runs {
            next.extend(clip_single_runway_crossing(&r, ax));
        }
        runs = next;
        if runs.is_empty() {
            break;
        }
    }
    runs
}

fn clip_single_runway_crossing(pts: &[(f64, f64)], ax: &RunwayAxisEnu) -> Vec<Vec<(f64, f64)>> {
    if pts.len() < 2 {
        return Vec::new();
    }
    let (p1x, p1y) = ax.p1;
    let (ux, uy) = (ax.ux, ax.uy);
    let rlen = ax.len;
    let hw = ax.w * 0.5;
    let to_st = |px: f64, py: f64| -> (f64, f64) {
        let (dx, dy) = (px - p1x, py - p1y);
        (dx * ux + dy * uy, -dx * uy + dy * ux)
    };

    type CrossingPiece = (bool, Vec<(f64, f64)>, Vec<(f64, f64)>);
    let mut pieces: Vec<CrossingPiece> = Vec::new();
    for pair in pts.windows(2) {
        let [a, b] = pair else { continue };
        if (b.0 - a.0).hypot(b.1 - a.1) < 1e-6 {
            continue;
        }
        let (sa, ta) = to_st(a.0, a.1);
        let (sb, tb) = to_st(b.0, b.1);
        let (ds, dt) = (sb - sa, tb - ta);
        let (mut u0, mut u1, mut intersects) = (0.0_f64, 1.0_f64, true);
        for (pv, qv) in [(-ds, sa), (ds, rlen - sa), (-dt, ta + hw), (dt, hw - ta)] {
            if pv.abs() < 1e-12 {
                if qv < 0.0 {
                    intersects = false;
                    break;
                }
            } else {
                let rv = qv / pv;
                if pv < 0.0 {
                    if rv > u1 {
                        intersects = false;
                        break;
                    }
                    u0 = u0.max(rv);
                } else {
                    if rv < u0 {
                        intersects = false;
                        break;
                    }
                    u1 = u1.min(rv);
                }
            }
        }
        let mut splits = Vec::new();
        if !intersects || u1 - u0 <= 1e-6 {
            splits.push((0.0, 1.0, false));
        } else {
            if u0 > 1e-6 {
                splits.push((0.0, u0, false));
            }
            splits.push((u0, u1, true));
            if u1 < 1.0 - 1e-6 {
                splits.push((u1, 1.0, false));
            }
        }
        for (ua, ub, is_in) in splits {
            let qa = if ua <= 0.0 {
                *a
            } else {
                (a.0 + ua * (b.0 - a.0), a.1 + ua * (b.1 - a.1))
            };
            let qb = if ub >= 1.0 {
                *b
            } else {
                (a.0 + ub * (b.0 - a.0), a.1 + ub * (b.1 - a.1))
            };
            if (qb.0 - qa.0).hypot(qb.1 - qa.1) < 1e-5 {
                continue;
            }
            let (sta, stb) = (to_st(qa.0, qa.1), to_st(qb.0, qb.1));
            if let Some(last) = pieces.last_mut()
                && last.0 == is_in
                && last
                    .1
                    .last()
                    .is_some_and(|p| (p.0 - qa.0).hypot(p.1 - qa.1) < 0.05)
            {
                last.1.push(qb);
                last.2.push(stb);
            } else {
                pieces.push((is_in, vec![qa, qb], vec![sta, stb]));
            }
        }
    }

    let mut kept = Vec::new();
    for (idx, (is_in, run_pts, run_st)) in pieces.iter().enumerate() {
        if !*is_in {
            kept.push(run_pts.clone());
            continue;
        }
        let has_prev = idx > 0 && pieces.get(idx - 1).is_some_and(|p| !p.0);
        let has_next = pieces.get(idx + 1).is_some_and(|p| !p.0);
        let t_start = run_st.first().map_or(0.0, |p| p.1);
        let t_end = run_st.last().map_or(0.0, |p| p.1);
        let mut angs = Vec::new();
        for pair in run_pts.windows(2) {
            if let [p0, p1] = pair {
                let (sdx, sdy) = (p1.0 - p0.0, p1.1 - p0.1);
                let sl = sdx.hypot(sdy);
                if sl >= 0.5 {
                    let dot = (((sdx / sl) * ux + (sdy / sl) * uy).abs()).min(1.0);
                    angs.push(dot.acos().to_degrees());
                }
            }
        }
        if angs.is_empty()
            && let (Some(&p0), Some(&p1)) = (run_pts.first(), run_pts.last())
        {
            let (sdx, sdy) = (p1.0 - p0.0, p1.1 - p0.1);
            let sl = sdx.hypot(sdy);
            if sl >= 0.2 {
                let dot = (((sdx / sl) * ux + (sdy / sl) * uy).abs()).min(1.0);
                angs.push(dot.acos().to_degrees());
            }
        }
        let min_ang = angs.into_iter().fold(90.0_f64, f64::min);
        let drop = if has_prev && has_next {
            t_start * t_end < 0.0 || min_ang >= 45.0
        } else if has_prev != has_next {
            min_ang >= 45.0
        } else {
            min_ang >= 45.0
                || (t_start * t_end < 0.0 && t_start.abs() >= hw - 3.0 && t_end.abs() >= hw - 3.0)
        };
        if !drop {
            kept.push(run_pts.clone());
        }
    }

    let mut merged: Vec<Vec<(f64, f64)>> = Vec::new();
    for seg in kept {
        if seg.len() < 2 {
            continue;
        }
        if let Some(prev) = merged.last_mut()
            && prev
                .last()
                .zip(seg.first())
                .is_some_and(|(a, b)| (a.0 - b.0).hypot(a.1 - b.1) < 0.05)
        {
            prev.extend_from_slice(seg.get(1..).unwrap_or(&[]));
        } else {
            merged.push(seg);
        }
    }
    merged
}

/// Normalizes a raw runway pair identifier (`"04L/22R"` -> `"4L-22R"`).
pub fn normalize_rwy_label(raw: &str) -> String {
    let mut seen = Vec::new();
    for tok in raw.split([',', '/', ' ', '-']) {
        let up = tok.trim().to_ascii_uppercase();
        if up.is_empty() {
            continue;
        }
        let stripped = up.trim_start_matches('0');
        let clean = if stripped.is_empty() { "0" } else { stripped };
        if !seen.iter().any(|s| s == clean) {
            seen.push(clean.to_owned());
        }
    }
    match (seen.first(), seen.get(1)) {
        (Some(a), Some(b)) => format!("{a}-{b}"),
        (Some(a), None) => a.clone(),
        _ => "RWY".to_owned(),
    }
}

/// Shortens Overture `airport_gate` `ref` strings for compact map labels.
pub fn shorten_stand_label(raw: &str) -> String {
    let mut s = raw.trim().to_owned();
    while let (Some(l), Some(r)) = (s.find('('), s.find(')'))
        && r > l
    {
        s.replace_range(l..=r, "");
    }
    let s = s.trim();
    for prefix in [
        "Gate ",
        "Stand ",
        "Ramp ",
        "Pad ",
        "Spot ",
        "Bay ",
        "Cargo ",
        "Terminal ",
    ] {
        if let Some(tail) = s.strip_prefix(prefix) {
            let trimmed = tail.trim();
            if trimmed.len() <= 10 {
                return trimmed.to_owned();
            }
        }
    }
    s.chars().take(12).collect()
}

/// Checks whether an apron designator refers to a de-icing or holding bay.
pub fn is_deice_apron_name(name: &str) -> bool {
    let up = name.to_ascii_uppercase();
    up.contains("DE-IC")
        || up.contains("DEIC")
        || up.contains("HOLDING PAD")
        || up.contains("BALL PARK")
}

/// Dissolves seams per `(icao, kind)` in `raw_pavement` via `i_overlay`, appends dilated
/// `0.000042°` `"shoulder"` rings around dissolved taxiways, and returns both the dissolved
/// pavement list and `(by_icao_twy, by_icao_excl)` for edge/stripe emission.
pub fn dissolve_pavement_and_add_shoulders(
    raw_pavement: Vec<SurfacePavementFeature>,
) -> DissolvedPavementOutput {
    let mut grouped = BTreeMap::<(String, String), Vec<SurfacePolygonGeom>>::new();
    for feat in raw_pavement {
        grouped
            .entry((feat.icao, feat.kind))
            .or_default()
            .extend(feat.polys);
    }

    let mut dissolved = Vec::new();
    let mut by_icao_twy = BTreeMap::<String, Vec<SurfacePolygonGeom>>::new();
    let mut by_icao_excl = BTreeMap::<String, Vec<Vec<[f64; 2]>>>::new();

    for ((icao, kind), raw_polys) in grouped {
        let mut shapes: Vec<Vec<Vec<[f64; 2]>>> = Vec::new();
        for poly in raw_polys {
            if poly.exterior.len() < 3 {
                continue;
            }
            let ext = clean_oriented_ring(&poly.exterior, true);
            if ext.len() < 3 {
                continue;
            }
            let mut shape = Vec::with_capacity(1 + poly.interiors.len());
            shape.push(ext);
            for h in poly.interiors {
                let hc = clean_oriented_ring(&h, false);
                if hc.len() >= 3 {
                    shape.push(hc);
                }
            }
            shapes.push(shape);
        }
        if shapes.is_empty() {
            continue;
        }
        let empty: Vec<Vec<[f64; 2]>> = Vec::new();
        let unioned = FloatOverlay::with_subj_and_clip(&shapes, &empty)
            .overlay(OverlayRule::Subject, FillRule::NonZero);
        let polys_out = overlay_shapes_to_polys(&unioned);
        if polys_out.is_empty() {
            continue;
        }

        if kind == "taxiway" {
            by_icao_twy
                .entry(icao.clone())
                .or_default()
                .extend(polys_out.clone());
            let style = OutlineStyle::new(SHOULDER_BUFFER_DEG).line_join(LineJoin::Round(0.45));
            let shoulder_shapes = unioned.outline(&style);
            let shoulder_polys = overlay_shapes_to_polys(&shoulder_shapes);
            if !shoulder_polys.is_empty() {
                dissolved.push(SurfacePavementFeature {
                    kind: "shoulder".to_owned(),
                    icao: icao.clone(),
                    name: String::new(),
                    surface: String::new(),
                    chart_only: 0,
                    polys: shoulder_polys,
                });
            }
        } else if matches!(
            kind.as_str(),
            "apron" | "runway_fallback" | "stopway" | "emas" | "blastpad"
        ) {
            let entry = by_icao_excl.entry(icao.clone()).or_default();
            for p in &polys_out {
                entry.push(p.exterior.clone());
            }
        }

        dissolved.push(SurfacePavementFeature {
            kind,
            icao,
            name: String::new(),
            surface: String::new(),
            chart_only: 0,
            polys: polys_out,
        });
    }

    (dissolved, by_icao_twy, by_icao_excl)
}

fn clean_oriented_ring(ring: &[[f64; 2]], want_ccw: bool) -> Vec<[f64; 2]> {
    let mut out = Vec::with_capacity(ring.len());
    for &p in ring {
        if out.last().copied() != Some(p) {
            out.push(p);
        }
    }
    if out.len() > 3 && out.first() == out.last() {
        out.pop();
    }
    if out.len() < 3 {
        return Vec::new();
    }
    let mut area2 = 0.0;
    let mut prev = out.last().copied().unwrap_or([0.0, 0.0]);
    for &cur in &out {
        area2 += prev[0] * cur[1] - cur[0] * prev[1];
        prev = cur;
    }
    if area2.abs() < 1e-16 {
        return Vec::new();
    }
    let is_ccw = area2 > 0.0;
    if is_ccw != want_ccw {
        out.reverse();
    }
    out
}

fn overlay_shapes_to_polys(shapes: &[Vec<Vec<[f64; 2]>>]) -> Vec<SurfacePolygonGeom> {
    let mut out = Vec::with_capacity(shapes.len());
    for shape in shapes {
        let Some((ext, holes)) = shape.split_first() else {
            continue;
        };
        if ext.len() < 3 {
            continue;
        }
        let mut ext_closed = ext.clone();
        if let Some(&f) = ext_closed.first() {
            ext_closed.push(f);
        }
        let interiors = holes
            .iter()
            .filter(|h| h.len() >= 3)
            .map(|h| {
                let mut hc = h.clone();
                if let Some(&f) = hc.first() {
                    hc.push(f);
                }
                hc
            })
            .collect();
        out.push(SurfacePolygonGeom {
            exterior: ext_closed,
            interiors,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dissolve_pavement_merges_touching_taxiways_and_emits_shoulder() {
        let sq1 = SurfacePavementFeature {
            kind: "taxiway".to_owned(),
            icao: "KTEST".to_owned(),
            name: "A".to_owned(),
            surface: "ASPH".to_owned(),
            chart_only: 0,
            polys: vec![SurfacePolygonGeom {
                exterior: vec![
                    [0.0, 0.0],
                    [0.001, 0.0],
                    [0.001, 0.001],
                    [0.0, 0.001],
                    [0.0, 0.0],
                ],
                interiors: Vec::new(),
            }],
        };
        let sq2 = SurfacePavementFeature {
            kind: "taxiway".to_owned(),
            icao: "KTEST".to_owned(),
            name: "A".to_owned(),
            surface: "ASPH".to_owned(),
            chart_only: 0,
            polys: vec![SurfacePolygonGeom {
                exterior: vec![
                    [0.001, 0.0],
                    [0.002, 0.0],
                    [0.002, 0.001],
                    [0.001, 0.001],
                    [0.001, 0.0],
                ],
                interiors: Vec::new(),
            }],
        };
        let (dissolved, twy_map, _) = dissolve_pavement_and_add_shoulders(vec![sq1, sq2]);
        assert!(dissolved.iter().any(|f| f.kind == "shoulder"));
        let twys = twy_map.get("KTEST").expect("taxiway group present");
        assert_eq!(twys.len(), 1, "abutting segments must merge into 1 polygon");
    }
}
