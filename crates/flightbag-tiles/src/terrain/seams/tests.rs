use std::path::{Path, PathBuf};

use image::ExtendedColorType;
use image::codecs::webp::WebPEncoder;
use pmtiles::{Compression, PmTilesWriter, TileCoord, TileType};

use super::*;
use crate::terrain::{FileRangeSource, GLOBAL_SLUG};

/// Fixture tile edge: small enough that a debug build encodes and decodes the fixture quickly.
const SIZE: u32 = 64;

/// Four regional packs of two z8 tiles a side around the antimeridian at the south Mercator
/// edge, so their seams cross it, two of them reach the polar rows, and the global pack holds
/// their z7 parents; and one pack at the north edge.
fn packs() -> Vec<TerrainPack> {
    let region = |slug: &str, x, y| TerrainPack {
        slug: slug.to_owned(),
        title: slug.to_owned(),
        z: 7,
        x,
        y,
        min_zoom: 8,
        max_zoom: 9,
    };
    vec![
        TerrainPack {
            slug: GLOBAL_SLUG.to_owned(),
            title: "World".to_owned(),
            z: 0,
            x: 0,
            y: 0,
            min_zoom: 0,
            max_zoom: 7,
        },
        region("a", 127, 126),
        region("b", 0, 126),
        region("c", 127, 127),
        region("d", 0, 127),
        // At the north edge, beside no other pack.
        region("n", 64, 0),
    ]
}

/// One smooth surface, periodic across the antimeridian, 0 m poleward of the upstream gap.
fn surface(lon: f64, lat: f64) -> f64 {
    if lat.abs() > KNOWN_GAP_LAT {
        return 0.0;
    }
    let tau = std::f64::consts::TAU;
    2000.0 + 400.0 * (tau * lon / 20.0).sin() + 300.0 * (tau * lat / 0.2).cos()
}

/// How a mutant changes a pack's elevation at `(lon, lat)`, given the pixel's column and row in
/// the tile.
type Mutation<'a> = dyn Fn(&str, Tile, (u32, u32), f64, f64) -> Option<f64> + 'a;

fn tile_bytes(slug: &str, tile: Tile, mutate: &Mutation<'_>) -> Option<Vec<u8>> {
    let (z, x, y) = tile;
    let world = f64::from(SIZE) * f64::from(1u32 << z);
    let mut rgb = Vec::with_capacity((SIZE * SIZE * 3) as usize);
    for row in 0..SIZE {
        for col in 0..SIZE {
            let gx = (f64::from(x * SIZE + col) + 0.5) / world;
            let gy = (f64::from(y * SIZE + row) + 0.5) / world;
            let lon = gx * 360.0 - 180.0;
            let lat = (std::f64::consts::PI * (1.0 - 2.0 * gy))
                .sinh()
                .atan()
                .to_degrees();
            let metres = mutate(slug, tile, (col, row), lon, lat)?;
            let v = metres + 32768.0;
            let whole = v.floor();
            rgb.extend([
                (whole / 256.0) as u8,
                (whole % 256.0) as u8,
                ((v - whole) * 256.0) as u8,
            ]);
        }
    }
    let mut out = Vec::new();
    WebPEncoder::new_lossless(&mut out)
        .encode(&rgb, SIZE, SIZE, ExtendedColorType::Rgb8)
        .unwrap();
    Some(out)
}

/// Writes every pack of [`packs`] under a fresh directory named after `test`, each tile from
/// `mutate`; `None` leaves the tile out.
fn write(test: &str, mutate: &Mutation<'_>) -> (PathBuf, Vec<TerrainPack>) {
    let dir = std::env::temp_dir().join(format!("flightbag_seams_{test}_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for pack in packs() {
        let mut writer = PmTilesWriter::new(TileType::Webp)
            .tile_compression(Compression::None)
            .min_zoom(pack.min_zoom)
            .max_zoom(pack.max_zoom)
            .create(std::fs::File::create(dir.join(pack.file())).unwrap())
            .unwrap();
        let mut tiles = Vec::new();
        // The global pack holds only the z7 parents of the regions.
        let tops = if pack.is_global() {
            vec![
                (7, 127, 126),
                (7, 0, 126),
                (7, 127, 127),
                (7, 0, 127),
                (7, 64, 0),
            ]
        } else {
            vec![(pack.z, pack.x, pack.y)]
        };
        for (top_z, tx, ty) in tops {
            for z in pack.min_zoom.max(top_z)..=pack.max_zoom {
                let span = 1u32 << (z - top_z);
                for i in 0..span {
                    for j in 0..span {
                        tiles.push((z, tx * span + i, ty * span + j));
                    }
                }
            }
        }
        tiles.sort_by_key(|&(z, x, y)| {
            pmtiles::TileId::from(TileCoord::new(z, x, y).unwrap()).value()
        });
        for (z, x, y) in tiles {
            if let Some(bytes) = tile_bytes(&pack.slug, (z, x, y), mutate) {
                writer
                    .add_tile(TileCoord::new(z, x, y).unwrap(), &bytes)
                    .unwrap();
            }
        }
        writer.finalize().unwrap();
    }
    (dir, packs())
}

fn check(dir: &Path, table: Vec<TerrainPack>) -> SeamReport {
    let sources: Vec<FileRangeSource> = table
        .iter()
        .map(|p| FileRangeSource::new(&dir.join(p.file())))
        .collect();
    let packs: Vec<SeamPack<'_>> = table
        .into_iter()
        .zip(&sources)
        .map(|(pack, source)| SeamPack {
            pack,
            archive: Archive::open(source).unwrap(),
        })
        .collect();
    let report = check_seams(&packs, 2).unwrap();
    std::fs::remove_dir_all(dir).ok();
    report
}

fn run(test: &str, mutate: &Mutation<'_>) -> SeamReport {
    let (dir, table) = write(test, mutate);
    check(&dir, table)
}

fn failed(report: &SeamReport, seam: &str, reason: &str) -> bool {
    report
        .failures
        .iter()
        .any(|f| f.seam.contains(seam) && f.reason.contains(reason))
}

#[test]
fn continuous_packs_pass_and_report_the_upstream_polar_gap() {
    let report = run("good", &|_, _, _, lon, lat| Some(surface(lon, lat)));
    assert!(report.failures.is_empty(), "{:#?}", report.failures);
    // Every regional edge, zoom and polar seam was compared, none waved through.
    assert!(report.compared >= 30, "{report:#?}");
    assert_eq!(report.skipped, 0, "{report:#?}");
    assert!(
        report.worst_zoom_m <= ZOOM_TOLERANCE_M && report.worst_edge_m <= 2.0,
        "{report:#?}"
    );
    assert!(!report.known_gaps.is_empty(), "{report:#?}");
}

#[test]
fn a_pack_offset_in_height_fails_against_its_parent_zoom() {
    let report = run("offset", &|slug, _, _, lon, lat| {
        Some(surface(lon, lat) + if slug == "b" { 5.0 } else { 0.0 })
    });
    assert!(
        failed(&report, "zoom 8/0/", "b differs from world"),
        "{report:#?}"
    );
}

#[test]
fn a_pack_cut_short_at_its_east_or_south_edge_fails_the_edge() {
    let report = run("truncated", &|slug, (_, x, y), (col, row), lon, lat| {
        let east = slug == "a" && x % 2 == 1 && col >= SIZE - 4;
        let south = slug == "a" && y % 2 == 1 && row >= SIZE - 4;
        Some(if east || south {
            0.0
        } else {
            surface(lon, lat)
        })
    });
    assert!(
        failed(&report, "edge 8/255/", "a and b step"),
        "{report:#?}"
    );
    assert!(
        failed(&report, "edge 8/254/253 | 8/254/254", "a and c step"),
        "{report:#?}"
    );
}

#[test]
fn a_pack_drawn_from_elsewhere_fails_its_edges_and_zooms() {
    let report = run("misplaced", &|slug, _, _, lon, lat| {
        Some(surface(if slug == "d" { lon + 1.0 } else { lon }, lat))
    });
    assert!(failed(&report, "edge", "c and d step"), "{report:#?}");
    assert!(failed(&report, "zoom", "d differs"), "{report:#?}");
}

#[test]
fn a_missing_tile_beside_land_fails() {
    let report = run("missing", &|slug, (z, x, y), _, lon, lat| {
        (!(slug == "b" && (z, x, y) == (8, 0, 253))).then(|| surface(lon, lat))
    });
    assert!(
        failed(&report, "edge 8/255/253 | 8/0/253", "b lacks the tile"),
        "{report:#?}"
    );
}

#[test]
fn zero_rows_past_the_upstream_gap_fail_the_polar_check() {
    // The z8 polar row starts at 84.928°S: cut part of it, then all of it.
    for (test, cut) in [("polar_rows", -84.95), ("polar_tile", -84.9)] {
        let report = run(test, &|slug, _, _, lon, lat| {
            Some(if slug == "c" && lat < cut {
                0.0
            } else {
                surface(lon, lat)
            })
        });
        assert!(
            failed(&report, "polar 8/255/255", "c is 0 m"),
            "{test}: {report:#?}"
        );
    }
}

#[test]
fn zero_rows_are_counted_from_the_named_edge() {
    let mut metres = vec![5.0; 16];
    metres[12..].fill(0.0);
    let grid = ElevationGrid::from_metres(4, metres).unwrap();
    assert_eq!(
        (grid.zero_rows_from(false), grid.zero_rows_from(true)),
        (1, 0)
    );
    assert_eq!(gap_rows((8, 0, 255), 512, false), 215);
    assert_eq!(gap_rows((8, 0, 0), 512, true), 215);
}

/// Latitude of the north edge of z8 tile row `y`.
fn row_lat(y: f64) -> f64 {
    (std::f64::consts::PI * (1.0 - 2.0 * y / 256.0))
        .sinh()
        .atan()
        .to_degrees()
}

#[test]
fn an_ocean_tile_left_out_beside_a_coast_is_not_a_fault() {
    // Sea over all of tile 8/0/253 and a few pixels into its neighbours, and upstream leaves
    // the tile out: the land beside it never reaches the gap.
    let report = run("coast", &|slug, (z, x, y), _, lon, lat| {
        if slug == "b" && z == 8 && (x, y) == (0, 253) {
            return None;
        }
        let sea =
            !(-178.5..179.9).contains(&lon) && lat < row_lat(253.0) + 0.01 && lat > row_lat(254.05);
        Some(if sea { 0.0 } else { surface(lon, lat) })
    });
    assert!(report.failures.is_empty(), "{:#?}", report.failures);
    assert!(report.skipped >= 2, "{report:#?}");
}

#[test]
fn a_tile_left_out_at_the_arctic_edge_is_open_ocean() {
    // Sea over the northernmost z8 row, whose tiles upstream leaves out.
    let report = run("arctic", &|slug, (z, _, y), _, lon, lat| {
        if slug == "n" && u64::from(y) < 1u64 << (z - 8) {
            return None;
        }
        Some(if lat > row_lat(1.0) {
            0.0
        } else {
            surface(lon, lat)
        })
    });
    assert!(report.failures.is_empty(), "{:#?}", report.failures);
    assert!(report.skipped >= 4, "{report:#?}");
}

#[test]
fn a_tile_left_out_at_the_antarctic_edge_fails() {
    let report = run("antarctic", &|slug, (z, x, y), _, lon, lat| {
        (!(slug == "c" && (z, x, y) == (8, 255, 255))).then(|| surface(lon, lat))
    });
    assert!(
        failed(&report, "polar 8/255/255", "c lacks its tile"),
        "{report:#?}"
    );
}
