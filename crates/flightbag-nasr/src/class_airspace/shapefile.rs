//! ZIP and shapefile records for FAA Class Airspace.
use super::*;

pub(super) fn read_zip_entry<R: Read + Seek>(
    archive: &mut zip::ZipArchive<R>,
    entry_name: &str,
) -> Result<Vec<u8>, NasrCompileError> {
    let mut entry = archive
        .by_name(entry_name)
        .map_err(|source| NasrCompileError::Zip {
            context: entry_name.to_owned(),
            source,
        })?;
    let cap = usize::try_from(entry.size()).unwrap_or(0);
    let mut buf = Vec::with_capacity(cap);
    entry
        .read_to_end(&mut buf)
        .map_err(|err| NasrCompileError::Shapefile(format!("reading {entry_name}: {err}")))?;
    Ok(buf)
}

pub(super) fn parse_dbf_header(
    dbf: &[u8],
) -> Result<(usize, usize, usize, Vec<DbfField>), NasrCompileError> {
    let num_records = read_u32_le(dbf, 4)
        .ok_or_else(|| NasrCompileError::Shapefile("DBF header too short".to_owned()))?
        as usize;
    let header_len = usize::from(
        read_u16_le(dbf, 8)
            .ok_or_else(|| NasrCompileError::Shapefile("DBF header_len missing".to_owned()))?,
    );
    let record_len = usize::from(
        read_u16_le(dbf, 10)
            .ok_or_else(|| NasrCompileError::Shapefile("DBF record_len missing".to_owned()))?,
    );
    let mut fields = Vec::new();
    let mut pos: usize = 32;
    while pos.saturating_add(32) <= header_len {
        if dbf.get(pos).copied() == Some(0x0D) {
            break;
        }
        let Some(name_slice) = dbf.get(pos..pos + 11) else {
            break;
        };
        let end = name_slice
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(name_slice.len());
        let name = name_slice
            .get(..end)
            .map(|s| String::from_utf8_lossy(s).trim().to_ascii_uppercase())
            .unwrap_or_default();
        let len = usize::from(dbf.get(pos + 16).copied().unwrap_or(0));
        fields.push(DbfField { name, len });
        pos = pos.saturating_add(32);
    }
    Ok((num_records, header_len, record_len, fields))
}

pub(super) fn parse_dbf_row<'a>(rec: &'a [u8], fields: &[DbfField]) -> BTreeMap<String, &'a str> {
    let mut out = BTreeMap::new();
    let mut offset: usize = 1;
    for field in fields {
        let next = offset.saturating_add(field.len);
        if let Some(raw_bytes) = rec.get(offset..next)
            && let Ok(s) = std::str::from_utf8(raw_bytes)
        {
            out.insert(field.name.clone(), s.trim());
        }
        offset = next;
    }
    out
}

pub(super) fn attr_str<'a>(map: &'a BTreeMap<String, &'a str>, key: &str) -> &'a str {
    map.get(key).copied().unwrap_or("")
}

pub(super) fn non_empty(raw: &str) -> Option<String> {
    let t = raw.trim();
    if t.is_empty() {
        None
    } else {
        Some(t.to_owned())
    }
}

type ShpPolygonRecord = (GeoBbox, Vec<Vec<[f64; 2]>>);

pub(super) fn read_shp_polygon(
    shx: &[u8],
    shp: &[u8],
    record_idx: usize,
) -> Result<Option<ShpPolygonRecord>, NasrCompileError> {
    let shx_off = 100_usize.saturating_add(record_idx.saturating_mul(8));
    let offset_words = read_u32_be(shx, shx_off)
        .ok_or_else(|| NasrCompileError::Shapefile(format!("SHX index {record_idx} missing")))?;
    let content_off = (offset_words as usize).saturating_mul(2).saturating_add(8);
    let shape_type = read_u32_le(shp, content_off)
        .ok_or_else(|| NasrCompileError::Shapefile(format!("SHP record {record_idx} truncated")))?;
    if shape_type == 0 {
        return Ok(None);
    }
    // ESRI Polygon (5), PolygonZ (15), PolygonM (25) all share the identical 2D header & XY layout.
    if !matches!(shape_type, 5 | 15 | 25) {
        return Err(NasrCompileError::Shapefile(format!(
            "unexpected ESRI shape_type {shape_type} at record {record_idx}"
        )));
    }
    let min_lon = read_f64_le(shp, content_off + 4).unwrap_or(0.0);
    let min_lat = read_f64_le(shp, content_off + 12).unwrap_or(0.0);
    let max_lon = read_f64_le(shp, content_off + 20).unwrap_or(0.0);
    let max_lat = read_f64_le(shp, content_off + 28).unwrap_or(0.0);
    let num_parts = read_u32_le(shp, content_off + 36).unwrap_or(0) as usize;
    let num_points = read_u32_le(shp, content_off + 40).unwrap_or(0) as usize;
    if num_parts == 0 || num_points < 3 {
        return Ok(None);
    }

    let parts_off = content_off + 44;
    let mut part_starts = Vec::with_capacity(num_parts + 1);
    for p_idx in 0..num_parts {
        let start = read_u32_le(shp, parts_off + p_idx * 4).ok_or_else(|| {
            NasrCompileError::Shapefile(format!("SHP parts table truncated at {record_idx}"))
        })? as usize;
        part_starts.push(start);
    }
    part_starts.push(num_points);

    let pts_off = parts_off.saturating_add(num_parts.saturating_mul(4));
    let mut rings = Vec::with_capacity(num_parts);
    for window in part_starts.windows(2) {
        let Some(&start) = window.first() else {
            continue;
        };
        let Some(&end) = window.get(1) else {
            continue;
        };
        if end <= start {
            continue;
        }
        let mut ring = Vec::with_capacity(end.saturating_sub(start));
        for pt_idx in start..end {
            let xy_off = pts_off.saturating_add(pt_idx.saturating_mul(16));
            let Some(lon) = read_f64_le(shp, xy_off) else {
                return Err(NasrCompileError::Shapefile(format!(
                    "SHP point {pt_idx} truncated at record {record_idx}"
                )));
            };
            let Some(lat) = read_f64_le(shp, xy_off + 8) else {
                return Err(NasrCompileError::Shapefile(format!(
                    "SHP point {pt_idx} truncated at record {record_idx}"
                )));
            };
            ring.push([lon, lat]);
        }
        rings.push(ring);
    }

    Ok(Some((
        GeoBbox {
            min_lon,
            min_lat,
            max_lon,
            max_lat,
        },
        rings,
    )))
}

fn read_u16_le(buf: &[u8], offset: usize) -> Option<u16> {
    let bytes: [u8; 2] = buf.get(offset..offset + 2)?.try_into().ok()?;
    Some(u16::from_le_bytes(bytes))
}

fn read_u32_le(buf: &[u8], offset: usize) -> Option<u32> {
    let bytes: [u8; 4] = buf.get(offset..offset + 4)?.try_into().ok()?;
    Some(u32::from_le_bytes(bytes))
}

fn read_u32_be(buf: &[u8], offset: usize) -> Option<u32> {
    let bytes: [u8; 4] = buf.get(offset..offset + 4)?.try_into().ok()?;
    Some(u32::from_be_bytes(bytes))
}

fn read_f64_le(buf: &[u8], offset: usize) -> Option<f64> {
    let bytes: [u8; 8] = buf.get(offset..offset + 8)?.try_into().ok()?;
    Some(f64::from_le_bytes(bytes))
}
