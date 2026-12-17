//! Wire attributes keep aviation references separate from the two terrain placement modes.
use super::*;

pub(super) fn emit_boundary_features(
    prim: &PreparedPrimitive<'_>,
    base_attrs: &[(String, AttributeValue)],
    tile_lines: Vec<Vec<(i32, i32)>>,
    line_features: &mut Vec<EncodedFeature>,
) {
    let mut push = |id, role, limit: VerticalLimit, geometry| {
        line_features.push(EncodedFeature {
            id,
            attributes: with_rim_attributes(
                base_attrs,
                role,
                limit.metres(),
                limit.datum.renderer_datum(),
            ),
            geometry: FeatureGeometry::Lines(geometry),
        });
    };
    let surface = VerticalLimit::SURFACE;
    match prim.part {
        ManifoldPart::Walls {
            emit_surface_rim: false,
        } => {}
        ManifoldPart::Walls {
            emit_surface_rim: true,
        } => push(prim.id, "surface_floor", surface, tile_lines),
        ManifoldPart::Floor => push(prim.id, "floor", prim.lower, tile_lines),
        ManifoldPart::Roof => push(prim.id, "ceiling", prim.display_upper, tile_lines),
        ManifoldPart::Full => {
            let id = prim.id.saturating_mul(2);
            if !prim.is_enroute_blanket {
                if prim.lower.datum == AltitudeDatum::Surface
                    && is_solid_surface_rim_class(prim.template.classification)
                {
                    push(id, "surface_floor", surface, tile_lines.clone());
                } else if prim.lower.datum != AltitudeDatum::Surface {
                    push(id, "floor", prim.lower, tile_lines.clone());
                }
            }
            if prim.upper.datum != AltitudeDatum::Unlimited {
                push(
                    id.saturating_add(1),
                    "ceiling",
                    prim.display_upper,
                    tile_lines,
                );
            }
        }
    }
}

fn vertical_attributes(prim: &PreparedPrimitive<'_>) -> Vec<(String, AttributeValue)> {
    let string = |s: &str| AttributeValue::String(s.to_owned());
    let feet = |v: VerticalLimit| AttributeValue::Int(i64::from(v.value_ft));
    let metres = |v: VerticalLimit| AttributeValue::Double(round_cm(v.metres()));
    let base = prim.lower.datum.renderer_datum();
    let top = prim.display_upper.datum.renderer_datum();
    vec![
        ("lower_m".into(), metres(prim.lower)),
        ("upper_m".into(), metres(prim.upper)),
        ("display_upper_m".into(), metres(prim.display_upper)),
        ("lower_ft".into(), feet(prim.lower)),
        ("upper_ft".into(), feet(prim.upper)),
        ("sector_upper_ft".into(), feet(prim.sector_upper)),
        (
            "lower_exclusive".into(),
            AttributeValue::Bool(prim.lower.exclusive),
        ),
        (
            "upper_exclusive".into(),
            AttributeValue::Bool(prim.sector_upper.exclusive),
        ),
        ("source_lower_datum".into(), string(prim.lower.datum.tag())),
        ("source_upper_datum".into(), string(prim.upper.datum.tag())),
        (
            "sector_upper_datum".into(),
            string(prim.sector_upper.datum.tag()),
        ),
        ("lower_datum".into(), string(base)),
        (
            "upper_datum".into(),
            string(prim.upper.datum.renderer_datum()),
        ),
        ("display_upper_datum".into(), string(top)),
        (
            "datum_mode".into(),
            AttributeValue::String(format!("{base}_{top}")),
        ),
        (
            "floating_floor".into(),
            AttributeValue::Bool(prim.lower.datum != AltitudeDatum::Surface),
        ),
        (
            "is_enroute_blanket".into(),
            AttributeValue::Bool(prim.is_enroute_blanket),
        ),
    ]
}

fn supplementary_limits(prim: &PreparedPrimitive<'_>, attrs: &mut Vec<(String, AttributeValue)>) {
    let mut notes = Vec::new();
    for (role, limit) in [("lower", prim.lower), ("upper", prim.sector_upper)] {
        if let Some(clearance) = limit.minimum_agl_ft {
            if limit.datum == AltitudeDatum::Agl {
                notes.push(format!("NASR lists a conditional {role} limit of {clearance} ft AGL. Check applicable NOTAMs."));
            } else {
                attrs.push((
                    format!("{role}_min_agl_ft"),
                    AttributeValue::Int(i64::from(clearance)),
                ));
            }
        }
        if let Some(datum) = limit.narrative_datum {
            let value = if datum == AltitudeDatum::FlightLevel {
                format!("FL{}", limit.value_ft / 100)
            } else {
                format!("{} ft {}", limit.value_ft, datum.tag().to_ascii_uppercase())
            };
            let reference = limit.datum.tag().to_ascii_uppercase();
            let message = format!(
                "NASR {role} limit conflict. The AIXM field uses {reference}. The FAA description states {value}."
            );
            notes.push(message);
        }
    }
    if !notes.is_empty() {
        attrs.push(("notes".into(), AttributeValue::String(notes.join(" "))));
    }
}

pub(super) fn build_poly_attributes(
    prim: &PreparedPrimitive<'_>,
    comms: Option<&flightbag_core::CommIndex>,
) -> Vec<(String, AttributeValue)> {
    let vol = prim.template;
    let mut attrs = vec![
        (
            "airspace_key".to_owned(),
            AttributeValue::String(vol.airspace_key.clone()),
        ),
        (
            "category".to_owned(),
            AttributeValue::String(vol.classification.category_tag().to_owned()),
        ),
        (
            "class".to_owned(),
            AttributeValue::String(vol.classification.class_code().to_owned()),
        ),
        (
            "local_type".to_owned(),
            AttributeValue::String(vol.classification.local_type_tag().to_owned()),
        ),
        (
            "part".to_owned(),
            AttributeValue::String(prim.part.as_str().to_owned()),
        ),
        (
            "ident".to_owned(),
            AttributeValue::String(vol.ident.clone()),
        ),
        ("name".to_owned(), AttributeValue::String(vol.name.clone())),
    ];
    attrs.extend(vertical_attributes(prim));
    supplementary_limits(prim, &mut attrs);
    if let Some(desc) = prim.sector_upper.source.descriptor() {
        attrs.push((
            "sector_upper_descriptor".into(),
            AttributeValue::String(desc.to_owned()),
        ));
    }

    if prim.include_sector
        && let Some(ref sec) = vol.sector
    {
        attrs.push(("sector".to_owned(), AttributeValue::String(sec.clone())));
    }
    if let Some(ref hrs) = vol.hours_of_use {
        attrs.push(("hours".to_owned(), AttributeValue::String(hrs.clone())));
    }
    if let Some(ref ag) = vol.controlling_agency {
        attrs.push(("agency".to_owned(), AttributeValue::String(ag.clone())));
    }
    if let Some(comms_idx) = comms
        && let Some((lat_deg, lon_deg)) = volume_centroid_deg(vol)
    {
        let query = vol.controlling_agency.as_deref().unwrap_or(&vol.ident);
        let recs = comms_idx.agency_frequencies(
            query,
            lat_deg,
            lon_deg,
            prim.lower.value_ft,
            prim.sector_upper.value_ft,
            6,
        );
        if !recs.is_empty() {
            let encoded = recs
                .iter()
                .map(|r| {
                    let cs = r.callsign.replace(['|', ';'], " ");
                    let sec = r.sector.replace(['|', ';'], " ");
                    format!("{}|{}|{}|{}", r.freq_mhz_string(), r.role.code(), cs, sec)
                })
                .collect::<Vec<_>>()
                .join(";");
            attrs.push(("freqs".to_owned(), AttributeValue::String(encoded)));
        }
    }
    attrs
}

fn volume_centroid_deg(vol: &AirspaceVolume) -> Option<(f64, f64)> {
    let ring = &vol.polygons.first()?.exterior;
    if ring.is_empty() {
        return None;
    }
    let count = ring.len() as f64;
    let sum_lat: f64 = ring.iter().map(|p| p.latitude_deg).sum();
    let sum_lon: f64 = ring.iter().map(|p| p.longitude_deg).sum();
    Some((sum_lat / count, sum_lon / count))
}

fn with_rim_attributes(
    base_attrs: &[(String, AttributeValue)],
    role: &'static str,
    rim_m: f64,
    rim_datum: &'static str,
) -> Vec<(String, AttributeValue)> {
    let mut attrs = Vec::with_capacity(base_attrs.len() + 3);
    attrs.extend_from_slice(base_attrs);
    attrs.push((
        "boundary_role".to_owned(),
        AttributeValue::String(role.to_owned()),
    ));
    attrs.push(("rim_m".to_owned(), AttributeValue::Double(round_cm(rim_m))));
    attrs.push((
        "rim_datum".to_owned(),
        AttributeValue::String(rim_datum.to_owned()),
    ));
    attrs
}

fn round_cm(val: f64) -> f64 {
    (val * 100.0).round() / 100.0
}
