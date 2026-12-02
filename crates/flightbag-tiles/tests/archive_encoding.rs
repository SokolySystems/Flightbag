//! Published archives are content-addressed, so the exact bytes the gzip encoder writes are part
//! of the output: a dependency that swaps the workspace's deflate backend (Cargo unifies flate2's
//! features across every crate) changes every published hash and CID without changing a tile.

use std::collections::BTreeMap;

use flightbag_tiles::archive::write_pmtiles_archive;

#[test]
fn vector_archive_bytes_are_pinned() {
    let mut tiles = BTreeMap::new();
    for (i, key) in [(0_u8, 0_u32, 0_u32), (1, 0, 1), (1, 1, 0), (2, 3, 2)]
        .into_iter()
        .enumerate()
    {
        let tile: Vec<u8> = (0..4096_u32)
            .map(|n| u8::try_from((n * 7 + n / 13 + u32::try_from(i).unwrap()) % 251).unwrap())
            .collect();
        tiles.insert(key, tile);
    }
    let dir = std::env::temp_dir().join(format!("flightbag-archive-pin-{}", std::process::id()));
    let path = dir.join("pin.pmtiles");
    let (size, sha256) = write_pmtiles_archive(
        &tiles,
        (-123.0, 37.0, -121.0, 38.0),
        "2026-11-26",
        "2612",
        &path,
    )
    .unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(
        (size, sha256.as_str()),
        (
            20919,
            "a4c90093d40581edbedea55913dd6e8b5be4ba13ec969b833bb905ab57017bb1"
        )
    );
}
