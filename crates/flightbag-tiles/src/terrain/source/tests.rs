use super::*;
use crate::terrain::fixture;

#[test]
fn every_tile_is_found_through_root_and_leaf_directories() {
    let path = fixture::write_upstream("source_all");
    let source = FileRangeSource::new(&path);
    let archive = Archive::open(&source).unwrap();
    assert!(archive.header.clustered);
    assert_ne!(
        archive.header.leaf_offset, 0,
        "the fixture must exercise leaf directories"
    );

    let runs = archive.runs_in(&[(0, u64::MAX)]).unwrap();
    let mut ids = Vec::new();
    for run in &runs {
        let data = archive
            .tile_data(run.offset, u64::from(run.length))
            .unwrap();
        for id in run.tile_id..run.tile_id + u64::from(run.run_length) {
            assert_eq!(data, fixture::tile_bytes(id), "tile {id}");
            ids.push(id);
        }
    }
    assert_eq!(ids, fixture::tile_ids());
}

#[test]
fn runs_are_clipped_to_the_requested_ranges() {
    let path = fixture::write_upstream("source_clip");
    let source = FileRangeSource::new(&path);
    let archive = Archive::open(&source).unwrap();
    let runs = archive.runs_in(&[(10, 20), (5000, 5003)]).unwrap();
    let ids: Vec<u64> = runs
        .iter()
        .flat_map(|r| r.tile_id..r.tile_id + u64::from(r.run_length))
        .collect();
    assert_eq!(ids, (10..20).chain(5000..5003).collect::<Vec<_>>());
}

#[test]
fn a_file_that_is_not_pmtiles_v3_is_refused() {
    assert!(matches!(
        ArchiveHeader::parse(&[0u8; 127]),
        Err(TerrainError::Format(_))
    ));
    let mut v2 = b"PMTiles".to_vec();
    v2.push(2);
    v2.resize(127, 0);
    assert!(matches!(
        ArchiveHeader::parse(&v2),
        Err(TerrainError::Format(_))
    ));
}

#[test]
fn a_short_range_is_an_error() {
    let path = fixture::write_upstream("source_short");
    let size = std::fs::metadata(&path).unwrap().len();
    let source = FileRangeSource::new(&path);
    assert!(matches!(
        source.read_range_blocking(size - 4, 8),
        Err(TerrainError::Source(_))
    ));
}
