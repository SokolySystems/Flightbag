//! The fixed table of terrain packs. A regional pack holds every z8–z10 tile under one Web
//! Mercator tile: a zoom-3 tile, or one zoom-4 quarter of a zoom-3 tile whose terrain is too
//! large for a single pack. Slugs name that tile, so a pack keeps its slug across editions.

use super::{GLOBAL_MAX_ZOOM, REGION_MAX_ZOOM, REGION_MIN_ZOOM};

/// Slug of the global pack.
pub const GLOBAL_SLUG: &str = "world";

/// Zoom-3 tiles split into their zoom-4 quarters: each holds more than 1.3 GiB at z8–z10, and
/// a quarter of each leaves room for the source to grow well below the per-file limit.
const SPLIT_Z3: [(u32, u32); 6] = [(1, 2), (4, 2), (4, 3), (5, 2), (6, 2), (6, 3)];

/// Names of the zoom-3 tiles, row by row from the north (`y` 0–7), west to east (`x` 0–7).
const Z3_NAMES: [[&str; 8]; 8] = [
    [
        "Arctic Ocean, Alaska North",
        "Arctic Ocean, Canada West",
        "Arctic Canada & Greenland North",
        "Greenland North & Arctic Ocean",
        "Svalbard & Arctic Ocean",
        "Franz Josef Land & Arctic Ocean",
        "Severnaya Zemlya & Arctic Ocean",
        "New Siberian Islands & Arctic Ocean",
    ],
    [
        "Alaska North Slope",
        "Arctic Canada West",
        "Baffin Island & Greenland West",
        "Greenland East",
        "Scandinavia North & Barents Sea",
        "Russian Arctic West",
        "Siberia North",
        "Chukotka & Siberia Northeast",
    ],
    [
        "Alaska & Aleutians",
        "Western Canada & US Northwest",
        "Eastern Canada & US Northeast",
        "Iceland, British Isles & Iberia North",
        "Europe",
        "Russia, Kazakhstan & Central Asia",
        "Siberia, Mongolia & Northeast China",
        "Russian Far East & Kamchatka",
    ],
    [
        "Hawaii & Central Pacific",
        "US Southwest & Mexico",
        "US Southeast, Caribbean & Central America",
        "Northwest Africa & Atlantic Islands",
        "North Africa, Mediterranean & Middle East",
        "Arabia, Iran & South Asia",
        "China & Southeast Asia",
        "Japan & Western Pacific",
    ],
    [
        "French Polynesia & South Pacific",
        "Eastern Pacific & Galapagos",
        "South America West",
        "Brazil East & South Atlantic",
        "Central & Southern Africa",
        "Madagascar & Indian Ocean",
        "Indonesia & Western Australia",
        "Eastern Australia & Melanesia",
    ],
    [
        "South Pacific West",
        "South Pacific East",
        "Patagonia & Chile South",
        "South Georgia & South Atlantic",
        "Southern Ocean, Africa South",
        "Kerguelen & Southern Indian Ocean",
        "Southern Ocean, Australia South",
        "Tasmania & New Zealand",
    ],
    [
        "Antarctica, Ross Sea East",
        "Antarctica, Marie Byrd Land",
        "Antarctic Peninsula",
        "Antarctica, Weddell Sea",
        "Antarctica, Queen Maud Land",
        "Antarctica, Enderby Land",
        "Antarctica, Wilkes Land West",
        "Antarctica, Victoria Land",
    ],
    [
        "Antarctica Interior, Ross Ice Shelf",
        "Antarctica Interior, Marie Byrd Land",
        "Antarctica Interior, Ellsworth Land",
        "Antarctica Interior, Ronne Ice Shelf",
        "Antarctica Interior, Queen Maud Land",
        "Antarctica Interior, Dome Argus",
        "Antarctica Interior, Dome Concordia",
        "Antarctica Interior, Transantarctic",
    ],
];

const QUARTERS: [&str; 4] = ["Northwest", "Northeast", "Southwest", "Southeast"];

/// One pack of the table.
#[derive(Clone, Debug, PartialEq)]
pub struct TerrainPack {
    /// Stable identifier, also the file stem after `dem-`.
    pub slug: String,
    /// Human label.
    pub title: String,
    /// Zoom of the tile the pack covers (0 for the global pack).
    pub z: u8,
    /// Tile X.
    pub x: u32,
    /// Tile Y.
    pub y: u32,
    /// Lowest zoom the pack holds.
    pub min_zoom: u8,
    /// Highest zoom the pack holds.
    pub max_zoom: u8,
}

impl TerrainPack {
    /// File name of the pack.
    pub fn file(&self) -> String {
        format!("dem-{}.pmtiles", self.slug)
    }

    /// Whether this is the global pack.
    pub fn is_global(&self) -> bool {
        self.slug == GLOBAL_SLUG
    }

    /// `[min_lon, min_lat, max_lon, max_lat]` of the tile the pack covers.
    pub fn bounds(&self) -> [f64; 4] {
        tile_bounds(self.z, self.x, self.y)
    }
}

/// `[min_lon, min_lat, max_lon, max_lat]` of Web Mercator tile `z/x/y`, rounded to 1e-6°.
pub fn tile_bounds(z: u8, x: u32, y: u32) -> [f64; 4] {
    let n = f64::from(1u32 << z);
    let lon = |x: u32| f64::from(x) / n * 360.0 - 180.0;
    let lat = |y: u32| {
        (std::f64::consts::PI * (1.0 - 2.0 * f64::from(y) / n))
            .sinh()
            .atan()
            .to_degrees()
    };
    let round = |v: f64| (v * 1e6).round() / 1e6;
    [
        round(lon(x)),
        round(lat(y + 1)),
        round(lon(x + 1)),
        round(lat(y)),
    ]
}

/// The global pack, then the regional packs row by row from the north, west to east.
pub fn terrain_packs() -> Vec<TerrainPack> {
    let mut packs = vec![TerrainPack {
        slug: GLOBAL_SLUG.to_owned(),
        title: "World".to_owned(),
        z: 0,
        x: 0,
        y: 0,
        min_zoom: 0,
        max_zoom: GLOBAL_MAX_ZOOM,
    }];
    for (y, row) in (0u32..).zip(Z3_NAMES) {
        for (x, name) in (0u32..).zip(row) {
            if !SPLIT_Z3.contains(&(x, y)) {
                packs.push(region(format!("z3-{x}-{y}"), name.to_owned(), 3, x, y));
                continue;
            }
            for (i, quarter) in (0u32..).zip(QUARTERS) {
                let (qx, qy) = (2 * x + i % 2, 2 * y + i / 2);
                packs.push(region(
                    format!("z4-{qx}-{qy}"),
                    format!("{name} {quarter}"),
                    4,
                    qx,
                    qy,
                ));
            }
        }
    }
    packs
}

/// The pack named `slug`.
pub fn terrain_pack(slug: &str) -> Option<TerrainPack> {
    terrain_packs().into_iter().find(|p| p.slug == slug)
}

fn region(slug: String, title: String, z: u8, x: u32, y: u32) -> TerrainPack {
    TerrainPack {
        slug,
        title,
        z,
        x,
        y,
        min_zoom: REGION_MIN_ZOOM,
        max_zoom: REGION_MAX_ZOOM,
    }
}

#[cfg(test)]
mod tests;
