//! Chart sets: a 56-day chart series published as one file per sheet.
//!
//! A sheet-by-sheet series (`chartpack` packs from `chartpack-build --split-dir`) lets a client
//! subscribe to the sheets it flies over and keeps every file far below Release asset limits.
//! Each sheet becomes an ordinary cycle artifact with its own `.sha256` companion and
//! `chart_<authority>.<sheet>.json` manifest, so the rolling manifest lists one entry per sheet
//! with that sheet's bounds, and pinning and CIDs work per file. Sheets are
//! [`ArtifactStorage::ReleaseOnly`]: a whole set is too large for the static site.

use std::fs;
use std::path::{Path, PathBuf};

use flightbag_nasr::charts::ResolvedChartCycle;

use crate::archive::{ArchiveError, hash_file_sha256};
use crate::ipfs::ArtifactStorage;
use crate::manifest::PublishedChartManifest;
use crate::{PROTOTYPE_DISCLAIMER, PublishedArtifactRecord};

/// One sheet as `catalogue.json` lists it.
#[derive(Clone, Debug, PartialEq, serde::Deserialize)]
pub struct CatalogueSheet {
    /// Sheet slug (`"new-york"`).
    pub id: String,
    /// Sheet title as published (`"New York"`).
    pub name: String,
    /// Pack filename beside the catalogue.
    pub file: String,
    /// Byte length of the pack.
    pub bytes: u64,
    /// Lowercase SHA-256 hex digest of the pack.
    pub sha256: String,
    /// Geographic bounds `[min_lon, min_lat, max_lon, max_lat]`.
    pub bounds_deg: [f64; 4],
    /// Web Mercator zoom matching the sheet's native resolution.
    pub max_zoom: u8,
}

#[derive(serde::Deserialize)]
struct Catalogue {
    format: String,
    sheets: Vec<CatalogueSheet>,
}

/// Where a chart set comes from and how its sheets are named.
#[derive(Clone, Debug)]
pub struct ChartSetSource<'a> {
    /// `catalogue.json` written by `chartpack-build --split-dir`, with the packs beside it.
    pub catalogue: &'a Path,
    /// Manifest authority slug of the set (`"faa_vfr_sectional_chartpack"`).
    pub authority: &'a str,
    /// Prefix that keeps the sheet files of this set apart from other products in the flat
    /// cycle directory (`"sectional-"`).
    pub file_prefix: &'a str,
    /// Upstream bundle the sheets were built from.
    pub upstream_url: &'a str,
    /// Lowercase SHA-256 hex digest of that bundle.
    pub upstream_sha256_hex: &'a str,
}

/// Places every sheet of `source` in `cycle_dir` with its `.sha256` companion and manifest,
/// after checking each pack against the catalogue. Returns the manifests written.
///
/// # Errors
///
/// Returns [`ArchiveError`] when the catalogue is unreadable or not a chart-pack catalogue, a
/// sheet's bytes differ from what the catalogue records, or a file cannot be written.
pub fn write_chart_set(
    source: &ChartSetSource<'_>,
    cycle: &ResolvedChartCycle,
    cycle_dir: &Path,
) -> Result<Vec<PublishedChartManifest>, ArchiveError> {
    let io = |path: &Path| {
        let path = path.to_path_buf();
        move |source| ArchiveError::Io { path, source }
    };
    let text = fs::read(source.catalogue).map_err(io(source.catalogue))?;
    let catalogue: Catalogue =
        serde_json::from_slice(&text).map_err(|e| ArchiveError::Json(e.to_string()))?;
    if catalogue.format != "chartpack-catalogue" {
        return Err(ArchiveError::Json(format!(
            "{}: format '{}' is not a chart-pack catalogue",
            source.catalogue.display(),
            catalogue.format
        )));
    }
    let from_dir = source.catalogue.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(cycle_dir).map_err(io(cycle_dir))?;
    let mut written = Vec::with_capacity(catalogue.sheets.len());
    for sheet in &catalogue.sheets {
        let file = format!("{}{}", source.file_prefix, sheet.file);
        let target = cycle_dir.join(&file);
        place_sheet(&from_dir.join(&sheet.file), &target, sheet)?;
        let companion = PathBuf::from(format!("{}.sha256", target.display()));
        fs::write(&companion, format!("{}  {file}\n", sheet.sha256)).map_err(io(&companion))?;
        let manifest = sheet_manifest(source, cycle, sheet, file);
        let path = cycle_dir.join(format!("chart_{}.{}.json", source.authority, sheet.id));
        let mut json =
            serde_json::to_vec_pretty(&manifest).map_err(|e| ArchiveError::Json(e.to_string()))?;
        json.push(b'\n');
        fs::write(&path, json).map_err(io(&path))?;
        written.push(manifest);
    }
    Ok(written)
}

/// Links (or, across file systems, copies) the pack to `target` and checks the bytes there.
fn place_sheet(from: &Path, target: &Path, sheet: &CatalogueSheet) -> Result<(), ArchiveError> {
    if target.exists() {
        fs::remove_file(target).map_err(|source| ArchiveError::Io {
            path: target.to_path_buf(),
            source,
        })?;
    }
    if fs::hard_link(from, target).is_err() {
        fs::copy(from, target).map_err(|source| ArchiveError::Io {
            path: from.to_path_buf(),
            source,
        })?;
    }
    let (bytes, sha256) = hash_file_sha256(target)?;
    if bytes != sheet.bytes || sha256 != sheet.sha256 {
        return Err(ArchiveError::Json(format!(
            "{}: {bytes} bytes with SHA-256 {sha256}, but the catalogue records {} bytes with {}",
            from.display(),
            sheet.bytes,
            sheet.sha256
        )));
    }
    Ok(())
}

fn sheet_manifest(
    source: &ChartSetSource<'_>,
    cycle: &ResolvedChartCycle,
    sheet: &CatalogueSheet,
    file: String,
) -> PublishedChartManifest {
    PublishedChartManifest {
        schema_version: 1,
        disclaimer: PROTOTYPE_DISCLAIMER.to_owned(),
        edition_id: format!(
            "flightbag-{}-{}-{}",
            source.authority, cycle.effective_date, sheet.id
        ),
        authority: source.authority.to_owned(),
        airac_code: cycle.airac_code.clone(),
        cycle_index: cycle.cycle_index,
        effective_date: cycle.effective_date.clone(),
        expires_date: cycle.expires_date.clone(),
        effective_from_utc: cycle.effective_from_utc.clone(),
        effective_until_utc: cycle.effective_until_utc.clone(),
        upstream_url: source.upstream_url.to_owned(),
        upstream_sha256_hex: source.upstream_sha256_hex.to_owned(),
        storage: Some(ArtifactStorage::ReleaseOnly),
        chart_pmtiles: PublishedArtifactRecord {
            file,
            size_bytes: sheet.bytes,
            sha256_hex: sheet.sha256.clone(),
            tile_count: 0,
            min_zoom: 0,
            max_zoom: sheet.max_zoom,
            bounds: sheet.bounds_deg,
        },
    }
}

#[cfg(test)]
mod tests;
