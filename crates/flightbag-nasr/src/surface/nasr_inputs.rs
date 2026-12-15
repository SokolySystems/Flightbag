//! Pure-Rust FAA 28-day NASR CSV loader for airport surface synthesis (`APT_BASE`, `APT_RWY`,
//! `APT_RWY_END`, `FRQ`, `ILS_BASE`, `ILS_GS`).

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Cursor, Read};
use std::path::Path;

use zip::ZipArchive;

use super::types::SurfaceError;

const HARD_SURFACE_TOKENS: &[&str] = &["ASPH", "CONC", "PEM", "BRICK", "BITUM"];
const FT_TO_M: f64 = 0.3048;

/// Airport metadata extracted from `APT_BASE.csv` + `APT_RWY.csv` for target selection & setbacks.
#[derive(Clone, Debug, Default)]
pub struct NasrAirportMeta {
    /// Ownership code (`"MA"`, `"MN"`, `"MR"`, `"CG"`, `"PU"`, etc.).
    pub ownership: String,
    /// `true` when `TWR_TYPE_CODE` begins with `"ATCT"`.
    pub towered: bool,
    /// Longest runway length in feet.
    pub longest_ft: f64,
    /// `true` when at least one runway has a hard surface token.
    pub has_hard: bool,
    /// Field elevation in feet MSL.
    pub elev_ft: f64,
}

/// Runway geometry & displaced thresholds from `APT_RWY.csv` + `APT_RWY_END.csv`.
#[derive(Clone, Debug, Default)]
pub struct NasrRunwayInfo {
    /// Runway identifier (e.g. `"04L/22R"`).
    pub rwy_id: String,
    /// Runway width in metres.
    pub width_m: f64,
    /// Hard-surface flag.
    pub hard: bool,
    /// Ordered threshold end coordinates `(end_id, (lat_deg, lon_deg), displaced_thr_m)`.
    pub ends: Vec<(String, (f64, f64), f64)>,
}

/// Ramp / metering / ground frequency entry from `FRQ.csv`.
#[derive(Clone, Debug)]
pub struct NasrFreqEntry {
    /// Frequency string (e.g. `"123.85"`).
    pub freq: String,
    /// `FREQ_USE` string.
    pub use_kind: String,
}

/// ILS glideslope/localizer geometry from `ILS_BASE.csv` + `ILS_GS.csv`.
#[derive(Clone, Debug)]
pub struct NasrIlsEntry {
    /// Runway end identifier (e.g. `"04R"`).
    pub rwy_end: String,
    /// ILS category (`"I"`, `"II"`, `"III"`, etc.).
    pub cat: String,
    /// Localizer antenna `(lat, lon)`.
    pub loc_ll: Option<(f64, f64)>,
    /// Glideslope antenna `(lat, lon)`.
    pub gs_ll: Option<(f64, f64)>,
}

/// Parsed NASR surface tables keyed deterministically by airport ICAO/FAA code.
#[derive(Clone, Debug, Default)]
pub struct NasrSurfaceInputs {
    /// Target active airports keyed by ICAO.
    pub apt_meta: BTreeMap<String, NasrAirportMeta>,
    /// Airport reference point `(lat_deg, lon_deg)` by ICAO.
    pub apt_coords: BTreeMap<String, (f64, f64)>,
    /// Runways per ICAO (`rwy_id -> NasrRunwayInfo`).
    pub runways: BTreeMap<String, BTreeMap<String, NasrRunwayInfo>>,
    /// Ramp/ground frequencies per ICAO.
    pub freqs: BTreeMap<String, Vec<NasrFreqEntry>>,
    /// Operational ILS installations per ICAO.
    pub ils: BTreeMap<String, Vec<NasrIlsEntry>>,
}

/// Parses `APT_BASE`, `APT_RWY`, `APT_RWY_END`, `FRQ`, `ILS_BASE`, and `ILS_GS` from `nasr_zip`.
///
/// # Errors
///
/// Returns [`SurfaceError::Io`] or [`SurfaceError::ZipCsv`] if the archive cannot be opened or decoded.
pub fn load_nasr_surface_inputs(nasr_zip: &Path) -> Result<NasrSurfaceInputs, SurfaceError> {
    let file = File::open(nasr_zip).map_err(|source| SurfaceError::Io {
        path: nasr_zip.to_path_buf(),
        source,
    })?;
    let mut outer =
        ZipArchive::new(BufReader::new(file)).map_err(|e| SurfaceError::ZipCsv(e.to_string()))?;

    let mut csv_zip_name = None;
    for i in 0..outer.len() {
        let entry = outer
            .by_index(i)
            .map_err(|e| SurfaceError::ZipCsv(e.to_string()))?;
        let name = entry
            .name()
            .map_err(|e| SurfaceError::ZipCsv(e.to_string()))?
            .into_owned();
        if name.ends_with("_CSV.zip") {
            csv_zip_name = Some(name);
            break;
        }
    }
    let Some(csv_zip_name) = csv_zip_name else {
        return Ok(NasrSurfaceInputs::default());
    };
    let mut inner_bytes = Vec::new();
    {
        let mut entry = outer
            .by_name(&csv_zip_name)
            .map_err(|e| SurfaceError::ZipCsv(e.to_string()))?;
        entry
            .read_to_end(&mut inner_bytes)
            .map_err(|e| SurfaceError::ZipCsv(e.to_string()))?;
    }
    let mut inner = ZipArchive::new(Cursor::new(inner_bytes))
        .map_err(|e| SurfaceError::ZipCsv(e.to_string()))?;

    let mut out = NasrSurfaceInputs::default();
    let mut apt_id_map = BTreeMap::<String, String>::new();

    if let Some(csv_bytes) = read_optional_zip_member(&mut inner, "APT_BASE.csv")? {
        parse_apt_base(&csv_bytes, &mut out, &mut apt_id_map)?;
    }
    if let Some(csv_bytes) = read_optional_zip_member(&mut inner, "APT_RWY.csv")? {
        parse_apt_rwy(&csv_bytes, &mut out, &apt_id_map)?;
    }
    if let Some(csv_bytes) = read_optional_zip_member(&mut inner, "APT_RWY_END.csv")? {
        parse_apt_rwy_end(&csv_bytes, &mut out, &apt_id_map)?;
    }
    if let Some(csv_bytes) = read_optional_zip_member(&mut inner, "FRQ.csv")? {
        parse_frq(&csv_bytes, &mut out, &apt_id_map)?;
    }
    let mut ils_map = BTreeMap::<(String, String, String), NasrIlsEntry>::new();
    if let Some(csv_bytes) = read_optional_zip_member(&mut inner, "ILS_BASE.csv")? {
        parse_ils_base(&csv_bytes, &apt_id_map, &mut ils_map)?;
    }
    if let Some(csv_bytes) = read_optional_zip_member(&mut inner, "ILS_GS.csv")? {
        parse_ils_gs(&csv_bytes, &apt_id_map, &mut ils_map)?;
    }
    for ((icao, _, _), item) in ils_map {
        out.ils.entry(icao).or_default().push(item);
    }
    Ok(out)
}

fn read_optional_zip_member<R: Read + std::io::Seek>(
    archive: &mut ZipArchive<R>,
    name: &str,
) -> Result<Option<Vec<u8>>, SurfaceError> {
    let Ok(mut entry) = archive.by_name(name) else {
        return Ok(None);
    };
    let mut buf = Vec::new();
    entry
        .read_to_end(&mut buf)
        .map_err(|e| SurfaceError::ZipCsv(format!("{name}: {e}")))?;
    Ok(Some(buf))
}

fn parse_apt_base(
    bytes: &[u8],
    out: &mut NasrSurfaceInputs,
    apt_id_map: &mut BTreeMap<String, String>,
) -> Result<(), SurfaceError> {
    for_each_csv_row(bytes, |cols, row| {
        let arpt_id = csv_col(cols, row, "ARPT_ID").trim().to_ascii_uppercase();
        let raw_icao = csv_col(cols, row, "ICAO_ID").trim().to_ascii_uppercase();
        let icao = if !raw_icao.is_empty() {
            raw_icao
        } else if arpt_id.len() == 3 && arpt_id.bytes().all(|b| b.is_ascii_alphabetic()) {
            format!("K{arpt_id}")
        } else {
            arpt_id.clone()
        };
        if !arpt_id.is_empty() {
            apt_id_map.insert(arpt_id, icao.clone());
        }
        let status = csv_col(cols, row, "ARPT_STATUS")
            .trim()
            .to_ascii_uppercase();
        let site_type = csv_col(cols, row, "SITE_TYPE_CODE")
            .trim()
            .to_ascii_uppercase();
        let ownership = csv_col(cols, row, "OWNERSHIP_TYPE_CODE")
            .trim()
            .to_ascii_uppercase();
        let twr = csv_col(cols, row, "TWR_TYPE_CODE")
            .trim()
            .to_ascii_uppercase();
        let lat = dms_to_deg(csv_col(cols, row, "LAT_DECIMAL"));
        let lon = dms_to_deg(csv_col(cols, row, "LONG_DECIMAL"));
        let elev_ft = csv_col(cols, row, "ELEV")
            .trim()
            .parse::<f64>()
            .unwrap_or(0.0);
        if !icao.is_empty()
            && let (Some(lat_v), Some(lon_v)) = (lat, lon)
            && lat_v != 0.0
            && lon_v != 0.0
        {
            out.apt_coords.insert(icao.clone(), (lat_v, lon_v));
        }
        if !icao.is_empty() && status == "O" && site_type == "A" {
            out.apt_meta.insert(
                icao,
                NasrAirportMeta {
                    ownership,
                    towered: twr.starts_with("ATCT"),
                    longest_ft: 0.0,
                    has_hard: false,
                    elev_ft,
                },
            );
        }
    })
}

fn parse_apt_rwy(
    bytes: &[u8],
    out: &mut NasrSurfaceInputs,
    apt_id_map: &BTreeMap<String, String>,
) -> Result<(), SurfaceError> {
    for_each_csv_row(bytes, |cols, row| {
        let arpt_id = csv_col(cols, row, "ARPT_ID").trim().to_ascii_uppercase();
        let icao = apt_id_map
            .get(&arpt_id)
            .cloned()
            .unwrap_or_else(|| arpt_id.clone());
        let rwy_id = csv_col(cols, row, "RWY_ID").trim().to_owned();
        let w_m = csv_col(cols, row, "RWY_WIDTH")
            .trim()
            .parse::<f64>()
            .unwrap_or(0.0)
            * FT_TO_M;
        let l_ft = csv_col(cols, row, "RWY_LEN")
            .trim()
            .parse::<f64>()
            .unwrap_or(0.0);
        let surf = csv_col(cols, row, "SURFACE_TYPE_CODE")
            .trim()
            .to_ascii_uppercase();
        let hard = HARD_SURFACE_TOKENS.iter().any(|tok| surf.contains(tok));
        if let Some(meta) = out.apt_meta.get_mut(&icao) {
            meta.longest_ft = meta.longest_ft.max(l_ft);
            if hard {
                meta.has_hard = true;
            }
        }
        if !icao.is_empty() && !rwy_id.is_empty() {
            out.runways.entry(icao).or_default().insert(
                rwy_id.clone(),
                NasrRunwayInfo {
                    rwy_id,
                    width_m: w_m,
                    hard,
                    ends: Vec::new(),
                },
            );
        }
    })
}

fn parse_apt_rwy_end(
    bytes: &[u8],
    out: &mut NasrSurfaceInputs,
    apt_id_map: &BTreeMap<String, String>,
) -> Result<(), SurfaceError> {
    for_each_csv_row(bytes, |cols, row| {
        let arpt_id = csv_col(cols, row, "ARPT_ID").trim().to_ascii_uppercase();
        let icao = apt_id_map.get(&arpt_id).cloned().unwrap_or(arpt_id);
        let rwy_id = csv_col(cols, row, "RWY_ID").trim().to_owned();
        let end_id = csv_col(cols, row, "RWY_END_ID").trim().to_owned();
        let lat = dms_to_deg(csv_col(cols, row, "LAT_DECIMAL"));
        let lon = dms_to_deg(csv_col(cols, row, "LONG_DECIMAL"));
        let disp_m = csv_col(cols, row, "DISPLACED_THR_LEN")
            .trim()
            .parse::<f64>()
            .unwrap_or(0.0)
            * FT_TO_M;
        if let (Some(lat_v), Some(lon_v)) = (lat, lon)
            && lat_v != 0.0
            && lon_v != 0.0
            && let Some(site_rwys) = out.runways.get_mut(&icao)
            && let Some(rwy) = site_rwys.get_mut(&rwy_id)
        {
            if let Some(existing) = rwy.ends.iter_mut().find(|(id, _, _)| *id == end_id) {
                *existing = (end_id, (lat_v, lon_v), disp_m);
            } else {
                rwy.ends.push((end_id, (lat_v, lon_v), disp_m));
            }
        }
    })
}

fn parse_frq(
    bytes: &[u8],
    out: &mut NasrSurfaceInputs,
    apt_id_map: &BTreeMap<String, String>,
) -> Result<(), SurfaceError> {
    for_each_csv_row(bytes, |cols, row| {
        let fac = csv_col(cols, row, "FACILITY").trim().to_ascii_uppercase();
        let use_kind = csv_col(cols, row, "FREQ_USE").trim().to_ascii_uppercase();
        let freq = csv_col(cols, row, "FREQ").trim().to_owned();
        if !fac.is_empty()
            && !freq.is_empty()
            && ["RAMP", "METERING", "GND", "APRON"]
                .iter()
                .any(|k| use_kind.contains(k))
        {
            let icao = apt_id_map.get(&fac).cloned().unwrap_or(fac);
            out.freqs
                .entry(icao)
                .or_default()
                .push(NasrFreqEntry { freq, use_kind });
        }
    })
}

fn parse_ils_base(
    bytes: &[u8],
    apt_id_map: &BTreeMap<String, String>,
    ils_map: &mut BTreeMap<(String, String, String), NasrIlsEntry>,
) -> Result<(), SurfaceError> {
    for_each_csv_row(bytes, |cols, row| {
        let status = csv_col(cols, row, "COMPONENT_STATUS").to_ascii_uppercase();
        if !status.contains("OPERATIONAL") {
            return;
        }
        let arpt_id = csv_col(cols, row, "ARPT_ID").trim().to_ascii_uppercase();
        let icao = apt_id_map.get(&arpt_id).cloned().unwrap_or(arpt_id);
        let rwy_end = csv_col(cols, row, "RWY_END_ID").trim().to_ascii_uppercase();
        let loc_id = csv_col(cols, row, "ILS_LOC_ID").trim().to_ascii_uppercase();
        let cat = csv_col(cols, row, "CATEGORY").trim().to_ascii_uppercase();
        let lat = dms_to_deg(csv_col(cols, row, "LAT_DECIMAL"));
        let lon = dms_to_deg(csv_col(cols, row, "LONG_DECIMAL"));
        let loc_ll = match (lat, lon) {
            (Some(la), Some(lo)) if la != 0.0 && lo != 0.0 => Some((la, lo)),
            _ => None,
        };
        if !icao.is_empty() && !rwy_end.is_empty() {
            ils_map.insert(
                (icao, rwy_end.clone(), loc_id),
                NasrIlsEntry {
                    rwy_end,
                    cat,
                    loc_ll,
                    gs_ll: None,
                },
            );
        }
    })
}

fn parse_ils_gs(
    bytes: &[u8],
    apt_id_map: &BTreeMap<String, String>,
    ils_map: &mut BTreeMap<(String, String, String), NasrIlsEntry>,
) -> Result<(), SurfaceError> {
    for_each_csv_row(bytes, |cols, row| {
        let arpt_id = csv_col(cols, row, "ARPT_ID").trim().to_ascii_uppercase();
        let icao = apt_id_map.get(&arpt_id).cloned().unwrap_or(arpt_id);
        let rwy_end = csv_col(cols, row, "RWY_END_ID").trim().to_ascii_uppercase();
        let loc_id = csv_col(cols, row, "ILS_LOC_ID").trim().to_ascii_uppercase();
        let lat = dms_to_deg(csv_col(cols, row, "LAT_DECIMAL"));
        let lon = dms_to_deg(csv_col(cols, row, "LONG_DECIMAL"));
        if let (Some(la), Some(lo)) = (lat, lon)
            && la != 0.0
            && lo != 0.0
            && let Some(entry) = ils_map.get_mut(&(icao, rwy_end, loc_id))
        {
            entry.gs_ll = Some((la, lo));
        }
    })
}

/// Parses decimal or `DD-MM-SS.SS[NSEW]` coordinates to signed decimal degrees.
pub fn dms_to_deg(raw: &str) -> Option<f64> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Some(last) = s.chars().last()
        && matches!(last, 'N' | 'S' | 'E' | 'W')
        && s.contains('-')
    {
        let body = s.get(..s.len().saturating_sub(1))?;
        let mut parts = body.split('-');
        let d = parts.next()?.parse::<f64>().ok()?;
        let m = parts
            .next()
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or(0.0);
        let sec = parts
            .next()
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or(0.0);
        let deg = d + m / 60.0 + sec / 3600.0;
        return Some(if matches!(last, 'S' | 'W') { -deg } else { deg });
    }
    s.parse::<f64>().ok()
}

fn csv_col<'a>(cols: &BTreeMap<String, usize>, row: &'a [String], name: &str) -> &'a str {
    cols.get(name)
        .and_then(|&idx| row.get(idx))
        .map_or("", String::as_str)
}

fn for_each_csv_row(
    bytes: &[u8],
    mut f: impl FnMut(&BTreeMap<String, usize>, &[String]),
) -> Result<(), SurfaceError> {
    let mut reader = BufReader::new(Cursor::new(bytes));
    let Some(header_row) = read_csv_record(&mut reader)? else {
        return Ok(());
    };
    let mut cols = BTreeMap::new();
    for (idx, raw_name) in header_row.into_iter().enumerate() {
        let clean = raw_name.trim_start_matches('\u{feff}').trim().to_owned();
        cols.insert(clean, idx);
    }
    while let Some(row) = read_csv_record(&mut reader)? {
        if !row.is_empty() {
            f(&cols, &row);
        }
    }
    Ok(())
}

fn read_csv_record<R: BufRead>(reader: &mut R) -> Result<Option<Vec<String>>, SurfaceError> {
    let mut line = String::new();
    let read_n = reader
        .read_line(&mut line)
        .map_err(|e| SurfaceError::ZipCsv(e.to_string()))?;
    if read_n == 0 {
        return Ok(None);
    }
    let mut raw = line;
    loop {
        let quote_count = raw.bytes().filter(|&b| b == b'"').count();
        if quote_count % 2 == 0 {
            break;
        }
        let mut cont = String::new();
        let more = reader
            .read_line(&mut cont)
            .map_err(|e| SurfaceError::ZipCsv(e.to_string()))?;
        if more == 0 {
            break;
        }
        raw.push_str(&cont);
    }
    Ok(Some(split_csv_fields(
        raw.trim_end_matches(&['\r', '\n'][..]),
    )))
}

fn split_csv_fields(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut cur = String::new();
    let mut chars = line.chars().peekable();
    let mut in_quotes = false;
    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    let _ = chars.next();
                    cur.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                cur.push(ch);
            }
        } else if ch == ',' {
            fields.push(std::mem::take(&mut cur));
        } else if ch == '"' && cur.is_empty() {
            in_quotes = true;
        } else {
            cur.push(ch);
        }
    }
    fields.push(cur);
    fields
}
