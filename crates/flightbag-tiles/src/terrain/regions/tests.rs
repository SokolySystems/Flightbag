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
    for y in 0..8u32 {
        for x in 0..8u32 {
            let covering: Vec<&TerrainPack> = packs
                .iter()
                .filter(|p| !p.is_global())
                .filter(|p| (p.x >> (p.z - 3), p.y >> (p.z - 3)) == (x, y))
                .collect();
            let whole = covering.len() == 1 && covering[0].z == 3;
            let quarters = covering.len() == 4
                && covering.iter().all(|p| p.z == 4)
                && covering
                    .iter()
                    .map(|p| (p.x, p.y))
                    .collect::<HashSet<_>>()
                    .len()
                    == 4;
            assert!(
                whole || quarters,
                "zoom-3 tile {x}/{y} is covered by {covering:?}"
            );
        }
    }
}

#[test]
fn slugs_name_their_tile_and_zooms_follow_the_tier() {
    let pack = terrain_pack("z3-2-3").unwrap();
    assert_eq!((pack.z, pack.x, pack.y), (3, 2, 3));
    assert_eq!(
        (pack.min_zoom, pack.max_zoom),
        (REGION_MIN_ZOOM, REGION_MAX_ZOOM)
    );
    assert_eq!(pack.file(), "dem-z3-2-3.pmtiles");
    let quarter = terrain_pack("z4-9-5").unwrap();
    assert_eq!(quarter.title, "Europe Southeast");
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
