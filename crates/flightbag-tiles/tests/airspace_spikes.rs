//! Boundary rings of real airspace that overlay operations left with zero-width spikes (Class E2
//! AMARILLO and CONTROL 1234L) lose the spikes, and no more than sliver area, and tile with no
//! stray out-and-back lines.

use std::collections::BTreeMap;

use flightbag_core::AirspacePolygon;
use flightbag_nasr::boolean2d::{normalize_raw_rings, polygons_area_deg2};
use flightbag_tiles::clip::{
    boundary_chains, clip_chains_to_tile, clip_filtered_chains_to_tile, clip_polygons_to_tile,
    covered_tiles, project_polygon,
};
use world_core::GeodeticPosition;

type Fixture = BTreeMap<String, Vec<Vec<Vec<[f64; 2]>>>>;

#[cfg(test)]
fn fixture() -> Fixture {
    serde_json::from_str(include_str!("fixtures/airspace_spikes.json")).unwrap()
}

#[cfg(test)]
/// Out-and-back turns in a closed `[lon, lat]` ring: arms within about 1° of opposite and an
/// opening narrower than about 11 m.
fn ring_spikes(ring: &[[f64; 2]]) -> usize {
    let n = ring.len();
    (0..n)
        .filter(|&i| {
            let (a, b, c) = (ring[(i + n - 1) % n], ring[i], ring[(i + 1) % n]);
            let (ux, uy, vx, vy) = (b[0] - a[0], b[1] - a[1], c[0] - b[0], c[1] - b[1]);
            let (lu, lv) = (ux.hypot(uy), vx.hypot(vy));
            if lu == 0.0 || lv == 0.0 {
                return false;
            }
            let sine = (ux * vy - uy * vx).abs() / (lu * lv);
            ux * vx + uy * vy < 0.0 && sine < 0.02 && lu.min(lv) * sine < 1e-4
        })
        .count()
}

#[cfg(test)]
/// Vertices whose next-but-one vertex is the same point: drawn, the segment there and back.
fn tile_spikes(points: &[(i32, i32)], closed: bool) -> usize {
    let n = points.len();
    let span = if closed { n } else { n.saturating_sub(2) };
    (0..span)
        .filter(|&i| n >= 3 && points[i] == points[(i + 2) % n])
        .count()
}

#[cfg(test)]
/// Planar area in square degrees of an exterior ring and its holes.
fn net_area(rings: &[Vec<[f64; 2]>]) -> f64 {
    let shoelace = |r: &Vec<[f64; 2]>| {
        let n = r.len();
        ((0..n)
            .map(|i| r[i][0] * r[(i + 1) % n][1] - r[(i + 1) % n][0] * r[i][1])
            .sum::<f64>()
            / 2.0)
            .abs()
    };
    rings.split_first().map_or(0.0, |(ext, holes)| {
        shoelace(ext) - holes.iter().map(shoelace).sum::<f64>()
    })
}

#[cfg(test)]
fn lon_lat(ring: &[GeodeticPosition]) -> Vec<[f64; 2]> {
    ring.iter()
        .map(|p| [p.longitude_deg, p.latitude_deg])
        .collect()
}

#[cfg(test)]
fn polygon_spikes(polys: &[AirspacePolygon]) -> usize {
    polys
        .iter()
        .flat_map(|p| std::iter::once(&p.exterior).chain(&p.interiors))
        .map(|r| ring_spikes(&lon_lat(r)))
        .sum()
}

#[cfg(test)]
/// Every z10 tile the polygons touch, as tile-unit polygons and boundary lines: the spikes in
/// them, and how many polygons and lines there are. A sliver with no width draws no line.
fn tile_all(polys: &[AirspacePolygon]) -> (usize, usize) {
    let projected: Vec<_> = polys.iter().filter_map(project_polygon).collect();
    let (mut spikes, mut lines) = (0, 0);
    for p in &projected {
        let Some((x0, y0, x1, y1)) = covered_tiles(p.min_mx, p.min_my, p.max_mx, p.max_my, 10)
        else {
            continue;
        };
        for tx in x0..=x1 {
            for ty in y0..=y1 {
                let one = std::slice::from_ref(p);
                let chains = boundary_chains(one);
                let tile_polys = clip_polygons_to_tile(one, 10, tx, ty);
                let tile_lines = clip_chains_to_tile(&chains, 10, tx, ty);
                let perimeter = clip_filtered_chains_to_tile(&chains, &chains, 2.5e-6, 10, tx, ty);
                lines += tile_polys.len();
                for poly in &tile_polys {
                    spikes += tile_spikes(&poly.exterior, true);
                    spikes += poly
                        .interiors
                        .iter()
                        .map(|h| tile_spikes(h, true))
                        .sum::<usize>();
                }
                for line in tile_lines.iter().chain(&perimeter) {
                    lines += 1;
                    spikes += tile_spikes(line, false);
                }
            }
        }
    }
    (spikes, lines)
}

#[cfg(test)]
/// The fixture polygon as it came out of the overlay, spikes and all.
fn as_airspace(rings: &[Vec<[f64; 2]>]) -> AirspacePolygon {
    let ring = |r: &Vec<[f64; 2]>| {
        r.iter()
            .map(|&[lon, lat]| GeodeticPosition::wgs84(lat, lon, 0.0))
            .collect()
    };
    AirspacePolygon {
        exterior: rings.first().map(ring).unwrap_or_default(),
        interiors: rings.iter().skip(1).map(ring).collect(),
    }
}

/// Most area, in square degrees (about 120 m²), that removing a polygon's spikes may take: a
/// spike is at most metres wide, and a polygon that is all spike may vanish.
const SLIVER_DEG2: f64 = 1e-8;

#[test]
fn spiked_overlay_output_loses_its_spikes_and_only_sliver_area() {
    for (name, polygons) in fixture() {
        let input_spikes: usize = polygons.iter().flatten().map(|r| ring_spikes(r)).sum();
        assert!(input_spikes > 0, "{name}: the fixture must carry spikes");
        for (i, rings) in polygons.iter().enumerate() {
            let cleaned = normalize_raw_rings(rings);
            assert_eq!(polygon_spikes(&cleaned), 0, "{name}[{i}]: spikes left");
            let (before, after) = (net_area(rings), polygons_area_deg2(&cleaned));
            assert!(
                (before - after).abs() <= SLIVER_DEG2.max(before * 1e-4),
                "{name}[{i}]: area {before:e} deg² became {after:e} deg²"
            );
        }
    }
}

#[test]
fn spiked_rings_tile_without_out_and_back_segments() {
    for (name, polygons) in fixture() {
        // Straight from the overlay, so tiling meets the spikes itself...
        let raw: Vec<AirspacePolygon> = polygons.iter().map(|r| as_airspace(r)).collect();
        let (spikes, lines) = tile_all(&raw);
        assert!(lines > 0, "{name}: nothing tiled");
        assert_eq!(spikes, 0, "{name}: out-and-back segments in raw z10 tiles");
        // ...and after the overlay cleanup, as the pyramid tiles them.
        let raw_rings: Vec<Vec<[f64; 2]>> = polygons.iter().flatten().cloned().collect();
        let (spikes, _) = tile_all(&normalize_raw_rings(&raw_rings));
        assert_eq!(
            spikes, 0,
            "{name}: out-and-back segments in cleaned z10 tiles"
        );
    }
}
