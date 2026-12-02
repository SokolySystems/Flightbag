use super::*;
use crate::manifest::RollingEntry;
use crate::terrain::regions::terrain_pack;

fn record(slug: &str) -> PublishedTerrainPack {
    PublishedTerrainPack::new(
        &terrain_pack(slug).unwrap(),
        BuiltPack {
            effective_date: "2026-09-11",
            url: format!("https://example.invalid/terrain-2026-09-11/dem-{slug}.pmtiles"),
            size_bytes: 42,
            sha256_hex: "a".repeat(64),
            ipfs_cid: "bafyexample".to_owned(),
            tiles: 7,
            upstream: TerrainUpstream {
                url: "https://example.invalid/planet.pmtiles".to_owned(),
                etag: "\"e\"".to_owned(),
                last_modified: "Fri, 11 Sep 2026 10:00:00 GMT".to_owned(),
                size_bytes: 1,
                posting_sha256_hex: "b".repeat(64),
            },
            elevation_check: ElevationCheck {
                sampled_tiles: 1,
                min_m: 0.0,
                max_m: 1.0,
            },
        },
    )
    .unwrap()
}

#[test]
fn the_validity_window_is_years_long_and_survives_leap_days() {
    assert_eq!(years_later("2026-09-11", 5).unwrap(), "2031-09-11");
    assert_eq!(years_later("2028-02-29", 5).unwrap(), "2033-02-28");
    assert_eq!(years_later("2028-02-29", 4).unwrap(), "2032-02-29");
    assert!(years_later("2026-9-11", 5).is_err());
    let r = record("world");
    assert_eq!(r.effective_from_utc, "2026-09-11T00:00:00Z");
    assert_eq!(r.effective_until_utc, "2031-09-11T00:00:00Z");
}

#[test]
fn records_become_manifest_entries_carrying_encoding_and_attribution() {
    let dir =
        std::env::temp_dir().join(format!("flightbag_terrain_records_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for r in [record("world"), record("z4-4-6")] {
        std::fs::write(dir.join(r.record_file()), serde_json::to_vec(&r).unwrap()).unwrap();
    }
    std::fs::write(dir.join("terrain-edition.json"), b"{}").unwrap();
    let entries = read_terrain_entries(&dir).unwrap();
    assert_eq!(entries.len(), 2);
    let world = &entries[0];
    assert_eq!(world.authority, "world_terrain_dem");
    assert_eq!(entries[1].authority, "world_terrain_dem_region");
    assert_eq!(world.ipfs_cid.as_deref(), Some("bafyexample"));
    assert_eq!(world.storage, ArtifactStorage::ReleaseOnly);
    assert_eq!(world.title.as_deref(), Some("World"));

    let json = serde_json::to_value(world).unwrap();
    assert_eq!(json["tile_format"], "webp");
    assert_eq!(json["tile_size"], 512);
    assert_eq!(json["encoding"], "terrarium");
    assert!(json["attribution"].as_str().unwrap().contains("Mapterhorn"));
    let back: RollingEntry = serde_json::from_value(json).unwrap();
    assert_eq!(&back, world);
}

#[test]
fn entries_of_other_products_carry_no_terrain_fields() {
    let mut json = serde_json::to_value(read_terrain_entries_of(record("world"))).unwrap();
    for key in ["tile_format", "tile_size", "encoding", "attribution"] {
        json.as_object_mut().unwrap().remove(key);
    }
    let entry: RollingEntry = serde_json::from_value(json).unwrap();
    assert_eq!(entry.terrain, None);
    let again = serde_json::to_value(&entry).unwrap();
    assert!(again.get("encoding").is_none() && again.get("attribution").is_none());
}

fn read_terrain_entries_of(record: PublishedTerrainPack) -> RollingEntry {
    record.into_entry()
}
