//! Rolling-manifest entries of the per-volume d-TPP packs (`dtpp_volume.<slug>.json`).

use std::fs;
use std::path::Path;

use flightbag_nasr::dtpp::volumes::{DTPP_VOLUME_MANIFEST_PREFIX, PublishedDtppVolumeManifest};

use super::{RollingEntry, expand_url_template};
use crate::archive::ArchiveError;
use crate::ipfs::ArtifactStorage;

/// One entry per volume manifest in `cycle_dir`, in filename order. Every volume is a Release
/// asset kept off the static site: together they far exceed what the site holds.
pub(super) fn read_dtpp_volume_entries(
    cycle_dir: &Path,
    url_template: &str,
) -> Result<Vec<RollingEntry>, ArchiveError> {
    let io = |source| ArchiveError::Io {
        path: cycle_dir.to_path_buf(),
        source,
    };
    let mut paths = Vec::new();
    for item in fs::read_dir(cycle_dir).map_err(io)? {
        let path = item.map_err(io)?.path();
        let is_volume = path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with(DTPP_VOLUME_MANIFEST_PREFIX) && n.ends_with(".json"));
        if is_volume {
            paths.push(path);
        }
    }
    paths.sort();

    let mut entries = Vec::with_capacity(paths.len());
    for path in paths {
        let bytes = fs::read(&path).map_err(|source| ArchiveError::Io {
            path: path.clone(),
            source,
        })?;
        let volume: PublishedDtppVolumeManifest = serde_json::from_slice(&bytes)
            .map_err(|e| ArchiveError::Json(format!("{}: {e}", path.display())))?;
        let url = expand_url_template(
            url_template,
            &volume.effective_date,
            &volume.dtpp_binary.file,
        );
        entries.push(RollingEntry {
            authority: volume.authority,
            effective_date: volume.effective_date,
            expires_date: volume.expires_date,
            airac_code: volume.airac_code,
            effective_from_utc: volume.effective_from_utc,
            effective_until_utc: volume.effective_until_utc,
            file: volume.dtpp_binary.file,
            url,
            storage: ArtifactStorage::ReleaseOnly,
            ipfs_cid: None,
            mirror_urls: Vec::new(),
            size_bytes: volume.dtpp_binary.size_bytes,
            sha256_hex: volume.dtpp_binary.sha256_hex,
            upstream_sha256_hex: volume.upstream_sha256_hex,
            min_zoom: 0,
            max_zoom: 16,
            bounds: volume.dtpp_binary.bounds,
            coverage: volume.dtpp_binary.coverage,
            title: Some(volume.title),
            correction: None,
            states: volume.states,
            terrain: None,
        });
    }
    Ok(entries)
}

#[cfg(test)]
mod tests;
