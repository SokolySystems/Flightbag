//! SAX events scoped to the enclosing AIXM component and volume.

use super::*;
use geometry::{PatchScratch, SegmentScratch, append_segment_points, parse_lon_lat_pairs};
use limits::VolumeLimits;

fn local_name(raw: &str) -> String {
    raw.rsplit(':').next().unwrap_or(raw).to_owned()
}

fn attr_local(elem: &BytesStart<'_>, target: &str) -> Option<String> {
    for attr_res in elem.attributes().with_checks(false) {
        let Ok(attr) = attr_res else {
            continue;
        };
        if local_name(attr.key.as_ref()) == target {
            return Some(attr.value.into_owned());
        }
    }
    None
}

#[derive(Default)]
struct Component {
    sequence: i32,
    operation: GeomOp,
    limits: VolumeLimits,
    polygons: Vec<AirspacePolygon>,
    contributor: Option<String>,
}

#[derive(Default)]
struct Document {
    stack: Vec<String>,
    parsed: Vec<ParsedDocAirspace>,
    airspace: Option<ParsedDocAirspace>,
    component: Option<Component>,
    patch: Option<PatchScratch>,
    segment: Option<SegmentScratch>,
    note_property: String,
    hours: Option<String>,
    unit_name: String,
    unit_type: String,
    agency: Option<String>,
    fallback: Option<String>,
}

pub(super) fn parse_sua_xml(
    entry: &str,
    xml: &str,
    bounds: Option<GeoBbox>,
) -> Result<Vec<AirspaceVolume>, NasrCompileError> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    let mut doc = Document::default();
    loop {
        let event = reader.read_event().map_err(|err| NasrCompileError::Xml {
            entry: entry.to_owned(),
            reason: err.to_string(),
        })?;
        match event {
            Event::Start(e) => {
                let tag = local_name(e.name().as_ref());
                doc.open(&tag, &e);
                doc.stack.push(tag);
            }
            Event::Empty(e) => {
                let tag = local_name(e.name().as_ref());
                doc.open(&tag, &e);
                doc.close(&tag, entry)?;
            }
            Event::Text(t) => {
                let text = t.as_ref().trim();
                if !text.is_empty() {
                    doc.text(text);
                }
            }
            Event::End(e) => {
                doc.stack.pop();
                doc.close(&local_name(e.name().as_ref()), entry)?;
            }
            Event::Eof => break,
            _ => {}
        }
    }
    let mut airspaces = doc.parsed.into_iter();
    let Some(primary) = airspaces.next() else {
        return Ok(Vec::new());
    };
    Ok(slabs::volumes(
        primary,
        airspaces.as_slice(),
        doc.agency.or(doc.fallback),
        doc.hours,
        bounds,
    ))
}

impl Document {
    fn open(&mut self, tag: &str, e: &BytesStart<'_>) {
        match tag {
            "Airspace" if self.airspace.is_none() => {
                self.airspace = Some(ParsedDocAirspace {
                    gml_id: attr_local(e, "id").unwrap_or_default(),
                    designator: String::new(),
                    name: String::new(),
                    sua_kind: None,
                    components: Vec::new(),
                    description: String::new(),
                });
            }
            "AirspaceGeometryComponent" if self.airspace.is_some() => {
                self.component = Some(Component::default())
            }
            "upperLimit" | "lowerLimit" | "minimumLimit" | "maximumLimit" => {
                if let Some(comp) = &mut self.component {
                    comp.limits
                        .set_unit(tag, attr_local(e, "uom").unwrap_or_default());
                }
            }
            "theAirspace" => {
                if let (Some(href), Some(comp)) = (attr_local(e, "href"), self.component.as_mut()) {
                    comp.contributor = Some(href.trim_start_matches('#').to_owned());
                }
            }
            "PolygonPatch" if self.component.is_some() => {
                self.patch = Some(PatchScratch::default())
            }
            "LineStringSegment" | "GeodesicString" | "CircleByCenterPoint" | "ArcByCenterPoint"
                if self.patch.is_some() =>
            {
                self.segment = Some(SegmentScratch {
                    kind: tag.to_owned(),
                    ..SegmentScratch::default()
                });
            }
            "radius" => {
                if let Some(seg) = &mut self.segment {
                    seg.radius_uom = attr_local(e, "uom").unwrap_or_else(|| "NM".to_owned());
                }
            }
            "Note" => self.note_property.clear(),
            _ => {}
        }
    }

    fn close(&mut self, tag: &str, entry: &str) -> Result<(), NasrCompileError> {
        match tag {
            "LineStringSegment" | "GeodesicString" | "CircleByCenterPoint" | "ArcByCenterPoint" => {
                if let (Some(seg), Some(patch)) = (self.segment.take(), self.patch.as_mut()) {
                    append_segment_points(&seg, &mut patch.current_ring);
                }
            }
            "exterior" | "interior" => {
                if let Some(patch) = &mut self.patch {
                    let ring = std::mem::take(&mut patch.current_ring);
                    if ring.len() >= 3 {
                        patch.rings.push(ring);
                    }
                }
            }
            "PolygonPatch" => {
                if let (Some(patch), Some(comp)) = (self.patch.take(), self.component.as_mut()) {
                    comp.polygons.extend(normalize_raw_rings(&patch.rings));
                }
            }
            "AirspaceGeometryComponent" => {
                if let (Some(comp), Some(air)) = (self.component.take(), self.airspace.as_mut()) {
                    let (lower, upper) = comp.limits.resolve(entry)?;
                    air.components.push(RawVolumeComponent {
                        seq: comp.sequence,
                        op: comp.operation,
                        lower,
                        upper,
                        polygons: comp.polygons,
                        contributor_id: comp.contributor,
                    });
                }
            }
            "Airspace" => {
                if let Some(air) = self.airspace.take() {
                    self.parsed.push(air);
                }
            }
            "UnitTimeSlice" => {
                let name = std::mem::take(&mut self.unit_name);
                let kind = std::mem::take(&mut self.unit_type);
                if !name.is_empty() && name != "NOT AVAILABLE" {
                    if matches!(kind.as_str(), "ARTCC" | "TRACON" | "TWR") {
                        self.agency = Some(name);
                    } else if self.fallback.is_none() {
                        self.fallback = Some(name);
                    }
                }
            }
            "Note" => self.note_property.clear(),
            _ => {}
        }
        Ok(())
    }

    fn text(&mut self, text: &str) {
        let mut path = self.stack.iter().rev().map(String::as_str);
        let Some(leaf) = path.next() else {
            return;
        };
        let parent = path.next().unwrap_or("");
        if let Some(seg) = &mut self.segment {
            match leaf {
                "pos" | "posList" => seg.positions.extend(parse_lon_lat_pairs(text)),
                "radius" => seg.radius_val = text.parse().ok(),
                "startAngle" => seg.start_angle_deg = text.parse().ok(),
                "endAngle" => seg.end_angle_deg = text.parse().ok(),
                _ => {}
            }
            return;
        }
        if let Some(patch) = &mut self.patch
            && parent == "LinearRing"
            && matches!(leaf, "pos" | "posList")
        {
            patch.current_ring.extend(parse_lon_lat_pairs(text));
            return;
        }
        if self.stack.iter().any(|s| s == "Note") {
            match leaf {
                "propertyName" => self.note_property = text.to_owned(),
                "note" => {
                    if let Some(comp) = &mut self.component {
                        comp.limits.note(&self.note_property, text);
                    } else if self.note_property == "legalDefinitionType"
                        && let Some(air) = &mut self.airspace
                    {
                        air.description = text
                            .replace(',', "")
                            .split_whitespace()
                            .collect::<Vec<_>>()
                            .join(" ")
                            .to_ascii_uppercase();
                    }
                }
                _ => {}
            }
            return;
        }
        if let Some(comp) = &mut self.component {
            match leaf {
                "operation" => {
                    comp.operation = match text {
                        "SUBTR" => GeomOp::Subtr,
                        "UNION" => GeomOp::Union,
                        _ => GeomOp::Base,
                    }
                }
                "operationSequence" => comp.sequence = text.parse().unwrap_or_default(),
                _ if parent == "AirspaceVolume" => comp.limits.read(leaf, text),
                _ => {}
            }
            return;
        }
        if let Some(air) = &mut self.airspace {
            read_airspace(air, parent, leaf, text);
        }
        match (parent, leaf) {
            (_, "workingHours") if self.hours.is_none() => self.hours = Some(text.to_owned()),
            ("UnitTimeSlice", "name") if self.unit_name.is_empty() => {
                self.unit_name = text.to_owned()
            }
            ("UnitTimeSlice", "type") if self.unit_type.is_empty() => {
                self.unit_type = text.to_owned()
            }
            _ => {}
        }
    }
}

fn read_airspace(air: &mut ParsedDocAirspace, parent: &str, leaf: &str, text: &str) {
    match (parent, leaf) {
        ("AirspaceTimeSlice", "name") if air.name.is_empty() => air.name = text.to_owned(),
        ("AirspaceTimeSlice", "designator") if air.designator.is_empty() => {
            air.designator = text.to_owned()
        }
        (_, "suaType") => {
            air.sua_kind = match text {
                "PA" => Some(SuaKind::Prohibited),
                "RA" => Some(SuaKind::Restricted),
                "WA" => Some(SuaKind::Warning),
                "MOA" => Some(SuaKind::Moa),
                "AA" => Some(SuaKind::Alert),
                "NSA" => Some(SuaKind::NationalSecurityArea),
                _ => None,
            }
        }
        _ => {}
    }
}
