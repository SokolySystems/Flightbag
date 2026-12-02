//! A small upstream planet for the terrain tests: every tile up to zoom 7 and the z8–z11
//! descendants of two zoom-5 tiles. Tiles are real 512 px lossless WebP Terrarium images of
//! constant elevation, every seventh one open ocean.

use std::path::{Path, PathBuf};

use pmtiles::{Compression, PmTilesWriter, TileCoord, TileId, TileType};

/// Zoom-5 tiles whose z8–z11 descendants the fixture holds: one under the unsplit zoom-3 tile
/// 2/3, one under the split zoom-3 tile 4/2 (zoom-4 quarter 8/4).
pub const DEEP_Z5: [(u32, u32); 2] = [(9, 13), (16, 8)];

const LAND: [&[u8]; 6] = [
    include_bytes!("../../../../scripts/testing/terrain-tiles/l1.webp"),
    include_bytes!("../../../../scripts/testing/terrain-tiles/l2.webp"),
    include_bytes!("../../../../scripts/testing/terrain-tiles/l3.webp"),
    include_bytes!("../../../../scripts/testing/terrain-tiles/l4.webp"),
    include_bytes!("../../../../scripts/testing/terrain-tiles/l5.webp"),
    include_bytes!("../../../../scripts/testing/terrain-tiles/l6.webp"),
];
/// Sea level everywhere, as upstream stores open ocean.
pub const OCEAN: &[u8] = include_bytes!("../../../../scripts/testing/terrain-tiles/ocean.webp");
/// 9 500 m everywhere: a spike.
pub const SPIKE: &[u8] = include_bytes!("../../../../scripts/testing/terrain-tiles/spike.webp");
/// A 256 px tile, half the size every pack serves.
pub const SMALL: &[u8] = include_bytes!("../../../../scripts/testing/terrain-tiles/small.webp");
/// `0x000000` everywhere: the void sentinel.
pub const VOID: &[u8] = include_bytes!("../../../../scripts/testing/terrain-tiles/void.webp");

/// Bytes of tile `id`: every seventh tile is ocean, the others one of six land elevations.
pub fn tile_bytes(id: u64) -> Vec<u8> {
    if id.is_multiple_of(7) {
        OCEAN.to_vec()
    } else {
        LAND[usize::try_from(id % 6).unwrap()].to_vec()
    }
}

/// Tile IDs of the fixture, ascending.
pub fn tile_ids() -> Vec<u64> {
    let mut ids: Vec<u64> = (0..pmtiles::PYRAMID_SIZE_BY_ZOOM[8]).collect();
    for (x5, y5) in DEEP_Z5 {
        for z in 8u8..=11 {
            let span = 1u32 << (z - 5);
            for x in x5 * span..(x5 + 1) * span {
                for y in y5 * span..(y5 + 1) * span {
                    ids.push(TileId::from(TileCoord::new(z, x, y).unwrap()).value());
                }
            }
        }
    }
    ids.sort_unstable();
    ids
}

/// Writes the fixture to a fresh file named after `test` and returns its path.
pub fn write_upstream(test: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("flightbag_terrain_{test}_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("planet.pmtiles");
    write_archive(&path, &tile_ids(), TileType::Webp);
    path
}

/// Writes `ids` with [`tile_bytes`] as an archive of `tile_type` at `path`.
pub fn write_archive(path: &Path, ids: &[u64], tile_type: TileType) {
    write_archive_with(path, ids, tile_type, tile_bytes);
}

/// Writes `ids` with the bytes `body` gives each as an archive of `tile_type` at `path`.
pub fn write_archive_with(
    path: &Path,
    ids: &[u64],
    tile_type: TileType,
    body: impl Fn(u64) -> Vec<u8>,
) {
    let file = std::fs::File::create(path).unwrap();
    let mut writer = PmTilesWriter::new(tile_type)
        .tile_compression(Compression::None)
        .min_zoom(0)
        .max_zoom(12)
        .metadata(r#"{"attribution":"fixture"}"#)
        .create(file)
        .unwrap();
    for &id in ids {
        writer
            .add_raw_tile(TileCoord::from(TileId::new(id).unwrap()), &body(id))
            .unwrap();
    }
    writer.finalize().unwrap();
}
