//! A vector archive must address exactly the tiles it was given, with their bytes, however the
//! `pmtiles` writer lays out directories or compresses them.

use std::collections::BTreeMap;
use std::io::Read;

use flightbag_tiles::archive::write_pmtiles_archive;
use flightbag_tiles::terrain::{Archive, FileRangeSource};
use pmtiles::{TileCoord, TileId};

#[test]
fn every_tile_reads_back_unchanged() {
    let mut tiles = BTreeMap::new();
    // Enough tiles of irregular sizes that the directory needs leaves, plus a block of identical
    // ones (stored as runs).
    for x in 0..160_u32 {
        for y in 0..160_u32 {
            let payload = if x < 8 {
                b"ocean".to_vec()
            } else {
                let len = usize::try_from((x * 7919 + y * 104_729) % 193 + 1).unwrap();
                vec![u8::try_from((x + y) % 251).unwrap(); len]
            };
            tiles.insert((10_u8, x, y), payload);
        }
    }
    tiles.insert((0, 0, 0), b"world".to_vec());
    let dir =
        std::env::temp_dir().join(format!("flightbag-archive-contents-{}", std::process::id()));
    let path = dir.join("contents.pmtiles");
    write_pmtiles_archive(
        &tiles,
        (-123.0, 37.0, -121.0, 38.0),
        "2026-11-26",
        "2612",
        &path,
    )
    .unwrap();

    let source = FileRangeSource::new(&path);
    let archive = Archive::open(&source).unwrap();
    let mut read = BTreeMap::new();
    for run in archive.runs_in(&[(0, u64::MAX)]).unwrap() {
        let stored = archive
            .tile_data(run.offset, u64::from(run.length))
            .unwrap();
        let mut tile = Vec::new();
        flate2::read::GzDecoder::new(stored.as_slice())
            .read_to_end(&mut tile)
            .unwrap();
        for id in run.tile_id..run.tile_id + u64::from(run.run_length) {
            let coord = TileCoord::from(TileId::new(id).unwrap());
            read.insert((coord.z(), coord.x(), coord.y()), tile.clone());
        }
    }
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(read.len(), tiles.len());
    assert!(read == tiles, "an archived tile differs from its input");
}
