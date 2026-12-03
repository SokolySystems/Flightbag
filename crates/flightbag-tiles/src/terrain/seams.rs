//! Seam checks across terrain packs: where two packs, two zooms or the Mercator edge meet, a
//! client stitches tiles from different files, so a pack offset in height, cut short, drawn from
//! the wrong place or missing a tile shows there as a cliff or a hole. Sampled tiles along every
//! seam of the given packs are compared, and the verdicts collected in a [`SeamReport`].

mod grid;

use std::collections::HashMap;

pub use grid::{ElevationGrid, edge_residual, zoom_step};
use pmtiles::{TileCoord, TileId};
use serde::Serialize;

use super::{Archive, TerrainError, TerrainPack};

/// Largest median zoom step: upstream steps stay at Terrarium rounding (0.25 m in steep
/// mountains too), so 1 m catches a pack offset by a metre.
pub const ZOOM_TOLERANCE_M: f64 = 1.0;
/// Largest median edge residual: continuous mountain edges stay within about 2 m at z8, while
/// a pack cut short or drawn from elsewhere steps by tens to thousands of metres.
pub const EDGE_TOLERANCE_M: f64 = 10.0;
/// Latitude past which upstream holds no elevation (the rows to 85.0511° are 0 m); a polar cap
/// owns everything poleward of it.
pub const KNOWN_GAP_LAT: f64 = 85.0;

/// One tile, `z/x/y`.
pub type Tile = (u8, u32, u32);

/// A pack and the archive holding its tiles.
pub struct SeamPack<'a> {
    /// Its row of the pack table.
    pub pack: TerrainPack,
    /// Its tiles.
    pub archive: Archive<'a>,
}

/// One seam that failed.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SeamFailure {
    /// Which seam: kind and tiles.
    pub seam: String,
    /// What is wrong with it.
    pub reason: String,
}

/// Verdicts over every sampled seam.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct SeamReport {
    /// Seams compared.
    pub compared: u64,
    /// Seams of open ocean, or Arctic tiles of open ocean, that cannot show a gap.
    pub skipped: u64,
    /// Largest median zoom step seen, metres.
    pub worst_zoom_m: f64,
    /// Largest |median edge residual| seen, metres.
    pub worst_edge_m: f64,
    /// Polar tiles whose 0 m rows stop at [`KNOWN_GAP_LAT`]: the upstream gap, not a fault.
    pub known_gaps: Vec<String>,
    /// Seams that failed.
    pub failures: Vec<SeamFailure>,
}

/// Samples `samples` positions along every east, south and polar edge of each regional pack
/// at its lowest and highest zoom, and checks the edge against its neighbour, each edge tile
/// against its parent zoom, and the polar rows against [`KNOWN_GAP_LAT`].
///
/// # Errors
///
/// Returns [`TerrainError`] when an archive cannot be read; a bad tile is a failure in the
/// report, not an error.
pub fn check_seams(packs: &[SeamPack<'_>], samples: u32) -> Result<SeamReport, TerrainError> {
    let mut checker = Checker {
        packs,
        tiles: HashMap::new(),
        report: SeamReport::default(),
    };
    for seam_pack in packs.iter().filter(|p| !p.pack.is_global()) {
        let pack = &seam_pack.pack;
        for z in [pack.min_zoom, pack.max_zoom] {
            let span = 1u32 << (z - pack.z);
            let (x0, y0, n) = (pack.x * span, pack.y * span, 1u32 << z);
            for k in 0..samples {
                let along =
                    ((2 * u64::from(k) + 1) * u64::from(span) / (2 * u64::from(samples))) as u32;
                let east = (z, x0 + span - 1, y0 + along);
                checker.edge(east, (z, (x0 + span) % n, y0 + along), true)?;
                checker.zoom(east)?;
                let south = (z, x0 + along, y0 + span - 1);
                if y0 + span < n {
                    checker.edge(south, (z, x0 + along, y0 + span), false)?;
                } else {
                    checker.polar(south, false)?;
                }
                checker.zoom(south)?;
                if y0 == 0 {
                    checker.polar((z, x0 + along, 0), true)?;
                }
            }
        }
    }
    Ok(checker.report)
}

/// A tile looked up in the packs.
enum Held {
    /// No given pack covers it.
    Outside,
    /// The covering pack holds no such tile.
    Absent(String),
    /// Decoded.
    Grid(String, ElevationGrid),
}

struct Checker<'p, 'a> {
    packs: &'p [SeamPack<'a>],
    tiles: HashMap<Tile, std::rc::Rc<Held>>,
    report: SeamReport,
}

impl Checker<'_, '_> {
    fn tile(&mut self, (z, x, y): Tile) -> Result<std::rc::Rc<Held>, TerrainError> {
        if let Some(held) = self.tiles.get(&(z, x, y)) {
            return Ok(held.clone());
        }
        let held = std::rc::Rc::new(self.look_up((z, x, y))?);
        self.tiles.insert((z, x, y), held.clone());
        Ok(held)
    }

    fn look_up(&self, (z, x, y): Tile) -> Result<Held, TerrainError> {
        let Some(owner) = self.packs.iter().find(|p| covers(&p.pack, (z, x, y))) else {
            return Ok(Held::Outside);
        };
        let slug = owner.pack.slug.clone();
        let coord = TileCoord::new(z, x, y)
            .map_err(|e| TerrainError::Format(format!("tile {z}/{x}/{y}: {e}")))?;
        let id = TileId::from(coord).value();
        let Some(run) = owner.archive.runs_in(&[(id, id + 1)])?.into_iter().next() else {
            return Ok(Held::Absent(slug));
        };
        let data = owner.archive.tile_data(run.offset, u64::from(run.length))?;
        match ElevationGrid::decode(&data) {
            Ok(grid) => Ok(Held::Grid(slug, grid)),
            Err(reason) => Err(TerrainError::Elevation {
                slug,
                tile: format!("{z}/{x}/{y}"),
                reason,
            }),
        }
    }

    fn fail(&mut self, seam: String, reason: String) {
        self.report.compared += 1;
        self.report.failures.push(SeamFailure { seam, reason });
    }

    fn edge(&mut self, a: Tile, b: Tile, east: bool) -> Result<(), TerrainError> {
        let (ha, hb) = (self.tile(a)?, self.tile(b)?);
        let seam = format!("edge {} | {}", name(a), name(b));
        match (&*ha, &*hb) {
            (Held::Grid(pa, ga), Held::Grid(pb, gb)) => {
                if pa == pb {
                    return Ok(());
                }
                let residual = edge_residual(ga, gb, east);
                self.report.worst_edge_m = self.report.worst_edge_m.max(residual.abs());
                if residual.abs() > EDGE_TOLERANCE_M || residual.is_nan() {
                    self.fail(
                        seam,
                        format!("{pa} and {pb} step {residual:.2} m across the edge"),
                    );
                } else {
                    self.report.compared += 1;
                }
            }
            (Held::Grid(p, g), Held::Absent(q)) | (Held::Absent(q), Held::Grid(p, g)) => {
                // The present tile's line along the shared edge: upstream leaves out tiles of
                // open ocean, so a gap is a fault only where land reaches it.
                let present_first = matches!(&*hb, Held::Absent(_));
                let index = if present_first { g.size() - 1 } else { 0 };
                if g.line_is_zero(index, east) {
                    self.report.skipped += 1;
                } else {
                    self.fail(seam, format!("{q} lacks the tile next to land in {p}"));
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn zoom(&mut self, child: Tile) -> Result<(), TerrainError> {
        let (z, x, y) = child;
        if z == 0 {
            return Ok(());
        }
        let parent = (z - 1, x / 2, y / 2);
        let (hc, hp) = (self.tile(child)?, self.tile(parent)?);
        let seam = format!("zoom {} in {}", name(child), name(parent));
        match (&*hc, &*hp) {
            (Held::Grid(pc, gc), Held::Grid(pp, gp)) => {
                if gc.size() != gp.size() {
                    self.fail(
                        seam,
                        format!(
                            "{pc} tiles are {} px, {pp} tiles {} px",
                            gc.size(),
                            gp.size()
                        ),
                    );
                    return Ok(());
                }
                let step = zoom_step(gp, gc, ((x % 2) as usize, (y % 2) as usize));
                self.report.worst_zoom_m = self.report.worst_zoom_m.max(step);
                if step > ZOOM_TOLERANCE_M || step.is_nan() {
                    self.fail(seam, format!("{pc} differs from {pp} by {step:.2} m"));
                } else {
                    self.report.compared += 1;
                }
            }
            (Held::Absent(pc), Held::Grid(pp, gp))
                if !gp.quarter_is_zero(((x % 2) as usize, (y % 2) as usize)) =>
            {
                self.fail(seam, format!("{pc} lacks a tile under land in {pp}"));
            }
            (Held::Grid(pc, gc), Held::Absent(pp)) if !gc.is_flat_zero() => {
                self.fail(seam, format!("{pp} lacks the parent of land in {pc}"));
            }
            (Held::Outside, _) | (_, Held::Outside) => {}
            _ => self.report.skipped += 1,
        }
        Ok(())
    }

    fn polar(&mut self, tile: Tile, north: bool) -> Result<(), TerrainError> {
        let held = self.tile(tile)?;
        let seam = format!("polar {}", name(tile));
        let Held::Grid(pack, grid) = &*held else {
            // Upstream leaves out tiles of open ocean, as along the Arctic edge; the south
            // edge is ice or land all the way round.
            match &*held {
                Held::Absent(pack) if !north => {
                    self.fail(seam, format!("{pack} lacks its tile at the Mercator edge"));
                }
                Held::Absent(_) => self.report.skipped += 1,
                _ => {}
            }
            return Ok(());
        };
        let zero = grid.zero_rows_from(north);
        let gap = gap_rows(tile, grid.size(), north);
        if zero == grid.size() && gap < grid.size() && north {
            // The Arctic Ocean is 0 m too, so the north edge cannot tell a gap from the sea;
            // the south edge is ice or land all the way round.
            self.report.skipped += 1;
        } else if zero > gap + 1 {
            self.fail(
                seam,
                format!("{pack} is 0 m for {zero} rows from the edge, past {KNOWN_GAP_LAT:.3}° ({gap} rows)"),
            );
        } else {
            self.report.compared += 1;
            if zero > 0 {
                self.report.known_gaps.push(format!(
                    "{}: {zero} rows poleward of {KNOWN_GAP_LAT:.3}°",
                    name(tile)
                ));
            }
        }
        Ok(())
    }
}

fn name((z, x, y): Tile) -> String {
    format!("{z}/{x}/{y}")
}

/// Whether `pack` holds tile `z/x/y` by the pack table.
fn covers(pack: &TerrainPack, (z, x, y): Tile) -> bool {
    (pack.min_zoom..=pack.max_zoom).contains(&z)
        && z >= pack.z
        && x >> (z - pack.z) == pack.x
        && y >> (z - pack.z) == pack.y
}

/// Rows of `tile`, counted from its polar edge, whose centres lie poleward of
/// [`KNOWN_GAP_LAT`].
fn gap_rows((z, _, y): Tile, size: usize, north: bool) -> usize {
    let rows = (1u64 << z) as f64 * size as f64;
    (0..size)
        .take_while(|&i| {
            let row = if north { i } else { size - 1 - i };
            let global = f64::from(y) * size as f64 + row as f64 + 0.5;
            let lat = (std::f64::consts::PI * (1.0 - 2.0 * global / rows))
                .sinh()
                .atan()
                .to_degrees();
            lat.abs() > KNOWN_GAP_LAT
        })
        .count()
}

#[cfg(test)]
mod tests;
