//! Planning the packs of one upstream posting and copying the tiles of one pack, byte for
//! byte, into its own `PMTiles` archive.

use std::collections::HashMap;
use std::fs::{self, File};
use std::path::Path;

use pmtiles::{Compression, PYRAMID_SIZE_BY_ZOOM, PmTilesWriter, TileCoord, TileId, TileType};

use super::regions::{TerrainPack, terrain_packs};
use super::sanity::{ElevationCheck, SAMPLE_TILES};
use super::source::{Archive, FileRangeSource, TileRun};
use super::{REGION_MAX_ZOOM, TerrainError};

/// `PMTiles` tile type code of WebP.
const WEBP: u8 = 4;
/// Longest single read of tile data.
const MAX_READ_BYTES: u64 = 32 << 20;
/// Unused bytes between two tiles that are still read rather than split into two requests.
const MAX_READ_GAP: u64 = 1 << 20;

/// Size of one pack as the upstream directory describes it.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PackPlan {
    /// Slug of the pack.
    pub slug: String,
    /// Tiles the pack will address.
    pub tiles: u64,
    /// Bytes of the distinct tiles it will store.
    pub tile_bytes: u64,
}

/// Every pack of a posting that holds at least one tile, and the totals they must add up to.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct TerrainPlan {
    /// Packs with tiles, in table order.
    pub packs: Vec<PackPlan>,
    /// Tiles the upstream archive addresses from zoom 0 to the highest pack zoom.
    pub upstream_tiles: u64,
}

/// Half-open tile-ID ranges of the tiles `pack` holds. The Hilbert order numbers the
/// descendants of a tile at each zoom consecutively, so each zoom is one range.
pub fn pack_ranges(pack: &TerrainPack) -> Result<Vec<(u64, u64)>, TerrainError> {
    let base = |z: u8| {
        PYRAMID_SIZE_BY_ZOOM
            .get(usize::from(z))
            .copied()
            .ok_or_else(|| TerrainError::Format(format!("zoom {z} is out of range")))
    };
    if pack.is_global() {
        return Ok(vec![(0, base(pack.max_zoom + 1)?)]);
    }
    let coord = TileCoord::new(pack.z, pack.x, pack.y)
        .map_err(|_| TerrainError::Format(format!("pack {} names no tile", pack.slug)))?;
    let index = TileId::from(coord).value() - base(pack.z)?;
    let mut ranges = Vec::new();
    for z in pack.min_zoom..=pack.max_zoom {
        let span = 1u64 << (2 * u32::from(z - pack.z));
        let start = base(z)? + index * span;
        ranges.push((start, start + span));
    }
    Ok(ranges)
}

/// Checks that `archive` is a clustered, uncompressed WebP pyramid reaching the pack zooms.
///
/// # Errors
///
/// Returns [`TerrainError::Format`] naming the first property that differs.
pub fn check_upstream(archive: &Archive<'_>) -> Result<(), TerrainError> {
    let h = &archive.header;
    if h.tile_type != WEBP || h.tile_compression != 1 {
        return Err(TerrainError::Format(format!(
            "upstream tiles are type {} compression {}, expected uncompressed WebP",
            h.tile_type, h.tile_compression
        )));
    }
    if !h.clustered {
        return Err(TerrainError::Format(
            "upstream archive is not clustered".into(),
        ));
    }
    if h.min_zoom != 0 || h.max_zoom < REGION_MAX_ZOOM {
        return Err(TerrainError::Format(format!(
            "upstream zooms {}-{} do not cover 0-{REGION_MAX_ZOOM}",
            h.min_zoom, h.max_zoom
        )));
    }
    Ok(())
}

/// Sizes every pack of the table from the upstream directory and checks that they hold each
/// upstream tile up to the highest pack zoom exactly once.
///
/// # Errors
///
/// Returns [`TerrainError`] if the directory is unreadable, or [`TerrainError::Table`] if the
/// packs do not partition the upstream tiles.
pub fn plan_packs(archive: &Archive<'_>) -> Result<TerrainPlan, TerrainError> {
    check_upstream(archive)?;
    let top = PYRAMID_SIZE_BY_ZOOM
        .get(usize::from(REGION_MAX_ZOOM) + 1)
        .copied()
        .unwrap_or(u64::MAX);
    let runs = archive.runs_in(&[(0, top)])?;
    let upstream_tiles = runs.iter().map(|r| u64::from(r.run_length)).sum();
    let mut packs = Vec::new();
    let mut counted = 0;
    let mut all_ranges = Vec::new();
    for pack in terrain_packs() {
        let ranges = pack_ranges(&pack)?;
        all_ranges.extend(ranges.iter().map(|&(lo, hi)| (lo, hi, pack.slug.clone())));
        let (tiles, tile_bytes) = measure(&runs, &ranges);
        counted += tiles;
        if tiles > 0 {
            packs.push(PackPlan {
                slug: pack.slug,
                tiles,
                tile_bytes,
            });
        }
    }
    // Disjoint ranges whose tiles add up to the upstream count hold every upstream tile once.
    all_ranges.sort();
    for pair in all_ranges.windows(2) {
        if let [a, b] = pair
            && b.0 < a.1
        {
            return Err(TerrainError::Table(format!(
                "packs {} and {} overlap",
                a.2, b.2
            )));
        }
    }
    if counted != upstream_tiles {
        return Err(TerrainError::Table(format!(
            "the packs hold {counted} tiles, upstream has {upstream_tiles} up to zoom {REGION_MAX_ZOOM}"
        )));
    }
    Ok(TerrainPlan {
        packs,
        upstream_tiles,
    })
}

/// Tiles and distinct tile bytes of the sorted `runs` inside `ranges`.
fn measure(runs: &[TileRun], ranges: &[(u64, u64)]) -> (u64, u64) {
    let mut tiles = 0;
    let mut seen = std::collections::HashSet::new();
    let mut bytes = 0;
    for &(lo, hi) in ranges {
        let first = runs.partition_point(|r| r.tile_id + u64::from(r.run_length) <= lo);
        for run in runs.get(first..).unwrap_or_default() {
            if run.tile_id >= hi {
                break;
            }
            let start = run.tile_id.max(lo);
            let stop = (run.tile_id + u64::from(run.run_length)).min(hi);
            tiles += stop - start;
            if seen.insert(run.offset) {
                bytes += u64::from(run.length);
            }
        }
    }
    (tiles, bytes)
}

/// What [`write_pack`] wrote.
#[derive(Clone, Debug, PartialEq)]
pub struct WrittenPack {
    /// Tiles the pack addresses.
    pub tiles: u64,
    /// Byte length of the archive.
    pub size_bytes: u64,
    /// Decoded elevations of the sampled tiles.
    pub elevation: ElevationCheck,
}

/// Tile-ID ranges with the hash of the bytes every tile in a range holds; consecutive IDs
/// holding the same bytes form one range, so two archives compare equal exactly when they
/// address the same tiles with the same bytes.
type TileSpans = Vec<(u64, u64, u64)>;

fn push_span(spans: &mut TileSpans, start: u64, end: u64, data: &[u8]) {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    std::hash::Hash::hash(data, &mut hasher);
    let hash = std::hash::Hasher::finish(&hasher);
    match spans.last_mut() {
        Some(last) if last.1 == start && last.2 == hash => last.1 = end,
        _ => spans.push((start, end, hash)),
    }
}

/// Copies the tiles of `pack` from `archive` into a new archive at `out`, describing them with
/// `metadata` (JSON), then reads the archive back to prove it addresses exactly the upstream
/// tiles of the pack with the same bytes. Up to [`SAMPLE_TILES`] distinct tiles are decoded on
/// the way. An archive that fails a check, or of more than `max_bytes`, is removed again.
///
/// # Errors
///
/// Returns [`TerrainError`] on a read or write failure, [`TerrainError::Empty`] when upstream
/// holds no tile of the pack, [`TerrainError::Elevation`] for an implausible sampled tile,
/// [`TerrainError::Copy`] when the archive read back differs, and [`TerrainError::TooLarge`]
/// past `max_bytes`.
pub fn write_pack(
    archive: &Archive<'_>,
    pack: &TerrainPack,
    metadata: &str,
    out: &Path,
    max_bytes: u64,
) -> Result<WrittenPack, TerrainError> {
    check_upstream(archive)?;
    let runs = archive.runs_in(&pack_ranges(pack)?)?;
    if runs.is_empty() {
        return Err(TerrainError::Empty(pack.slug.clone()));
    }
    let written =
        copy_tiles(archive, pack, &runs, metadata, out).and_then(|(tiles, spans, elevation)| {
            check_copy(out, &spans, &pack.slug)?;
            Ok((tiles, elevation))
        });
    let (tiles, elevation) = match written {
        Ok(written) => written,
        Err(e) => {
            fs::remove_file(out).ok();
            return Err(e);
        }
    };
    let size_bytes = fs::metadata(out)
        .map_err(|source| TerrainError::Io {
            path: out.to_path_buf(),
            source,
        })?
        .len();
    if size_bytes > max_bytes {
        fs::remove_file(out).ok();
        return Err(TerrainError::TooLarge {
            slug: pack.slug.clone(),
            size_bytes,
            max_bytes,
        });
    }
    Ok(WrittenPack {
        tiles,
        size_bytes,
        elevation,
    })
}

/// Writes the tiles of `runs` to `out`; returns the tile count, the spans written and the
/// elevation check of the sampled tiles.
fn copy_tiles(
    archive: &Archive<'_>,
    pack: &TerrainPack,
    runs: &[TileRun],
    metadata: &str,
    out: &Path,
) -> Result<(u64, TileSpans, ElevationCheck), TerrainError> {
    let writer_error = |e: pmtiles::PmtError| TerrainError::Writer {
        path: out.to_path_buf(),
        reason: e.to_string(),
    };
    let [min_lon, min_lat, max_lon, max_lat] = pack.bounds();
    let file = File::create(out).map_err(|source| TerrainError::Io {
        path: out.to_path_buf(),
        source,
    })?;
    let mut writer = PmTilesWriter::new(TileType::Webp)
        .tile_compression(Compression::None)
        .internal_compression(Compression::Gzip)
        .min_zoom(pack.min_zoom)
        .max_zoom(pack.max_zoom)
        .bounds(min_lon, min_lat, max_lon, max_lat)
        .center_zoom(pack.min_zoom)
        .center((min_lon + max_lon) / 2.0, (min_lat + max_lat) / 2.0)
        .metadata(metadata)
        .create(file)
        .map_err(writer_error)?;

    let mut reader = TileReader::new(archive, runs);
    let stride = (reader.references.len() as u64 / SAMPLE_TILES).max(1);
    let mut sampled = std::collections::HashSet::new();
    let mut elevation = ElevationCheck::new();
    let mut spans = TileSpans::new();
    let mut tiles = 0u64;
    for run in runs {
        let data = reader.tile(run)?;
        let end = run.tile_id + u64::from(run.run_length);
        if sampled.insert(run.offset) && (sampled.len() as u64 - 1).is_multiple_of(stride) {
            let coord = TileCoord::from(TileId::new(run.tile_id).ok_or_else(|| {
                TerrainError::Format(format!("tile ID {} is out of range", run.tile_id))
            })?);
            elevation.add(&pack.slug, (coord.z(), coord.x(), coord.y()), &data)?;
        }
        push_span(&mut spans, run.tile_id, end, &data);
        for id in run.tile_id..end {
            let tile_id = TileId::new(id)
                .ok_or_else(|| TerrainError::Format(format!("tile ID {id} is out of range")))?;
            writer
                .add_raw_tile(TileCoord::from(tile_id), &data)
                .map_err(writer_error)?;
            tiles += 1;
        }
    }
    writer.finalize().map_err(writer_error)?;
    Ok((tiles, spans, elevation))
}

/// Fails unless the archive at `out` addresses exactly the tiles of `spans` with their bytes.
fn check_copy(out: &Path, spans: &TileSpans, slug: &str) -> Result<(), TerrainError> {
    if read_spans(out)? != *spans {
        return Err(TerrainError::Copy(format!(
            "{} does not hold exactly the upstream tiles of {slug}",
            out.display()
        )));
    }
    Ok(())
}

/// The spans of every tile the archive at `path` addresses.
fn read_spans(path: &Path) -> Result<TileSpans, TerrainError> {
    let source = FileRangeSource::new(path);
    let copy = Archive::open(&source)?;
    let runs = copy.runs_in(&[(0, u64::MAX)])?;
    let mut reader = TileReader::new(&copy, &runs);
    let mut spans = TileSpans::new();
    for run in &runs {
        let data = reader.tile(run)?;
        push_span(
            &mut spans,
            run.tile_id,
            run.tile_id + u64::from(run.run_length),
            &data,
        );
    }
    Ok(spans)
}

/// Serves tile bytes from a few large reads. Tiles of a clustered archive follow each other in
/// tile-ID order, so reads advance through the data section; a tile shared by many IDs (open
/// ocean) is kept once read.
struct TileReader<'a, 'b> {
    archive: &'a Archive<'b>,
    /// `(offset, end)` of every planned read, ordered by offset.
    reads: Vec<(u64, u64)>,
    current: Option<(u64, Vec<u8>)>,
    shared: HashMap<u64, Vec<u8>>,
    references: HashMap<u64, u32>,
}

impl<'a, 'b> TileReader<'a, 'b> {
    fn new(archive: &'a Archive<'b>, runs: &[TileRun]) -> Self {
        let mut references: HashMap<u64, u32> = HashMap::new();
        let mut tiles: Vec<(u64, u64)> = Vec::new();
        for run in runs {
            let count = references.entry(run.offset).or_insert(0);
            if *count == 0 {
                tiles.push((run.offset, run.offset + u64::from(run.length)));
            }
            *count += 1;
        }
        tiles.sort_unstable();
        let mut reads: Vec<(u64, u64)> = Vec::new();
        for (start, end) in tiles {
            match reads.last_mut() {
                Some(last) if start <= last.1 + MAX_READ_GAP && end - last.0 <= MAX_READ_BYTES => {
                    last.1 = last.1.max(end);
                }
                _ => reads.push((start, end)),
            }
        }
        Self {
            archive,
            reads,
            current: None,
            shared: HashMap::new(),
            references,
        }
    }

    fn tile(&mut self, run: &TileRun) -> Result<Vec<u8>, TerrainError> {
        if let Some(data) = self.shared.get(&run.offset) {
            return Ok(data.clone());
        }
        let end = run.offset + u64::from(run.length);
        let loaded = self.current.as_ref().is_some_and(|(start, bytes)| {
            *start <= run.offset && end <= start + bytes.len() as u64
        });
        if !loaded {
            let index = self.reads.partition_point(|&(_, read_end)| read_end < end);
            let &(start, read_end) = self
                .reads
                .get(index)
                .filter(|&&(start, _)| start <= run.offset)
                .ok_or_else(|| {
                    TerrainError::Format(format!("no read covers offset {}", run.offset))
                })?;
            self.current = Some((start, self.archive.tile_data(start, read_end - start)?));
        }
        let data = self
            .current
            .as_ref()
            .and_then(|(start, bytes)| {
                let from = usize::try_from(run.offset - start).ok()?;
                bytes.get(from..from + usize::try_from(run.length).ok()?)
            })
            .map(<[u8]>::to_vec)
            .ok_or_else(|| {
                TerrainError::Format(format!("tile at {} is out of its read", run.offset))
            })?;
        if self.references.get(&run.offset).is_some_and(|&n| n > 1) {
            self.shared.insert(run.offset, data.clone());
        }
        Ok(data)
    }
}

#[cfg(test)]
mod tests;
