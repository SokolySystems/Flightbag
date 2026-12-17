//! Boundary lines of a feature, drawn only where its edge is not shared. A boolean operation can
//! leave one region as two of its own rings meeting along an edge, either an exterior and a hole
//! that touch, or two polygons side by side. That edge runs one way in one ring and back in the
//! other, encloses nothing, and drawn as an outline it is a line through the middle of the
//! airspace.

use std::collections::HashSet;

use super::{
    ProjectedPolygon, TILE_PADDING, degenerate, liang_barsky_clip, mercator01_to_tile,
    point_segment_dist_sq, rdp_polyline, simplify_closed_ring, to_tile_ring,
};

/// Tolerance, in tile units, to which a chain is simplified before clipping, as the polygons
/// are.
const SIMPLIFY_TOL_UNITS: f64 = 0.35;

/// A run of a feature's ring edges, in Mercator `[0, 1]^2`, with its bounding box.
#[derive(Clone, Debug, PartialEq)]
pub struct BoundaryChain {
    /// Vertices in ring order.
    pub points: Vec<[f64; 2]>,
    /// Whether the chain is a whole ring (its last vertex joins its first).
    pub closed: bool,
    /// `[min_mx, min_my, max_mx, max_my]`.
    pub bbox: [f64; 4],
}

impl BoundaryChain {
    fn new(points: Vec<[f64; 2]>, closed: bool) -> Self {
        let mut bbox = [
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
        ];
        for &[x, y] in &points {
            bbox = [
                bbox[0].min(x),
                bbox[1].min(y),
                bbox[2].max(x),
                bbox[3].max(y),
            ];
        }
        Self {
            points,
            closed,
            bbox,
        }
    }

    fn misses_tile(&self, zoom: u8, tile_x: u32, tile_y: u32) -> bool {
        let n = f64::from(1_u32 << zoom);
        let pad = TILE_PADDING;
        let [min_x, min_y, max_x, max_y] = self.bbox;
        max_x < (f64::from(tile_x) - pad) / n
            || min_x > (f64::from(tile_x) + 1.0 + pad) / n
            || max_y < (f64::from(tile_y) - pad) / n
            || min_y > (f64::from(tile_y) + 1.0 + pad) / n
    }
}

type EdgeKey = (usize, usize);

/// The rings of `polys` as chains: a ring none of whose edges is shared stays whole; otherwise
/// it is cut into the runs between its shared edges. An edge is shared when some ring of
/// `polys` runs along it in the opposite direction. Vertices within about a metre count as one,
/// and an edge is split wherever another vertex lies on it, so a T-junction matches too.
#[must_use]
pub fn boundary_chains(polys: &[ProjectedPolygon]) -> Vec<BoundaryChain> {
    let rings: Vec<&Vec<[f64; 2]>> = polys
        .iter()
        .flat_map(|p| std::iter::once(&p.exterior).chain(&p.interiors))
        .filter(|r| r.len() >= 3)
        .collect();
    let nodes = nodes::nodes(&rings);
    let edges_of = |ids: &[usize]| -> Vec<EdgeKey> {
        let n = ids.len();
        (0..n)
            .filter_map(|i| Some((*ids.get(i)?, *ids.get((i + 1) % n)?)))
            .collect()
    };
    let directed: HashSet<EdgeKey> = nodes.rings.iter().flat_map(|r| edges_of(r)).collect();
    let point = |id: usize| nodes.points.get(id).copied();
    let mut chains = Vec::new();
    for (ring, ids) in rings.into_iter().zip(&nodes.rings) {
        let shared: Vec<bool> = edges_of(ids)
            .into_iter()
            .map(|(a, b)| a != b && directed.contains(&(b, a)))
            .collect();
        let Some(first_shared) = shared.iter().position(|&s| s) else {
            chains.push(BoundaryChain::new(ring.clone(), true));
            continue;
        };
        // Walk the ring once, starting just after a shared edge, so no run wraps.
        let n = ids.len();
        let mut run: Vec<[f64; 2]> = Vec::new();
        for step in 1..=n {
            let i = (first_shared + step) % n;
            let (Some(a), Some(b)) = (
                ids.get(i).copied().and_then(point),
                ids.get((i + 1) % n).copied().and_then(point),
            ) else {
                continue;
            };
            if shared.get(i).copied().unwrap_or(false) {
                if run.len() >= 2 {
                    chains.push(BoundaryChain::new(std::mem::take(&mut run), false));
                }
                run.clear();
                continue;
            }
            if run.is_empty() {
                run.push(a);
            }
            run.push(b);
        }
        if run.len() >= 2 {
            chains.push(BoundaryChain::new(run, false));
        }
    }
    chains
}

/// Tile-unit boundary lines of `chains` in tile `(zoom, tile_x, tile_y)`, simplified like the
/// polygons and clipped to the tile buffer.
#[must_use]
pub fn clip_chains_to_tile(
    chains: &[BoundaryChain],
    zoom: u8,
    tile_x: u32,
    tile_y: u32,
) -> Vec<Vec<(i32, i32)>> {
    let mut lines = Vec::new();
    for chain in chains {
        if chain.misses_tile(zoom, tile_x, tile_y) {
            continue;
        }
        let pts = to_tile_ring(&chain.points, zoom, tile_x, tile_y);
        if chain.closed {
            let ring = simplify_closed_ring(&pts, SIMPLIFY_TOL_UNITS);
            if ring.len() >= 3 {
                clip_chain_as_lines(&ring, true, zoom, &mut lines);
            }
        } else {
            let line = rdp_polyline(&pts, SIMPLIFY_TOL_UNITS * SIMPLIFY_TOL_UNITS);
            clip_chain_as_lines(&line, false, zoom, &mut lines);
        }
    }
    degenerate::clean_lines(lines)
}

/// Like [`clip_chains_to_tile`] without simplification, keeping only segments whose midpoint
/// lies within `tol_merc` of `outer_perimeter`, the [`boundary_chains`] of the region whose
/// outline may be drawn. Built from chains, an edge the region's own pieces share inside it
/// lets nothing through.
#[must_use]
pub fn clip_filtered_chains_to_tile(
    chains: &[BoundaryChain],
    outer_perimeter: &[BoundaryChain],
    tol_merc: f64,
    zoom: u8,
    tile_x: u32,
    tile_y: u32,
) -> Vec<Vec<(i32, i32)>> {
    let tol_sq = tol_merc * tol_merc;
    let mut out: Vec<Vec<(i32, i32)>> = Vec::new();
    for chain in chains {
        if chain.misses_tile(zoom, tile_x, tile_y) || chain.points.len() < 2 {
            continue;
        }
        let mut run: Vec<(i32, i32)> = Vec::new();
        for (prev, next) in segments(&chain.points, chain.closed) {
            let mid = [(prev[0] + next[0]) * 0.5, (prev[1] + next[1]) * 0.5];
            let clipped = (min_dist_sq_to_chains(mid, outer_perimeter, tol_sq) <= tol_sq)
                .then(|| {
                    liang_barsky_clip(
                        mercator01_to_tile(prev[0], prev[1], zoom, tile_x, tile_y),
                        mercator01_to_tile(next[0], next[1], zoom, tile_x, tile_y),
                        zoom,
                    )
                })
                .flatten();
            extend_run(clipped, &mut run, &mut out);
        }
        if run.len() >= 2 {
            out.push(run);
        }
    }
    degenerate::clean_lines(out)
}

/// Squared distance from `pt` to the nearest segment of `chains`, skipping chains whose box lies
/// further than `tol_sq` away; infinity when none is near.
fn min_dist_sq_to_chains(pt: [f64; 2], chains: &[BoundaryChain], tol_sq: f64) -> f64 {
    let tol = tol_sq.sqrt();
    chains
        .iter()
        .filter(|c| {
            let [min_x, min_y, max_x, max_y] = c.bbox;
            pt[0] >= min_x - tol
                && pt[0] <= max_x + tol
                && pt[1] >= min_y - tol
                && pt[1] <= max_y + tol
        })
        .flat_map(|c| segments(&c.points, c.closed))
        .map(|(a, b)| point_segment_dist_sq(pt, a, b))
        .fold(f64::INFINITY, f64::min)
}

/// Consecutive vertex pairs of `pts`, with the closing pair when `closed`.
fn segments(pts: &[[f64; 2]], closed: bool) -> impl Iterator<Item = ([f64; 2], [f64; 2])> + '_ {
    let wrap = pts.first().filter(|_| closed).copied();
    pts.windows(2)
        .filter_map(|w| Some((*w.first()?, *w.get(1)?)))
        .chain(pts.last().copied().zip(wrap))
}

/// Appends a clipped segment to `run`, starting a new run where it does not continue the last,
/// and ends `run` at a segment outside the tile (`None`).
fn extend_run(
    clipped: Option<([f64; 2], [f64; 2])>,
    run: &mut Vec<(i32, i32)>,
    out: &mut Vec<Vec<(i32, i32)>>,
) {
    let Some(([x0, y0], [x1, y1])) = clipped else {
        if run.len() >= 2 {
            out.push(std::mem::take(run));
        }
        run.clear();
        return;
    };
    let p0 = (x0.round() as i32, y0.round() as i32);
    let p1 = (x1.round() as i32, y1.round() as i32);
    if run.last().copied() != Some(p0) {
        if run.len() >= 2 {
            out.push(std::mem::take(run));
        }
        run.clear();
        run.push(p0);
    }
    if run.last().copied() != Some(p1) {
        run.push(p1);
    }
}

/// Clips the tile-unit chain `pts` to the tile buffer as polylines; for a closed chain, a run
/// that leaves through the start and comes back at the end is joined into one.
fn clip_chain_as_lines(pts: &[[f64; 2]], closed: bool, zoom: u8, out: &mut Vec<Vec<(i32, i32)>>) {
    let mut runs: Vec<Vec<(i32, i32)>> = Vec::new();
    let mut run = Vec::new();
    for (a, b) in segments(pts, closed) {
        extend_run(liang_barsky_clip(a, b, zoom), &mut run, &mut runs);
    }
    if run.len() >= 2 {
        runs.push(run);
    }
    if closed
        && runs.len() >= 2
        && runs.first().and_then(|r| r.first()) == runs.last().and_then(|r| r.last())
    {
        let head = runs.remove(0);
        if let (Some(tail), Some((_, rest))) = (runs.last_mut(), head.split_first()) {
            tail.extend_from_slice(rest);
        }
    }
    out.extend(runs);
}

mod nodes;
#[cfg(test)]
mod tests;
