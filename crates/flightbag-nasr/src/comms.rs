//! Pure-Rust FAA 28-day NASR communication frequency compiler (`FRQ.csv`, `AWOS.csv`, `ATC_ATIS.csv`).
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

    let awos_phones = load_awos_phones(inner)?;
    let atis_phones = load_atis_phones(inner)?;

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
        let hours = opt_field(&csv, cols[4]).to_owned();
        let serviced = opt_field(&csv, cols[5]).to_ascii_uppercase();
        let lat_opt = opt_field(&csv, cols[6]).parse::<f64>().ok();
        let lon_opt = opt_field(&csv, cols[7]).parse::<f64>().ok();
        let comm_call = opt_field(&csv, cols[8]);
        let apch_call = opt_field(&csv, cols[9]);
        let sector = clean_ascii(opt_field(&csv, cols[11]));
        let freq_use = opt_field(&csv, cols[12]);
        let raw_remark = clean_ascii(opt_field(&csv, cols[13]));

        let role = classify_freq_role(&fac_type, freq_use);
        let callsign = pick_callsign(role, comm_call, apch_call, &fac_name, freq_use);
        let remark = enrich_remark(
            role,
            &raw_remark,
            &serviced,
            &fac,
            &awos_phones,
            &atis_phones,
        );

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

fn load_awos_phones<R: Read + Seek>(
    inner: &mut zip::ZipArchive<R>,
) -> Result<BTreeMap<String, String>, WaypointsCompileError> {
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
        if id.is_empty() || phone.is_empty() {
            continue;
        }
        let kind = clean_ascii(opt_field(&csv, c_type));
        let label = if kind.is_empty() {
            format!("Tel: {phone}")
        } else {
            format!("{kind} · Tel: {phone}")
        };
        out.entry(id).or_insert(label);
    }
    Ok(out)
}

fn load_atis_phones<R: Read + Seek>(
    inner: &mut zip::ZipArchive<R>,
) -> Result<BTreeMap<String, (String, String)>, WaypointsCompileError> {
    let mut out = BTreeMap::new();
    let Ok(entry) = inner.by_name("ATC_ATIS.csv") else {
        return Ok(out);
    };
    let mut reader = BufReader::new(entry);
    let mut csv = CsvStream::new(&mut reader, "ATC_ATIS.csv")?;
    let Some(c_id) = csv.opt_col("FACILITY_ID") else {
        return Ok(out);
    };
    let c_hrs = csv.opt_col("ATIS_HRS");
    let c_phone = csv.opt_col("ATIS_PHONE_NO");
    while csv.next_row(&mut reader)? {
        let id = csv.col(c_id).trim().to_ascii_uppercase();
        let hrs = clean_ascii(opt_field(&csv, c_hrs));
        let phone = clean_ascii(opt_field(&csv, c_phone));
        if id.is_empty() || (hrs.is_empty() && phone.is_empty()) {
            continue;
        }
        out.entry(id).or_insert((hrs, phone));
    }
    Ok(out)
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

fn pick_callsign(
    role: CommFrequencyRole,
    comm_call: &str,
    apch_call: &str,
    fac_name: &str,
    freq_use: &str,
) -> String {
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

fn enrich_remark(
    role: CommFrequencyRole,
    raw_remark: &str,
    serviced: &str,
    fac: &str,
    awos_phones: &BTreeMap<String, String>,
    atis_phones: &BTreeMap<String, (String, String)>,
) -> String {
    let key = if !serviced.is_empty() { serviced } else { fac };
    if role == CommFrequencyRole::Awos
        && let Some(phone) = awos_phones.get(key)
    {
        return if raw_remark.is_empty() {
            phone.clone()
        } else {
            format!("{phone} · {raw_remark}")
        };
    }
    if role == CommFrequencyRole::Atis
        && let Some((_hrs, phone)) = atis_phones.get(key)
        && !phone.is_empty()
    {
        return if raw_remark.is_empty() {
            format!("Tel: {phone}")
        } else {
            format!("Tel: {phone} · {raw_remark}")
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
    if list
        .iter()
        .any(|existing| existing.freq_khz == rec.freq_khz && existing.role == rec.role)
    {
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
            zw.write_all(b"ASOS_AWOS_ID,ASOS_AWOS_TYPE,PHONE_NO\r\nSMQ,AWOS-3,908-555-0100\r\n")
                .unwrap();
            zw.start_file("ATC_ATIS.csv", opts).unwrap();
            zw.write_all(b"FACILITY_ID,ATIS_HRS,ATIS_PHONE_NO\r\nEWR,24,973-555-0199\r\n")
                .unwrap();
            zw.start_file("FRQ.csv", opts).unwrap();
            zw.write_all(
                b"FACILITY,FAC_NAME,FACILITY_TYPE,ARTCC_OR_FSS_ID,TOWER_HRS,SERVICED_FACILITY,LAT_DECIMAL,LONG_DECIMAL,TOWER_OR_COMM_CALL,PRIMARY_APPROACH_RADIO_CALL,FREQ,SECTORIZATION,FREQ_USE,REMARK\r\n\
EWR,NEWARK LIBERTY INTL,ATCT-TRACON,ZNY,24,EWR,40.6925,-74.1687,NEWARK TOWER,NEW YORK APPROACH,118.3,,LCL/P,\r\n\
EWR,NEWARK LIBERTY INTL,ATCT-TRACON,ZNY,24,EWR,40.6925,-74.1687,NEWARK,,134.825,,ATIS,\r\n\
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
        assert!(ewr[0].remark.contains("973-555-0199"));
        assert_eq!(ewr[1].role, CommFrequencyRole::Tower);
        assert_eq!(ewr[1].freq_mhz_string(), "118.30");

        let smq = comms.airport_frequencies("SMQ");
        assert_eq!(smq.len(), 1);
        assert_eq!(smq[0].role, CommFrequencyRole::Awos);
        assert!(smq[0].remark.contains("908-555-0100"));

        let oak = comms.agency_frequencies("OAKLAND ARTCC", 38.39, -119.55, 0, 12_000, 4);
        assert_eq!(oak.len(), 1);
        assert_eq!(oak[0].freq_mhz_string(), "126.85");
    }
}
