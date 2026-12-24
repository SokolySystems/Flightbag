//! `SIMWPT02` encoding of compiled records and the `nasr_waypoints.bin` pack on disk.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use flightbag_core::{AuthoritySource, EditionManifest, SourceDigest};
use sha2::{Digest, Sha256};

use super::{
    CompiledWaypoints, DISCLAIMER, PublishedWaypointsManifest, RECORD_BYTES, SIMWPT02_MAGIC,
    SIMWPT02_VERSION, WaypointsBinaryArtifact, WaypointsCompileError,
};
use crate::corrections::correction_of;
use crate::cycles::ResolvedCycle;
use crate::fetch::NasrArchiveFingerprint;

/// Encodes `compiled` into a deterministic `SIMWPT02` binary image (`nasr_waypoints.bin`).
///
/// # Errors
///
/// Returns [`WaypointsCompileError::Encode`] if counts or string pool offsets overflow `u32`.
pub fn encode_waypoints_binary(
    compiled: &CompiledWaypoints,
) -> Result<Vec<u8>, WaypointsCompileError> {
    let record_count = u32::try_from(compiled.records.len())
        .map_err(|_| WaypointsCompileError::Encode("record_count overflow".into()))?;

    let mut string_pool: Vec<u8> = Vec::new();
    let mut pool_offsets: BTreeMap<&[u8], (u32, u8)> = BTreeMap::new();
    let mut table: Vec<u8> =
        Vec::with_capacity(compiled.records.len().saturating_mul(RECORD_BYTES));

    for rec in &compiled.records {
        let (offset, length) = if rec.detail.is_empty() {
            (0_u32, 0_u8)
        } else if let Some(&cached) = pool_offsets.get(rec.detail.as_slice()) {
            cached
        } else {
            let offset = u32::try_from(string_pool.len())
                .map_err(|_| WaypointsCompileError::Encode("string_pool offset overflow".into()))?;
            let max_slice = rec.detail.len().min(255);
            let slice = rec.detail.get(..max_slice).unwrap_or(&[]);
            let length = u8::try_from(slice.len()).unwrap_or(255);
            string_pool.extend_from_slice(slice);
            pool_offsets.insert(rec.detail.as_slice(), (offset, length));
            (offset, length)
        };

        table.extend_from_slice(&rec.ident);
        table.push(rec.kind);
        table.push(length);
        table.extend_from_slice(&rec.state);
        table.extend_from_slice(&rec.lat_e6.to_le_bytes());
        table.extend_from_slice(&rec.lon_e6.to_le_bytes());
        table.extend_from_slice(&offset.to_le_bytes());
        table.extend_from_slice(&rec.flags.to_le_bytes());
        table.extend_from_slice(&rec.aux0.to_le_bytes());
        table.extend_from_slice(&rec.aux1.to_le_bytes());
    }

    let mut out = Vec::with_capacity(
        16_usize
            .saturating_add(table.len())
            .saturating_add(string_pool.len()),
    );
    out.extend_from_slice(&SIMWPT02_MAGIC);
    out.extend_from_slice(&SIMWPT02_VERSION.to_le_bytes());
    out.extend_from_slice(&record_count.to_le_bytes());
    out.extend_from_slice(&table);
    out.extend_from_slice(&string_pool);
    if let Some(ref comms) = compiled.comms {
        out.extend_from_slice(&comms.encode_trailer());
    }
    Ok(out)
}

/// Writes `nasr_waypoints.bin`, `nasr_waypoints.bin.sha256`, and `waypoints_faa_nasr_waypoints.json`,
/// returning validated [`EditionManifest`] and [`PublishedWaypointsManifest`] records.
///
/// # Errors
///
/// Returns [`WaypointsCompileError`] if encoding, digest validation, or file writing fails.
pub fn write_waypoints_pack(
    compiled: &CompiledWaypoints,
    cycle: &ResolvedCycle,
    upstream: &NasrArchiveFingerprint,
    bin_path: &Path,
    manifest_path: &Path,
) -> Result<(EditionManifest, PublishedWaypointsManifest), WaypointsCompileError> {
    let bin_bytes = encode_waypoints_binary(compiled)?;
    let size_bytes = bin_bytes.len() as u64;
    let sha256_hex = flightbag_core::lower_hex(&Sha256::digest(&bin_bytes));

    let bin_filename = write_binary_with_sidecar(&bin_bytes, &sha256_hex, bin_path)?;

    let nasr_digest = SourceDigest::new(
        AuthoritySource::FaaNasr,
        cycle.effective_date.clone(),
        &upstream.sha256_hex,
    )
    .map_err(|e| WaypointsCompileError::Encode(e.to_string()))?;

    let edition_id = format!("flightbag-us-waypoints-{}", cycle.effective_date);
    let core_manifest = EditionManifest {
        schema_version: 1,
        edition_id: edition_id.clone(),
        airac: cycle.airac,
        sources: vec![nasr_digest],
        signature_ed25519_hex: None,
    };

    let published = PublishedWaypointsManifest {
        schema_version: 1,
        disclaimer: DISCLAIMER.to_owned(),
        edition_id,
        authority: "faa_nasr_waypoints".to_owned(),
        airac_code: cycle.airac_code.clone(),
        cycle_index: cycle.cycle_index,
        effective_date: cycle.effective_date.clone(),
        expires_date: cycle.expires_date.clone(),
        effective_from_utc: cycle.effective_from_utc.clone(),
        effective_until_utc: cycle.effective_until_utc.clone(),
        correction: correction_of("faa_nasr_waypoints", &cycle.effective_date),
        upstream_url: upstream.url.clone(),
        upstream_sha256_hex: upstream.sha256_hex.clone(),
        waypoints_binary: WaypointsBinaryArtifact {
            file: bin_filename,
            size_bytes,
            sha256_hex,
            bounds: compiled.bounds,
        },
        counts: compiled.counts.clone(),
    };

    if let Some(parent) = manifest_path.parent() {
        fs::create_dir_all(parent).map_err(|source| WaypointsCompileError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    let mut json_bytes = serde_json::to_vec_pretty(&published)
        .map_err(|e| WaypointsCompileError::Encode(e.to_string()))?;
    json_bytes.push(b'\n');
    fs::write(manifest_path, json_bytes).map_err(|source| WaypointsCompileError::Io {
        path: manifest_path.to_path_buf(),
        source,
    })?;

    Ok((core_manifest, published))
}

/// Writes `bin_bytes` atomically to `bin_path` with its `.sha256` sidecar; returns the file name.
fn write_binary_with_sidecar(
    bin_bytes: &[u8],
    sha256_hex: &str,
    bin_path: &Path,
) -> Result<String, WaypointsCompileError> {
    if let Some(parent) = bin_path.parent() {
        fs::create_dir_all(parent).map_err(|source| WaypointsCompileError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    let part = bin_path.with_extension("bin.part");
    fs::write(&part, bin_bytes).map_err(|source| WaypointsCompileError::Io {
        path: part.clone(),
        source,
    })?;
    fs::rename(&part, bin_path).map_err(|source| WaypointsCompileError::Io {
        path: bin_path.to_path_buf(),
        source,
    })?;

    let bin_filename = bin_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "nasr_waypoints.bin".to_owned());
    let sidecar_path = bin_path.with_file_name(format!("{bin_filename}.sha256"));
    fs::write(&sidecar_path, format!("{sha256_hex}  {bin_filename}\n")).map_err(|source| {
        WaypointsCompileError::Io {
            path: sidecar_path,
            source,
        }
    })?;
    Ok(bin_filename)
}
