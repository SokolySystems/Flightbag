//! Airports, heliports and seaplane bases from `APT_BASE.csv`, with the runway summary of
//! `APT_RWY.csv` and `APT_RWY_END.csv` folded into their flags and `aux` fields.

use std::collections::BTreeMap;
use std::io::BufRead;

use super::codes::{
    AUX_NONE, FLAG_APT_BEACON_PART_TIME, FLAG_APT_CROSS_RUNWAY, FLAG_APT_HARD_SURFACE,
    FLAG_APT_HAS_BEACON, FLAG_APT_HAS_FUEL, FLAG_APT_HAS_LIGHTING, FLAG_APT_LIGHTING_PART_TIME,
    FLAG_APT_LONG_RWY_OVER_8069, FLAG_APT_MILITARY, FLAG_APT_PRIVATE, FLAG_APT_TOWERED,
    KIND_AIRPORT, KIND_HELIPORT, KIND_SEAPLANE,
};
use super::csv_table::CsvStream;
use super::text::{
    ascii_clean, encode_ident, encode_state, is_alnum, parse_lat_lon, py_float, py_strip,
    round_to_int, title_case, upper_stripped,
};
use super::{BoundsTracker, WaypointRecord, WaypointsCompileError, WaypointsCounts};

const HARD_SURFACE_TOKENS: [&str; 6] = ["ASPH", "CONC", "PEM", "BRICK", "BEDROCK", "BITUM"];
const MILITARY_OWNERSHIP: [&str; 4] = ["MA", "MN", "MR", "CG"];

/// One runway of an airport, in `APT_RWY.csv` order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Runway {
    /// Length in feet; 0 when unreadable.
    pub(super) length_ft: i64,
    /// Surface is hard (asphalt, concrete, ...).
    pub(super) hard: bool,
    /// Runway lighting is installed.
    pub(super) lighted: bool,
    /// Runway lighting is non-standard (`NSTD`).
    pub(super) nonstandard_lighting: bool,
    /// True alignment of its first listed end, modulo 180 degrees.
    pub(super) heading: Option<i64>,
}

/// Flags and `aux` fields derived from an airport's runways.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct AirportAux {
    /// `FLAG_APT_*` bits that depend on runways only.
    pub(super) flags: u32,
    /// `(secondary_step & 0x7F) << 9 | primary_heading`, 0x1FF when no heading is known.
    pub(super) aux0: u16,
    /// Longest runway in hundreds of feet, rounded up from 70.
    pub(super) aux1: u16,
}

/// Runways per `SITE_NO`.
pub(super) type SiteRunways = BTreeMap<String, Vec<Runway>>;

fn is_hard_surface(surface_code: &str) -> bool {
    surface_code
        .replace('/', "-")
        .split('-')
        .map(upper_stripped)
        .any(|token| HARD_SURFACE_TOKENS.contains(&token.as_str()))
}

/// First true alignment (modulo 180) per `(SITE_NO, RWY_ID)` in `APT_RWY_END.csv`.
pub(super) fn load_runway_headings<R: BufRead>(
    mut reader: R,
) -> Result<BTreeMap<(String, String), i64>, WaypointsCompileError> {
    let mut csv = CsvStream::new(&mut reader, "APT_RWY_END.csv")?;
    let col_site = csv.require_col("SITE_NO")?;
    let col_rwy = csv.require_col("RWY_ID")?;
    let col_align = csv.require_col("TRUE_ALIGNMENT")?;
    let mut headings = BTreeMap::new();
    while csv.next_row(&mut reader)? {
        let site = py_strip(csv.col(col_site));
        let rwy_id = py_strip(csv.col(col_rwy));
        let align = py_strip(csv.col(col_align));
        if site.is_empty() || rwy_id.is_empty() || align.is_empty() {
            continue;
        }
        let Some(heading) = py_float(align).and_then(round_to_int) else {
            continue;
        };
        headings
            .entry((site.to_owned(), rwy_id.to_owned()))
            .or_insert(heading.rem_euclid(180));
    }
    Ok(headings)
}

/// Runways per site from `APT_RWY.csv`, each with its heading from `headings`.
pub(super) fn load_site_runways<R: BufRead>(
    mut reader: R,
    headings: &BTreeMap<(String, String), i64>,
) -> Result<SiteRunways, WaypointsCompileError> {
    let mut csv = CsvStream::new(&mut reader, "APT_RWY.csv")?;
    let col_site = csv.require_col("SITE_NO")?;
    let col_rwy = csv.require_col("RWY_ID")?;
    let col_len = csv.require_col("RWY_LEN")?;
    let col_surface = csv.require_col("SURFACE_TYPE_CODE")?;
    let col_lighting = csv.require_col("RWY_LGT_CODE")?;
    let mut sites = SiteRunways::new();
    while csv.next_row(&mut reader)? {
        let site = py_strip(csv.col(col_site));
        if site.is_empty() {
            continue;
        }
        let rwy_id = py_strip(csv.col(col_rwy));
        let raw_len = csv.col(col_len);
        let length_ft = py_float(if raw_len.is_empty() { "0" } else { raw_len })
            .and_then(round_to_int)
            .unwrap_or(0);
        let lighting = upper_stripped(csv.col(col_lighting));
        let runway = Runway {
            length_ft,
            hard: is_hard_surface(csv.col(col_surface)),
            lighted: !lighting.is_empty() && lighting != "NONE",
            nonstandard_lighting: lighting == "NSTD",
            heading: headings.get(&(site.to_owned(), rwy_id.to_owned())).copied(),
        };
        sites.entry(site.to_owned()).or_default().push(runway);
    }
    Ok(sites)
}

/// Runway-derived flags, primary/crossing alignment (`aux0`) and longest length (`aux1`).
pub(super) fn encode_airport_aux(runways: &[Runway]) -> AirportAux {
    let Some(longest_any) = runways.iter().map(|r| r.length_ft).max() else {
        return AirportAux {
            flags: 0,
            aux0: AUX_NONE,
            aux1: 0,
        };
    };
    let hard: Vec<Runway> = runways
        .iter()
        .copied()
        .filter(|r| r.hard && r.length_ft >= 1500)
        .collect();
    let mut flags = 0;
    if !hard.is_empty() {
        flags |= FLAG_APT_HARD_SURFACE;
    }
    if runways.iter().any(|r| r.lighted) {
        flags |= FLAG_APT_HAS_LIGHTING;
    }
    if runways.iter().any(|r| r.nonstandard_lighting) {
        flags |= FLAG_APT_LIGHTING_PART_TIME;
    }
    if hard.iter().map(|r| r.length_ft).max().unwrap_or(0) > 8069 {
        flags |= FLAG_APT_LONG_RWY_OVER_8069;
    }

    // The primary axis is the longest hard runway, or the longest of any surface without one;
    // the sort is stable, so equal lengths keep file order.
    let mut pool = if hard.is_empty() {
        runways.to_vec()
    } else {
        hard
    };
    pool.sort_by_key(|r| std::cmp::Reverse(r.length_ft));
    let primary = pool
        .iter()
        .find_map(|r| r.heading)
        .map(|h| h.rem_euclid(180));

    let mut secondary_step: i64 = 0x7F;
    if let Some(primary) = primary {
        for candidate in pool
            .iter()
            .filter_map(|r| r.heading)
            .map(|h| h.rem_euclid(180))
        {
            let diff = (candidate - primary).abs();
            if diff.min(180 - diff) >= 25 {
                let step = (candidate as f64 / 15.0).round_ties_even() as i64;
                secondary_step = step.rem_euclid(12) & 0x7F;
                flags |= FLAG_APT_CROSS_RUNWAY;
                break;
            }
        }
    }
    let primary_bits = primary.map_or(0x1FF, |h| h & 0x1FF);
    let aux0 = u16::try_from(((secondary_step & 0x7F) << 9) | primary_bits).unwrap_or(AUX_NONE);

    let hundreds = longest_any.div_euclid(100) + i64::from(longest_any.rem_euclid(100) >= 70);
    let aux1 = u16::try_from(hundreds.clamp(0, i64::from(u16::MAX))).unwrap_or(u16::MAX);
    AirportAux { flags, aux0, aux1 }
}

struct AptColumns {
    status: usize,
    site: usize,
    site_type: usize,
    ownership: usize,
    facility_use: usize,
    arpt_id: usize,
    icao_id: usize,
    lat: usize,
    lon: usize,
    name: usize,
    city: usize,
    state: usize,
    tower: usize,
    fuel: usize,
    beacon_schedule: usize,
    beacon_color: usize,
    lighting_schedule: usize,
    joint_use: usize,
}

impl AptColumns {
    fn of(csv: &CsvStream) -> Result<Self, WaypointsCompileError> {
        Ok(Self {
            status: csv.require_col("ARPT_STATUS")?,
            site: csv.require_col("SITE_NO")?,
            site_type: csv.require_col("SITE_TYPE_CODE")?,
            ownership: csv.require_col("OWNERSHIP_TYPE_CODE")?,
            facility_use: csv.require_col("FACILITY_USE_CODE")?,
            arpt_id: csv.require_col("ARPT_ID")?,
            icao_id: csv.require_col("ICAO_ID")?,
            lat: csv.require_col("LAT_DECIMAL")?,
            lon: csv.require_col("LONG_DECIMAL")?,
            name: csv.require_col("ARPT_NAME")?,
            city: csv.require_col("CITY")?,
            state: csv.require_col("STATE_CODE")?,
            tower: csv.require_col("TWR_TYPE_CODE")?,
            fuel: csv.require_col("FUEL_TYPES")?,
            beacon_schedule: csv.require_col("BCN_LGT_SKED")?,
            beacon_color: csv.require_col("BCN_LENS_COLOR")?,
            lighting_schedule: csv.require_col("LGT_SKED")?,
            joint_use: csv.require_col("JOINT_USE_FLAG")?,
        })
    }
}

/// Kind of an open facility, or `None` when it is left out: private heliports, small private
/// seaplane bases and private airfields without a meaningful runway.
fn facility_kind(
    site_type: &str,
    ownership: &str,
    facility_use: &str,
    runways: &[Runway],
) -> Option<u8> {
    let public = facility_use == "PU";
    let military = MILITARY_OWNERSHIP.contains(&ownership);
    let longest = runways.iter().map(|r| r.length_ft).max().unwrap_or(0);
    match site_type {
        "H" => (public || military).then_some(KIND_HELIPORT),
        "C" => (public || longest >= 2000).then_some(KIND_SEAPLANE),
        "A" => {
            let meaningful = longest >= 1500 || runways.iter().any(|r| r.hard);
            (public || military || meaningful).then_some(KIND_AIRPORT)
        }
        _ => None,
    }
}

/// Flags read from the airport row itself, on top of the runway-derived `runway_flags`.
fn facility_flags(csv: &CsvStream, cols: &AptColumns, ownership: &str, runway_flags: u32) -> u32 {
    let mut flags = runway_flags;
    if upper_stripped(csv.col(cols.tower)).starts_with("ATCT") {
        flags |= FLAG_APT_TOWERED;
    }
    let fuel = upper_stripped(csv.col(cols.fuel));
    if !fuel.is_empty() && fuel != "NONE" {
        flags |= FLAG_APT_HAS_FUEL;
    }
    let beacon_schedule = upper_stripped(csv.col(cols.beacon_schedule));
    let beacon_color = upper_stripped(csv.col(cols.beacon_color));
    if beacon_schedule == "SS-SR" {
        flags |= FLAG_APT_HAS_BEACON;
    } else if beacon_schedule == "SEE RMK" || (!beacon_color.is_empty() && beacon_color != "NONE") {
        flags |= FLAG_APT_BEACON_PART_TIME;
    }
    if flags & FLAG_APT_HAS_LIGHTING != 0
        && upper_stripped(csv.col(cols.lighting_schedule)) == "SEE RMK"
    {
        flags |= FLAG_APT_LIGHTING_PART_TIME;
    }
    if upper_stripped(csv.col(cols.facility_use)) == "PR" {
        flags |= FLAG_APT_PRIVATE;
    }
    let joint_use = upper_stripped(csv.col(cols.joint_use)) == "Y";
    if MILITARY_OWNERSHIP.contains(&ownership) && !joint_use {
        flags |= FLAG_APT_MILITARY;
    }
    flags
}

/// Appends every listed open facility of `APT_BASE.csv` to `out`.
pub(super) fn parse_apt_csv<R: BufRead>(
    mut reader: R,
    site_runways: &SiteRunways,
    out: &mut Vec<WaypointRecord>,
    bounds: &mut BoundsTracker,
    counts: &mut WaypointsCounts,
) -> Result<(), WaypointsCompileError> {
    let mut csv = CsvStream::new(&mut reader, "APT_BASE.csv")?;
    let cols = AptColumns::of(&csv)?;
    while csv.next_row(&mut reader)? {
        if upper_stripped(csv.col(cols.status)) != "O" {
            continue;
        }
        let ownership = upper_stripped(csv.col(cols.ownership));
        let runways = site_runways
            .get(py_strip(csv.col(cols.site)))
            .map_or(&[][..], Vec::as_slice);
        let Some(kind) = facility_kind(
            &upper_stripped(csv.col(cols.site_type)),
            &ownership,
            &upper_stripped(csv.col(cols.facility_use)),
            runways,
        ) else {
            continue;
        };
        let icao_id = upper_stripped(csv.col(cols.icao_id));
        let primary_id = if icao_id.chars().count() == 4 && is_alnum(&icao_id) {
            icao_id
        } else {
            upper_stripped(csv.col(cols.arpt_id))
        };
        let Some(ident) = encode_ident(&primary_id) else {
            continue;
        };
        let Some((lat, lon, lat_e6, lon_e6)) = parse_lat_lon(csv.col(cols.lat), csv.col(cols.lon))
        else {
            continue;
        };
        let aux = encode_airport_aux(runways);
        let name = title_case(csv.col(cols.name));
        let city = title_case(csv.col(cols.city));
        let detail = if !name.is_empty() && !city.is_empty() && !name.contains(&city) {
            format!("{name} - {city}")
        } else {
            name
        };
        bounds.observe(lat, lon);
        out.push(WaypointRecord {
            ident,
            kind,
            state: encode_state(csv.col(cols.state)),
            lat_e6,
            lon_e6,
            detail: ascii_clean(&detail, 56),
            flags: facility_flags(&csv, &cols, &ownership, aux.flags),
            aux0: aux.aux0,
            aux1: aux.aux1,
        });
        counts.airports = counts.airports.saturating_add(1);
    }
    Ok(())
}
