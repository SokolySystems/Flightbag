//! Real airspace that overlay operations left as rings running along each other in opposite
//! directions: an exterior and a hole touching (CAMDEN RIDGE MOA, R-5701), one region split into
//! side-by-side polygons (R-2301W, HACKETT MOA), and roof perimeters split the same way (AEG,
//! BFI, PWK). Each was captured as tiled from both i_overlay 4.5 and 9, which split them
//! differently; drawn, neither may outline a shared edge, and both must draw the same outline.

use std::collections::{BTreeMap, HashMap};

use flightbag_tiles::clip::{
    ProjectedPolygon, boundary_chains, clip_chains_to_tile, clip_filtered_chains_to_tile,
    covered_tiles,
};

/// The tolerance the pyramid gives roof lines against their perimeter.
const PERIMETER_TOL_MERC: f64 = 2.5e-6;

type Rings = Vec<Vec<[f64; 2]>>;

/// A tile-unit segment, endpoints in order.
type Segment = ((i32, i32), (i32, i32));

#[derive(serde::Deserialize)]
struct Capture {
    polygons: Vec<Rings>,
    perimeter: Option<Vec<Rings>>,
}

/// Feature name, then overlay version, then its Mercator polygons as tiled.
type Fixture = BTreeMap<String, BTreeMap<String, Capture>>;

#[cfg(test)]
fn fixture() -> Fixture {
    serde_json::from_str(include_str!("fixtures/airspace_shared_edges.json")).unwrap()
}

#[cfg(test)]
fn projected(polys: &[Rings]) -> Vec<ProjectedPolygon> {
    polys
        .iter()
        .map(|rings| {
            let pts = rings.iter().flatten();
            let fold = |f: fn(f64, f64) -> f64, init: f64, axis: usize| {
                pts.clone().fold(init, |acc, p| f(acc, p[axis]))
            };
            ProjectedPolygon {
                min_mx: fold(f64::min, f64::INFINITY, 0),
                min_my: fold(f64::min, f64::INFINITY, 1),
                max_mx: fold(f64::max, f64::NEG_INFINITY, 0),
                max_my: fold(f64::max, f64::NEG_INFINITY, 1),
                exterior: rings[0].clone(),
                interiors: rings[1..].to_vec(),
            }
        })
        .collect()
}

#[cfg(test)]
/// Whether some ring of `polys` runs back along another's edge, so its outline is cut there.
fn shares_an_edge(polys: &[Rings]) -> bool {
    boundary_chains(&projected(polys)).iter().any(|c| !c.closed)
}

#[cfg(test)]
/// Draws the feature as the pyramid does at z10. Returns the drawn length in tile units and the
/// segments it draws more than once in one tile.
fn draw(capture: &Capture) -> (f64, usize) {
    let polys = projected(&capture.polygons);
    let chains = boundary_chains(&polys);
    let perimeter = capture
        .perimeter
        .as_deref()
        .map(|p| boundary_chains(&projected(p)));
    let (min_x, min_y, max_x, max_y) = polys.iter().fold(
        (
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
        ),
        |b, p| {
            (
                b.0.min(p.min_mx),
                b.1.min(p.min_my),
                b.2.max(p.max_mx),
                b.3.max(p.max_my),
            )
        },
    );
    let (x0, y0, x1, y1) = covered_tiles(min_x, min_y, max_x, max_y, 10).unwrap();
    let (mut length, mut repeated) = (0.0, 0);
    for tx in x0..=x1 {
        for ty in y0..=y1 {
            let lines = match &perimeter {
                Some(p) => clip_filtered_chains_to_tile(&chains, p, PERIMETER_TOL_MERC, 10, tx, ty),
                None => clip_chains_to_tile(&chains, 10, tx, ty),
            };
            let mut seen: HashMap<Segment, usize> = HashMap::new();
            for line in &lines {
                for w in line.windows(2) {
                    let (a, b) = (w[0], w[1]);
                    length += f64::from(b.0 - a.0).hypot(f64::from(b.1 - a.1));
                    *seen.entry((a.min(b), a.max(b))).or_default() += 1;
                }
            }
            repeated += seen.values().filter(|&&n| n > 1).count();
        }
    }
    (length, repeated)
}

#[test]
fn every_feature_shares_an_edge_under_some_overlay_version() {
    for (name, versions) in fixture() {
        let shared = versions.values().any(|c| {
            shares_an_edge(&c.polygons) || c.perimeter.as_deref().is_some_and(shares_an_edge)
        });
        assert!(
            shared,
            "{name}: no capture shares an edge, so it guards nothing"
        );
    }
}

#[test]
fn no_shared_edge_is_drawn_and_both_overlay_versions_draw_the_same_outline() {
    for (name, versions) in fixture() {
        let drawn: Vec<(String, f64, usize)> = versions
            .iter()
            .map(|(version, capture)| {
                let (length, repeated) = draw(capture);
                (version.clone(), length, repeated)
            })
            .collect();
        for (version, length, repeated) in &drawn {
            assert!(*length > 0.0, "{name} {version}: nothing drawn");
            assert_eq!(*repeated, 0, "{name} {version}: a segment drawn twice");
        }
        let lengths: Vec<f64> = drawn.iter().map(|d| d.1).collect();
        let (lo, hi) = (
            lengths.iter().copied().fold(f64::INFINITY, f64::min),
            lengths.iter().copied().fold(0.0, f64::max),
        );
        assert!(
            hi - lo <= 0.01 * hi,
            "{name}: outlines differ between overlay versions: {drawn:?}"
        );
    }
}
