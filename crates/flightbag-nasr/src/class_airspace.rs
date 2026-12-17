//! Pure-Rust reader and 3D shelf normalizer for `Additional_Data/Shape_Files/Class_Airspace.{shp,shx,dbf}`.

mod precedence;
mod shapefile;
#[cfg(test)]
mod tests;

use precedence::{apply_regulatory_precedence, normalize_complex_shelves};
use shapefile::{
    attr_str, non_empty, parse_dbf_header, parse_dbf_row, read_shp_polygon, read_zip_entry,
};
use std::collections::BTreeMap;
use std::io::{Read, Seek};

use flightbag_core::{
    AirspaceClassification, AirspacePolygon, AirspaceVolume, AltitudeDatum,
    ControlledAirspaceClass, ControlledLocalType, LimitSource, VerticalLimit,
};

use crate::boolean2d::{
    intersect_polygons, normalize_raw_rings, polygons_area_deg2, polygons_bbox, subtract_polygons,
    union_polygons,
};
use crate::{GeoBbox, NasrCompileError, canonical_airspace_key};

const DBF_ENTRY: &str = "Additional_Data/Shape_Files/Class_Airspace.dbf";
const SHX_ENTRY: &str = "Additional_Data/Shape_Files/Class_Airspace.shx";
const SHP_ENTRY: &str = "Additional_Data/Shape_Files/Class_Airspace.shp";

#[derive(Clone, Debug)]
struct DbfField {
    name: String,
    len: usize,
}

#[derive(Clone, Debug)]
struct RawClassShelf {
    ident: String,
    name: String,
    sector: Option<String>,
    class: ControlledAirspaceClass,
    local_type: ControlledLocalType,
    lower: VerticalLimit,
    upper: VerticalLimit,
    hours: Option<String>,
    comm_name: Option<String>,
    exclusion: bool,
    polygons: Vec<AirspacePolygon>,
}

/// Compiles `Class B, C, D, E` 3D airspace shelves from an open NASR `ZipArchive`.
///
/// # Errors
///
/// Returns [`NasrCompileError`] if `Class_Airspace.{dbf,shx,shp}` cannot be decoded.
pub fn compile_class_airspace<R: Read + Seek>(
    archive: &mut zip::ZipArchive<R>,
    bbox_filter: Option<GeoBbox>,
) -> Result<Vec<AirspaceVolume>, NasrCompileError> {
    let dbf = read_zip_entry(archive, DBF_ENTRY)?;
    let shx = read_zip_entry(archive, SHX_ENTRY)?;
    let shp = read_zip_entry(archive, SHP_ENTRY)?;

    let (num_records, header_len, record_len, fields) = parse_dbf_header(&dbf)?;
    let mut raw_shelves = Vec::with_capacity(num_records);

    for idx in 0..num_records {
        let rec_start = header_len.saturating_add(idx.saturating_mul(record_len));
        let rec_end = rec_start.saturating_add(record_len);
        let Some(rec) = dbf.get(rec_start..rec_end) else {
            return Err(NasrCompileError::Shapefile(format!(
                "DBF record {idx} out of bounds"
            )));
        };
        if rec.first().copied() == Some(b'*') {
            continue;
        }
        let attrs = parse_dbf_row(rec, &fields);
        let Some((class, local_type)) =
            classify_row(attr_str(&attrs, "CLASS"), attr_str(&attrs, "LOCAL_TYPE"))
        else {
            continue;
        };

        let Some((shape_bbox, raw_rings)) = read_shp_polygon(&shx, &shp, idx)? else {
            continue;
        };
        if let Some(filter) = bbox_filter
            && !filter.intersects(shape_bbox)
        {
            continue;
        }

        if let Some(shelf) = read_shelf(&attrs, class, local_type, &raw_rings, idx)? {
            raw_shelves.push(shelf);
        }
    }
    Ok(normalize_volumes(raw_shelves, bbox_filter))
}

fn read_shelf(
    attrs: &BTreeMap<String, &str>,
    class: ControlledAirspaceClass,
    local_type: ControlledLocalType,
    raw_rings: &[Vec<[f64; 2]>],
    idx: usize,
) -> Result<Option<RawClassShelf>, NasrCompileError> {
    let lower = parse_lower_limit(
        attr_str(attrs, "LOWER_VAL"),
        attr_str(attrs, "LOWER_UOM"),
        attr_str(attrs, "LOWER_CODE"),
        attr_str(attrs, "LOWER_DESC"),
    )
    .ok_or_else(|| {
        NasrCompileError::Shapefile(format!("invalid lower limit at DBF record {idx}"))
    })?;
    let upper = parse_upper_limit(
        local_type,
        lower,
        attr_str(attrs, "UPPER_VAL"),
        attr_str(attrs, "UPPER_UOM"),
        attr_str(attrs, "UPPER_CODE"),
        attr_str(attrs, "UPPER_DESC"),
    )
    .ok_or_else(|| {
        NasrCompileError::Shapefile(format!("invalid upper limit at DBF record {idx}"))
    })?;
    if upper.value_ft <= lower.value_ft && upper.datum == lower.datum {
        return Ok(None);
    }

    let polygons = normalize_raw_rings(raw_rings);
    if polygons.is_empty() {
        return Ok(None);
    }

    let ident = attr_str(attrs, "IDENT").to_owned();
    let name = non_empty(attr_str(attrs, "NAME")).unwrap_or_else(|| {
        if ident.is_empty() {
            format!("CLASS {}", class.code())
        } else {
            format!("{ident} CLASS {}", class.code())
        }
    });
    let sector = non_empty(attr_str(attrs, "SECTOR"));
    let hours = match (
        non_empty(attr_str(attrs, "WKHR_CODE")),
        non_empty(attr_str(attrs, "WKHR_RMK")),
    ) {
        (Some(code), Some(rmk)) if rmk != code => Some(format!("{code} ({rmk})")),
        (Some(code), _) => Some(code),
        (None, Some(rmk)) => Some(rmk),
        (None, None) => None,
    };
    let comm_name = non_empty(attr_str(attrs, "COMM_NAME"));
    let exclusion = attr_str(attrs, "EXCLUSION") == "1";

    Ok(Some(RawClassShelf {
        ident,
        name,
        sector,
        class,
        local_type,
        lower,
        upper,
        hours,
        comm_name,
        exclusion,
        polygons,
    }))
}

fn normalize_volumes(
    raw_shelves: Vec<RawClassShelf>,
    bbox_filter: Option<GeoBbox>,
) -> Vec<AirspaceVolume> {
    let normalized = apply_regulatory_precedence(normalize_complex_shelves(raw_shelves));
    let mut out = Vec::with_capacity(normalized.len());
    for shelf in normalized {
        if let Some(filter) = bbox_filter {
            let Some(pb) = polygons_bbox(&shelf.polygons) else {
                continue;
            };
            if !filter.intersects(pb) {
                continue;
            }
        }
        let display_ident = if shelf.ident.is_empty() {
            shelf.name.clone()
        } else {
            shelf.ident.clone()
        };
        let key_seed = if shelf.ident.is_empty() {
            shelf.name.clone()
        } else {
            format!("{} {}", shelf.ident, shelf.class.code())
        };
        let airspace_key = canonical_airspace_key(&key_seed, shelf.class.code());
        out.push(AirspaceVolume {
            airspace_key,
            ident: display_ident,
            name: shelf.name,
            sector: shelf.sector,
            classification: AirspaceClassification::Controlled {
                class: shelf.class,
                local_type: shelf.local_type,
            },
            lower: shelf.lower,
            upper: shelf.upper,
            hours_of_use: shelf.hours,
            controlling_agency: shelf.comm_name,
            polygons: shelf.polygons,
        });
    }

    out
}

fn classify_row(
    class_raw: &str,
    local_raw: &str,
) -> Option<(ControlledAirspaceClass, ControlledLocalType)> {
    match class_raw {
        "B" => Some((ControlledAirspaceClass::ClassB, ControlledLocalType::ClassB)),
        "C" => Some((ControlledAirspaceClass::ClassC, ControlledLocalType::ClassC)),
        "D" => Some((ControlledAirspaceClass::ClassD, ControlledLocalType::ClassD)),
        "E" => {
            let lt = match local_raw {
                "CLASS_E2" => ControlledLocalType::ClassE2Surface,
                "CLASS_E3" => ControlledLocalType::ClassE3Extension,
                "CLASS_E4" => ControlledLocalType::ClassE4Extension,
                "CLASS_E5" => ControlledLocalType::ClassE5Transition,
                "CLASS_E6" => ControlledLocalType::ClassE6Enroute,
                _ => ControlledLocalType::ClassEOther,
            };
            Some((ControlledAirspaceClass::ClassE, lt))
        }
        _ => None,
    }
}

fn parse_lower_limit(val: &str, uom: &str, code: &str, desc: &str) -> Option<VerticalLimit> {
    let exclusive = matches!(desc, "ANI" | "ABV");
    if matches!(val, "GND" | "SFC") {
        return Some(VerticalLimit::SURFACE.with_exclusive(exclusive));
    }
    Some(numeric_limit(val, uom, code)?.with_exclusive(exclusive))
}

fn parse_upper_limit(
    local_type: ControlledLocalType,
    lower: VerticalLimit,
    val: &str,
    uom: &str,
    code: &str,
    desc: &str,
) -> Option<VerticalLimit> {
    if matches!(val, "-9999" | "UNL" | "UNLTD" | "UNLIMITED") || matches!(code, "UNL" | "UNLTD") {
        return Some(VerticalLimit::unlimited(60_000));
    }
    if val == "-9998" || desc == "AA" {
        // These planes support chart step geometry only. The DBF does not
        // publish a numeric ceiling and an AA designation does not mean UNL.
        let step = if matches!(
            local_type,
            ControlledLocalType::ClassE2Surface
                | ControlledLocalType::ClassE3Extension
                | ControlledLocalType::ClassE4Extension
        ) && lower.value_ft == 0
        {
            VerticalLimit::agl_ft(700)
        } else {
            VerticalLimit::msl_ft(18_000)
        };
        let source = if desc == "AA" {
            LimitSource::AndAbove
        } else {
            LimitSource::Unspecified
        };
        return Some(step.with_source(source));
    }
    Some(numeric_limit(val, uom, code)?.with_exclusive(matches!(desc, "TNI" | "TBNI" | "BLW")))
}

fn numeric_limit(val: &str, uom: &str, code: &str) -> Option<VerticalLimit> {
    let number = val.trim().parse::<f64>().ok()?;
    if !(f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&number) {
        return None;
    }
    let value = number.round() as i32;
    match (uom, code) {
        ("FL", _) | (_, "STD") => Some(VerticalLimit::flight_level(u16::try_from(value).ok()?)),
        ("FT", "SFC" | "AGL") if value >= 0 => Some(VerticalLimit::agl_ft(value)),
        ("FT", "MSL") => Some(VerticalLimit::msl_ft(value)),
        _ => None,
    }
}
