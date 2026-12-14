//! The complete FAA `d-TPP` edition split along the FAA's own volumes (`NE-1`, `SC-2`, …).
//!
//! `d-TPP_Metafile.xml` assigns every city to a volume (`<city_name volume="NE-2">`) inside a
//! state (`<state_code ID="NJ">`). Every terminal plate (`APD`, `IAP`, `DP`, `ODP`, `SID`,
//! `STAR`) of a volume's airports is packed into one `FBDTPP01` file, `dtpp-<slug>.bin`, with
//! the same catalog rows as the sample pack. A volume larger than the pack limit is split by
//! airport into `<id>A`, `<id>B`, …
//!
//! Records are ordered explicitly and blobs follow first use, so the same metafile and plates
//! always give the same bytes.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::BufReader;
use std::path::Path;

use quick_xml::Reader;
use quick_xml::events::Event;

use super::{DtppCompileError, ParsedDtppRecord, attr_value, local_name};

mod coverage;
mod pack;

pub use coverage::{AirportPositions, COVERAGE_PAD_DEG, VolumeCoverage, volume_coverage};
pub use pack::{
    DtppPdfSource, DtppVolumeEdition, PdfFallback, PublishedDtppVolumeManifest,
    write_dtpp_volume_packs, write_fbdtpp01,
};

/// Manifest authority of a per-volume pack.
pub const DTPP_VOLUME_AUTHORITY: &str = "faa_dtpp_volume";

/// Largest pack written before a volume is split; Release assets must stay under 2 GiB.
pub const DEFAULT_MAX_VOLUME_PACK_BYTES: u64 = 1_500_000_000;

/// Start of every per-volume manifest filename (`dtpp_volume.<slug>.json`).
pub const DTPP_VOLUME_MANIFEST_PREFIX: &str = "dtpp_volume.";

/// Catalog bytes reserved per record when deciding a split, above the plates themselves.
const CATALOG_BYTES_PER_RECORD: u64 = 512;

/// One plate of a volume, with the state its airport lies in.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct DtppVolumeRecord {
    /// The plate.
    pub record: ParsedDtppRecord,
    /// Two-letter state or territory code of the airport (`"NJ"`, `"GU"`); see
    /// [`airport_state`].
    pub state: String,
}

/// Every plate of one FAA volume (or of one part of a split volume).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DtppVolume {
    /// Volume identifier (`"NE-2"`, or `"NE-2A"` for a part).
    pub id: String,
    /// Plates ordered by airport, chart code, chart name and PDF name.
    pub records: Vec<DtppVolumeRecord>,
}

impl DtppVolume {
    /// Lowercase identifier used in filenames (`"ne-2"`).
    pub fn slug(&self) -> String {
        self.id.to_ascii_lowercase()
    }

    /// Pack filename (`"dtpp-ne-2.bin"`).
    pub fn file_name(&self) -> String {
        format!("dtpp-{}.bin", self.slug())
    }

    /// Human label (`"Northeast 2"`).
    pub fn title(&self) -> String {
        volume_title(&self.id)
    }

    /// Sorted, distinct state codes of the volume's airports.
    pub fn states(&self) -> Vec<String> {
        let set: BTreeSet<&str> = self
            .records
            .iter()
            .map(|r| r.state.as_str())
            .filter(|state| !state.is_empty())
            .collect();
        set.into_iter().map(str::to_owned).collect()
    }
}

/// Expands an FAA volume identifier into a label: `"NE-1"` → `"Northeast 1"`. An unknown
/// region is returned as given, so a new FAA region never stops a build.
pub fn volume_title(id: &str) -> String {
    let (region, number) = id.split_once('-').unwrap_or((id, ""));
    let name = match region {
        "AK" => "Alaska",
        "EC" => "East Central",
        "NC" => "North Central",
        "NE" => "Northeast",
        "NW" => "Northwest",
        "PC" => "Pacific",
        "SC" => "South Central",
        "SE" => "Southeast",
        "SW" => "Southwest",
        _ => return id.to_owned(),
    };
    if number.is_empty() {
        name.to_owned()
    } else {
        format!("{name} {number}")
    }
}

/// Parses every terminal plate of `d-TPP_Metafile.xml` grouped by FAA volume, volumes ordered
/// by identifier. `STR` rows are STARs and are emitted as `"STAR"`; deleted rows
/// (`useraction` `D`) are skipped.
///
/// # Errors
///
/// Returns [`DtppCompileError`] on XML errors, a cycle mismatch, or a plate whose city names
/// no usable volume.
pub fn parse_dtpp_volumes(
    xml_path: &Path,
    expected_airac_code: &str,
) -> Result<Vec<DtppVolume>, DtppCompileError> {
    let file = File::open(xml_path).map_err(|source| DtppCompileError::Io {
        path: xml_path.to_path_buf(),
        source,
    })?;
    let mut reader = Reader::from_reader(BufReader::new(file));
    reader.config_mut().trim_text(false);
    let mut buf = Vec::with_capacity(4096);
    let mut walk = Walk::default();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) => break,
            Ok(Event::Start(e)) => {
                let tag = local_name(e.name().as_ref());
                walk.start(&tag, |name| attr_value(&e, name), expected_airac_code)?;
            }
            Ok(Event::Text(t)) => walk.text(t.as_ref()),
            Ok(Event::GeneralRef(g)) => walk.text(match g.as_ref() {
                "amp" => "&",
                "lt" => "<",
                "gt" => ">",
                "quot" => "\"",
                "apos" => "'",
                _ => "",
            }),
            Ok(Event::End(e)) => walk.end(&local_name(e.name().as_ref()))?,
            Err(err) => return Err(DtppCompileError::Xml(err.to_string())),
            _ => {}
        }
        buf.clear();
    }
    if !walk.saw_root {
        return Err(DtppCompileError::Xml(
            "missing <digital_tpp cycle=\"...\"> root element".to_owned(),
        ));
    }
    Ok(walk
        .volumes
        .into_iter()
        .map(|(id, mut records)| {
            records.sort();
            records.dedup();
            DtppVolume { id, records }
        })
        .collect())
}

/// Splits `volume` by airport into parts whose plates (each counted once per part, as packed)
/// plus catalog fit in `max_bytes`; a volume that fits is returned whole. `size_of` gives the
/// byte length of a PDF.
///
/// # Errors
///
/// Returns [`DtppCompileError::Encode`] if one airport alone exceeds `max_bytes`, a PDF has no
/// known size, or more than 26 parts would be needed.
pub fn split_volume(
    volume: DtppVolume,
    size_of: impl Fn(&str) -> Option<u64>,
    max_bytes: u64,
) -> Result<Vec<DtppVolume>, DtppCompileError> {
    let sized = |name: &str| {
        size_of(name)
            .ok_or_else(|| DtppCompileError::Encode(format!("no size known for PDF {name}")))
    };
    let mut groups: Vec<Vec<DtppVolumeRecord>> = Vec::new();
    for rec in volume.records {
        match groups.last_mut() {
            Some(group)
                if group
                    .last()
                    .is_some_and(|r| r.record.airport_ident == rec.record.airport_ident) =>
            {
                group.push(rec);
            }
            _ => groups.push(vec![rec]),
        }
    }

    let mut parts: Vec<(BTreeSet<String>, u64, Vec<DtppVolumeRecord>)> = Vec::new();
    for group in groups {
        let mut fits = false;
        if let Some((names, bytes, _)) = parts.last() {
            let added = added_bytes(&group, names, &sized)?;
            fits = bytes.saturating_add(added) <= max_bytes;
        }
        if !fits {
            parts.push((BTreeSet::new(), 0, Vec::new()));
        }
        let Some((names, bytes, records)) = parts.last_mut() else {
            continue;
        };
        let added = added_bytes(&group, names, &sized)?;
        *bytes = bytes.saturating_add(added);
        if *bytes > max_bytes {
            let airport = group.first().map(|r| r.record.airport_ident.clone());
            return Err(DtppCompileError::Encode(format!(
                "volume {}: airport {} alone needs {} bytes, more than the {max_bytes}-byte pack limit",
                volume.id,
                airport.unwrap_or_default(),
                *bytes
            )));
        }
        names.extend(group.iter().map(|r| r.record.pdf_name.clone()));
        records.extend(group);
    }

    if parts.len() <= 1 {
        let records = parts.pop().map(|(_, _, r)| r).unwrap_or_default();
        return Ok(vec![DtppVolume {
            id: volume.id,
            records,
        }]);
    }
    if parts.len() > 26 {
        return Err(DtppCompileError::Encode(format!(
            "volume {} needs {} parts; at most 26 are named",
            volume.id,
            parts.len()
        )));
    }
    Ok(parts
        .into_iter()
        .zip('A'..='Z')
        .map(|((_, _, records), letter)| DtppVolume {
            id: format!("{}{letter}", volume.id),
            records,
        })
        .collect())
}

fn added_bytes(
    group: &[DtppVolumeRecord],
    present: &BTreeSet<String>,
    sized: &impl Fn(&str) -> Result<u64, DtppCompileError>,
) -> Result<u64, DtppCompileError> {
    let mut seen = BTreeSet::new();
    let mut total: u64 = 0;
    for rec in group {
        total = total.saturating_add(CATALOG_BYTES_PER_RECORD);
        let name = rec.record.pdf_name.as_str();
        if !present.contains(name) && seen.insert(name) {
            total = total.saturating_add(sized(name)?);
        }
    }
    Ok(total)
}

/// The state or territory code of an airport in metafile state `state` and city `city`. The
/// metafile files every Pacific territory under the placeholder `XX` ("PACIFIC TERRITORIES") and
/// names the territory after the city (`"TAMUNING,GU"`); that suffix is used instead, with the
/// FAA's `QM` (Midway) and `QW` (Wake) given as `UM`, their ISO 3166 code. Anything else stays as
/// filed, and an `XX` city without a usable suffix gives an empty code, which lists no state.
pub fn airport_state(state: &str, city: &str) -> String {
    if state != "XX" {
        return state.to_owned();
    }
    let suffix = city.rsplit_once(',').map_or("", |(_, code)| code.trim());
    match suffix {
        "QM" | "QW" => "UM".to_owned(),
        code if code.len() == 2 && code.bytes().all(|b| b.is_ascii_uppercase()) => code.to_owned(),
        _ => String::new(),
    }
}

/// Accepts identifiers that are safe in a filename: `A-Z`, `0-9` and `-`.
fn valid_volume_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 16
        && id
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'-')
}

/// Parser state of one pass over the metafile.
#[derive(Default)]
struct Walk {
    saw_root: bool,
    state: String,
    city: String,
    volume: String,
    airport: Option<(String, String, String)>,
    record: Option<Scratch>,
    field: Option<String>,
    volumes: BTreeMap<String, Vec<DtppVolumeRecord>>,
}

impl Walk {
    fn start(
        &mut self,
        tag: &str,
        attr: impl Fn(&str) -> Option<String>,
        expected_airac_code: &str,
    ) -> Result<(), DtppCompileError> {
        let upper = |name: &str| attr(name).unwrap_or_default().trim().to_ascii_uppercase();
        match tag {
            "digital_tpp" => {
                let found = attr("cycle").unwrap_or_default();
                if found != expected_airac_code {
                    return Err(DtppCompileError::CycleMismatch {
                        expected: expected_airac_code.to_owned(),
                        found,
                    });
                }
                self.saw_root = true;
            }
            "state_code" => self.state = upper("ID"),
            "city_name" => {
                self.volume = upper("volume");
                self.city = upper("ID");
            }
            "airport_name" => {
                let faa = upper("apt_ident");
                let icao = upper("icao_ident");
                let preferred = if icao.is_empty() {
                    faa.clone()
                } else {
                    icao.clone()
                };
                self.airport = Some((preferred, faa, icao));
            }
            "record" if self.airport.is_some() => self.record = Some(Scratch::default()),
            _ if self.record.is_some() => self.field = Some(tag.to_owned()),
            _ => {}
        }
        Ok(())
    }

    fn text(&mut self, text: &str) {
        if let (Some(rec), Some(field)) = (self.record.as_mut(), self.field.as_deref()) {
            rec.push(field, text);
        }
    }

    fn end(&mut self, tag: &str) -> Result<(), DtppCompileError> {
        match tag {
            "airport_name" => {
                self.airport = None;
                self.record = None;
                self.field = None;
            }
            "record" => {
                self.field = None;
                let (Some((apt, faa, icao)), Some(scratch)) = (&self.airport, self.record.take())
                else {
                    return Ok(());
                };
                let Some(record) = scratch.into_record(apt, faa, icao) else {
                    return Ok(());
                };
                if !valid_volume_id(&self.volume) {
                    return Err(DtppCompileError::Xml(format!(
                        "airport {apt} ({}) lies in volume '{}', which is not a usable volume identifier",
                        record.pdf_name, self.volume
                    )));
                }
                self.volumes
                    .entry(self.volume.clone())
                    .or_default()
                    .push(DtppVolumeRecord {
                        record,
                        state: airport_state(&self.state, &self.city),
                    });
            }
            "city_name" => {
                self.volume.clear();
                self.city.clear();
            }
            "state_code" => self.state.clear(),
            _ => {
                if self.field.as_deref() == Some(tag) {
                    self.field = None;
                }
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct Scratch {
    chart_code: String,
    chart_name: String,
    pdf_name: String,
    cifp_ident: String,
    useraction: String,
}

impl Scratch {
    fn push(&mut self, field: &str, text: &str) {
        match field {
            "chart_code" => self.chart_code.push_str(text),
            "chart_name" => self.chart_name.push_str(text),
            "pdf_name" => self.pdf_name.push_str(text),
            "faanfd18" => self.cifp_ident.push_str(text),
            "useraction" => self.useraction.push_str(text),
            _ => {}
        }
    }

    fn into_record(self, airport: &str, faa: &str, icao: &str) -> Option<ParsedDtppRecord> {
        if self.useraction.trim().eq_ignore_ascii_case("D") {
            return None;
        }
        let chart_code = match self.chart_code.trim().to_ascii_uppercase().as_str() {
            code @ ("APD" | "IAP" | "DP" | "ODP" | "SID" | "STAR") => code.to_owned(),
            "STR" => "STAR".to_owned(),
            _ => return None,
        };
        let pdf_name = self.pdf_name.trim().to_ascii_uppercase();
        let chart_name = self.chart_name.trim().to_owned();
        if pdf_name.is_empty() || pdf_name == "DELETED_JOB.PDF" || chart_name.is_empty() {
            return None;
        }
        Some(ParsedDtppRecord {
            airport_ident: airport.to_owned(),
            faa_ident: faa.to_owned(),
            icao_ident: icao.to_owned(),
            chart_code,
            chart_name,
            pdf_name,
            cifp_ident: self.cifp_ident.trim().to_ascii_uppercase(),
        })
    }
}

#[cfg(test)]
mod tests;
