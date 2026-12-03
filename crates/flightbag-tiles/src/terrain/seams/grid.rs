//! Decoded elevations of one tile and the statistics a seam is judged by.

use image::ImageFormat;

/// Elevations of one square tile, row-major from the north-west corner, in metres.
#[derive(Clone, Debug, PartialEq)]
pub struct ElevationGrid {
    size: usize,
    metres: Vec<f64>,
}

impl ElevationGrid {
    /// Decodes a Terrarium WebP tile.
    ///
    /// # Errors
    ///
    /// Returns a reason when the bytes are not a square WebP image of even edge.
    pub fn decode(data: &[u8]) -> Result<Self, String> {
        let image = image::load_from_memory_with_format(data, ImageFormat::WebP)
            .map_err(|e| format!("does not decode as WebP: {e}"))?
            .into_rgb8();
        let (width, height) = image.dimensions();
        if width != height || width < 4 || !width.is_multiple_of(2) {
            return Err(format!("is {width}x{height} px, not a square of even edge"));
        }
        let metres = image
            .pixels()
            .map(|p| {
                let [r, g, b] = p.0;
                f64::from(r) * 256.0 + f64::from(g) + f64::from(b) / 256.0 - 32768.0
            })
            .collect();
        Ok(Self {
            size: usize::try_from(width).map_err(|e| e.to_string())?,
            metres,
        })
    }

    /// A grid of `size`² elevations, row-major.
    pub fn from_metres(size: usize, metres: Vec<f64>) -> Option<Self> {
        (size >= 4 && size.is_multiple_of(2) && metres.len() == size * size)
            .then_some(Self { size, metres })
    }

    /// Edge length in pixels.
    pub fn size(&self) -> usize {
        self.size
    }

    /// Elevation at column `col`, row `row`.
    pub fn at(&self, col: usize, row: usize) -> f64 {
        self.metres
            .get(row * self.size + col)
            .copied()
            .unwrap_or(f64::NAN)
    }

    /// Whether every elevation is exactly 0 m, as upstream stores open ocean.
    pub fn is_flat_zero(&self) -> bool {
        self.metres.iter().all(|&m| m == 0.0)
    }

    /// Whether column `index` (`column`) or row `index` is exactly 0 m: open ocean along an edge,
    /// which upstream may leave without a neighbour tile.
    pub fn line_is_zero(&self, index: usize, column: bool) -> bool {
        (0..self.size).all(|i| {
            (if column {
                self.at(index, i)
            } else {
                self.at(i, index)
            }) == 0.0
        })
    }

    /// Whether the quarter `(qx, qy)` is exactly 0 m: open ocean, which upstream may leave
    /// without a child tile.
    pub fn quarter_is_zero(&self, (qx, qy): (usize, usize)) -> bool {
        let half = self.size / 2;
        (0..half).all(|r| (0..half).all(|c| self.at(qx * half + c, qy * half + r) == 0.0))
    }

    /// Full-width rows of exactly 0 m counted inward from the north edge (`from_north`) or the
    /// south edge.
    pub fn zero_rows_from(&self, from_north: bool) -> usize {
        let rows: Box<dyn Iterator<Item = usize>> = if from_north {
            Box::new(0..self.size)
        } else {
            Box::new((0..self.size).rev())
        };
        rows.take_while(|&r| (0..self.size).all(|c| self.at(c, r) == 0.0))
            .count()
    }
}

/// Median of `values`, NaN when empty.
pub fn median(mut values: Vec<f64>) -> f64 {
    if values.is_empty() {
        return f64::NAN;
    }
    values.sort_by(f64::total_cmp);
    let mid = values.len() / 2;
    if !values.len().is_multiple_of(2) {
        values.get(mid).copied().unwrap_or(f64::NAN)
    } else {
        (values.get(mid - 1).copied().unwrap_or(f64::NAN)
            + values.get(mid).copied().unwrap_or(f64::NAN))
            / 2.0
    }
}

/// Median step across the shared edge of `a` and its east (`east`) or south neighbour `b`,
/// less the mean slope on either side of it. Terrain continuous across the edge gives about
/// 0 m however steep it is; a pack drawn from another place or offset in height does not.
pub fn edge_residual(a: &ElevationGrid, b: &ElevationGrid, east: bool) -> f64 {
    let n = a.size.min(b.size);
    let pick = |g: &ElevationGrid, depth: usize, i: usize, far: bool| {
        let d = if far { g.size - 1 - depth } else { depth };
        if east { g.at(d, i) } else { g.at(i, d) }
    };
    median(
        (0..n)
            .map(|i| {
                let (a1, a2) = (pick(a, 0, i, true), pick(a, 1, i, true));
                let (b1, b2) = (pick(b, 0, i, false), pick(b, 1, i, false));
                (b1 - a1) - ((a1 - a2) + (b2 - b1)) / 2.0
            })
            .collect(),
    )
}

/// Median |2×2 mean of `child` − the quarter `(qx, qy)` of `parent` it lies in|: upstream
/// builds each zoom from the one below it, so a pack in step with its parent zoom stays within
/// Terrarium rounding.
pub fn zoom_step(parent: &ElevationGrid, child: &ElevationGrid, (qx, qy): (usize, usize)) -> f64 {
    let half = child.size / 2;
    let mut diffs = Vec::with_capacity(half * half);
    for r in 0..half {
        for c in 0..half {
            let mean = (child.at(2 * c, 2 * r)
                + child.at(2 * c + 1, 2 * r)
                + child.at(2 * c, 2 * r + 1)
                + child.at(2 * c + 1, 2 * r + 1))
                / 4.0;
            diffs.push((mean - parent.at(qx * half + c, qy * half + r)).abs());
        }
    }
    median(diffs)
}
