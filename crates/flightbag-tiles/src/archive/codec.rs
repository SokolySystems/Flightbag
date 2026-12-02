//! The gzip encoding of every published archive. Archives are content-addressed, so the deflate
//! backend and level are part of the published bytes: changing either gives every later edition
//! new hashes and CIDs, which the pinned-bytes tests catch.

use std::io::{self, Write};

use flate2::write::GzEncoder;
use pmtiles::{Compression, Compressor, PmtResult};

/// Deflate level of published tiles, directories and metadata. With the zlib-rs backend, level 9
/// compresses airspace tiles as tightly as miniz_oxide does at 6, where zlib-rs at 6 is about
/// 1.5 % larger; decoding costs the same at either level.
pub const PUBLISHED_GZIP_LEVEL: u32 = 9;

/// Gzip at [`PUBLISHED_GZIP_LEVEL`], for `PmTilesWriter::tile_codec` and `internal_codec`.
#[derive(Clone, Copy, Debug, Default)]
pub struct PublishedGzip;

impl Compressor for PublishedGzip {
    fn compression(&self) -> Compression {
        Compression::Gzip
    }

    fn compress(
        &self,
        f: &mut dyn FnMut(&mut dyn Write) -> io::Result<()>,
        writer: &mut dyn Write,
    ) -> PmtResult<()> {
        let mut encoder = GzEncoder::new(writer, flate2::Compression::new(PUBLISHED_GZIP_LEVEL));
        f(&mut encoder)?;
        encoder.finish()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
