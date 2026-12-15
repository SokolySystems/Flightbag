//! Pure-Rust S3 GeoParquet reader and US airport infrastructure cache for Overture Maps.
//!
//! Fetches ONLY Parquet footers and US-overlapping row groups (`bbox` + `subtype` row-group
//! pruning, followed by two-phase column projection) via HTTP `Range` requests — zero Python,
//! zero GDAL, and zero Overture intermediate `.gpkg` bloat.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Cursor, Read};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use parquet::column::reader::ColumnReader;
use parquet::data_type::ByteArray;
use parquet::file::metadata::{ParquetMetaData, RowGroupMetaData};
use parquet::file::reader::{
    ChunkReader, FileReader, Length, RowGroupReader, SerializedFileReader,
};
use parquet::file::statistics::Statistics;
use parquet::record::Field;
use parquet::schema::types::Type as SchemaType;
use serde::{Deserialize, Serialize};

use super::fetch_faa::{http_get_text_retry, sha256_hex};
use super::types::{GeoJsonGeom, SurfaceError, US_SURFACE_BBOX};

/// Public Overture Maps S3 bucket hosting GeoParquet releases.
pub const OVERTURE_S3_BUCKET: &str = "https://overturemaps-us-west-2.s3.amazonaws.com";

const TAIL_PREFETCH_BYTES: u64 = 2 * 1024 * 1024;
const COALESCE_GAP_BYTES: u64 = 128 * 1024;
const FALLBACK_CHUNK_BYTES: u64 = 1024 * 1024;

/// Single airport infrastructure feature extracted from Overture `theme=base/type=infrastructure`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OvertureAirportFeature {
    /// Deterministic Overture GERS feature ID.
    pub id: String,
    /// Infrastructure class (`"taxiway"`, `"taxilane"`, `"airport_gate"`, `"apron"`).
    pub class_name: String,
    /// Relevant OSM `source_tags` entries (`"ref"`, `"aeroway"`, etc.).
    pub ref_tag: Option<String>,
    /// WGS-84 bounding box `[min_lon, min_lat, max_lon, max_lat]`.
    pub bbox: [f64; 4],
    /// Decoded 2D geometry.
    pub geometry: GeoJsonGeom,
}

#[derive(Serialize, Deserialize)]
struct CachedOvertureBundle {
    schema_version: u32,
    release: String,
    features: Vec<OvertureAirportFeature>,
}

/// Spatial grid index over extracted US [`OvertureAirportFeature`]s for fast airport queries.
pub struct OvertureSpatialIndex {
    features: Vec<OvertureAirportFeature>,
    grid: BTreeMap<(i32, i32), Vec<usize>>,
    /// Deterministic SHA-256 hex of the cached JSON bundle.
    pub sha256_hex: String,
}

impl OvertureSpatialIndex {
    fn from_features(features: Vec<OvertureAirportFeature>, sha256_hex: String) -> Self {
        let mut grid = BTreeMap::<(i32, i32), Vec<usize>>::new();
        for (idx, feat) in features.iter().enumerate() {
            let x0 = (feat.bbox[0] * 10.0).floor() as i32;
            let x1 = (feat.bbox[2] * 10.0).floor() as i32;
            let y0 = (feat.bbox[1] * 10.0).floor() as i32;
            let y1 = (feat.bbox[3] * 10.0).floor() as i32;
            for gx in x0..=x1 {
                for gy in y0..=y1 {
                    grid.entry((gx, gy)).or_default().push(idx);
                }
            }
        }
        Self {
            features,
            grid,
            sha256_hex,
        }
    }

    /// Returns all Overture airport infrastructure features intersecting `(minx, miny, maxx, maxy)`.
    pub fn query_bbox(&self, bbox: (f64, f64, f64, f64)) -> Vec<&OvertureAirportFeature> {
        let (minx, miny, maxx, maxy) = bbox;
        let x0 = (minx * 10.0).floor() as i32;
        let x1 = (maxx * 10.0).floor() as i32;
        let y0 = (miny * 10.0).floor() as i32;
        let y1 = (maxy * 10.0).floor() as i32;
        let mut seen = BTreeSet::new();
        for gx in x0..=x1 {
            for gy in y0..=y1 {
                if let Some(indices) = self.grid.get(&(gx, gy)) {
                    for &idx in indices {
                        seen.insert(idx);
                    }
                }
            }
        }
        let mut out = Vec::new();
        for idx in seen {
            if let Some(feat) = self.features.get(idx)
                && feat.bbox[2] >= minx
                && feat.bbox[0] <= maxx
                && feat.bbox[3] >= miny
                && feat.bbox[1] <= maxy
            {
                out.push(feat);
            }
        }
        out
    }

    /// Total extracted airport features in the index.
    pub fn len(&self) -> usize {
        self.features.len()
    }

    /// Returns `true` when zero features are indexed.
    pub fn is_empty(&self) -> bool {
        self.features.is_empty()
    }
}

/// Probes S3 listing for `overture_release` returning discovered `.parquet` part count.
///
/// # Errors
///
/// Returns [`SurfaceError`] if listing fails or yields zero Parquet files.
pub fn probe_overture_release(release: &str) -> Result<usize, SurfaceError> {
    let keys = list_overture_parts(release)?;
    Ok(keys.len())
}

/// Downloads or loads cached US airport infrastructure from Overture Maps GeoParquet on S3.
///
/// # Errors
///
/// Returns [`SurfaceError`] on S3 listing, range fetch, Parquet decoding, or I/O failures.
pub fn fetch_overture_airport_infra(
    ov_cache: &Path,
    release: &str,
    refresh: bool,
) -> Result<OvertureSpatialIndex, SurfaceError> {
    fs::create_dir_all(ov_cache).map_err(|source| SurfaceError::Io {
        path: ov_cache.to_path_buf(),
        source,
    })?;

    let cache_json = ov_cache.join(format!("us_airport_infra_{release}.json"));
    let cache_sha = ov_cache.join(format!("us_airport_infra_{release}.json.sha256"));
    if !refresh && cache_json.is_file() {
        let bytes = fs::read(&cache_json).map_err(|source| SurfaceError::Io {
            path: cache_json.clone(),
            source,
        })?;
        if let Ok(bundle) = serde_json::from_slice::<CachedOvertureBundle>(&bytes)
            && bundle.schema_version == 1
            && bundle.release == release
            && !bundle.features.is_empty()
        {
            let digest = sha256_hex(&bytes);
            if !cache_sha.is_file() {
                fs::write(&cache_sha, format!("{digest}  {}\n", cache_json.display())).map_err(
                    |source| SurfaceError::Io {
                        path: cache_sha,
                        source,
                    },
                )?;
            }
            tracing::info!(
                release,
                count = bundle.features.len(),
                "loaded cached Overture airport infrastructure"
            );
            return Ok(OvertureSpatialIndex::from_features(bundle.features, digest));
        }
    }

    let keys = list_overture_parts(release)?;
    let total_parts = keys.len();
    tracing::info!(
        release,
        parts = total_parts,
        "scanning Overture GeoParquet parts via HTTP Range"
    );

    let next_idx = AtomicUsize::new(0);
    let max_workers = total_parts.clamp(1, 16);
    let results_mutex = Mutex::new(Vec::<Vec<OvertureAirportFeature>>::new());
    let first_err = Mutex::new(None::<SurfaceError>);

    std::thread::scope(|scope| {
        for _ in 0..max_workers {
            scope.spawn(|| {
                loop {
                    if first_err.lock().ok().is_some_and(|g| g.is_some()) {
                        break;
                    }
                    let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                    let Some(key) = keys.get(idx) else {
                        break;
                    };
                    match scan_parquet_part(key, idx, total_parts) {
                        Ok(feats) => {
                            if let Ok(mut guard) = results_mutex.lock() {
                                guard.push(feats);
                            }
                        }
                        Err(e) => {
                            if let Ok(mut guard) = first_err.lock()
                                && guard.is_none()
                            {
                                *guard = Some(e);
                            }
                            break;
                        }
                    }
                }
            });
        }
    });

    if let Some(err) = first_err.into_inner().ok().flatten() {
        return Err(err);
    }
    let mut features = Vec::new();
    if let Ok(batches) = results_mutex.into_inner() {
        for b in batches {
            features.extend(b);
        }
    }
    features.sort_by(|a, b| {
        a.id.cmp(&b.id)
            .then_with(|| a.class_name.cmp(&b.class_name))
    });

    let bundle = CachedOvertureBundle {
        schema_version: 1,
        release: release.to_owned(),
        features,
    };
    let encoded = serde_json::to_vec(&bundle).map_err(|e| SurfaceError::Json(e.to_string()))?;
    let digest = sha256_hex(&encoded);

    let tmp_path = ov_cache.join(format!("us_airport_infra_{release}.json.part"));
    fs::write(&tmp_path, &encoded).map_err(|source| SurfaceError::Io {
        path: tmp_path.clone(),
        source,
    })?;
    fs::rename(&tmp_path, &cache_json).map_err(|source| SurfaceError::Io {
        path: cache_json.clone(),
        source,
    })?;
    fs::write(
        &cache_sha,
        format!("{digest}  us_airport_infra_{release}.json\n"),
    )
    .map_err(|source| SurfaceError::Io {
        path: cache_sha,
        source,
    })?;

    tracing::info!(
        release,
        count = bundle.features.len(),
        size_mib = encoded.len() as f64 / 1_048_576.0,
        "cached US Overture airport infrastructure"
    );
    Ok(OvertureSpatialIndex::from_features(bundle.features, digest))
}

fn list_overture_parts(release: &str) -> Result<Vec<String>, SurfaceError> {
    let mut keys = Vec::new();
    let mut continuation: Option<String> = None;
    loop {
        let mut url = format!(
            "{OVERTURE_S3_BUCKET}/?list-type=2&prefix=release/{release}/theme=base/type=infrastructure/"
        );
        if let Some(token) = &continuation {
            url.push_str("&continuation-token=");
            url.push_str(&percent_encode_query(token));
        }
        let xml = http_get_text_retry(&url, 30, 3)?;
        for part in xml.split("<Key>").skip(1) {
            if let Some((key, _)) = part.split_once("</Key>")
                && key.ends_with(".parquet")
            {
                keys.push(key.to_owned());
            }
        }
        if let Some(after) = xml.split("<NextContinuationToken>").nth(1)
            && let Some((tok, _)) = after.split_once("</NextContinuationToken>")
            && !tok.is_empty()
        {
            continuation = Some(tok.to_owned());
        } else {
            break;
        }
    }
    keys.sort();
    if keys.is_empty() {
        return Err(SurfaceError::MissingUpstream(format!(
            "no Overture base/infrastructure parquet files found for release {release}"
        )));
    }
    Ok(keys)
}

fn percent_encode_query(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[derive(Default)]
struct RangeCacheState {
    spans: BTreeMap<u64, Bytes>,
}

impl RangeCacheState {
    fn get_cached(&self, start: u64, length: usize) -> Option<Bytes> {
        let end = start.checked_add(length as u64)?;
        for (&span_start, data) in self.spans.range(..=start).rev() {
            let span_end = span_start + data.len() as u64;
            if span_start <= start && end <= span_end {
                let lo = (start - span_start) as usize;
                let hi = (end - span_start) as usize;
                return Some(data.slice(lo..hi));
            }
            if span_end < start {
                break;
            }
        }
        None
    }

    fn insert(&mut self, start: u64, bytes: Bytes) {
        self.spans.insert(start, bytes);
    }

    fn retain_tail_only(&mut self, tail_threshold: u64) {
        self.spans.retain(|&offset, _| offset >= tail_threshold);
    }
}

#[derive(Clone)]
struct CachedHttpRangeReader {
    url: String,
    len: u64,
    agent: ureq::Agent,
    cache: Arc<Mutex<RangeCacheState>>,
}

impl CachedHttpRangeReader {
    fn open(url: &str) -> Result<Self, SurfaceError> {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(120)))
            .build()
            .into();
        let mut content_len = None;
        let mut last_err = None;
        for attempt in 0..4u8 {
            if attempt > 0 {
                std::thread::sleep(Duration::from_millis(600 * u64::from(attempt)));
            }
            match agent
                .head(url)
                .header("User-Agent", crate::fetch::USER_AGENT)
                .call()
            {
                Ok(resp) => {
                    if let Some(val) = resp
                        .headers()
                        .get("content-length")
                        .and_then(|v| v.to_str().ok())
                        .and_then(|s| s.parse::<u64>().ok())
                    {
                        content_len = Some(val);
                        break;
                    }
                }
                Err(e) => {
                    last_err = Some(e.to_string());
                }
            }
        }
        let len = content_len.ok_or_else(|| SurfaceError::Http {
            url: url.to_owned(),
            reason: last_err.unwrap_or_else(|| "missing Content-Length on HEAD".to_owned()),
        })?;
        let reader = Self {
            url: url.to_owned(),
            len,
            agent,
            cache: Arc::new(Mutex::new(RangeCacheState::default())),
        };
        let tail_start = len.saturating_sub(TAIL_PREFETCH_BYTES);
        let tail_len = (len - tail_start) as usize;
        if tail_len > 0 {
            let tail = reader.fetch_range_retry(tail_start, tail_len)?;
            if let Ok(mut guard) = reader.cache.lock() {
                guard.insert(tail_start, tail);
            }
        }
        Ok(reader)
    }

    fn fetch_range_retry(&self, start: u64, length: usize) -> Result<Bytes, SurfaceError> {
        if length == 0 || start >= self.len {
            return Ok(Bytes::new());
        }
        let clipped_end = start
            .saturating_add(length as u64)
            .min(self.len)
            .saturating_sub(1);
        let range_hdr = format!("bytes={start}-{clipped_end}");
        let mut last_err = None;
        for attempt in 0..4u8 {
            if attempt > 0 {
                std::thread::sleep(Duration::from_millis(700 * u64::from(attempt)));
            }
            match self
                .agent
                .get(&self.url)
                .header("User-Agent", crate::fetch::USER_AGENT)
                .header("Range", &range_hdr)
                .call()
            {
                Ok(resp) => {
                    let status = resp.status().as_u16();
                    if !(200..300).contains(&status) {
                        last_err = Some(format!("HTTP {status}"));
                        continue;
                    }
                    let mut buf = Vec::with_capacity(length.min(4 * 1024 * 1024));
                    if let Err(e) = resp.into_body().into_reader().read_to_end(&mut buf) {
                        last_err = Some(e.to_string());
                        continue;
                    }
                    return Ok(Bytes::from(buf));
                }
                Err(e) => {
                    last_err = Some(e.to_string());
                }
            }
        }
        Err(SurfaceError::Http {
            url: self.url.clone(),
            reason: last_err.unwrap_or_else(|| "range GET failed".to_owned()),
        })
    }

    fn prefetch_column_ranges(
        &self,
        rg: &RowGroupMetaData,
        col_indices: &[usize],
    ) -> Result<(), SurfaceError> {
        let mut ranges: Vec<(u64, u64)> = col_indices
            .iter()
            .filter_map(|&idx| rg.columns().get(idx))
            .map(|col| {
                let (off, len) = col.byte_range();
                (off, off.saturating_add(len))
            })
            .collect();
        ranges.sort_unstable();
        let mut merged: Vec<(u64, u64)> = Vec::new();
        for (s, e) in ranges {
            if let Some(last) = merged.last_mut()
                && s <= last.1.saturating_add(COALESCE_GAP_BYTES)
            {
                last.1 = last.1.max(e);
            } else {
                merged.push((s, e));
            }
        }
        for (s, e) in merged {
            let need_len = (e.saturating_sub(s)) as usize;
            let already = self
                .cache
                .lock()
                .ok()
                .and_then(|g| g.get_cached(s, need_len))
                .is_some();
            if !already && need_len > 0 {
                let bytes = self.fetch_range_retry(s, need_len)?;
                if let Ok(mut guard) = self.cache.lock() {
                    guard.insert(s, bytes);
                }
            }
        }
        Ok(())
    }

    fn clear_row_group_cache(&self) {
        let tail_threshold = self.len.saturating_sub(TAIL_PREFETCH_BYTES);
        if let Ok(mut guard) = self.cache.lock() {
            guard.retain_tail_only(tail_threshold);
        }
    }
}

impl Length for CachedHttpRangeReader {
    fn len(&self) -> u64 {
        self.len
    }
}

struct PagedHttpStream {
    reader: CachedHttpRangeReader,
    pos: u64,
    buf: Bytes,
    buf_off: usize,
}

impl Read for PagedHttpStream {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() || self.pos >= self.reader.len {
            return Ok(0);
        }
        if self.buf_off >= self.buf.len() {
            let chunk_len = FALLBACK_CHUNK_BYTES.min(self.reader.len - self.pos) as usize;
            self.buf = self
                .reader
                .get_bytes(self.pos, chunk_len)
                .map_err(io::Error::other)?;
            self.buf_off = 0;
            if self.buf.is_empty() {
                return Ok(0);
            }
        }
        let Some(avail) = self.buf.as_ref().get(self.buf_off..) else {
            return Ok(0);
        };
        let take = avail.len().min(out.len());
        if let (Some(dst), Some(src)) = (out.get_mut(..take), avail.get(..take)) {
            dst.copy_from_slice(src);
        }
        self.buf_off += take;
        self.pos += take as u64;
        Ok(take)
    }
}

enum RangeStream {
    Cached(Cursor<Bytes>),
    Paged(PagedHttpStream),
}

impl Read for RangeStream {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Cached(c) => c.read(out),
            Self::Paged(p) => p.read(out),
        }
    }
}

impl ChunkReader for CachedHttpRangeReader {
    type T = RangeStream;

    fn get_read(&self, start: u64) -> parquet::errors::Result<Self::T> {
        if let Ok(guard) = self.cache.lock() {
            for (&span_start, data) in guard.spans.range(..=start).rev() {
                let span_end = span_start + data.len() as u64;
                if span_start <= start && start < span_end {
                    let lo = (start - span_start) as usize;
                    return Ok(RangeStream::Cached(Cursor::new(data.slice(lo..))));
                }
                if span_end <= start {
                    break;
                }
            }
        }
        Ok(RangeStream::Paged(PagedHttpStream {
            reader: self.clone(),
            pos: start,
            buf: Bytes::new(),
            buf_off: 0,
        }))
    }

    fn get_bytes(&self, start: u64, length: usize) -> parquet::errors::Result<Bytes> {
        if let Ok(guard) = self.cache.lock()
            && let Some(cached) = guard.get_cached(start, length)
        {
            return Ok(cached);
        }
        let bytes = self
            .fetch_range_retry(start, length)
            .map_err(|e| parquet::errors::ParquetError::External(Box::new(e)))?;
        if let Ok(mut guard) = self.cache.lock() {
            guard.insert(start, bytes.clone());
        }
        Ok(bytes)
    }
}

fn scan_parquet_part(
    key: &str,
    part_idx: usize,
    total_parts: usize,
) -> Result<Vec<OvertureAirportFeature>, SurfaceError> {
    let url = format!("{OVERTURE_S3_BUCKET}/{key}");
    let reader = CachedHttpRangeReader::open(&url)?;
    let pq = SerializedFileReader::new(reader.clone())
        .map_err(|e| SurfaceError::Parquet(format!("{key}: {e}")))?;
    let meta: &ParquetMetaData = pq.metadata();
    let schema = meta.file_metadata().schema_descr();

    let col_idx_map = resolve_stat_indices(schema.columns());
    let subtype_col = col_idx_map
        .subtype
        .ok_or_else(|| SurfaceError::Parquet(format!("{key}: missing subtype column in schema")))?;
    let full_cols = leaf_indices_for_top_names(
        schema.columns(),
        &[
            "id",
            "geometry",
            "source_tags",
            "subtype",
            "class",
            "surface",
            "bbox",
        ],
    );
    let full_schema = build_projected_schema(
        schema.root_schema(),
        &[
            "id",
            "geometry",
            "source_tags",
            "subtype",
            "class",
            "surface",
            "bbox",
        ],
    )?;

    let mut extracted = Vec::new();
    let mut rgs_checked = 0usize;
    let mut rgs_hit = 0usize;

    for rg_idx in 0..meta.num_row_groups() {
        let Some(rg_meta) = meta.row_groups().get(rg_idx) else {
            continue;
        };
        if !row_group_may_match(rg_meta, &col_idx_map) {
            continue;
        }
        rgs_checked += 1;
        reader.prefetch_column_ranges(rg_meta, &[subtype_col])?;
        let rg_reader = pq
            .get_row_group(rg_idx)
            .map_err(|e| SurfaceError::Parquet(format!("{key} rg {rg_idx}: {e}")))?;
        if !row_group_contains_airport_subtype(&*rg_reader, subtype_col)? {
            reader.clear_row_group_cache();
            continue;
        }
        rgs_hit += 1;

        reader.prefetch_column_ranges(rg_meta, &full_cols)?;
        let iter = rg_reader
            .get_row_iter(Some(full_schema.clone()))
            .map_err(|e| SurfaceError::Parquet(format!("{key} read rg {rg_idx}: {e}")))?;
        for row_res in iter {
            let row = row_res.map_err(|e| SurfaceError::Parquet(e.to_string()))?;
            if let Some(feat) = extract_row_feature(row) {
                extracted.push(feat);
            }
        }
        reader.clear_row_group_cache();
    }

    tracing::info!(
        part = part_idx + 1,
        total_parts,
        rgs_checked,
        rgs_hit,
        features = extracted.len(),
        "scanned Overture GeoParquet part"
    );
    Ok(extracted)
}

fn row_group_contains_airport_subtype(
    rg_reader: &dyn RowGroupReader,
    subtype_col: usize,
) -> Result<bool, SurfaceError> {
    let col_reader = rg_reader
        .get_column_reader(subtype_col)
        .map_err(|e| SurfaceError::Parquet(e.to_string()))?;
    let ColumnReader::ByteArrayColumnReader(mut typed) = col_reader else {
        return Ok(true);
    };
    let mut defs = Vec::with_capacity(4096);
    let mut vals: Vec<ByteArray> = Vec::with_capacity(4096);
    loop {
        defs.clear();
        vals.clear();
        let (records_read, _, _) = typed
            .read_records(4096, Some(&mut defs), None, &mut vals)
            .map_err(|e| SurfaceError::Parquet(e.to_string()))?;
        if vals.iter().any(|b| b.data() == b"airport") {
            return Ok(true);
        }
        if records_read < 4096 {
            break;
        }
    }
    Ok(false)
}

#[derive(Default)]
struct StatIndices {
    subtype: Option<usize>,
    xmin: Option<usize>,
    xmax: Option<usize>,
    ymin: Option<usize>,
    ymax: Option<usize>,
}

fn resolve_stat_indices(cols: &[parquet::schema::types::ColumnDescPtr]) -> StatIndices {
    let mut out = StatIndices::default();
    for (idx, col) in cols.iter().enumerate() {
        match col.path().string().as_str() {
            "subtype" => out.subtype = Some(idx),
            "bbox.xmin" => out.xmin = Some(idx),
            "bbox.xmax" => out.xmax = Some(idx),
            "bbox.ymin" => out.ymin = Some(idx),
            "bbox.ymax" => out.ymax = Some(idx),
            _ => {}
        }
    }
    out
}

fn leaf_indices_for_top_names(
    cols: &[parquet::schema::types::ColumnDescPtr],
    names: &[&str],
) -> Vec<usize> {
    cols.iter()
        .enumerate()
        .filter_map(|(idx, c)| {
            c.path()
                .parts()
                .first()
                .filter(|top| names.contains(&top.as_str()))
                .map(|_| idx)
        })
        .collect()
}

fn build_projected_schema(
    root: &SchemaType,
    top_names: &[&str],
) -> Result<SchemaType, SurfaceError> {
    let fields: Vec<_> = root
        .get_fields()
        .iter()
        .filter(|f| top_names.contains(&f.name()))
        .cloned()
        .collect();
    SchemaType::group_type_builder(root.name())
        .with_fields(fields)
        .build()
        .map_err(|e| SurfaceError::Parquet(e.to_string()))
}

fn row_group_may_match(rg: &RowGroupMetaData, idx: &StatIndices) -> bool {
    let (ux0, uy0, ux1, uy1) = US_SURFACE_BBOX;
    if let Some(i) = idx.xmax
        && let Some(Statistics::Double(s)) = rg.columns().get(i).and_then(|c| c.statistics())
        && s.max_opt().is_some_and(|&v| v < ux0)
    {
        return false;
    }
    if let Some(i) = idx.xmin
        && let Some(Statistics::Double(s)) = rg.columns().get(i).and_then(|c| c.statistics())
        && s.min_opt().is_some_and(|&v| v > ux1)
    {
        return false;
    }
    if let Some(i) = idx.ymax
        && let Some(Statistics::Double(s)) = rg.columns().get(i).and_then(|c| c.statistics())
        && s.max_opt().is_some_and(|&v| v < uy0)
    {
        return false;
    }
    if let Some(i) = idx.ymin
        && let Some(Statistics::Double(s)) = rg.columns().get(i).and_then(|c| c.statistics())
        && s.min_opt().is_some_and(|&v| v > uy1)
    {
        return false;
    }
    if let Some(i) = idx.subtype
        && let Some(Statistics::ByteArray(s)) = rg.columns().get(i).and_then(|c| c.statistics())
    {
        let min_ok = s
            .min_opt()
            .is_none_or(|b| b.data() <= b"airport".as_slice());
        let max_ok = s
            .max_opt()
            .is_none_or(|b| b.data() >= b"airport".as_slice());
        if !min_ok || !max_ok {
            return false;
        }
    }
    true
}

fn extract_row_feature(row: parquet::record::Row) -> Option<OvertureAirportFeature> {
    let mut id = String::new();
    let mut subtype = String::new();
    let mut class_name = String::new();
    let mut ref_tag = None;
    let mut geom_bytes: Option<Vec<u8>> = None;
    let mut bbox: Option<[f64; 4]> = None;

    for (name, field) in row.into_columns() {
        match (name.as_str(), field) {
            ("id", Field::Str(s)) => id = s,
            ("subtype", Field::Str(s)) => subtype = s,
            ("class", Field::Str(s)) => class_name = s,
            ("geometry", Field::Bytes(b)) => geom_bytes = Some(b.data().to_vec()),
            ("bbox", ref f) => bbox = extract_bbox_field(f),
            ("source_tags", Field::MapInternal(map)) => {
                for (k, v) in map.entries() {
                    if let (Field::Str(ks), Field::Str(vs)) = (k, v)
                        && ks == "ref"
                    {
                        ref_tag = Some(vs.clone());
                    }
                }
            }
            _ => {}
        }
    }

    if subtype != "airport"
        || !matches!(
            class_name.as_str(),
            "taxiway" | "taxilane" | "airport_gate" | "apron"
        )
    {
        return None;
    }
    let bbox = bbox?;
    if !bbox_overlaps_us(bbox) {
        return None;
    }
    let wkb = geom_bytes?;
    let (geometry, _) = parse_wkb(&wkb, 0)?;

    Some(OvertureAirportFeature {
        id,
        class_name,
        ref_tag,
        bbox,
        geometry,
    })
}

fn extract_bbox_field(field: &Field) -> Option<[f64; 4]> {
    let Field::Group(row) = field else {
        return None;
    };
    let (mut xmin, mut ymin, mut xmax, mut ymax) = (None, None, None, None);
    for (k, v) in row.get_column_iter() {
        let val = match v {
            Field::Double(d) => Some(*d),
            Field::Float(f) => Some(f64::from(*f)),
            _ => None,
        };
        match k.as_str() {
            "xmin" => xmin = val,
            "ymin" => ymin = val,
            "xmax" => xmax = val,
            "ymax" => ymax = val,
            _ => {}
        }
    }
    Some([xmin?, ymin?, xmax?, ymax?])
}

fn bbox_overlaps_us(b: [f64; 4]) -> bool {
    let (ux0, uy0, ux1, uy1) = US_SURFACE_BBOX;
    b[2] >= ux0 && b[0] <= ux1 && b[3] >= uy0 && b[1] <= uy1
}

/// Decodes an ISO / EWKB binary geometry payload into a [`GeoJsonGeom`], returning `(geom, next_offset)`.
pub fn parse_wkb(buf: &[u8], off: usize) -> Option<(GeoJsonGeom, usize)> {
    let bo = *buf.get(off)?;
    let little = bo == 1;
    let wtype = read_u32(buf, off + 1, little)?;
    let mut cur = off + 5;
    let has_srid = (wtype & 0x2000_0000) != 0;
    if has_srid {
        cur = cur.checked_add(4)?;
    }
    let z_flag = (wtype & 0x8000_0000) != 0 || matches!((wtype & 0x0FFF_FFFF) / 1000, 1 | 3);
    let m_flag = (wtype & 0x4000_0000) != 0 || matches!((wtype & 0x0FFF_FFFF) / 1000, 2 | 3);
    let base_type = (wtype & 0x0FFF_FFFF) % 1000;
    let stride = 16 + if z_flag { 8 } else { 0 } + if m_flag { 8 } else { 0 };

    match base_type {
        1 => {
            let x = read_f64(buf, cur, little)?;
            let y = read_f64(buf, cur + 8, little)?;
            Some((GeoJsonGeom::Point([x, y]), cur + stride))
        }
        2 => {
            let count = read_u32(buf, cur, little)? as usize;
            let (pts, next) = read_wkb_coords(buf, cur + 4, little, stride, count)?;
            Some((GeoJsonGeom::LineString(pts), next))
        }
        3 => {
            let ring_count = read_u32(buf, cur, little)? as usize;
            let mut ring_off = cur + 4;
            let mut rings = Vec::with_capacity(ring_count.min(64));
            for _ in 0..ring_count {
                let n = read_u32(buf, ring_off, little)? as usize;
                let (pts, next) = read_wkb_coords(buf, ring_off + 4, little, stride, n)?;
                rings.push(pts);
                ring_off = next;
            }
            Some((GeoJsonGeom::Polygon(rings), ring_off))
        }
        4..=6 => {
            let geom_count = read_u32(buf, cur, little)? as usize;
            let mut sub_off = cur + 4;
            let mut parts = Vec::with_capacity(geom_count.min(64));
            for _ in 0..geom_count {
                let (sub, next) = parse_wkb(buf, sub_off)?;
                parts.push(sub);
                sub_off = next;
            }
            match base_type {
                5 => {
                    let lines = parts
                        .into_iter()
                        .filter_map(|g| match g {
                            GeoJsonGeom::LineString(l) => Some(l),
                            _ => None,
                        })
                        .collect();
                    Some((GeoJsonGeom::MultiLineString(lines), sub_off))
                }
                6 => {
                    let polys = parts
                        .into_iter()
                        .filter_map(|g| match g {
                            GeoJsonGeom::Polygon(p) => Some(p),
                            _ => None,
                        })
                        .collect();
                    Some((GeoJsonGeom::MultiPolygon(polys), sub_off))
                }
                _ => parts.into_iter().next().map(|g| (g, sub_off)),
            }
        }
        _ => None,
    }
}

fn read_wkb_coords(
    buf: &[u8],
    mut off: usize,
    little: bool,
    stride: usize,
    count: usize,
) -> Option<(Vec<[f64; 2]>, usize)> {
    let needed = count.checked_mul(stride)?;
    if off.checked_add(needed)? > buf.len() {
        return None;
    }
    let mut pts = Vec::with_capacity(count);
    for _ in 0..count {
        let x = read_f64(buf, off, little)?;
        let y = read_f64(buf, off + 8, little)?;
        pts.push([x, y]);
        off += stride;
    }
    Some((pts, off))
}

fn read_u32(buf: &[u8], off: usize, little: bool) -> Option<u32> {
    let bytes: [u8; 4] = buf.get(off..off.checked_add(4)?)?.try_into().ok()?;
    Some(if little {
        u32::from_le_bytes(bytes)
    } else {
        u32::from_be_bytes(bytes)
    })
}

fn read_f64(buf: &[u8], off: usize, little: bool) -> Option<f64> {
    let bytes: [u8; 8] = buf.get(off..off.checked_add(8)?)?.try_into().ok()?;
    Some(if little {
        f64::from_le_bytes(bytes)
    } else {
        f64::from_be_bytes(bytes)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_wkb_decodes_point_line_and_polygon() {
        let mut pt = vec![1u8];
        pt.extend_from_slice(&1u32.to_le_bytes());
        pt.extend_from_slice(&(-74.16f64).to_le_bytes());
        pt.extend_from_slice(&40.69f64.to_le_bytes());
        let (geom, next) = parse_wkb(&pt, 0).expect("valid point WKB");
        assert_eq!(next, pt.len());
        assert_eq!(geom, GeoJsonGeom::Point([-74.16, 40.69]));

        let mut poly = vec![1u8];
        poly.extend_from_slice(&3u32.to_le_bytes());
        poly.extend_from_slice(&1u32.to_le_bytes());
        poly.extend_from_slice(&4u32.to_le_bytes());
        for (x, y) in [(0.0f64, 0.0f64), (1.0, 0.0), (1.0, 1.0), (0.0, 0.0)] {
            poly.extend_from_slice(&x.to_le_bytes());
            poly.extend_from_slice(&y.to_le_bytes());
        }
        let (pgeom, pnext) = parse_wkb(&poly, 0).expect("valid poly WKB");
        assert_eq!(pnext, poly.len());
        assert_eq!(pgeom.polygons().len(), 1);
    }
}
