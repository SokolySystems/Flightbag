//! Reads a complete 28-day FAA NASR `.zip` subscription archive (`CSV_Data/*_CSV.zip`)
//! into [`AirportRecord`]s including lighting, VGSI, and `APT_RMK.csv` PCL remarks.

use std::fs::File;
use std::io::{Cursor, Read};
use std::path::Path;

use flightbag_core::AirportRecord;

use super::AirportsCompileError;
use super::faa_nasr::{FaaNasrCsv, parse_faa_nasr};
use crate::waypoints::WaypointsCompileError;

/// Compiles all kept public and towered military US airports from an FAA NASR
/// 28-day subscription `.zip` archive (`CSV_Data/*_CSV.zip`).
///
/// # Errors
///
/// Returns [`AirportsCompileError`] if the archive or its required CSV tables
/// (`APT_BASE.csv`, `APT_RWY.csv`, `APT_RWY_END.csv`, `APT_RMK.csv`, `FRQ.csv`)
/// cannot be read or parsed.
pub fn parse_faa_nasr_zip(
    nasr_zip_path: &Path,
) -> Result<Vec<AirportRecord>, AirportsCompileError> {
    let file = File::open(nasr_zip_path).map_err(|source| WaypointsCompileError::Io {
        path: nasr_zip_path.to_path_buf(),
        source,
    })?;
    let mut outer = zip::ZipArchive::new(file).map_err(|err| WaypointsCompileError::Zip {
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
    let inner_bytes = read_zip_bytes(&mut outer, &csv_zip_name)?;
    let mut inner = zip::ZipArchive::new(Cursor::new(inner_bytes)).map_err(|err| {
        WaypointsCompileError::Zip {
            context: csv_zip_name,
            reason: err.to_string(),
        }
    })?;
    let apt_base = read_zip_utf8(&mut inner, "APT_BASE.csv")?;
    let apt_rwy = read_zip_utf8(&mut inner, "APT_RWY.csv")?;
    let apt_rwy_end = read_zip_utf8(&mut inner, "APT_RWY_END.csv")?;
    let apt_rmk = read_zip_utf8(&mut inner, "APT_RMK.csv").ok();
    let frq = read_zip_utf8(&mut inner, "FRQ.csv").ok();
    parse_faa_nasr(&FaaNasrCsv {
        apt_base: &apt_base,
        apt_rwy: &apt_rwy,
        apt_rwy_end: &apt_rwy_end,
        apt_rmk: apt_rmk.as_deref(),
        frq: frq.as_deref(),
    })
}

fn read_zip_bytes<R: Read + std::io::Seek>(
    archive: &mut zip::ZipArchive<R>,
    name: &str,
) -> Result<Vec<u8>, WaypointsCompileError> {
    let mut entry = archive
        .by_name(name)
        .map_err(|err| WaypointsCompileError::Zip {
            context: name.to_owned(),
            reason: err.to_string(),
        })?;
    let mut buf = Vec::with_capacity(usize::try_from(entry.size()).unwrap_or(0));
    entry
        .read_to_end(&mut buf)
        .map_err(|err| WaypointsCompileError::Zip {
            context: name.to_owned(),
            reason: err.to_string(),
        })?;
    Ok(buf)
}

fn read_zip_utf8<R: Read + std::io::Seek>(
    archive: &mut zip::ZipArchive<R>,
    name: &str,
) -> Result<String, WaypointsCompileError> {
    let bytes = read_zip_bytes(archive, name)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}
