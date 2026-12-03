//! A feature's rings as sequences of shared vertex ids, so that an edge two rings both run along
//! is the same pair of ids in each. Vertices within [`WELD_MERC`] of each other get one id, and
//! an edge is split at every vertex of the feature lying on it, so a T-junction (one ring's edge
//! spanning several of another's) becomes matching edges too.

use std::collections::HashMap;

use super::super::point_segment_dist_sq;

/// Distance in Mercator units (about 1 m at the equator, under half a tile unit at z14) within
/// which two vertices are one, or a vertex lies on an edge. An exterior and the hole touching it
/// can carry the same corner a few ulps apart, and a roof cut from nearly equal volumes can fold
/// back on itself about half a metre away; either way the edge between them encloses nothing
/// worth drawing.
pub(super) const WELD_MERC: f64 = 2.5e-8;

/// Most grid cells one edge's box may cover before the search scans every vertex instead.
const MAX_CELLS_PER_EDGE: i64 = 4_096;

/// Vertex ids of the rings of one feature, with each id's position.
pub(super) struct Nodes {
    /// Position of each id: the first vertex welded to it.
    pub points: Vec<[f64; 2]>,
    /// Each ring as ids, edges split where another vertex lies on them.
    pub rings: Vec<Vec<usize>>,
}

/// Welded, split rings of `rings`.
pub(super) fn nodes(rings: &[&Vec<[f64; 2]>]) -> Nodes {
    let total: usize = rings.iter().map(|r| r.len()).sum();
    let mut grid = Grid::new(rings, total);
    let welded: Vec<Vec<usize>> = rings
        .iter()
        .map(|ring| ring.iter().map(|&p| grid.weld(p)).collect())
        .collect();
    let split = welded
        .iter()
        .map(|ids| {
            let n = ids.len();
            let mut out = Vec::with_capacity(n);
            for i in 0..n {
                let (Some(&a), Some(&b)) = (ids.get(i), ids.get((i + 1) % n)) else {
                    continue;
                };
                out.push(a);
                out.extend(grid.on_edge(a, b));
            }
            out
        })
        .collect();
    Nodes {
        points: grid.points,
        rings: split,
    }
}

/// Welded vertices bucketed in square cells of a feature's box.
struct Grid {
    origin: [f64; 2],
    cell: f64,
    cells: HashMap<(i64, i64), Vec<usize>>,
    points: Vec<[f64; 2]>,
}

impl Grid {
    fn new(rings: &[&Vec<[f64; 2]>], total: usize) -> Self {
        let mut bbox = [
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
        ];
        for &[x, y] in rings.iter().flat_map(|r| r.iter()) {
            bbox = [
                bbox[0].min(x),
                bbox[1].min(y),
                bbox[2].max(x),
                bbox[3].max(y),
            ];
        }
        let extent = (bbox[2] - bbox[0]).max(bbox[3] - bbox[1]);
        // About one vertex per cell along a side, never finer than the weld distance.
        let side = (total as f64).sqrt().max(1.0);
        let cell = (extent / side).max(WELD_MERC * 4.0);
        Self {
            origin: [bbox[0], bbox[1]],
            cell,
            cells: HashMap::new(),
            points: Vec::new(),
        }
    }

    fn cell_of(&self, p: [f64; 2]) -> (i64, i64) {
        (
            ((p[0] - self.origin[0]) / self.cell).floor() as i64,
            ((p[1] - self.origin[1]) / self.cell).floor() as i64,
        )
    }

    fn weld(&mut self, p: [f64; 2]) -> usize {
        let (cx, cy) = self.cell_of(p);
        for dx in -1..=1 {
            for dy in -1..=1 {
                let near = self.cells.get(&(cx + dx, cy + dy)).and_then(|ids| {
                    ids.iter().copied().find(|&id| {
                        self.points.get(id).is_some_and(|q| {
                            (q[0] - p[0]).abs() <= WELD_MERC && (q[1] - p[1]).abs() <= WELD_MERC
                        })
                    })
                });
                if let Some(id) = near {
                    return id;
                }
            }
        }
        let id = self.points.len();
        self.points.push(p);
        self.cells.entry((cx, cy)).or_default().push(id);
        id
    }

    /// Ids other than `a` and `b` lying on edge `a`-`b`, ordered from `a`.
    fn on_edge(&self, a: usize, b: usize) -> Vec<usize> {
        let (Some(&pa), Some(&pb)) = (self.points.get(a), self.points.get(b)) else {
            return Vec::new();
        };
        let (dx, dy) = (pb[0] - pa[0], pb[1] - pa[1]);
        let len_sq = dx * dx + dy * dy;
        if len_sq <= WELD_MERC * WELD_MERC {
            return Vec::new();
        }
        let tol_sq = WELD_MERC * WELD_MERC;
        let mut hits: Vec<(f64, usize)> = self
            .candidates(pa, pb)
            .filter(|&id| id != a && id != b)
            .filter_map(|id| {
                let p = *self.points.get(id)?;
                let t = ((p[0] - pa[0]) * dx + (p[1] - pa[1]) * dy) / len_sq;
                (t > 0.0 && t < 1.0 && point_segment_dist_sq(p, pa, pb) <= tol_sq)
                    .then_some((t, id))
            })
            .collect();
        hits.sort_by(|x, y| x.0.total_cmp(&y.0));
        hits.dedup_by_key(|h| h.1);
        hits.into_iter().map(|(_, id)| id).collect()
    }

    /// Ids in the cells around the box of `pa`-`pb`, or every id when that box covers too many.
    fn candidates(&self, pa: [f64; 2], pb: [f64; 2]) -> Box<dyn Iterator<Item = usize> + '_> {
        let (ax, ay) = self.cell_of(pa);
        let (bx, by) = self.cell_of(pb);
        let (x0, x1, y0, y1) = (
            ax.min(bx) - 1,
            ax.max(bx) + 1,
            ay.min(by) - 1,
            ay.max(by) + 1,
        );
        if (x1 - x0 + 1).saturating_mul(y1 - y0 + 1) > MAX_CELLS_PER_EDGE {
            return Box::new(0..self.points.len());
        }
        Box::new(
            (x0..=x1)
                .flat_map(move |x| (y0..=y1).map(move |y| (x, y)))
                .filter_map(|c| self.cells.get(&c))
                .flatten()
                .copied(),
        )
    }
}
