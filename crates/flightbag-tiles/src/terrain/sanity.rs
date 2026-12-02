//! Decoded-elevation checks of a pack: every sampled tile must be a 512 px Terrarium image whose
//! elevations are plausible on Earth. A void sentinel (`0x000000`, −32768 m) or a spike is what a
//! broken upstream build leaves, and a client would draw it as a hole or a needle.

use image::ImageFormat;

use super::TerrainError;

/// Tile edge every pack serves, the same as the upstream tile server.
pub const TILE_SIZE: u32 = 512;
/// Lowest plausible elevation in metres (the deepest ocean trench is about −11 000 m).
pub const MIN_ELEVATION_M: f64 = -12_000.0;
/// Highest plausible elevation in metres (Everest is about 8 849 m).
pub const MAX_ELEVATION_M: f64 = 9_000.0;
/// Distinct tiles decoded per pack at most.
pub const SAMPLE_TILES: u64 = 400;

/// What the samples of one pack decoded to.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ElevationCheck {
    /// Distinct tiles decoded.
    pub sampled_tiles: u64,
    /// Lowest elevation seen, metres.
    pub min_m: f64,
    /// Highest elevation seen, metres.
    pub max_m: f64,
}

impl ElevationCheck {
    /// No tile decoded yet.
    pub fn new() -> Self {
        Self {
            sampled_tiles: 0,
            min_m: f64::INFINITY,
            max_m: f64::NEG_INFINITY,
        }
    }

    /// Decodes `data`, the tile `z/x/y` of pack `slug`, and adds it to the check.
    ///
    /// # Errors
    ///
    /// Returns [`TerrainError::Elevation`] if the tile is not a 512 px image or holds an
    /// elevation outside [`MIN_ELEVATION_M`]..=[`MAX_ELEVATION_M`].
    pub fn add(
        &mut self,
        slug: &str,
        (z, x, y): (u8, u32, u32),
        data: &[u8],
    ) -> Result<(), TerrainError> {
        let bad = |reason: String| TerrainError::Elevation {
            slug: slug.to_owned(),
            tile: format!("{z}/{x}/{y}"),
            reason,
        };
        let image = image::load_from_memory_with_format(data, ImageFormat::WebP)
            .map_err(|e| bad(format!("does not decode as WebP: {e}")))?
            .into_rgb8();
        if image.dimensions() != (TILE_SIZE, TILE_SIZE) {
            return Err(bad(format!(
                "is {:?} px, not {TILE_SIZE}",
                image.dimensions()
            )));
        }
        let (mut low, mut high) = (f64::INFINITY, f64::NEG_INFINITY);
        for pixel in image.pixels() {
            let [r, g, b] = pixel.0;
            let metres = f64::from(r) * 256.0 + f64::from(g) + f64::from(b) / 256.0 - 32768.0;
            low = low.min(metres);
            high = high.max(metres);
        }
        if low < MIN_ELEVATION_M || high > MAX_ELEVATION_M {
            return Err(bad(format!("holds elevations {low} m to {high} m")));
        }
        self.sampled_tiles += 1;
        self.min_m = self.min_m.min(low);
        self.max_m = self.max_m.max(high);
        Ok(())
    }
}

impl Default for ElevationCheck {
    fn default() -> Self {
        Self::new()
    }
}
