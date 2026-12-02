use pmtiles::Compressor;
use sha2::{Digest, Sha256};

use super::PublishedGzip;

/// A vector-tile-like payload: repeated keys and small varint runs, as MVT layers hold.
fn fixture_tile() -> Vec<u8> {
    (0..8192_u32)
        .map(|n| u8::try_from((n * 31 + n / 7 + (n >> 5) % 13) % 97).unwrap())
        .collect()
}

#[test]
fn a_fixture_tile_gzips_to_the_pinned_bytes() {
    // The bytes of zlib-rs at level 9. Another backend or level gives other bytes, so a
    // dependency that swaps flate2's backend, or a level change, fails here first.
    let mut out = Vec::new();
    let tile = fixture_tile();
    PublishedGzip
        .compress(&mut |w| w.write_all(&tile), &mut out)
        .unwrap();
    let mut decoded = Vec::new();
    std::io::Read::read_to_end(
        &mut flate2::read::GzDecoder::new(out.as_slice()),
        &mut decoded,
    )
    .unwrap();
    assert_eq!(decoded, tile);
    assert_eq!(
        (
            out.len(),
            flightbag_core::lower_hex(&Sha256::digest(&out)).as_str()
        ),
        (
            964,
            "d4949b903755e9a69b3ee1a9250c973ff978924c11426d07dbfb08dc3f95ebe0"
        )
    );
}
