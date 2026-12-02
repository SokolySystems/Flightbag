use super::*;
use crate::terrain::fixture;
use crate::terrain::regions::terrain_pack;
use crate::terrain::source::FileRangeSource;

#[test]
fn a_pack_range_holds_exactly_the_descendants_of_its_tile() {
    let pack = terrain_pack("z4-9-5").unwrap();
    let ranges = pack_ranges(&pack).unwrap();
    for z in 8u8..=11 {
        let span = 1u32 << (z - 4);
        for x in (9 * span).saturating_sub(1)..=(10 * span) {
            for y in (5 * span).saturating_sub(1)..=(6 * span) {
                let id = TileId::from(TileCoord::new(z, x, y).unwrap()).value();
                let inside = ranges.iter().any(|&(lo, hi)| lo <= id && id < hi);
                let descendant = x / span == 9 && y / span == 5;
                assert_eq!(inside, descendant, "{z}/{x}/{y}");
            }
        }
    }
    assert_eq!(
        pack_ranges(&terrain_pack("world").unwrap()).unwrap(),
        vec![(0, 21845)]
    );
}

#[test]
fn the_plan_lists_the_packs_with_tiles_and_accounts_for_every_tile() {
    let path = fixture::write_upstream("plan");
    let source = FileRangeSource::new(&path);
    let archive = Archive::open(&source).unwrap();
    let plan = plan_packs(&archive).unwrap();
    let slugs: Vec<&str> = plan.packs.iter().map(|p| p.slug.as_str()).collect();
    assert_eq!(slugs, ["world", "z4-8-4", "z4-4-6"]);
    assert_eq!(plan.upstream_tiles, fixture::tile_ids().len() as u64);
    assert_eq!(plan.packs[2].tiles, 64 + 256 + 1024 + 4096);
}

#[test]
fn a_pack_copies_its_tiles_byte_for_byte_and_reproducibly() {
    let path = fixture::write_upstream("write");
    let source = FileRangeSource::new(&path);
    let archive = Archive::open(&source).unwrap();
    let pack = terrain_pack("z4-8-4").unwrap();
    let out = path.with_file_name("dem-z4-8-4.pmtiles");
    let written = write_pack(&archive, &pack, "{}", &out, u64::MAX).unwrap();
    assert_eq!(written.tiles, 64 + 256 + 1024 + 4096);

    let copy_source = FileRangeSource::new(&out);
    let copy = Archive::open(&copy_source).unwrap();
    assert_eq!(
        (
            copy.header.min_zoom,
            copy.header.max_zoom,
            copy.header.tile_type
        ),
        (8, 11, 4)
    );
    let mut count = 0;
    for run in copy.runs_in(&[(0, u64::MAX)]).unwrap() {
        let data = copy.tile_data(run.offset, u64::from(run.length)).unwrap();
        for id in run.tile_id..run.tile_id + u64::from(run.run_length) {
            assert_eq!(data, fixture::tile_bytes(id));
            count += 1;
        }
    }
    assert_eq!(count, written.tiles);

    let again = path.with_file_name("again.pmtiles");
    write_pack(&archive, &pack, "{}", &again, u64::MAX).unwrap();
    assert_eq!(std::fs::read(&out).unwrap(), std::fs::read(&again).unwrap());
}

#[test]
fn a_pack_over_the_limit_is_refused_and_removed() {
    let path = fixture::write_upstream("limit");
    let source = FileRangeSource::new(&path);
    let archive = Archive::open(&source).unwrap();
    let out = path.with_file_name("dem-world.pmtiles");
    let err = write_pack(&archive, &terrain_pack("world").unwrap(), "{}", &out, 1000).unwrap_err();
    assert!(matches!(err, TerrainError::TooLarge { .. }), "{err}");
    assert!(!out.exists());
}

#[test]
fn a_pack_without_upstream_tiles_is_reported_empty() {
    let path = fixture::write_upstream("empty");
    let source = FileRangeSource::new(&path);
    let archive = Archive::open(&source).unwrap();
    let out = path.with_file_name("dem-z3-0-0.pmtiles");
    let err = write_pack(
        &archive,
        &terrain_pack("z3-0-0").unwrap(),
        "{}",
        &out,
        u64::MAX,
    )
    .unwrap_err();
    assert!(matches!(err, TerrainError::Empty(_)), "{err}");
}

#[test]
fn an_upstream_that_is_not_webp_is_refused() {
    let dir = std::env::temp_dir().join(format!("flightbag_terrain_png_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("planet.pmtiles");
    fixture::write_archive(&path, &fixture::tile_ids(), pmtiles::TileType::Png);
    let source = FileRangeSource::new(&path);
    let archive = Archive::open(&source).unwrap();
    assert!(matches!(plan_packs(&archive), Err(TerrainError::Format(_))));
}

fn planet_with(test: &str, bad: &'static [u8], at: u64) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("flightbag_terrain_{test}_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("planet.pmtiles");
    fixture::write_archive_with(&path, &fixture::tile_ids(), pmtiles::TileType::Webp, |id| {
        if id == at {
            bad.to_vec()
        } else {
            fixture::tile_bytes(id)
        }
    });
    path
}

#[test]
fn void_sentinels_spikes_and_wrong_tile_sizes_fail_the_build() {
    // The first tile of the pack: always sampled.
    let pack = terrain_pack("world").unwrap();
    for (test, bad) in [
        ("void", fixture::VOID),
        ("spike", fixture::SPIKE),
        ("small", fixture::SMALL),
    ] {
        let path = planet_with(test, bad, 1);
        let source = FileRangeSource::new(&path);
        let archive = Archive::open(&source).unwrap();
        let out = path.with_file_name("dem-world.pmtiles");
        let err = write_pack(&archive, &pack, "{}", &out, u64::MAX).unwrap_err();
        assert!(
            matches!(err, TerrainError::Elevation { .. }),
            "{test}: {err}"
        );
        assert!(
            !out.exists(),
            "{test}: a pack failing its check must be removed"
        );
    }
}

#[test]
fn sampled_elevations_are_recorded() {
    let path = fixture::write_upstream("sampled");
    let source = FileRangeSource::new(&path);
    let archive = Archive::open(&source).unwrap();
    let out = path.with_file_name("dem-world.pmtiles");
    let written = write_pack(
        &archive,
        &terrain_pack("world").unwrap(),
        "{}",
        &out,
        u64::MAX,
    )
    .unwrap();
    assert_eq!(
        written.elevation.sampled_tiles, 7,
        "every distinct fixture tile is sampled"
    );
    assert_eq!(
        (written.elevation.min_m, written.elevation.max_m),
        (0.0, 3100.0)
    );
}

#[test]
fn a_copy_differing_from_upstream_in_one_tile_is_refused() {
    let dir = std::env::temp_dir().join(format!("flightbag_terrain_copy_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (same, other) = (dir.join("same.pmtiles"), dir.join("other.pmtiles"));
    let ids = fixture::tile_ids();
    fixture::write_archive(&same, &ids, pmtiles::TileType::Webp);
    fixture::write_archive_with(&other, &ids, pmtiles::TileType::Webp, |id| {
        if id == 5 {
            fixture::OCEAN.to_vec()
        } else {
            fixture::tile_bytes(id)
        }
    });
    let spans = read_spans(&same).unwrap();
    check_copy(&same, &spans, "world").unwrap();
    let err = check_copy(&other, &spans, "world").unwrap_err();
    assert!(matches!(err, TerrainError::Copy(_)), "{err}");
    let fewer: Vec<u64> = ids.iter().copied().filter(|&id| id != 5).collect();
    fixture::write_archive(&other, &fewer, pmtiles::TileType::Webp);
    assert!(
        check_copy(&other, &spans, "world").is_err(),
        "a missing tile must be refused"
    );
}
