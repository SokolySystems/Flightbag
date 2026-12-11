//! The FAA NASR 28-day subscription CSVs (`APT_BASE`, `APT_RWY`,
//! `APT_RWY_END`, `FRQ`) read into airport records.

use std::collections::BTreeMap;
use std::io::Cursor;

use flightbag_core::{
    AirportIds, AirportRecord, AuthoritySource, CompactCode, FrequencyRole, RunwaySurfaceKind,
};

use super::AirportsCompileError;
use super::assemble::{
    FEET_TO_M, ListedFrequency, MIN_RUNWAY_FT, RecordParts, SurveyedEnd, SurveyedRunway,
    khz_of_mhz, parse_ymd,
};
use crate::waypoints::csv_table::CsvStream;

/// The NASR CSV texts of one edition.
#[derive(Debug, Clone, Copy)]
pub struct FaaNasrCsv<'a> {
    /// `APT_BASE.csv`: one row per landing facility.
    pub apt_base: &'a str,
    /// `APT_RWY.csv`: one row per runway.
    pub apt_rwy: &'a str,
    /// `APT_RWY_END.csv`: one row per runway end.
    pub apt_rwy_end: &'a str,
    /// `FRQ.csv`, when frequencies are wanted.
    pub frq: Option<&'a str>,
}

/// Parses one NASR edition into records with [`AuthoritySource::FaaNasr`],
/// in `APT_BASE` order, each dated by its `EFF_DATE`.
///
/// # Errors
///
/// Returns [`AirportsCompileError`] if any CSV header is missing required columns
/// or contains malformed quoting.
pub fn parse_faa_nasr(csv: &FaaNasrCsv<'_>) -> Result<Vec<AirportRecord>, AirportsCompileError> {
    let ends = read_runway_ends(csv.apt_rwy_end)?;
    let runways = read_runways(csv.apt_rwy, &ends)?;
    let frequencies = match csv.frq {
        Some(text) => read_frequencies(text)?,
        None => BTreeMap::new(),
    };
    read_airports(csv.apt_base, &runways, &frequencies)
}

fn feet(stream: &CsvStream, index: usize) -> Option<f32> {
    stream.number(index).map(|ft| (ft * FEET_TO_M) as f32)
}

type EndIndex = BTreeMap<(String, String, CompactCode), SurveyedEnd>;

fn read_runway_ends(text: &str) -> Result<EndIndex, AirportsCompileError> {
    let mut reader = Cursor::new(text.as_bytes());
    let mut csv = CsvStream::new(&mut reader, "APT_RWY_END.csv")?;
    let [site, rwy, end_id, lat, lon, elev] = csv.require_cols([
        "SITE_NO",
        "RWY_ID",
        "RWY_END_ID",
        "LAT_DECIMAL",
        "LONG_DECIMAL",
        "RWY_END_ELEV",
    ])?;
    let [displaced, glidepath, ils, vgsi, lights] = csv.require_cols([
        "DISPLACED_THR_LEN",
        "VISUAL_GLIDE_PATH_ANGLE",
        "ILS_TYPE",
        "VGSI_CODE",
        "APCH_LGT_SYSTEM_CODE",
    ])?;
    let mut ends = BTreeMap::new();
    while csv.next_row(&mut reader)? {
        let (Some(designator), Some(lat_deg), Some(lon_deg)) = (
            CompactCode::parse(csv.col(end_id)),
            csv.number(lat),
            csv.number(lon),
        ) else {
            continue;
        };
        let present = |index: usize| !matches!(csv.col(index).trim(), "" | "N" | "NONE" | "NSTD");
        let end = SurveyedEnd {
            designator,
            lat_deg,
            lon_deg,
            elevation_msl_m: feet(&csv, elev),
            displaced_threshold_m: feet(&csv, displaced).unwrap_or(0.0),
            glidepath_deg: csv
                .number(glidepath)
                .map(|deg| deg as f32)
                .filter(|deg| *deg > 0.0),
            has_ils: present(ils),
            has_vgsi: present(vgsi),
            has_approach_lights: present(lights),
        };
        let key = (
            csv.col(site).trim().to_owned(),
            csv.col(rwy).trim().to_owned(),
            designator,
        );
        ends.insert(key, end);
    }
    Ok(ends)
}

fn read_runways(
    text: &str,
    ends: &EndIndex,
) -> Result<BTreeMap<String, Vec<SurveyedRunway>>, AirportsCompileError> {
    let mut reader = Cursor::new(text.as_bytes());
    let mut csv = CsvStream::new(&mut reader, "APT_RWY.csv")?;
    let [site, rwy, len, width, surface, lights] = csv.require_cols([
        "SITE_NO",
        "RWY_ID",
        "RWY_LEN",
        "RWY_WIDTH",
        "SURFACE_TYPE_CODE",
        "RWY_LGT_CODE",
    ])?;
    let mut runways: BTreeMap<String, Vec<SurveyedRunway>> = BTreeMap::new();
    while csv.next_row(&mut reader)? {
        let rwy_id = csv.col(rwy).trim();
        let long_enough = csv.number(len).is_some_and(|ft| ft >= MIN_RUNWAY_FT);
        let (Some(id), Some((a, b))) = (CompactCode::parse(rwy_id), rwy_id.split_once('/')) else {
            continue;
        };
        let site_no = csv.col(site).trim();
        let end = |designator: &str| {
            let designator = CompactCode::parse(designator)?;
            ends.get(&(site_no.to_owned(), rwy_id.to_owned(), designator))
                .copied()
        };
        let (Some(end_a), Some(end_b)) = (end(a), end(b)) else {
            continue;
        };
        if !long_enough {
            continue;
        }
        runways
            .entry(site_no.to_owned())
            .or_default()
            .push(SurveyedRunway {
                id,
                length_m: feet(&csv, len).unwrap_or(0.0),
                width_m: feet(&csv, width).unwrap_or(0.0),
                surface: RunwaySurfaceKind::from_code(csv.col(surface)),
                lighted: !matches!(csv.col(lights).trim(), "" | "NONE"),
                ends: [end_a, end_b],
            });
    }
    Ok(runways)
}

fn frequency_roles(usage: &str) -> Vec<(FrequencyRole, bool)> {
    usage
        .split_whitespace()
        .filter_map(|token| {
            let (name, secondary) = match token.split_once('/') {
                Some((name, suffix)) => (name, suffix.starts_with('S')),
                None => (token, false),
            };
            let role = match name {
                "LCL" => FrequencyRole::Tower,
                "GND" => FrequencyRole::Ground,
                "APCH" => FrequencyRole::Approach,
                "DEP" => FrequencyRole::Departure,
                "CTAF" => FrequencyRole::Ctaf,
                "UNICOM" => FrequencyRole::Unicom,
                "ATIS" | "D-ATIS" => FrequencyRole::Atis,
                "AWOS" | "ASOS" => FrequencyRole::Awos,
                _ if name.starts_with("AWOS") || name.starts_with("ASOS") => FrequencyRole::Awos,
                _ => return None,
            };
            Some((role, secondary))
        })
        .collect()
}

fn read_frequencies(
    text: &str,
) -> Result<BTreeMap<String, Vec<ListedFrequency>>, AirportsCompileError> {
    let mut reader = Cursor::new(text.as_bytes());
    let mut csv = CsvStream::new(&mut reader, "FRQ.csv")?;
    let [facility_type, serviced, site_type, freq, usage] = csv.require_cols([
        "FACILITY_TYPE",
        "SERVICED_FACILITY",
        "SERVICED_SITE_TYPE",
        "FREQ",
        "FREQ_USE",
    ])?;
    let mut out: BTreeMap<String, Vec<ListedFrequency>> = BTreeMap::new();
    while csv.next_row(&mut reader)? {
        if csv.col(site_type).trim() != "AIRPORT" || csv.col(facility_type).trim() == "NAVAID" {
            continue;
        }
        let Some(khz) = khz_of_mhz(csv.col(freq)) else {
            continue;
        };
        for (role, secondary) in frequency_roles(csv.col(usage)) {
            out.entry(csv.col(serviced).trim().to_owned())
                .or_default()
                .push(ListedFrequency {
                    role,
                    secondary,
                    khz,
                });
        }
    }
    Ok(out)
}

fn kept(site_type: &str, status: &str, facility_use: &str, ownership: &str, tower: &str) -> bool {
    let military = matches!(ownership, "MA" | "MN" | "MR" | "CG") && tower.starts_with("ATCT");
    site_type == "A" && status == "O" && (facility_use == "PU" || military)
}

fn read_airports(
    text: &str,
    runways: &BTreeMap<String, Vec<SurveyedRunway>>,
    frequencies: &BTreeMap<String, Vec<ListedFrequency>>,
) -> Result<Vec<AirportRecord>, AirportsCompileError> {
    let mut reader = Cursor::new(text.as_bytes());
    let mut csv = CsvStream::new(&mut reader, "APT_BASE.csv")?;
    let [eff, site, site_type, state, arpt_id, city, country] = csv.require_cols([
        "EFF_DATE",
        "SITE_NO",
        "SITE_TYPE_CODE",
        "STATE_CODE",
        "ARPT_ID",
        "CITY",
        "COUNTRY_CODE",
    ])?;
    let [name, facility_use, ownership, lat, lon, elev, var, hemis] = csv.require_cols([
        "ARPT_NAME",
        "FACILITY_USE_CODE",
        "OWNERSHIP_TYPE_CODE",
        "LAT_DECIMAL",
        "LONG_DECIMAL",
        "ELEV",
        "MAG_VARN",
        "MAG_HEMIS",
    ])?;
    let [status, tower, icao] = csv.require_cols(["ARPT_STATUS", "TWR_TYPE_CODE", "ICAO_ID"])?;
    let mut records = Vec::new();
    while csv.next_row(&mut reader)? {
        let tower_type = csv.col(tower).trim();
        let selected = kept(
            csv.col(site_type).trim(),
            csv.col(status).trim(),
            csv.col(facility_use).trim(),
            csv.col(ownership).trim(),
            tower_type,
        );
        let site_runways = runways.get(csv.col(site).trim());
        let arpt_id_str = csv.col(arpt_id).trim();
        let ids = AirportIds::new(
            CompactCode::parse(csv.col(icao)),
            CompactCode::parse(arpt_id_str),
            None,
        );
        let (true, Some(site_runways), Some(ids), Some(effective_ymd)) =
            (selected, site_runways, ids, parse_ymd(csv.col(eff)))
        else {
            continue;
        };
        let variation = csv.number(var).unwrap_or(0.0) as f32;
        let parts = RecordParts {
            ids,
            name: csv.col(name).trim().to_owned(),
            municipality: csv.col(city).trim().to_owned(),
            country: csv.col(country).trim().to_owned(),
            region: format!("US-{}", csv.col(state).trim()),
            lat_deg: csv.number(lat).unwrap_or(f64::NAN),
            lon_deg: csv.number(lon).unwrap_or(f64::NAN),
            elevation_msl_m: feet(&csv, elev).unwrap_or(f32::NAN),
            mag_var_deg: if csv.col(hemis).trim() == "W" {
                -variation
            } else {
                variation
            },
            towered: tower_type.starts_with("ATCT"),
            authority: AuthoritySource::FaaNasr,
            effective_ymd,
            runways: site_runways.clone(),
            frequencies: frequencies.get(arpt_id_str).cloned().unwrap_or_default(),
        };
        records.extend(parts.finish());
    }
    Ok(records)
}
