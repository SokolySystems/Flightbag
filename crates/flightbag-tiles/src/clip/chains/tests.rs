use super::*;

fn poly(exterior: &[[f64; 2]], interiors: &[&[[f64; 2]]]) -> ProjectedPolygon {
    let all = exterior
        .iter()
        .chain(interiors.iter().flat_map(|h| h.iter()));
    let (mut min_mx, mut min_my, mut max_mx, mut max_my) = (1.0_f64, 1.0_f64, 0.0_f64, 0.0_f64);
    for &[x, y] in all {
        (min_mx, min_my, max_mx, max_my) =
            (min_mx.min(x), min_my.min(y), max_mx.max(x), max_my.max(y));
    }
    ProjectedPolygon {
        min_mx,
        min_my,
        max_mx,
        max_my,
        exterior: exterior.to_vec(),
        interiors: interiors.iter().map(|h| h.to_vec()).collect(),
    }
}

const A: [f64; 2] = [0.10, 0.10];
const B: [f64; 2] = [0.20, 0.10];
const C: [f64; 2] = [0.20, 0.20];
const D: [f64; 2] = [0.10, 0.20];
const E: [f64; 2] = [0.30, 0.10];
const F: [f64; 2] = [0.30, 0.20];

#[test]
fn a_ring_sharing_nothing_stays_whole() {
    let chains = boundary_chains(&[poly(&[A, B, C, D], &[])]);
    assert_eq!(chains.len(), 1);
    assert!(chains[0].closed);
    assert_eq!(chains[0].points, [A, B, C, D]);
}

#[test]
fn two_polygons_side_by_side_lose_the_edge_between_them() {
    // A-B-C-D and B-E-F-C meet along B-C, which each runs the other way.
    let chains = boundary_chains(&[poly(&[A, B, C, D], &[]), poly(&[B, E, F, C], &[])]);
    assert!(chains.iter().all(|c| !c.closed));
    assert_eq!(chains[0].points, [C, D, A, B]);
    assert_eq!(chains[1].points, [B, E, F, C]);
    let drawn: Vec<_> = chains
        .iter()
        .flat_map(|c| c.points.windows(2).map(|w| (w[0], w[1])))
        .collect();
    assert!(!drawn.contains(&(B, C)) && !drawn.contains(&(C, B)));
    assert_eq!(drawn.len(), 6, "the outer six edges remain");
}

fn drawn(chains: &[BoundaryChain]) -> Vec<([f64; 2], [f64; 2])> {
    chains
        .iter()
        .flat_map(|c| {
            let wrap = c.closed.then(|| (*c.points.last().unwrap(), c.points[0]));
            c.points.windows(2).map(|w| (w[0], w[1])).chain(wrap)
        })
        .collect()
}

#[test]
fn a_hole_touching_its_exterior_loses_the_edges_they_share_even_without_common_vertices() {
    // Exterior A-E-F-D; the hole B-C-F-E fills its east half. B and C are no vertices of the
    // exterior: they lie inside its edges A-E and F-D, which therefore share B-E and F-C.
    let hole: &[[f64; 2]] = &[B, C, F, E];
    let lines = drawn(&boundary_chains(&[poly(&[A, E, F, D], &[hole])]));
    let mut sorted = lines.clone();
    sorted.sort_by(|x, y| x.partial_cmp(y).unwrap());
    let mut expected = vec![(A, B), (C, D), (D, A), (B, C)];
    expected.sort_by(|x, y| x.partial_cmp(y).unwrap());
    assert_eq!(sorted, expected, "only the west half's outline is drawn");
}

#[test]
fn vertices_a_metre_apart_are_one_but_ten_metres_apart_are_not() {
    // Two squares side by side whose common side is offset by about 0.5 m (1.4e-8), then by
    // about 10 m (2.5e-7) at the equator.
    for (offset, shared) in [(1.4e-8, true), (2.5e-7, false)] {
        let (b, c) = ([B[0] + offset, B[1]], [C[0] + offset, C[1]]);
        let lines = drawn(&boundary_chains(&[
            poly(&[A, B, C, D], &[]),
            poly(&[b, E, F, c], &[]),
        ]));
        assert_eq!(lines.len(), if shared { 6 } else { 8 }, "offset {offset}");
    }
}

#[test]
fn chains_clip_without_the_shared_edge_and_closed_rings_as_before() {
    // At z2 the whole square pair falls in tile (0, 0).
    let pair = [poly(&[A, B, C, D], &[]), poly(&[B, E, F, C], &[])];
    let lines = clip_chains_to_tile(&boundary_chains(&pair), 2, 0, 0);
    let project = |[x, y]: [f64; 2]| {
        let [u, v] = mercator01_to_tile(x, y, 2, 0, 0);
        (u.round() as i32, v.round() as i32)
    };
    let (b_px, c_px) = (project(B), project(C));
    for line in &lines {
        for w in line.windows(2) {
            assert!(
                !(w == [b_px, c_px] || w == [c_px, b_px]),
                "shared edge drawn: {lines:?}"
            );
        }
    }
    assert!(!lines.is_empty());
}

#[test]
fn liang_barsky_and_ring_clipper_preserve_exact_endpoints_and_stitch_wraparound() {
    let inside = [
        [500.0, 600.0],
        [1500.0, 900.0],
        [1200.0, 1800.0],
        [400.0, 1400.0],
    ];
    let mut runs = Vec::new();
    clip_chain_as_lines(&inside, true, 8, &mut runs);
    assert_eq!(runs.len(), 1);
    assert_eq!(
        runs.first().map(Vec::as_slice),
        Some(
            [
                (500, 600),
                (1500, 900),
                (1200, 1800),
                (400, 1400),
                (500, 600)
            ]
            .as_slice()
        )
    );

    // Ring starts inside the clip box, exits on `+X`, and re-enters before `first`:
    // wraparound stitching merges tail + head into one continuous polyline.
    let extent = f64::from(crate::clip::tile_extent(8));
    let crossing = [
        [extent - 600.0, 1000.0],
        [extent + 900.0, 1500.0],
        [extent + 900.0, 2500.0],
        [extent - 600.0, 3000.0],
    ];
    let mut clipped_runs = Vec::new();
    clip_chain_as_lines(&crossing, true, 8, &mut clipped_runs);
    assert_eq!(clipped_runs.len(), 1);
    if let Some(run) = clipped_runs.first() {
        assert_eq!(run.len(), 4);
        let right = (extent * (1.0 + TILE_PADDING)) as i32;
        let inside = -((extent * TILE_PADDING) as i32)..=right;
        assert_eq!(run.iter().filter(|&&(x, _)| x == right).count(), 2);
        assert!(i16::try_from(right).is_ok());
        assert!(
            run.iter()
                .all(|(x, y)| inside.contains(x) && inside.contains(y))
        );
    }
}

#[test]
fn a_ten_metre_strip_keeps_both_edges_aligned_at_inspection_and_detail_zooms() {
    use crate::clip::{clip_polygons_to_tile, lon_lat_to_mercator01, tile_extent};

    let strip = [
        (-73.99906, 40.7740),
        (-73.99894, 40.7740),
        (-73.99894, 40.7760),
        (-73.99906, 40.7760),
    ]
    .map(|(lon, lat)| lon_lat_to_mercator01(lon, lat));
    let polygons = [poly(&strip, &[])];
    let mut inspection = Vec::new();
    for z in 8..=10 {
        let n = f64::from(1_u32 << z);
        let (tx, ty) = ((strip[0][0] * n) as u32, (strip[0][1] * n) as u32);
        let faces = clip_polygons_to_tile(&polygons, z, tx, ty);
        let lines = clip_chains_to_tile(&boundary_chains(&polygons), z, tx, ty);
        assert_eq!(faces.len(), 1);
        assert_eq!(lines.len(), 1);
        assert_eq!(faces[0].exterior.len(), 4);
        let mut corners = Vec::new();
        for [mx, my] in strip {
            let [x, y] = mercator01_to_tile(mx, my, z, tx, ty);
            let corner = (x.round() as i32, y.round() as i32);
            assert!(faces[0].exterior.contains(&corner));
            assert!(lines[0].contains(&corner));
            let extent = f64::from(tile_extent(z));
            corners.push([
                (f64::from(tx) + x.round() / extent) / n,
                (f64::from(ty) + y.round() / extent) / n,
            ]);
        }
        if z == 8 {
            inspection = corners;
        } else {
            for (a, b) in corners.iter().zip(&inspection) {
                assert!((a[0] - b[0]).abs() < 1e-12 && (a[1] - b[1]).abs() < 1e-12);
            }
        }
    }
}
