//! Plate bytes for the volume packs (the FAA's bulk `DDTPP?_<YYMMDD>.zip` archives, with
//! per-plate downloads for anything they lack) and the `FBDTPP01` writer.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use sha2::{Digest, Sha256};
use zip::ZipArchive;

use super::{
    AirportPositions, DTPP_VOLUME_AUTHORITY, DTPP_VOLUME_MANIFEST_PREFIX, DtppVolume, split_volume,
    volume_coverage, volume_title,
};
use crate::cycles::ResolvedCycle;
use crate::dtpp::{
    DEFAULT_DTPP_BOUNDS, DISCLAIMER, DtppBinaryArtifact, DtppCatalogEntry, DtppCompileError,
    DtppCounts, FBDTPP01_MAGIC, fetch_one_pdf,
};
use crate::fetch::{NasrArchiveFingerprint, Transport};

/// Attempts per plate fetched on its own; the pause doubles after each failure.
const FETCH_ATTEMPTS: u32 = 3;

/// Per-plate downloads for plates the bulk archives lack, one at a time.
pub struct PdfFallback<'a> {
    /// HTTP transport.
    pub transport: &'a dyn Transport,
    /// Cycle whose `d-tpp/<AIRAC>/` directory serves the plates.
    pub cycle: &'a ResolvedCycle,
    /// Directory caching downloaded plates.
    pub cache_dir: PathBuf,
    /// Most plates fetched on their own; past it the bulk archives are assumed wrong.
    pub max_fetches: usize,
    /// First pause between attempts.
    pub retry_pause: Duration,
}

/// Where the plates of an edition are read from.
pub struct DtppPdfSource<'a> {
    archives: Vec<(PathBuf, ZipArchive<File>)>,
    /// Uppercase plate filename → (archive, entry index, uncompressed size).
    index: BTreeMap<String, (usize, usize, u64)>,
    fallback: Option<PdfFallback<'a>>,
    fetched: usize,
}

impl<'a> DtppPdfSource<'a> {
    /// Indexes the bulk archives at `zip_paths`. A plate stored in several archives is read
    /// from the first that lists it, so the order of `zip_paths` is part of the input.
    ///
    /// # Errors
    ///
    /// Returns [`DtppCompileError`] if an archive cannot be opened or read.
    pub fn open(
        zip_paths: &[PathBuf],
        fallback: Option<PdfFallback<'a>>,
    ) -> Result<Self, DtppCompileError> {
        let mut archives = Vec::with_capacity(zip_paths.len());
        let mut index = BTreeMap::new();
        for (archive_idx, path) in zip_paths.iter().enumerate() {
            let file = File::open(path).map_err(|source| DtppCompileError::Io {
                path: path.clone(),
                source,
            })?;
            let mut archive = ZipArchive::new(file).map_err(|e| {
                DtppCompileError::Encode(format!("{}: not a readable zip: {e}", path.display()))
            })?;
            for entry_idx in 0..archive.len() {
                let entry = archive.by_index_raw(entry_idx).map_err(|e| {
                    DtppCompileError::Encode(format!("{}: entry {entry_idx}: {e}", path.display()))
                })?;
                let full = entry.name().map_err(|e| {
                    DtppCompileError::Encode(format!("{}: entry {entry_idx}: {e}", path.display()))
                })?;
                let name = full.rsplit(['/', '\\']).next().unwrap_or_default();
                let name = name.to_ascii_uppercase();
                if entry.is_dir() || !name.ends_with(".PDF") {
                    continue;
                }
                index
                    .entry(name)
                    .or_insert((archive_idx, entry_idx, entry.size()));
            }
            archives.push((path.clone(), archive));
        }
        tracing::info!(
            archives = archives.len(),
            plates = index.len(),
            "indexed d-TPP bulk archives"
        );
        Ok(Self {
            archives,
            index,
            fallback,
            fetched: 0,
        })
    }

    /// Byte length of `pdf_name` as the archives record it, if they hold it.
    pub fn size_hint(&self, pdf_name: &str) -> Option<u64> {
        self.index.get(pdf_name).map(|(_, _, size)| *size)
    }

    /// Plates fetched on their own so far.
    pub fn fetched(&self) -> usize {
        self.fetched
    }

    /// Reads the bytes of `pdf_name`.
    ///
    /// # Errors
    ///
    /// Returns [`DtppCompileError`] if the plate is in no archive and cannot be fetched, or is
    /// not a PDF.
    pub fn read(&mut self, pdf_name: &str) -> Result<Vec<u8>, DtppCompileError> {
        let bytes = match self.index.get(pdf_name).copied() {
            Some((archive_idx, entry_idx, size)) => {
                self.read_archived(pdf_name, archive_idx, entry_idx, size)?
            }
            None => self.fetch(pdf_name)?,
        };
        if !bytes.starts_with(b"%PDF-") {
            return Err(DtppCompileError::InvalidPdf {
                pdf_name: pdf_name.to_owned(),
            });
        }
        Ok(bytes)
    }

    fn read_archived(
        &mut self,
        pdf_name: &str,
        archive_idx: usize,
        entry_idx: usize,
        size: u64,
    ) -> Result<Vec<u8>, DtppCompileError> {
        let Some((path, archive)) = self.archives.get_mut(archive_idx) else {
            return Err(DtppCompileError::Encode(format!(
                "{pdf_name}: archive {archive_idx} is not open"
            )));
        };
        let mut entry = archive.by_index(entry_idx).map_err(|e| {
            DtppCompileError::Encode(format!("{}: {pdf_name}: {e}", path.display()))
        })?;
        let mut bytes = Vec::with_capacity(usize::try_from(size).unwrap_or(0));
        entry
            .read_to_end(&mut bytes)
            .map_err(|source| DtppCompileError::Io {
                path: path.join(pdf_name),
                source,
            })?;
        Ok(bytes)
    }

    fn fetch(&mut self, pdf_name: &str) -> Result<Vec<u8>, DtppCompileError> {
        let Some(fallback) = self.fallback.as_ref() else {
            return Err(DtppCompileError::Encode(format!(
                "{pdf_name} is in no bulk archive and per-plate downloads are off"
            )));
        };
        if self.fetched >= fallback.max_fetches {
            return Err(DtppCompileError::Encode(format!(
                "{pdf_name} is in no bulk archive, and {} plates were already fetched on their own; \
                 the archives do not match the metafile",
                self.fetched
            )));
        }
        fs::create_dir_all(&fallback.cache_dir).map_err(|source| DtppCompileError::Io {
            path: fallback.cache_dir.clone(),
            source,
        })?;
        self.fetched = self.fetched.saturating_add(1);
        let mut pause = fallback.retry_pause;
        let mut attempt = 1;
        loop {
            match fetch_one_pdf(
                fallback.transport,
                fallback.cycle,
                pdf_name,
                &fallback.cache_dir,
            ) {
                Ok(bytes) => {
                    tracing::info!(
                        pdf_name,
                        attempt,
                        "fetched a plate missing from the bulk archives"
                    );
                    return Ok(bytes);
                }
                Err(err) if attempt < FETCH_ATTEMPTS => {
                    tracing::warn!(pdf_name, attempt, error = %err, "plate fetch failed; retrying");
                    std::thread::sleep(pause);
                    pause = pause.saturating_mul(2);
                    attempt += 1;
                }
                Err(err) => return Err(err),
            }
        }
    }
}

/// The edition the packs belong to and where they are written.
pub struct DtppVolumeEdition<'a> {
    /// Resolved cycle.
    pub cycle: &'a ResolvedCycle,
    /// The `d-TPP_Metafile.xml` the volumes were parsed from.
    pub upstream: &'a NasrArchiveFingerprint,
    /// Cycle directory receiving packs, `.sha256` companions and manifests.
    pub out_dir: &'a Path,
    /// Largest pack before a volume is split.
    pub max_pack_bytes: u64,
    /// Airport positions for each pack's `coverage`; without them every pack advertises
    /// [`DEFAULT_DTPP_BOUNDS`]. The packs themselves are the same either way.
    pub airports: Option<&'a AirportPositions>,
}

/// Manifest of one volume pack (`dtpp_volume.<slug>.json`).
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PublishedDtppVolumeManifest {
    /// Manifest schema version (`1`).
    pub schema_version: u32,
    /// Mandatory non-navigational disclaimer.
    pub disclaimer: String,
    /// Edition identifier (`"flightbag-us-dtpp-ne-2-YYYY-MM-DD"`).
    pub edition_id: String,
    /// Authority slug ([`DTPP_VOLUME_AUTHORITY`]).
    pub authority: String,
    /// FAA volume identifier (`"NE-2"`, `"NE-2A"` for a part of a split volume).
    pub volume: String,
    /// Human label (`"Northeast 2"`).
    pub title: String,
    /// Sorted two-letter state codes the volume covers.
    pub states: Vec<String>,
    /// Governing 4-digit AIRAC code.
    pub airac_code: String,
    /// Cycle index from AIRAC `2001` (`2020-01-02`).
    pub cycle_index: i32,
    /// Effective date (`YYYY-MM-DD`).
    pub effective_date: String,
    /// Expiration date (`YYYY-MM-DD`).
    pub expires_date: String,
    /// Inclusive UTC activation timestamp (`YYYY-MM-DDT09:01:00Z`).
    pub effective_from_utc: String,
    /// Exclusive UTC expiration timestamp (`YYYY-MM-DDT09:01:00Z`).
    pub effective_until_utc: String,
    /// Official FAA `d-TPP_Metafile.xml` URL.
    pub upstream_url: String,
    /// Lowercase SHA-256 hex digest of `d-TPP_Metafile.xml`.
    pub upstream_sha256_hex: String,
    /// The pack.
    pub dtpp_binary: DtppBinaryArtifact,
    /// Airport, plate and unique-PDF counts of the pack.
    pub counts: DtppCounts,
}

/// Packs every volume (splitting those over the limit) into `edition.out_dir`, writing
/// `dtpp-<slug>.bin`, its `.sha256` companion and `dtpp_volume.<slug>.json` for each, and
/// returns the manifests in volume order.
///
/// # Errors
///
/// Returns [`DtppCompileError`] if a plate cannot be read, a volume cannot be split within the
/// limit, or writing fails.
pub fn write_dtpp_volume_packs(
    volumes: Vec<DtppVolume>,
    source: &mut DtppPdfSource<'_>,
    edition: &DtppVolumeEdition<'_>,
) -> Result<Vec<PublishedDtppVolumeManifest>, DtppCompileError> {
    fs::create_dir_all(edition.out_dir).map_err(|source| DtppCompileError::Io {
        path: edition.out_dir.to_path_buf(),
        source,
    })?;
    let mut written = Vec::new();
    for volume in volumes {
        let mut blobs: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        for rec in &volume.records {
            if !blobs.contains_key(&rec.record.pdf_name) {
                let bytes = source.read(&rec.record.pdf_name)?;
                blobs.insert(rec.record.pdf_name.clone(), bytes);
            }
        }
        let size_of = |name: &str| blobs.get(name).map(|b| b.len() as u64);
        for part in split_volume(volume, size_of, edition.max_pack_bytes)? {
            let manifest = write_volume_pack(&part, &blobs, edition)?;
            tracing::info!(
                volume = %manifest.volume,
                bytes = manifest.dtpp_binary.size_bytes,
                plates = manifest.counts.plate_records,
                airports = manifest.counts.airports,
                "wrote d-TPP volume pack"
            );
            written.push(manifest);
        }
    }
    Ok(written)
}

/// Catalog rows of a volume and the plate bytes in blob order (each distinct plate once, at
/// its first use), with the number of distinct airports.
type VolumeLayout<'b> = (Vec<DtppCatalogEntry>, Vec<&'b [u8]>, usize);

fn lay_out_volume<'b>(
    volume: &DtppVolume,
    blobs: &'b BTreeMap<String, Vec<u8>>,
) -> Result<VolumeLayout<'b>, DtppCompileError> {
    let mut order: Vec<&[u8]> = Vec::new();
    let mut placed: BTreeMap<&str, (u64, u64, String)> = BTreeMap::new();
    let mut next_offset: u64 = 0;
    let mut catalog = Vec::with_capacity(volume.records.len());
    let mut airports = std::collections::BTreeSet::new();
    for rec in &volume.records {
        let name = rec.record.pdf_name.as_str();
        if !placed.contains_key(name) {
            let bytes = blobs.get(name).ok_or_else(|| {
                DtppCompileError::Encode(format!("missing PDF buffer for {name}"))
            })?;
            let length = bytes.len() as u64;
            let digest = flightbag_core::lower_hex(&Sha256::digest(bytes));
            placed.insert(name, (next_offset, length, digest));
            next_offset = next_offset.saturating_add(length);
            order.push(bytes);
        }
        let (rel_offset, length, sha256_hex) = placed
            .get(name)
            .cloned()
            .ok_or_else(|| DtppCompileError::Encode(format!("missing blob offset for {name}")))?;
        airports.insert(rec.record.airport_ident.as_str());
        let r = &rec.record;
        catalog.push(DtppCatalogEntry {
            airport_ident: r.airport_ident.clone(),
            faa_ident: r.faa_ident.clone(),
            icao_ident: r.icao_ident.clone(),
            chart_code: r.chart_code.clone(),
            chart_name: r.chart_name.clone(),
            pdf_name: r.pdf_name.clone(),
            cifp_ident: r.cifp_ident.clone(),
            rel_offset,
            length,
            sha256_hex,
        });
    }
    Ok((catalog, order, airports.len()))
}

fn write_volume_pack(
    volume: &DtppVolume,
    blobs: &BTreeMap<String, Vec<u8>>,
    edition: &DtppVolumeEdition<'_>,
) -> Result<PublishedDtppVolumeManifest, DtppCompileError> {
    let (catalog, order, airports) = lay_out_volume(volume, blobs)?;
    let file = volume.file_name();
    let (size_bytes, sha256_hex) = write_fbdtpp01(&edition.out_dir.join(&file), &catalog, &order)?;
    if size_bytes > edition.max_pack_bytes {
        return Err(DtppCompileError::Encode(format!(
            "{file} is {size_bytes} bytes, over the {}-byte pack limit",
            edition.max_pack_bytes
        )));
    }
    let sidecar = edition.out_dir.join(format!("{file}.sha256"));
    write_file(&sidecar, format!("{sha256_hex}  {file}\n").as_bytes())?;
    let coverage = edition
        .airports
        .and_then(|positions| volume_coverage(volume, positions));
    if let Some(unplaced) = coverage
        .as_ref()
        .map(|c| &c.unplaced)
        .filter(|u| !u.is_empty())
    {
        tracing::warn!(volume = %volume.id, ?unplaced, "airports without a NASR position");
    }

    let cycle = edition.cycle;
    let manifest = PublishedDtppVolumeManifest {
        schema_version: 1,
        disclaimer: DISCLAIMER.to_owned(),
        edition_id: format!(
            "flightbag-us-dtpp-{}-{}",
            volume.slug(),
            cycle.effective_date
        ),
        authority: DTPP_VOLUME_AUTHORITY.to_owned(),
        volume: volume.id.clone(),
        title: volume_title(&volume.id),
        states: volume.states(),
        airac_code: cycle.airac_code.clone(),
        cycle_index: cycle.cycle_index,
        effective_date: cycle.effective_date.clone(),
        expires_date: cycle.expires_date.clone(),
        effective_from_utc: cycle.effective_from_utc.clone(),
        effective_until_utc: cycle.effective_until_utc.clone(),
        upstream_url: edition.upstream.url.clone(),
        upstream_sha256_hex: edition.upstream.sha256_hex.clone(),
        dtpp_binary: DtppBinaryArtifact {
            file,
            size_bytes,
            sha256_hex,
            bounds: coverage.as_ref().map_or(DEFAULT_DTPP_BOUNDS, |c| c.bounds),
            coverage: coverage.map(|c| c.boxes).unwrap_or_default(),
        },
        counts: DtppCounts {
            airports,
            plate_records: catalog.len(),
            unique_pdfs: order.len(),
        },
    };
    let mut json = serde_json::to_vec_pretty(&manifest)
        .map_err(|e| DtppCompileError::Encode(e.to_string()))?;
    json.push(b'\n');
    let name = format!("{DTPP_VOLUME_MANIFEST_PREFIX}{}.json", volume.slug());
    write_file(&edition.out_dir.join(name), &json)?;
    Ok(manifest)
}

/// Streams an `FBDTPP01` pack (magic, little-endian catalog length, catalog JSON, then `blobs`
/// back to back) to `path` through a `.part` file, returning its length and SHA-256 hex. The
/// bytes equal [`crate::dtpp::encode_dtpp_binary`] for the same catalog and blobs.
///
/// # Errors
///
/// Returns [`DtppCompileError`] if the catalog cannot be encoded or the file cannot be written.
pub fn write_fbdtpp01(
    path: &Path,
    catalog: &[DtppCatalogEntry],
    blobs: &[&[u8]],
) -> Result<(u64, String), DtppCompileError> {
    let json = serde_json::to_vec(catalog).map_err(|e| DtppCompileError::Encode(e.to_string()))?;
    let json_len = u32::try_from(json.len())
        .map_err(|_| DtppCompileError::Encode("catalog json_len overflow".into()))?;
    let part = path.with_extension("bin.part");
    let io = |source| DtppCompileError::Io {
        path: part.clone(),
        source,
    };
    let mut out = BufWriter::new(File::create(&part).map_err(io)?);
    let mut hasher = Sha256::new();
    let mut size: u64 = 0;
    let header = json_len.to_le_bytes();
    for chunk in [&FBDTPP01_MAGIC[..], &header[..], &json[..]]
        .into_iter()
        .chain(blobs.iter().copied())
    {
        out.write_all(chunk).map_err(io)?;
        hasher.update(chunk);
        size = size.saturating_add(chunk.len() as u64);
    }
    out.into_inner()
        .map_err(|e| io(e.into_error()))?
        .sync_all()
        .map_err(io)?;
    fs::rename(&part, path).map_err(|source| DtppCompileError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    Ok((size, flightbag_core::lower_hex(&hasher.finalize())))
}

fn write_file(path: &Path, bytes: &[u8]) -> Result<(), DtppCompileError> {
    fs::write(path, bytes).map_err(|source| DtppCompileError::Io {
        path: path.to_path_buf(),
        source,
    })
}
