//! Reading a `PMTiles` v3 archive through byte ranges: its header, the directory entries in
//! chosen tile-ID ranges, and the tile bytes they address. Only what a range selection needs is
//! fetched, so one region of a planet-sized remote archive costs a few large reads.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use flate2::read::GzDecoder;

use super::TerrainError;

/// Length of the fixed `PMTiles` v3 header.
pub const HEADER_BYTES: u64 = 127;

/// A source of byte ranges of one archive.
pub trait RangeSource {
    /// Exactly `length` bytes starting at `offset`.
    ///
    /// # Errors
    ///
    /// Returns [`TerrainError`] when the range cannot be read in full.
    fn read_range_blocking(&self, offset: u64, length: u64) -> Result<Vec<u8>, TerrainError>;
}

/// An archive on the local file system.
pub struct FileRangeSource {
    path: PathBuf,
}

impl FileRangeSource {
    /// Reads ranges of the archive at `path`.
    pub fn new(path: &Path) -> Self {
        Self {
            path: path.to_path_buf(),
        }
    }
}

impl RangeSource for FileRangeSource {
    fn read_range_blocking(&self, offset: u64, length: u64) -> Result<Vec<u8>, TerrainError> {
        let io = |source| TerrainError::Io {
            path: self.path.clone(),
            source,
        };
        let mut file = File::open(&self.path).map_err(io)?;
        file.seek(SeekFrom::Start(offset)).map_err(io)?;
        // Sized up front: a buffer grown by doubling leaves freed blocks the allocator keeps.
        let mut bytes = Vec::with_capacity(usize::try_from(length).unwrap_or(0));
        file.take(length).read_to_end(&mut bytes).map_err(io)?;
        if bytes.len() as u64 != length {
            return Err(TerrainError::Source(format!(
                "{}: range {offset}+{length} runs past the end",
                self.path.display()
            )));
        }
        Ok(bytes)
    }
}

/// The fields of a `PMTiles` v3 header the extraction relies on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchiveHeader {
    /// Offset and length of the root directory.
    pub root: (u64, u64),
    /// Offset and length of the JSON metadata.
    pub metadata: (u64, u64),
    /// Offset of the leaf directory section.
    pub leaf_offset: u64,
    /// Offset of the tile data section.
    pub data_offset: u64,
    /// Whether tiles are stored in tile-ID order.
    pub clustered: bool,
    /// Compression of directories and metadata (`PMTiles` code; 1 none, 2 gzip).
    pub internal_compression: u8,
    /// Compression of tiles (`PMTiles` code; 1 none).
    pub tile_compression: u8,
    /// Tile type (`PMTiles` code; 4 WebP).
    pub tile_type: u8,
    /// Lowest zoom stored.
    pub min_zoom: u8,
    /// Highest zoom stored.
    pub max_zoom: u8,
}

impl ArchiveHeader {
    /// Decodes the first [`HEADER_BYTES`] of an archive.
    ///
    /// # Errors
    ///
    /// Returns [`TerrainError::Format`] for anything but a `PMTiles` v3 header.
    pub fn parse(bytes: &[u8]) -> Result<Self, TerrainError> {
        let field = |at: usize| -> Result<u64, TerrainError> {
            bytes
                .get(at..at + 8)
                .and_then(|b| <[u8; 8]>::try_from(b).ok())
                .map(u64::from_le_bytes)
                .ok_or_else(|| TerrainError::Format("truncated PMTiles header".into()))
        };
        let byte = |at: usize| -> Result<u8, TerrainError> {
            bytes
                .get(at)
                .copied()
                .ok_or_else(|| TerrainError::Format("truncated PMTiles header".into()))
        };
        if bytes.get(..7) != Some(b"PMTiles".as_slice()) || byte(7)? != 3 {
            return Err(TerrainError::Format("not a PMTiles v3 archive".into()));
        }
        Ok(Self {
            root: (field(8)?, field(16)?),
            metadata: (field(24)?, field(32)?),
            leaf_offset: field(40)?,
            data_offset: field(56)?,
            clustered: byte(96)? == 1,
            internal_compression: byte(97)?,
            tile_compression: byte(98)?,
            tile_type: byte(99)?,
            min_zoom: byte(100)?,
            max_zoom: byte(101)?,
        })
    }
}

/// One run of identical tiles: `run_length` consecutive tile IDs from `tile_id` that all hold
/// the `length` bytes at `offset` of the tile data section.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TileRun {
    /// First tile ID of the run.
    pub tile_id: u64,
    /// Number of consecutive tile IDs.
    pub run_length: u32,
    /// Offset in the tile data section.
    pub offset: u64,
    /// Byte length of the tile.
    pub length: u32,
}

/// Decoded directory entry; `run_length` 0 points at a leaf directory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DirectoryEntry {
    tile_id: u64,
    run_length: u32,
    offset: u64,
    length: u32,
}

/// An opened archive: its header and the source its ranges come from.
pub struct Archive<'a> {
    source: &'a dyn RangeSource,
    /// The archive's header.
    pub header: ArchiveHeader,
    header_bytes: Vec<u8>,
}

impl<'a> Archive<'a> {
    /// Reads the header of the archive behind `source`.
    ///
    /// # Errors
    ///
    /// Returns [`TerrainError`] if the header is unreadable or not `PMTiles` v3.
    pub fn open(source: &'a dyn RangeSource) -> Result<Self, TerrainError> {
        let header_bytes = source.read_range_blocking(0, HEADER_BYTES)?;
        let header = ArchiveHeader::parse(&header_bytes)?;
        if header.internal_compression != 1 && header.internal_compression != 2 {
            return Err(TerrainError::Format(format!(
                "directory compression {} is not supported",
                header.internal_compression
            )));
        }
        Ok(Self {
            source,
            header,
            header_bytes,
        })
    }

    /// The header followed by the root directory as stored, which identify one posting.
    ///
    /// # Errors
    ///
    /// Returns [`TerrainError`] if the root directory cannot be read.
    pub fn posting_bytes(&self) -> Result<Vec<u8>, TerrainError> {
        let mut bytes = self.header_bytes.clone();
        bytes.extend(
            self.source
                .read_range_blocking(self.header.root.0, self.header.root.1)?,
        );
        Ok(bytes)
    }

    /// The archive's JSON metadata, decompressed.
    ///
    /// # Errors
    ///
    /// Returns [`TerrainError`] if the metadata cannot be read or decompressed.
    pub fn metadata(&self) -> Result<Vec<u8>, TerrainError> {
        let (offset, length) = self.header.metadata;
        let raw = self.source.read_range_blocking(offset, length)?;
        self.decompress(raw)
    }

    /// Every tile run that holds a tile ID inside one of `ranges` (half-open), clipped to the
    /// ranges and ordered by tile ID.
    ///
    /// # Errors
    ///
    /// Returns [`TerrainError`] if a directory cannot be read or decoded.
    pub fn runs_in(&self, ranges: &[(u64, u64)]) -> Result<Vec<TileRun>, TerrainError> {
        let (offset, length) = self.header.root;
        let mut runs = Vec::new();
        self.walk(offset, length, u64::MAX, ranges, &mut runs, 0)?;
        runs.sort_by_key(|run| run.tile_id);
        Ok(runs)
    }

    /// The bytes of the tile data section from `offset` (relative to it) on.
    ///
    /// # Errors
    ///
    /// Returns [`TerrainError`] if the range cannot be read.
    pub fn tile_data(&self, offset: u64, length: u64) -> Result<Vec<u8>, TerrainError> {
        self.source
            .read_range_blocking(self.header.data_offset + offset, length)
    }

    fn walk(
        &self,
        offset: u64,
        length: u64,
        end: u64,
        ranges: &[(u64, u64)],
        runs: &mut Vec<TileRun>,
        depth: u8,
    ) -> Result<(), TerrainError> {
        if depth > 4 {
            return Err(TerrainError::Format(
                "leaf directories nest too deep".into(),
            ));
        }
        let raw = self.source.read_range_blocking(offset, length)?;
        let entries = decode_directory(&self.decompress(raw)?)?;
        for (i, entry) in entries.iter().enumerate() {
            if entry.run_length == 0 {
                // A leaf covers tile IDs up to where the next entry starts.
                let leaf_end = entries.get(i + 1).map_or(end, |next| next.tile_id);
                if overlaps(entry.tile_id, leaf_end, ranges) {
                    self.walk(
                        self.header.leaf_offset + entry.offset,
                        u64::from(entry.length),
                        leaf_end,
                        ranges,
                        runs,
                        depth + 1,
                    )?;
                }
                continue;
            }
            clip_run(entry, ranges, runs);
        }
        Ok(())
    }

    fn decompress(&self, raw: Vec<u8>) -> Result<Vec<u8>, TerrainError> {
        if self.header.internal_compression == 1 {
            return Ok(raw);
        }
        let mut out = Vec::new();
        GzDecoder::new(raw.as_slice())
            .read_to_end(&mut out)
            .map_err(|e| TerrainError::Format(format!("directory does not gunzip: {e}")))?;
        Ok(out)
    }
}

fn overlaps(start: u64, end: u64, ranges: &[(u64, u64)]) -> bool {
    ranges.iter().any(|&(lo, hi)| start < hi && lo < end)
}

/// Appends the parts of `entry`'s run that fall inside `ranges`.
fn clip_run(entry: &DirectoryEntry, ranges: &[(u64, u64)], runs: &mut Vec<TileRun>) {
    let end = entry.tile_id + u64::from(entry.run_length);
    for &(lo, hi) in ranges {
        let start = entry.tile_id.max(lo);
        let stop = end.min(hi);
        if start < stop {
            runs.push(TileRun {
                tile_id: start,
                run_length: u32::try_from(stop - start).unwrap_or(u32::MAX),
                offset: entry.offset,
                length: entry.length,
            });
        }
    }
}

fn read_varint(bytes: &[u8], at: &mut usize) -> Result<u64, TerrainError> {
    let mut value: u64 = 0;
    for shift in (0..64).step_by(7) {
        let byte = *bytes
            .get(*at)
            .ok_or_else(|| TerrainError::Format("directory ends inside a varint".into()))?;
        *at += 1;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Ok(value);
        }
    }
    Err(TerrainError::Format("directory varint is too long".into()))
}

fn decode_directory(bytes: &[u8]) -> Result<Vec<DirectoryEntry>, TerrainError> {
    let narrow = |v: u64| {
        u32::try_from(v).map_err(|_| TerrainError::Format(format!("directory value {v} overflows")))
    };
    let mut at = 0;
    let count = usize::try_from(read_varint(bytes, &mut at)?)
        .map_err(|_| TerrainError::Format("directory entry count overflows".into()))?;
    let mut entries = vec![
        DirectoryEntry {
            tile_id: 0,
            run_length: 0,
            offset: 0,
            length: 0
        };
        count.min(bytes.len())
    ];
    if entries.len() != count {
        return Err(TerrainError::Format(
            "directory counts more entries than it holds".into(),
        ));
    }
    let mut last_id: u64 = 0;
    for entry in &mut entries {
        last_id = last_id
            .checked_add(read_varint(bytes, &mut at)?)
            .ok_or_else(|| TerrainError::Format("tile ID overflows".into()))?;
        entry.tile_id = last_id;
    }
    for entry in &mut entries {
        entry.run_length = narrow(read_varint(bytes, &mut at)?)?;
    }
    for entry in &mut entries {
        entry.length = narrow(read_varint(bytes, &mut at)?)?;
    }
    let mut previous: Option<(u64, u32)> = None;
    for entry in &mut entries {
        let raw = read_varint(bytes, &mut at)?;
        entry.offset = match (raw, previous) {
            // Zero after the first entry means "right after the previous tile".
            (0, Some((offset, length))) => offset + u64::from(length),
            _ => raw.saturating_sub(1),
        };
        previous = Some((entry.offset, entry.length));
    }
    Ok(entries)
}

#[cfg(test)]
mod tests;
