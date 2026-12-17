//! Pure-Rust FAA 28-day NASR communication frequency compiler (`FRQ.csv`, `AWOS.csv`, `ATC_ATIS.csv`, `APT_RMK.csv`).
//!
//! Reads the nested `CSV_Data/*_CSV.zip` tables from `28DaySubscription_Effective_YYYY-MM-DD.zip`
//! into [`flightbag_core::CommIndex`] for embedding into `nasr_waypoints.bin` (`FBCOMM01`) and
//! `airspace.pmtiles` (`freqs`).

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufReader, Cursor, Read, Seek};
use std::path::Path;

use flightbag_core::{AgencyFreqSite, CommFrequencyRecord, CommFrequencyRole, CommIndex};

use crate::waypoints::WaypointsCompileError;
use crate::waypoints::csv_table::CsvStream;

/// Parses NASR communication frequencies from a 28-day NASR subscription `.zip`.
///
/// Returns `Ok(None)` if `FRQ.csv` is not present inside the archive.
///
/// # Errors
///
/// Returns [`WaypointsCompileError`] if opening or decoding the ZIP / CSV tables fails.
pub fn parse_nasr_comms_zip(
    nasr_zip_path: &Path,
) -> Result<Option<CommIndex>, WaypointsCompileError> {
    let file = File::open(nasr_zip_path).map_err(|source| WaypointsCompileError::Io {
        path: nasr_zip_path.to_path_buf(),
        source,
    })?;
    let mut outer =
        zip::ZipArchive::new(BufReader::new(file)).map_err(|err| WaypointsCompileError::Zip {
            context: nasr_zip_path.display().to_string(),
            reason: err.to_string(),
        })?;

    let csv_zip_name = (0..outer.len())
        .filter_map(|i| {
            outer
                .by_index(i)
                .ok()?
                .name()
                .ok()
                .map(|name| name.into_owned())
        })
        .find(|name| name.starts_with("CSV_Data/") && name.ends_with("_CSV.zip"))
        .ok_or_else(|| WaypointsCompileError::Zip {
            context: nasr_zip_path.display().to_string(),
            reason: "no CSV_Data/*_CSV.zip entry found".to_owned(),
        })?;

    let inner_bytes = {
        let mut entry = outer
            .by_name(&csv_zip_name)
            .map_err(|err| WaypointsCompileError::Zip {
                context: csv_zip_name.clone(),
                reason: err.to_string(),
            })?;
        let mut buf = Vec::with_capacity(usize::try_from(entry.size()).unwrap_or(0));
        entry
            .read_to_end(&mut buf)
            .map_err(|err| WaypointsCompileError::Zip {
                context: csv_zip_name.clone(),
                reason: err.to_string(),
            })?;
        buf
    };

    let mut inner = zip::ZipArchive::new(Cursor::new(inner_bytes)).map_err(|err| {
        WaypointsCompileError::Zip {
            context: csv_zip_name,
            reason: err.to_string(),
        }
    })?;
    compile_comms_from_csv_zip(&mut inner)
}

/// Reads `FRQ.csv`, `AWOS.csv`, and `ATC_ATIS.csv` from an already-opened `CSV_Data/*_CSV.zip`.
///
/// # Errors
///
/// Returns [`WaypointsCompileError`] on malformed CSV tables.
pub fn compile_comms_from_csv_zip<R: Read + Seek>(
    inner: &mut zip::ZipArchive<R>,
) -> Result<Option<CommIndex>, WaypointsCompileError> {
    let has_frq = (0..inner.len()).any(|i| {
        inner
            .by_index(i)
            .ok()
            .and_then(|e| e.name().ok().map(|n| n.eq_ignore_ascii_case("FRQ.csv")))
            .unwrap_or(false)
    });
    if !has_frq {
        return Ok(None);
    }

    let awos_info = load_awos_info(inner)?;
    let atis_info = load_atis_info(inner)?;
    let clearance_remarks = load_clearance_remarks(inner)?;

    let frq_file = inner
        .by_name("FRQ.csv")
        .map_err(|err| WaypointsCompileError::Zip {
            context: "FRQ.csv".to_owned(),
            reason: err.to_string(),
        })?;
    let mut reader = BufReader::new(frq_file);
    let mut csv = CsvStream::new(&mut reader, "FRQ.csv")?;

    let cols = [
        csv.opt_col("FACILITY"),
        csv.opt_col("FAC_NAME"),
        csv.opt_col("FACILITY_TYPE"),
        csv.opt_col("ARTCC_OR_FSS_ID"),
        csv.opt_col("TOWER_HRS"),
        csv.opt_col("SERVICED_FACILITY"),
        csv.opt_col("LAT_DECIMAL"),
        csv.opt_col("LONG_DECIMAL"),
        csv.opt_col("TOWER_OR_COMM_CALL"),
        csv.opt_col("PRIMARY_APPROACH_RADIO_CALL"),
        csv.opt_col("FREQ"),
        csv.opt_col("SECTORIZATION"),
        csv.opt_col("FREQ_USE"),
        csv.opt_col("REMARK"),
    ];

    let mut by_airport: BTreeMap<String, Vec<CommFrequencyRecord>> = BTreeMap::new();
    let mut sites_map: BTreeMap<(String, i32, i32), AgencyFreqSite> = BTreeMap::new();

    while csv.next_row(&mut reader)? {
        let freq_raw = opt_field(&csv, cols[10]);
        let Some(freq_khz) = parse_freq_khz(freq_raw) else {
            continue;
        };
        let fac = opt_field(&csv, cols[0]).to_ascii_uppercase();
        let fac_name = opt_field(&csv, cols[1]).to_ascii_uppercase();
        let fac_type = opt_field(&csv, cols[2]).to_ascii_uppercase();
        let artcc_id = opt_field(&csv, cols[3]).to_ascii_uppercase();
        let raw_hours = opt_field(&csv, cols[4]).to_owned();
        let serviced = opt_field(&csv, cols[5]).to_ascii_uppercase();
        let lat_opt = opt_field(&csv, cols[6]).parse::<f64>().ok();
        let lon_opt = opt_field(&csv, cols[7]).parse::<f64>().ok();
        let comm_call = opt_field(&csv, cols[8]);
        let apch_call = opt_field(&csv, cols[9]);
        let raw_sector = clean_ascii(opt_field(&csv, cols[11]));
        let freq_use = opt_field(&csv, cols[12]);
        let raw_remark = clean_ascii(opt_field(&csv, cols[13]));

        let role = classify_freq_role(&fac_type, freq_use);
        let callsign = pick_callsign(
            role, comm_call, apch_call, &fac_name, freq_use, &serviced, &fac, &awos_info,
        );
        let sector = pick_sector(&raw_sector, freq_use, role, &serviced, &fac, &atis_info);
        let hours = pick_hours(role, &raw_hours, &serviced, &fac, &atis_info);
        let remark = enrich_remark(role, &raw_remark, &serviced, &fac, &awos_info, &atis_info);

        let rec = CommFrequencyRecord {
            role,
            freq_khz,
            callsign,
            sector,
            hours,
            remark,
        };

        if is_valid_airport_lid(&serviced) {
            push_unique_freq(by_airport.entry(serviced.clone()).or_default(), rec.clone());
        } else if is_airport_facility_type(&fac_type) && is_valid_airport_lid(&fac) {
            push_unique_freq(by_airport.entry(fac.clone()).or_default(), rec.clone());
        }

        if is_agency_site_type(&fac_type)
            && let (Some(lat_deg), Some(lon_deg)) = (lat_opt, lon_opt)
            && lat_deg.is_finite()
            && lon_deg.is_finite()
            && (-90.0..=90.0).contains(&lat_deg)
            && (-180.0..=180.0).contains(&lon_deg)
        {
            let agency_id = if matches!(fac_type.as_str(), "RCAG" | "ARTCC" | "RCO" | "FSS")
                && !artcc_id.is_empty()
            {
                artcc_id
            } else if !fac.is_empty() {
                fac
            } else {
                continue;
            };
            let key = (
                agency_id.clone(),
                (lat_deg * 100.0).round() as i32,
                (lon_deg * 100.0).round() as i32,
            );
            let site = sites_map.entry(key).or_insert_with(|| AgencyFreqSite {
                agency_id,
                agency_name: fac_name,
                lat_deg,
                lon_deg,
                frequencies: Vec::new(),
            });
            push_unique_freq(&mut site.frequencies, rec);
        }
    }

    for (arpt_id, info) in &clearance_remarks {
        if let Some(recs) = by_airport.get_mut(arpt_id) {
            attach_clearance_remark(recs, info);
        }
    }

    for recs in by_airport.values_mut() {
        sort_freq_records(recs);
    }
    let mut agency_sites: Vec<AgencyFreqSite> = sites_map.into_values().collect();
    for site in &mut agency_sites {
        sort_freq_records(&mut site.frequencies);
    }

    Ok(Some(CommIndex {
        by_airport,
        agency_sites,
    }))
}

#[derive(Clone, Debug, Default)]
struct AtisInfo {
    description: String,
    hours: String,
    phone: String,
}

#[derive(Clone, Debug)]
struct ClearancePhoneInfo {
    phone: String,
    agency_title: String,
    condition: String,
}

fn load_awos_info<R: Read + Seek>(
    inner: &mut zip::ZipArchive<R>,
) -> Result<BTreeMap<String, (String, String)>, WaypointsCompileError> {
    let mut out = BTreeMap::new();
    let Ok(entry) = inner.by_name("AWOS.csv") else {
        return Ok(out);
    };
    let mut reader = BufReader::new(entry);
    let mut csv = CsvStream::new(&mut reader, "AWOS.csv")?;
    let Some(c_id) = csv.opt_col("ASOS_AWOS_ID") else {
        return Ok(out);
    };
    let c_type = csv.opt_col("ASOS_AWOS_TYPE");
    let c_phone = csv.opt_col("PHONE_NO");
    while csv.next_row(&mut reader)? {
        let id = csv.col(c_id).trim().to_ascii_uppercase();
        let phone = clean_ascii(opt_field(&csv, c_phone));
        let kind = clean_ascii(opt_field(&csv, c_type)).to_ascii_uppercase();
        if id.is_empty() || (phone.is_empty() && kind.is_empty()) {
            continue;
        }
        out.entry(id).or_insert((kind, phone));
    }
    Ok(out)
}

fn load_atis_info<R: Read + Seek>(
    inner: &mut zip::ZipArchive<R>,
) -> Result<BTreeMap<String, AtisInfo>, WaypointsCompileError> {
    let mut out = BTreeMap::new();
    let Ok(entry) = inner.by_name("ATC_ATIS.csv") else {
        return Ok(out);
    };
    let mut reader = BufReader::new(entry);
    let mut csv = CsvStream::new(&mut reader, "ATC_ATIS.csv")?;
    let Some(c_id) = csv.opt_col("FACILITY_ID") else {
        return Ok(out);
    };
    let c_desc = csv.opt_col("DESCRIPTION");
    let c_hrs = csv.opt_col("ATIS_HRS");
    let c_phone = csv.opt_col("ATIS_PHONE_NO");
    while csv.next_row(&mut reader)? {
        let id = csv.col(c_id).trim().to_ascii_uppercase();
        let description = clean_ascii(opt_field(&csv, c_desc)).to_ascii_uppercase();
        let hours = clean_ascii(opt_field(&csv, c_hrs));
        let phone = clean_ascii(opt_field(&csv, c_phone));
        if id.is_empty() || (description.is_empty() && hours.is_empty() && phone.is_empty()) {
            continue;
        }
        let info = out.entry(id).or_insert_with(AtisInfo::default);
        if info.description.is_empty() && !description.is_empty() {
            info.description = description;
        }
        if info.hours.is_empty() && !hours.is_empty() {
            info.hours = hours;
        }
        if info.phone.is_empty() && !phone.is_empty() {
            info.phone = phone;
        }
    }
    Ok(out)
}

fn load_clearance_remarks<R: Read + Seek>(
    inner: &mut zip::ZipArchive<R>,
) -> Result<BTreeMap<String, ClearancePhoneInfo>, WaypointsCompileError> {
    let mut out = BTreeMap::new();
    let Ok(entry) = inner.by_name("APT_RMK.csv") else {
        return Ok(out);
    };
    let mut reader = BufReader::new(entry);
    let mut csv = CsvStream::new(&mut reader, "APT_RMK.csv")?;
    let Some(c_id) = csv.opt_col("ARPT_ID") else {
        return Ok(out);
    };
    let Some(c_rmk) = csv.opt_col("REMARK") else {
        return Ok(out);
    };
    while csv.next_row(&mut reader)? {
        let arpt_id = csv.col(c_id).trim().to_ascii_uppercase();
        if !is_valid_airport_lid(&arpt_id) {
            continue;
        }
        let raw_rmk = clean_ascii(csv.col(c_rmk));
        if let Some(info) = parse_clearance_remark(&raw_rmk) {
            out.entry(arpt_id).or_insert(info);
        }
    }
    Ok(out)
}

fn parse_clearance_remark(raw_rmk: &str) -> Option<ClearancePhoneInfo> {
    let upper = raw_rmk.to_ascii_uppercase();
    let is_cd = upper.contains("CLNC DEL")
        || upper.contains("CLEARANCE DELIVERY")
        || upper.contains("FOR CD ")
        || upper.contains("FOR CD,")
        || upper.contains("FOR CLNC")
        || upper.contains("IFR CLNC");
    if !is_cd {
        return None;
    }
    let phone = find_first_us_phone(&upper)?;
    let agency_title = extract_clearance_agency(&upper);
    let condition = extract_clearance_condition(&upper);
    Some(ClearancePhoneInfo {
        phone,
        agency_title,
        condition,
    })
}

fn find_first_us_phone(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let len = bytes.len();
    if len < 12 {
        return None;
    }
    for i in 0..=len.saturating_sub(12) {
        let seg = bytes.get(i..i.saturating_add(12))?;
        let is_pattern = seg.get(0..3)?.iter().all(u8::is_ascii_digit)
            && seg.get(3) == Some(&b'-')
            && seg.get(4..7)?.iter().all(u8::is_ascii_digit)
            && seg.get(7) == Some(&b'-')
            && seg.get(8..12)?.iter().all(u8::is_ascii_digit);
        if !is_pattern {
            continue;
        }
        let prev_digit = i > 0 && bytes.get(i - 1).is_some_and(u8::is_ascii_digit);
        let next_digit = bytes.get(i + 12).is_some_and(u8::is_ascii_digit);
        if !prev_digit
            && !next_digit
            && let Some(s) = text.get(i..i + 12)
        {
            return Some(s.to_owned());
        }
    }
    None
}

fn extract_clearance_agency(upper: &str) -> String {
    let Some(ctc_idx) = upper.find("CTC ") else {
        return String::new();
    };
    let after_ctc = upper.get(ctc_idx + 4..).unwrap_or("");
    let raw_agency = if let Some(at_idx) = after_ctc.find(" AT ") {
        after_ctc.get(..at_idx).unwrap_or("")
    } else if let Some(on_idx) = after_ctc.find(" ON ") {
        after_ctc.get(..on_idx).unwrap_or("")
    } else {
        ""
    };
    let trimmed = raw_agency.trim().trim_end_matches(',').trim();
    if trimmed.is_empty() || trimmed.len() > 48 {
        return String::new();
    }
    format_title_agency(trimmed)
}

fn extract_clearance_condition(upper: &str) -> String {
    if upper.contains("WHEN ATCT IS CLSD")
        || upper.contains("WHEN ATCT CLSD")
        || upper.contains("WHEN TWR IS CLSD")
        || upper.contains("WHEN TWR CLSD")
    {
        "when ATCT closed".to_owned()
    } else if upper.contains("IF UNA VIA GCO") {
        "if una via GCO".to_owned()
    } else if upper.contains("IF UNA VIA FREQ") {
        "if una via freq".to_owned()
    } else {
        String::new()
    }
}

fn format_title_agency(upper: &str) -> String {
    upper
        .split_whitespace()
        .map(|tok| match tok {
            "APCH" | "APP" => "Approach".to_owned(),
            "DEP" => "Departure".to_owned(),
            "ARTCC" | "CTR" | "CNTR" => "Center".to_owned(),
            "TRACON" => "TRACON".to_owned(),
            "FSS" => "FSS".to_owned(),
            "RAPCON" => "RAPCON".to_owned(),
            "CERAP" => "CERAP".to_owned(),
            "ATCT" => "Tower".to_owned(),
            other => title_word(other),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn title_word(upper: &str) -> String {
    let mut chars = upper.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut out = String::with_capacity(upper.len());
    out.push(first);
    for ch in chars {
        out.push(ch.to_ascii_lowercase());
    }
    out
}

fn attach_clearance_remark(recs: &mut Vec<CommFrequencyRecord>, info: &ClearancePhoneInfo) {
    let mut extra_parts = vec![format!("Tel: {}", info.phone)];
    if !info.agency_title.is_empty() && !info.condition.is_empty() {
        extra_parts.push(format!("{} ({})", info.agency_title, info.condition));
    } else if !info.agency_title.is_empty() {
        extra_parts.push(info.agency_title.clone());
    } else if !info.condition.is_empty() {
        extra_parts.push(info.condition.clone());
    }
    let note = extra_parts.join(" · ");

    if let Some(existing) = recs
        .iter_mut()
        .find(|r| r.role == CommFrequencyRole::Clearance)
    {
        if !existing.remark.contains(&info.phone) {
            existing.remark = if existing.remark.is_empty() {
                note
            } else {
                format!("{} · {note}", existing.remark)
            };
        }
        return;
    }

    let remark = if info.condition.is_empty() {
        format!("Tel: {}", info.phone)
    } else {
        format!("Tel: {} · {}", info.phone, info.condition)
    };
    recs.push(CommFrequencyRecord {
        role: CommFrequencyRole::Clearance,
        freq_khz: 0,
        callsign: info.agency_title.clone(),
        sector: "Phone".to_owned(),
        hours: String::new(),
        remark,
    });
}

fn opt_field(csv: &CsvStream, col: Option<usize>) -> &str {
    col.map_or("", |idx| csv.col(idx).trim())
}

fn clean_ascii(raw: &str) -> String {
    let mut s = String::with_capacity(raw.len());
    let mut prev_space = false;
    for ch in raw.chars() {
        let ch = if ch.is_ascii_control() { ' ' } else { ch };
        if ch.is_ascii_whitespace() {
            if !prev_space && !s.is_empty() {
                s.push(' ');
            }
            prev_space = true;
        } else if ch.is_ascii() {
            s.push(ch);
            prev_space = false;
        }
    }
    s.trim().to_owned()
}

fn parse_freq_khz(raw: &str) -> Option<u32> {
    let tok = raw.split(';').next()?.trim();
    if tok.is_empty() {
        return None;
    }
    let mhz: f64 = tok.parse().ok()?;
    if !mhz.is_finite() {
        return None;
    }
    let khz = (mhz * 1_000.0).round();
    if !(108_000.0..=400_000.0).contains(&khz) {
        return None;
    }
    let khz_u32 = khz as u32;
    if (108_000..=137_000).contains(&khz_u32) || (225_000..=400_000).contains(&khz_u32) {
        Some(khz_u32)
    } else {
        None
    }
}

fn classify_freq_role(fac_type: &str, freq_use: &str) -> CommFrequencyRole {
    let u = freq_use.to_ascii_uppercase();
    if u.contains("ATIS") {
        CommFrequencyRole::Atis
    } else if u.contains("AWOS") || u.contains("ASOS") || fac_type == "ASOS_AWOS" {
        CommFrequencyRole::Awos
    } else if u.starts_with("CD") || u.contains("CLNC") || u.contains("CLEARANCE") {
        CommFrequencyRole::Clearance
    } else if u.starts_with("GND") || u.contains("GROUND") {
        CommFrequencyRole::Ground
    } else if u.starts_with("LCL") || u.contains("TOWER") {
        CommFrequencyRole::Tower
    } else if u.contains("CTAF") {
        CommFrequencyRole::Ctaf
    } else if u.contains("UNICOM") {
        CommFrequencyRole::Unicom
    } else if u.contains("MULTICOM") {
        CommFrequencyRole::Multicom
    } else if u.contains("EMERG") {
        CommFrequencyRole::Emergency
    } else if u.contains("APCH") || u.contains("CLASS B") || u.contains("CLASS C") {
        CommFrequencyRole::Approach
    } else if u.contains("DEP") {
        CommFrequencyRole::Departure
    } else if matches!(fac_type, "RCAG" | "ARTCC") {
        CommFrequencyRole::Center
    } else if matches!(fac_type, "RCO" | "FSS") || u.contains("FSS") || u.contains("RCO") {
        CommFrequencyRole::Fss
    } else if fac_type.contains("TRACON") || fac_type.contains("RAPCON") {
        CommFrequencyRole::Approach
    } else {
        CommFrequencyRole::Other
    }
}

#[allow(clippy::too_many_arguments)]
fn pick_callsign(
    role: CommFrequencyRole,
    comm_call: &str,
    apch_call: &str,
    fac_name: &str,
    freq_use: &str,
    serviced: &str,
    fac: &str,
    awos_info: &BTreeMap<String, (String, String)>,
) -> String {
    let key = if !serviced.is_empty() { serviced } else { fac };
    if role == CommFrequencyRole::Awos
        && let Some((kind, _)) = awos_info.get(key)
        && !kind.is_empty()
    {
        return kind.clone();
    }
    let candidate = match role {
        CommFrequencyRole::Approach | CommFrequencyRole::Departure => {
            if !apch_call.is_empty() {
                apch_call
            } else if !comm_call.is_empty() {
                comm_call
            } else {
                fac_name
            }
        }
        CommFrequencyRole::Center => {
            if !fac_name.is_empty() {
                fac_name
            } else {
                freq_use
            }
        }
        _ => {
            if !comm_call.is_empty() {
                comm_call
            } else if !apch_call.is_empty() {
                apch_call
            } else {
                fac_name
            }
        }
    };
    clean_ascii(candidate)
}

fn pick_sector(
    raw_sector: &str,
    freq_use: &str,
    role: CommFrequencyRole,
    serviced: &str,
    fac: &str,
    atis_info: &BTreeMap<String, AtisInfo>,
) -> String {
    let key = if !serviced.is_empty() { serviced } else { fac };
    if role == CommFrequencyRole::Atis
        && raw_sector.is_empty()
        && let Some(info) = atis_info.get(key)
        && !info.description.is_empty()
    {
        return info.description.clone();
    }
    if !raw_sector.is_empty() {
        return raw_sector.to_owned();
    }
    let u = freq_use.to_ascii_uppercase();
    if u.contains("STAR")
        || u.contains("RAMP")
        || u.contains("METERING")
        || u.contains("PRE-TAXI")
        || u.contains("APRON")
        || u.contains("CLASS B")
        || u.contains("CLASS C")
        || u.contains("HELI")
        || u.contains("VFR")
    {
        return clean_ascii(freq_use);
    }
    String::new()
}

fn pick_hours(
    role: CommFrequencyRole,
    raw_hours: &str,
    serviced: &str,
    fac: &str,
    atis_info: &BTreeMap<String, AtisInfo>,
) -> String {
    let key = if !serviced.is_empty() { serviced } else { fac };
    if role == CommFrequencyRole::Atis
        && let Some(info) = atis_info.get(key)
        && !info.hours.is_empty()
    {
        return info.hours.clone();
    }
    raw_hours.to_owned()
}

fn enrich_remark(
    role: CommFrequencyRole,
    raw_remark: &str,
    serviced: &str,
    fac: &str,
    awos_info: &BTreeMap<String, (String, String)>,
    atis_info: &BTreeMap<String, AtisInfo>,
) -> String {
    let key = if !serviced.is_empty() { serviced } else { fac };
    if role == CommFrequencyRole::Awos
        && let Some((_, phone)) = awos_info.get(key)
        && !phone.is_empty()
    {
        return if raw_remark.is_empty() {
            format!("Tel: {phone}")
        } else {
            format!("Tel: {phone} · {raw_remark}")
        };
    }
    if role == CommFrequencyRole::Atis
        && let Some(info) = atis_info.get(key)
        && !info.phone.is_empty()
    {
        return if raw_remark.is_empty() {
            format!("Tel: {}", info.phone)
        } else {
            format!("Tel: {} · {raw_remark}", info.phone)
        };
    }
    raw_remark.to_owned()
}

fn is_valid_airport_lid(s: &str) -> bool {
    (2..=6).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn is_airport_facility_type(fac_type: &str) -> bool {
    matches!(
        fac_type,
        "NON-ATCT"
            | "ATCT"
            | "ATCT-TRACON"
            | "ATCT-RAPCON"
            | "ATCT-A/C"
            | "ATCT-RATCF"
            | "ASOS_AWOS"
    )
}

fn is_agency_site_type(fac_type: &str) -> bool {
    matches!(
        fac_type,
        "RCAG"
            | "ARTCC"
            | "TRACON"
            | "ATCT-TRACON"
            | "ATCT-RAPCON"
            | "ATCT-RATCF"
            | "CERAP"
            | "FSS"
            | "RCO"
    )
}

fn push_unique_freq(list: &mut Vec<CommFrequencyRecord>, rec: CommFrequencyRecord) {
    if let Some(existing) = list
        .iter_mut()
        .find(|existing| existing.freq_khz == rec.freq_khz && existing.role == rec.role)
    {
        if existing.callsign.is_empty() && !rec.callsign.is_empty() {
            existing.callsign = rec.callsign;
        }
        if existing.hours.is_empty() && !rec.hours.is_empty() {
            existing.hours = rec.hours;
        }
        if !rec.sector.is_empty() && !existing.sector.contains(&rec.sector) {
            existing.sector = if existing.sector.is_empty() {
                rec.sector
            } else {
                format!("{} · {}", existing.sector, rec.sector)
            };
        }
        if !rec.remark.is_empty() && !existing.remark.contains(&rec.remark) {
            existing.remark = if existing.remark.is_empty() {
                rec.remark
            } else {
                format!("{} · {}", existing.remark, rec.remark)
            };
        }
        return;
    }
    list.push(rec);
}

fn sort_freq_records(list: &mut [CommFrequencyRecord]) {
    list.sort_by(|a, b| {
        (!a.is_vhf())
            .cmp(&(!b.is_vhf()))
            .then_with(|| a.role.sort_rank().cmp(&b.role.sort_rank()))
            .then_with(|| a.freq_khz.cmp(&b.freq_khz))
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    #[test]
    fn parses_frq_awos_and_atis_from_csv_zip() {
        let mut inner_buf = Cursor::new(Vec::new());
        {
            let mut zw = zip::ZipWriter::new(&mut inner_buf);
            let opts = SimpleFileOptions::default();
            zw.start_file("AWOS.csv", opts).unwrap();
            zw.write_all(
                b"ASOS_AWOS_ID,ASOS_AWOS_TYPE,PHONE_NO\r\nSMQ,AWOS-3,908-555-0100\r\nCDW,ASOS,631-594-4523\r\n",
            )
            .unwrap();
            zw.start_file("ATC_ATIS.csv", opts).unwrap();
            zw.write_all(
                b"FACILITY_ID,DESCRIPTION,ATIS_HRS,ATIS_PHONE_NO\r\nEWR,D-ATIS,24,973-555-0199\r\nCDW,,24,631-594-4523\r\n",
            )
            .unwrap();
            zw.start_file("APT_RMK.csv", opts).unwrap();
            zw.write_all(
                b"ARPT_ID,REMARK\r\n\
CDW,FOR CD WHEN ATCT IS CLSD CTC NEWARK APCH AT 800-645-3206.\r\n\
N51,FOR CD IF UNA VIA GCO CTC NEWARK APCH AT 800-645-3206.\r\n",
            )
            .unwrap();
            zw.start_file("FRQ.csv", opts).unwrap();
            zw.write_all(
                b"FACILITY,FAC_NAME,FACILITY_TYPE,ARTCC_OR_FSS_ID,TOWER_HRS,SERVICED_FACILITY,LAT_DECIMAL,LONG_DECIMAL,TOWER_OR_COMM_CALL,PRIMARY_APPROACH_RADIO_CALL,FREQ,SECTORIZATION,FREQ_USE,REMARK\r\n\
EWR,NEWARK LIBERTY INTL,ATCT-TRACON,ZNY,24,EWR,40.6925,-74.1687,NEWARK TOWER,NEW YORK APPROACH,118.3,,LCL/P,\r\n\
EWR,NEWARK LIBERTY INTL,ATCT-TRACON,ZNY,24,EWR,40.6925,-74.1687,NEWARK,,134.825,,ATIS,\r\n\
CDW,ESSEX COUNTY,ATCT,,0700-2300,CDW,40.8752,-74.2814,CALDWELL,NEWARK,135.5,,ATIS,\r\n\
CDW,ESSEX COUNTY,ASOS_AWOS,,,CDW,40.8764,-74.2828,,,135.5,,CDW ASOS,\r\n\
CDW,ESSEX COUNTY,ATCT,,0700-2300,CDW,40.8752,-74.2814,CALDWELL,NEWARK,121.1,,CD/P,\r\n\
CDW,ESSEX COUNTY,ATCT,,0700-2300,CDW,40.8752,-74.2814,CALDWELL,NEWARK,119.8,,LCL/P,\r\n\
PHL,PHILADELPHIA INTL,ATCT-TRACON,,24,CDW,40.8752,-74.2814,CALDWELL,NEWARK,132.8,,JAIKE STAR,\r\n\
N51,SOLBERG,NON-ATCT,,,N51,40.5827,-74.7367,,,122.8,,CTAF,\r\n\
SMQ,SOMERSET,ASOS_AWOS,,24,SMQ,40.625,-74.670,,,134.375,,AWOS-3,\r\n\
ANGELS CAMP,ANGELS CAMP RCAG,RCAG,ZOA,24,,38.07,-120.54,OAKLAND CENTER,,126.85,LOW,RCAG,\r\n",
            )
            .unwrap();
            zw.finish().unwrap();
        }
        let mut inner = zip::ZipArchive::new(Cursor::new(inner_buf.into_inner())).unwrap();
        let comms = compile_comms_from_csv_zip(&mut inner)
            .unwrap()
            .expect("FRQ.csv parsed");

        let ewr = comms.airport_frequencies("KEWR");
        assert_eq!(ewr.len(), 2);
        assert_eq!(ewr[0].role, CommFrequencyRole::Atis);
        assert_eq!(ewr[0].freq_mhz_string(), "134.825");
        assert_eq!(ewr[0].sector, "D-ATIS");
        assert!(ewr[0].remark.contains("973-555-0199"));
        assert_eq!(ewr[1].role, CommFrequencyRole::Tower);
        assert_eq!(ewr[1].freq_mhz_string(), "118.30");

        let cdw = comms.airport_frequencies("KCDW");
        let atis = cdw
            .iter()
            .find(|r| r.role == CommFrequencyRole::Atis)
            .unwrap();
        assert_eq!(atis.hours, "24");
        assert!(atis.remark.contains("631-594-4523"));
        let asos = cdw
            .iter()
            .find(|r| r.role == CommFrequencyRole::Awos)
            .unwrap();
        assert_eq!(asos.callsign, "ASOS");
        assert!(asos.remark.contains("631-594-4523"));
        let clnc = cdw
            .iter()
            .find(|r| r.role == CommFrequencyRole::Clearance)
            .unwrap();
        assert_eq!(clnc.freq_mhz_string(), "121.10");
        assert_eq!(clnc.callsign, "CALDWELL");
        assert!(clnc.remark.contains("800-645-3206"));
        assert!(clnc.remark.contains("Newark Approach (when ATCT closed)"));
        let apch = cdw
            .iter()
            .find(|r| r.role == CommFrequencyRole::Approach)
            .unwrap();
        assert_eq!(apch.sector, "JAIKE STAR");

        let n51 = comms.airport_frequencies("N51");
        let n51_cd = n51
            .iter()
            .find(|r| r.role == CommFrequencyRole::Clearance)
            .unwrap();
        assert_eq!(n51_cd.freq_khz, 0);
        assert_eq!(n51_cd.freq_mhz_string(), "");
        assert_eq!(n51_cd.callsign, "Newark Approach");
        assert!(n51_cd.remark.contains("800-645-3206"));

        let smq = comms.airport_frequencies("SMQ");
        assert_eq!(smq.len(), 1);
        assert_eq!(smq[0].role, CommFrequencyRole::Awos);
        assert_eq!(smq[0].callsign, "AWOS-3");
        assert!(smq[0].remark.contains("908-555-0100"));

        let oak = comms.agency_frequencies("OAKLAND ARTCC", 38.39, -119.55, 0, 12_000, 4);
        assert_eq!(oak.len(), 1);
        assert_eq!(oak[0].freq_mhz_string(), "126.85");
    }
}
