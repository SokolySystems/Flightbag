//! Operational radio navaids from `NAV_BASE.csv`, with magnetic variation in `aux0`.

use std::io::BufRead;

use super::codes::{
    AUX_NONE, KIND_DME, KIND_NDB, KIND_NDB_DME, KIND_TACAN, KIND_VOR, KIND_VORDME, KIND_VORTAC,
};
use super::csv_table::CsvStream;
use super::text::{
    ascii_clean, encode_ident, encode_state, parse_lat_lon, py_float, py_strip, round_to_int,
    title_case, upper_stripped,
};
use super::{BoundsTracker, WaypointRecord, WaypointsCompileError, WaypointsCounts};

/// Kind of a `NAV_TYPE`, or `None` for facilities that are not listed (markers, ...).
pub(super) fn classify_navaid(nav_type: &str) -> Option<u8> {
    let upper = upper_stripped(nav_type);
    if upper.contains("VORTAC") {
        Some(KIND_VORTAC)
    } else if upper.contains("VOR/DME") || upper.contains("VORDME") {
        Some(KIND_VORDME)
    } else if upper == "VOR" || upper == "VOT" {
        Some(KIND_VOR)
    } else if upper.contains("NDB/DME") || upper.contains("NDB-DME") {
        Some(KIND_NDB_DME)
    } else if upper.contains("TACAN") {
        Some(KIND_TACAN)
    } else if upper == "DME" {
        Some(KIND_DME)
    } else if upper.contains("NDB") {
        Some(KIND_NDB)
    } else {
        None
    }
}

/// Magnetic variation as `degrees + 180` (east positive), `AUX_NONE` when absent or invalid.
fn magnetic_variation_aux(raw: &str, hemisphere: &str) -> u16 {
    let raw = py_strip(raw);
    let hemisphere = upper_stripped(hemisphere);
    if raw.is_empty() || (hemisphere != "E" && hemisphere != "W") {
        return AUX_NONE;
    }
    let Some(degrees) = py_float(raw).and_then(round_to_int) else {
        return AUX_NONE;
    };
    let signed = if hemisphere == "E" { degrees } else { -degrees };
    if (-180..=180).contains(&signed) {
        u16::try_from(signed + 180).unwrap_or(AUX_NONE)
    } else {
        AUX_NONE
    }
}

fn navaid_detail(name: String, kind: u8, freq: &str, chan: &str) -> String {
    if !freq.is_empty() {
        let unit = if kind == KIND_NDB || kind == KIND_NDB_DME {
            "kHz"
        } else {
            "MHz"
        };
        if name.is_empty() {
            format!("{freq} {unit}")
        } else {
            format!("{name} ({freq} {unit})")
        }
    } else if !chan.is_empty() {
        if name.is_empty() {
            format!("CH {chan}")
        } else {
            format!("{name} (CH {chan})")
        }
    } else {
        name
    }
}

/// Appends every operational navaid of `NAV_BASE.csv` to `out`.
pub(super) fn parse_nav_csv<R: BufRead>(
    mut reader: R,
    out: &mut Vec<WaypointRecord>,
    bounds: &mut BoundsTracker,
    counts: &mut WaypointsCounts,
) -> Result<(), WaypointsCompileError> {
    let mut csv = CsvStream::new(&mut reader, "NAV_BASE.csv")?;
    let col_status = csv.require_col("NAV_STATUS")?;
    let col_id = csv.require_col("NAV_ID")?;
    let col_type = csv.require_col("NAV_TYPE")?;
    let col_lat = csv.require_col("LAT_DECIMAL")?;
    let col_lon = csv.require_col("LONG_DECIMAL")?;
    let col_name = csv.require_col("NAME")?;
    let col_freq = csv.require_col("FREQ")?;
    let col_chan = csv.require_col("CHAN")?;
    let col_state = csv.require_col("STATE_CODE")?;
    let col_mag = csv.require_col("MAG_VARN")?;
    let col_mag_hemis = csv.require_col("MAG_VARN_HEMIS")?;

    while csv.next_row(&mut reader)? {
        if !csv.col(col_status).to_uppercase().contains("OPERATIONAL") {
            continue;
        }
        let Some(ident) = encode_ident(&upper_stripped(csv.col(col_id))) else {
            continue;
        };
        let Some(kind) = classify_navaid(csv.col(col_type)) else {
            continue;
        };
        let Some((lat, lon, lat_e6, lon_e6)) = parse_lat_lon(csv.col(col_lat), csv.col(col_lon))
        else {
            continue;
        };
        let detail = navaid_detail(
            title_case(csv.col(col_name)),
            kind,
            py_strip(csv.col(col_freq)),
            py_strip(csv.col(col_chan)),
        );
        bounds.observe(lat, lon);
        out.push(WaypointRecord {
            ident,
            kind,
            state: encode_state(csv.col(col_state)),
            lat_e6,
            lon_e6,
            detail: ascii_clean(&detail, 64),
            flags: 0,
            aux0: magnetic_variation_aux(csv.col(col_mag), csv.col(col_mag_hemis)),
            aux1: 0,
        });
        counts.navaids = counts.navaids.saturating_add(1);
    }
    Ok(())
}
