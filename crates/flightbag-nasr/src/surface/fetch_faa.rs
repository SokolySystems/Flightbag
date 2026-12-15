//! Paginated, cached FAA AIS ArcGIS FeatureServer client for airport surface layers.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::types::{GeoJsonGeom, SurfaceError};

/// Base URL of the FAA AIS ArcGIS REST FeatureServer hosting `AM_*` airport surface datasets.
pub const FAA_AIS_BASE_URL: &str =
    "https://services6.arcgis.com/ssFJjBXIUyZDrSYZ/arcgis/rest/services";

/// Authoritative FAA AIS FeatureServer layers ingested during surface synthesis.
pub const FAA_AIS_LAYERS: [&str; 7] = [
    "AM_Taxiway",
    "AM_Apron",
    "AM_Hotspot",
    "AM_Special_Movement",
    "AM_Stopway",
    "AM_Building",
    "AM_Runway",
];

/// Parsed FAA AIS GeoJSON feature (`geometry` + normalized string properties).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FaaFeature {
    /// Parsed 2D WGS-84 geometry.
    pub geometry: GeoJsonGeom,
    /// Relevant normalized properties.
    #[serde(default)]
    pub properties: FaaFeatureProps,
}

/// Typed subset of FAA AIS FeatureServer attributes consumed by the synthesizer.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FaaFeatureProps {
    /// Operational status for taxiways (`"2"` = open, `"7"` = closed).
    #[serde(rename = "TWY_OPER", default)]
    pub twy_oper: Option<Value>,
    /// Operational status for runways (`"2"` = open, `"7"` = closed).
    #[serde(rename = "RWY_OPER", default)]
    pub rwy_oper: Option<Value>,
    /// ICAO location identifier (`"KEWR"`, `"KJFK"`, etc.).
    #[serde(rename = "ICAO_ID", default)]
    pub icao_id: Option<Value>,
    /// Three- or four-character FAA LID (`"EWR"`, `"47N"`, etc.).
    #[serde(rename = "FAA_ID", default)]
    pub faa_id: Option<Value>,
    /// Designator (taxiway letter, apron name, etc.).
    #[serde(rename = "DESIGNATOR", default)]
    pub designator: Option<Value>,
    /// Runway end identifier.
    #[serde(rename = "RWY_END", default)]
    pub rwy_end: Option<Value>,
    /// Hotspot identifier.
    #[serde(rename = "HOT_ID", default)]
    pub hot_id: Option<Value>,
    /// Surface code.
    #[serde(rename = "SURFACE", default)]
    pub surface: Option<Value>,
    /// Special movement area type (`"02"`, `"03"`, `"04"`).
    #[serde(rename = "MOVE_TYPE", default)]
    pub move_type: Option<Value>,
    /// Stopway/blastpad/EMAS type (`"01"`, `"02"`, `"03"`).
    #[serde(rename = "STP_TYPE", default)]
    pub stp_type: Option<Value>,
    /// Extended hotspot / restriction text.
    #[serde(rename = "CS_TEXT", default)]
    pub cs_text: Option<Value>,
    /// ArcGIS object identifier used for deterministic ordering.
    #[serde(rename = "OBJECTID", default)]
    pub object_id: Option<Value>,
}

impl FaaFeatureProps {
    /// Formats an optional scalar JSON attribute as a trimmed string.
    pub fn opt_str(val: &Option<Value>) -> String {
        match val {
            Some(Value::String(s)) => s.trim().to_owned(),
            Some(Value::Number(n)) => n.to_string(),
            Some(Value::Bool(b)) => b.to_string(),
            _ => String::new(),
        }
    }

    /// Resolves the normalized airport code (`ICAO_ID` or `K` + 3-letter `FAA_ID`).
    pub fn airport_code(&self) -> String {
        let icao = Self::opt_str(&self.icao_id).to_ascii_uppercase();
        if !icao.is_empty() {
            return icao;
        }
        let faa_id = Self::opt_str(&self.faa_id).to_ascii_uppercase();
        if faa_id.len() == 3 && faa_id.bytes().all(|b| b.is_ascii_alphabetic()) {
            format!("K{faa_id}")
        } else {
            faa_id
        }
    }
}

#[derive(Deserialize)]
struct GeoJsonPage {
    #[serde(default)]
    features: Vec<RawGeoJsonFeature>,
    #[serde(rename = "exceededTransferLimit", default)]
    exceeded_transfer_limit: bool,
    #[serde(default)]
    properties: Option<PageMetaProps>,
}

#[derive(Deserialize)]
struct PageMetaProps {
    #[serde(rename = "exceededTransferLimit", default)]
    exceeded_transfer_limit: bool,
}

#[derive(Deserialize, Serialize)]
struct RawGeoJsonFeature {
    #[serde(rename = "type", default = "default_feat_type")]
    feat_type: String,
    geometry: Option<GeoJsonGeom>,
    #[serde(default)]
    properties: Option<FaaFeatureProps>,
}

fn default_feat_type() -> String {
    "Feature".to_owned()
}

#[derive(Serialize)]
struct CachedFeatureCollection<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    features: &'a [RawGeoJsonFeature],
}

/// Fetched and indexed FAA AIS surface data across all 7 layers.
#[derive(Clone, Debug)]
pub struct FaaAisDataset {
    /// Layer -> ICAO -> list of open features.
    pub by_layer_icao: BTreeMap<String, BTreeMap<String, Vec<FaaFeature>>>,
    /// Union of all non-empty airport codes discovered in FAA AIS.
    pub icaos: BTreeSet<String>,
    /// Deterministic SHA-256 hex digest aggregated across the cached layer JSON files.
    pub aggregate_sha256_hex: String,
}

/// Probes FAA AIS FeatureServer reachability (`?f=json` on `AM_Taxiway`) returning true when HTTP 200.
///
/// # Errors
///
/// Returns [`SurfaceError`] if the HTTP probe fails or returns non-2xx.
pub fn probe_faa_ais() -> Result<u64, SurfaceError> {
    let url = format!("{FAA_AIS_BASE_URL}/AM_Taxiway/FeatureServer/0?f=json");
    let text = http_get_text_retry(&url, 30, 3)?;
    let doc: Value = serde_json::from_str(&text).map_err(|e| SurfaceError::Json(e.to_string()))?;
    if doc.get("error").is_some() {
        return Err(SurfaceError::MissingUpstream(format!(
            "FAA AIS metadata error at {url}"
        )));
    }
    Ok(text.len() as u64)
}

/// Downloads (or loads cached) all 7 FAA AIS layers for `cycle`, filtering closed runways/taxiways
/// and returning deterministic airport buckets plus an aggregate SHA-256 digest.
///
/// # Errors
///
/// Returns [`SurfaceError`] on network, status, cache I/O, or GeoJSON parse errors.
pub fn fetch_faa_ais_layers(
    faa_cache_dir: &Path,
    refresh: bool,
) -> Result<FaaAisDataset, SurfaceError> {
    fs::create_dir_all(faa_cache_dir).map_err(|source| SurfaceError::Io {
        path: faa_cache_dir.to_path_buf(),
        source,
    })?;

    type LayerFetchResult = Result<(String, Vec<RawGeoJsonFeature>, String), SurfaceError>;
    let mut per_layer_results: Vec<LayerFetchResult> = Vec::new();
    std::thread::scope(|scope| {
        let handles: Vec<_> = FAA_AIS_LAYERS
            .iter()
            .map(|&layer| scope.spawn(move || load_or_fetch_layer(layer, faa_cache_dir, refresh)))
            .collect();
        for h in handles {
            match h.join() {
                Ok(res) => per_layer_results.push(res),
                Err(_) => {
                    per_layer_results.push(Err(SurfaceError::MissingUpstream(
                        "FAA AIS fetch thread panicked".to_owned(),
                    )));
                }
            }
        }
    });

    let mut layer_hashes = BTreeMap::<String, String>::new();
    let mut by_layer_icao = BTreeMap::<String, BTreeMap<String, Vec<FaaFeature>>>::new();
    let mut all_icaos = BTreeSet::<String>::new();

    for res in per_layer_results {
        let (layer, raw_feats, layer_sha) = res?;
        layer_hashes.insert(layer.clone(), layer_sha);
        let mut bucket = BTreeMap::<String, Vec<FaaFeature>>::new();
        for rf in raw_feats {
            let Some(geom) = rf.geometry else {
                continue;
            };
            let props = rf.properties.unwrap_or_default();
            if layer == "AM_Taxiway" {
                let twy_oper = FaaFeatureProps::opt_str(&props.twy_oper);
                if !twy_oper.is_empty() && twy_oper != "2" {
                    continue;
                }
            }
            if layer == "AM_Runway" {
                let rwy_oper = FaaFeatureProps::opt_str(&props.rwy_oper);
                if !rwy_oper.is_empty() && rwy_oper != "2" {
                    continue;
                }
            }
            let code = props.airport_code();
            if code.is_empty() {
                continue;
            }
            all_icaos.insert(code.clone());
            bucket.entry(code).or_default().push(FaaFeature {
                geometry: geom,
                properties: props,
            });
        }
        for feats in bucket.values_mut() {
            feats.sort_by_key(|f| FaaFeatureProps::opt_str(&f.properties.object_id));
        }
        by_layer_icao.insert(layer, bucket);
    }

    let mut agg = Sha256::new();
    for (layer, sha) in &layer_hashes {
        agg.update(layer.as_bytes());
        agg.update(b":");
        agg.update(sha.as_bytes());
        agg.update(b"\n");
    }
    let aggregate_sha256_hex = hex_lower(&agg.finalize());

    Ok(FaaAisDataset {
        by_layer_icao,
        icaos: all_icaos,
        aggregate_sha256_hex,
    })
}

fn load_or_fetch_layer(
    layer: &str,
    cache_dir: &Path,
    refresh: bool,
) -> Result<(String, Vec<RawGeoJsonFeature>, String), SurfaceError> {
    let out_path = cache_dir.join(format!("{layer}.geojson"));
    let sha_path = cache_dir.join(format!("{layer}.geojson.sha256"));

    if !refresh && out_path.is_file() {
        let bytes = fs::read(&out_path).map_err(|source| SurfaceError::Io {
            path: out_path.clone(),
            source,
        })?;
        let digest = sha256_hex(&bytes);
        let page: GeoJsonPage =
            serde_json::from_slice(&bytes).map_err(|e| SurfaceError::Json(e.to_string()))?;
        if !sha_path.is_file() {
            fs::write(&sha_path, format!("{digest}  {layer}.geojson\n")).map_err(|source| {
                SurfaceError::Io {
                    path: sha_path,
                    source,
                }
            })?;
        }
        return Ok((layer.to_owned(), page.features, digest));
    }

    tracing::info!(layer, "fetching FAA AIS GeoJSON pages");
    let mut features = Vec::new();
    let mut offset: usize = 0;
    const PAGE_SIZE: usize = 1000;

    loop {
        let url = format!(
            "{FAA_AIS_BASE_URL}/{layer}/FeatureServer/0/query?\
             where=1%3D1&outFields=*&returnGeometry=true&outSR=4326&\
             resultOffset={offset}&resultRecordCount={PAGE_SIZE}&f=geojson"
        );
        let body = http_get_text_retry(&url, 45, 4)?;
        let page: GeoJsonPage =
            serde_json::from_str(&body).map_err(|e| SurfaceError::Json(e.to_string()))?;
        let batch_len = page.features.len();
        let exceeded = page.exceeded_transfer_limit
            || page
                .properties
                .as_ref()
                .is_some_and(|p| p.exceeded_transfer_limit);
        features.extend(page.features);
        if batch_len == 0 || (batch_len < PAGE_SIZE && !exceeded) {
            break;
        }
        offset = offset.saturating_add(batch_len);
    }

    features.sort_by_key(|f| {
        let props = f.properties.as_ref();
        let code = props.map_or_else(String::new, FaaFeatureProps::airport_code);
        let oid = props.map_or_else(String::new, |p| FaaFeatureProps::opt_str(&p.object_id));
        (code, oid)
    });

    let payload = CachedFeatureCollection {
        kind: "FeatureCollection",
        features: &features,
    };
    let encoded = serde_json::to_vec(&payload).map_err(|e| SurfaceError::Json(e.to_string()))?;
    let digest = sha256_hex(&encoded);

    let tmp = cache_dir.join(format!("{layer}.geojson.part"));
    fs::write(&tmp, &encoded).map_err(|source| SurfaceError::Io {
        path: tmp.clone(),
        source,
    })?;
    fs::rename(&tmp, &out_path).map_err(|source| SurfaceError::Io {
        path: out_path.clone(),
        source,
    })?;
    fs::write(&sha_path, format!("{digest}  {layer}.geojson\n")).map_err(|source| {
        SurfaceError::Io {
            path: sha_path,
            source,
        }
    })?;
    tracing::info!(layer, count = features.len(), "cached FAA AIS layer");

    Ok((layer.to_owned(), features, digest))
}

/// Executes a retrying HTTP GET returning UTF-8 body text.
pub(crate) fn http_get_text_retry(
    url: &str,
    timeout_secs: u64,
    attempts: u8,
) -> Result<String, SurfaceError> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(timeout_secs)))
        .build()
        .into();
    let mut last_err = None;
    for attempt in 0..attempts {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(800 * u64::from(attempt)));
        }
        match agent
            .get(url)
            .header("User-Agent", crate::fetch::USER_AGENT)
            .call()
        {
            Ok(resp) => {
                let status = resp.status().as_u16();
                if !(200..300).contains(&status) {
                    last_err = Some(SurfaceError::HttpStatus {
                        url: url.to_owned(),
                        status,
                    });
                    continue;
                }
                match resp.into_body().read_to_string() {
                    Ok(txt) => return Ok(txt),
                    Err(e) => {
                        last_err = Some(SurfaceError::Http {
                            url: url.to_owned(),
                            reason: e.to_string(),
                        });
                    }
                }
            }
            Err(e) => {
                last_err = Some(SurfaceError::Http {
                    url: url.to_owned(),
                    reason: e.to_string(),
                });
            }
        }
    }
    Err(last_err.unwrap_or_else(|| SurfaceError::Http {
        url: url.to_owned(),
        reason: "request exhausted retries".to_owned(),
    }))
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    hex_lower(&Sha256::digest(bytes))
}

fn hex_lower(digest: &[u8]) -> String {
    let mut out = String::with_capacity(digest.len() * 2);
    for &b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}
