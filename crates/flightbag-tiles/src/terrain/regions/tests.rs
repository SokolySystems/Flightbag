use std::collections::HashSet;

use super::*;

#[test]
fn the_regional_packs_partition_the_zoom_3_grid() {
    let packs = terrain_packs();
    assert!(packs[0].is_global());
    let mut slugs = HashSet::new();
    for pack in &packs {
        assert!(
            slugs.insert(pack.slug.clone()),
            "duplicate slug {}",
            pack.slug
        );
        assert!(!pack.title.is_empty());
    }
    // Every z5 tile lies under exactly one regional pack: the packs tile the grid exactly.
    for y in 0..32u32 {
        for x in 0..32u32 {
            let covering: Vec<&TerrainPack> = packs
                .iter()
                .filter(|p| !p.is_global())
                .filter(|p| (x >> (5 - p.z), y >> (5 - p.z)) == (p.x, p.y))
                .collect();
            assert_eq!(
                covering.len(),
                1,
                "zoom-5 tile {x}/{y} is covered by {covering:?}"
            );
        }
    }
    for pack in packs.iter().filter(|p| !p.is_global()) {
        assert!(
            (3..=5).contains(&pack.z),
            "{} is not a zoom-3 to 5 tile",
            pack.slug
        );
    }
}

#[test]
fn slugs_name_their_tile_and_zooms_follow_the_tier() {
    let pack = terrain_pack("z3-0-2").unwrap();
    assert_eq!((pack.z, pack.x, pack.y), (3, 0, 2));
    assert_eq!(
        (pack.min_zoom, pack.max_zoom),
        (REGION_MIN_ZOOM, REGION_MAX_ZOOM)
    );
    assert_eq!(pack.file(), "dem-z3-0-2.pmtiles");
    let quarter = terrain_pack("z4-9-4").unwrap();
    assert_eq!(quarter.title, "Europe – Northeast");
    let eighth = terrain_pack("z5-25-12").unwrap();
    assert_eq!(
        eighth.title,
        "China & Southeast Asia – Northwest, Northeast"
    );
    assert!(
        terrain_pack("z3-4-2").is_none(),
        "a split tile has no pack of its own"
    );
    let world = terrain_pack(GLOBAL_SLUG).unwrap();
    assert_eq!((world.min_zoom, world.max_zoom), (0, GLOBAL_MAX_ZOOM));
}

#[test]
fn bounds_are_the_web_mercator_tile() {
    assert_eq!(tile_bounds(0, 0, 0), [-180.0, -85.051129, 180.0, 85.051129]);
    assert_eq!(tile_bounds(3, 4, 2), [0.0, 40.979898, 45.0, 66.51326]);
}
