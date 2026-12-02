//! IFR fixes, RNAV waypoints and VFR waypoints from `FIX_BASE.csv`.

use std::io::BufRead;

use super::codes::{
    AUX_NONE, FLAG_FIX_CNF, FLAG_FIX_COMPULSORY, FLAG_FIX_MILITARY, FLAG_FIX_REPORTING,
    FLAG_FIX_RNAV_WP, KIND_FIX, KIND_VFR,
};
use super::csv_table::CsvStream;
use super::text::{
    ascii_clean, encode_ident, encode_state, parse_lat_lon, py_strip, upper_stripped,
};
use super::{BoundsTracker, WaypointRecord, WaypointsCompileError, WaypointsCounts};

/// Kind and `FLAG_FIX_*` bits of a fix from its `FIX_USE_CODE`, identifier and `COMPULSORY`.
/// A use code with no specific meaning is an RNAV waypoint.
pub(super) fn classify_fix(use_code: &str, ident: &str, compulsory: &str) -> (u8, u32) {
    let upper = upper_stripped(use_code);
    let mut flags = 0;
    if !py_strip(compulsory).is_empty() {
        flags |= FLAG_FIX_COMPULSORY;
    }
    if upper == "CN" {
        return (KIND_FIX, flags | FLAG_FIX_CNF);
    }
    if upper == "VFR" || ident.starts_with("VP") {
        return (KIND_VFR, flags);
    }
    if upper == "MR" || upper == "MW" {
        flags |= FLAG_FIX_MILITARY;
    }
    if upper == "WP" || upper == "MW" || upper == "NRS" {
        return (KIND_FIX, flags | FLAG_FIX_RNAV_WP);
    }
    if upper == "RP" || upper == "MR" || upper == "RADAR" {
        return (KIND_FIX, flags | FLAG_FIX_REPORTING);
    }
    (KIND_FIX, flags | FLAG_FIX_RNAV_WP)
}

/// Appends every fix of `FIX_BASE.csv` to `out`.
pub(super) fn parse_fix_csv<R: BufRead>(
    mut reader: R,
    out: &mut Vec<WaypointRecord>,
    bounds: &mut BoundsTracker,
    counts: &mut WaypointsCounts,
) -> Result<(), WaypointsCompileError> {
    let mut csv = CsvStream::new(&mut reader, "FIX_BASE.csv")?;
    let col_id = csv.require_col("FIX_ID")?;
    let col_lat = csv.require_col("LAT_DECIMAL")?;
    let col_lon = csv.require_col("LONG_DECIMAL")?;
    let col_use = csv.require_col("FIX_USE_CODE")?;
    let col_compulsory = csv.require_col("COMPULSORY")?;
    let col_artcc_low = csv.require_col("ARTCC_ID_LOW")?;
    let col_artcc_high = csv.require_col("ARTCC_ID_HIGH")?;
    let col_state = csv.require_col("STATE_CODE")?;

    while csv.next_row(&mut reader)? {
        let ident_upper = upper_stripped(csv.col(col_id));
        let Some(ident) = encode_ident(&ident_upper) else {
            continue;
        };
        let Some((lat, lon, lat_e6, lon_e6)) = parse_lat_lon(csv.col(col_lat), csv.col(col_lon))
        else {
            continue;
        };
        let (kind, flags) = classify_fix(csv.col(col_use), &ident_upper, csv.col(col_compulsory));
        // The low-altitude ARTCC wins whenever its field is non-empty, even if only blank:
        // the reference tests the raw field before stripping it.
        let low = csv.col(col_artcc_low);
        let artcc = upper_stripped(if low.is_empty() {
            csv.col(col_artcc_high)
        } else {
            low
        });
        let detail = if artcc.is_empty() {
            "Published Fix".to_owned()
        } else {
            format!("{artcc} Center")
        };
        bounds.observe(lat, lon);
        out.push(WaypointRecord {
            ident,
            kind,
            state: encode_state(csv.col(col_state)),
            lat_e6,
            lon_e6,
            detail: ascii_clean(&detail, 40),
            flags,
            aux0: AUX_NONE,
            aux1: 0,
        });
        counts.fixes = counts.fixes.saturating_add(1);
    }
    Ok(())
}
