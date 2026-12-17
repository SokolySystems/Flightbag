//! Pure-Rust AIXM 5.0 Special Use Airspace (`SUA`) compiler for
//! `Additional_Data/AIXM/SAA-AIXM_5_Schema/SaaSubscriberFile.zip` (`Saa_Sub_File.zip/*.xml`).
//!
//! The compiler supports the following geometry and references.
//! - All 6 FAA SUA categories (`PA` -> `P`, `RA` -> `R`, `WA` -> `W`, `MOA` -> `MOA`, `AA` -> `A`, `NSA` -> `NSA`).
//! - OGC `CRS84` (`lon lat`) `<LinearRing>`, `<LineStringSegment>`, `<CircleByCenterPoint>`, and
//!   `<ArcByCenterPoint>` geodesic sampling.
//! - Intra-document `<AirspaceVolumeDependency>` (`xlink:href="#Airspace2"`) resolution.
//! - Sequential 3D slab boolean CSG (`BASE`, `UNION`, `SUBTR` ordered by `<operationSequence>`).

use std::collections::BTreeMap;
use std::io::{Cursor, Read, Seek};

use flightbag_core::{
    AirspaceClassification, AirspacePolygon, AirspaceVolume, AltitudeDatum, SuaKind, VerticalLimit,
};
use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};

use crate::boolean2d::{
    intersect_polygons, normalize_raw_rings, polygons_bbox, subtract_polygons, union_polygons,
};
use crate::{GeoBbox, NasrCompileError, canonical_airspace_key};

const OUTER_SAA_ZIP: &str = "Additional_Data/AIXM/SAA-AIXM_5_Schema/SaaSubscriberFile.zip";
const INNER_SAA_ZIP: &str = "Saa_Sub_File.zip";
mod document;
mod geometry;
mod limits;
mod slabs;
#[cfg(test)]
mod tests;

use document::parse_sua_xml;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum GeomOp {
    #[default]
    Base,
    Union,
    Subtr,
}

#[derive(Clone, Debug)]
struct RawVolumeComponent {
    seq: i32,
    op: GeomOp,
    lower: VerticalLimit,
    upper: VerticalLimit,
    polygons: Vec<AirspacePolygon>,
    contributor_id: Option<String>,
}

#[derive(Clone, Debug)]
struct ParsedDocAirspace {
    gml_id: String,
    designator: String,
    name: String,
    sua_kind: Option<SuaKind>,
    components: Vec<RawVolumeComponent>,
    description: String,
}

#[derive(Clone, Debug)]
struct Slab3d {
    polygons: Vec<AirspacePolygon>,
    lower: VerticalLimit,
    upper: VerticalLimit,
}

/// Compiles all FAA Special Use Airspace (`P, R, W, MOA, A, NSA`) 3D volumes from `archive`.
///
/// # Errors
///
/// Returns [`NasrCompileError`] if the nested SAA ZIP containers or XML payloads fail to parse.
pub fn compile_sua_airspace<R: Read + Seek>(
    archive: &mut zip::ZipArchive<R>,
    bbox_filter: Option<GeoBbox>,
) -> Result<Vec<AirspaceVolume>, NasrCompileError> {
    let mut outer = nested_archive(archive, OUTER_SAA_ZIP)?;
    let mut inner_zip = nested_archive(&mut outer, INNER_SAA_ZIP)?;
    let mut xml_names: Vec<String> = (0..inner_zip.len())
        .filter_map(|idx| {
            inner_zip
                .by_index(idx)
                .ok()?
                .name()
                .ok()
                .map(|name| name.into_owned())
        })
        .filter(|name| name.ends_with(".xml"))
        .collect();
    xml_names.sort();

    let mut out = Vec::with_capacity(xml_names.len());
    for entry_name in xml_names {
        let mut xml_str = String::new();
        {
            let mut file =
                inner_zip
                    .by_name(&entry_name)
                    .map_err(|source| NasrCompileError::Zip {
                        context: entry_name.clone(),
                        source,
                    })?;
            file.read_to_string(&mut xml_str)
                .map_err(|err| NasrCompileError::Xml {
                    entry: entry_name.clone(),
                    reason: err.to_string(),
                })?;
        }
        let parsed = parse_sua_xml(&entry_name, &xml_str, bbox_filter)?;
        out.extend(parsed);
    }

    Ok(out)
}

fn nested_archive<R: Read + Seek>(
    archive: &mut zip::ZipArchive<R>,
    name: &str,
) -> Result<zip::ZipArchive<Cursor<Vec<u8>>>, NasrCompileError> {
    let zip_error = |source| NasrCompileError::Zip {
        context: name.to_owned(),
        source,
    };
    let mut entry = archive.by_name(name).map_err(zip_error)?;
    let mut bytes = Vec::with_capacity(usize::try_from(entry.size()).unwrap_or(0));
    entry
        .read_to_end(&mut bytes)
        .map_err(|err| NasrCompileError::Xml {
            entry: name.to_owned(),
            reason: err.to_string(),
        })?;
    zip::ZipArchive::new(Cursor::new(bytes)).map_err(zip_error)
}

fn preferred_sua_ident(designator: &str, name: &str, kind: SuaKind) -> String {
    let first_tok = name.split_whitespace().next().unwrap_or("");
    if matches!(
        kind,
        SuaKind::Prohibited | SuaKind::Restricted | SuaKind::Warning | SuaKind::Alert
    ) && first_tok.contains('-')
    {
        return first_tok.trim_end_matches(',').to_owned();
    }
    if !name.is_empty() && matches!(kind, SuaKind::Moa | SuaKind::NationalSecurityArea) {
        let before_comma = name.split(',').next().unwrap_or(name).trim();
        if !before_comma.is_empty() {
            return before_comma.to_owned();
        }
    }
    if !designator.is_empty() {
        designator.to_owned()
    } else {
        name.to_owned()
    }
}
