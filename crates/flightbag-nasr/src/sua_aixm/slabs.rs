//! Vertical operations for each airspace, in AIXM operation sequence order.

use super::*;

pub(super) fn volumes(
    mut primary: ParsedDocAirspace,
    others: &[ParsedDocAirspace],
    agency: Option<String>,
    working_hours: Option<String>,
    bbox_filter: Option<GeoBbox>,
) -> Vec<AirspaceVolume> {
    let Some(sua_kind) = primary.sua_kind else {
        return Vec::new();
    };
    let by_id = contributor_shapes(others);
    primary.components.sort_by_key(|c| c.seq);
    let slabs = assemble(primary.components, &by_id, &primary.description);
    let ident = preferred_sua_ident(&primary.designator, &primary.name, sua_kind);
    let airspace_key = canonical_airspace_key(&ident, sua_kind.code());
    let multi = slabs.len() > 1;

    let mut volumes = Vec::with_capacity(slabs.len());
    for (idx, slab) in slabs.into_iter().enumerate() {
        if slab.polygons.is_empty() {
            continue;
        }
        if let Some(filter) = bbox_filter {
            let Some(pb) = polygons_bbox(&slab.polygons) else {
                continue;
            };
            if !filter.intersects(pb) {
                continue;
            }
        }
        let sector = if multi {
            Some(format!("PART {}", idx + 1))
        } else {
            None
        };
        volumes.push(AirspaceVolume {
            airspace_key: airspace_key.clone(),
            ident: ident.clone(),
            name: if primary.name.is_empty() {
                ident.clone()
            } else {
                primary.name.clone()
            },
            sector,
            classification: AirspaceClassification::SpecialUse(sua_kind),
            lower: slab.lower,
            upper: slab.upper,
            hours_of_use: working_hours.clone(),
            controlling_agency: agency.clone(),
            polygons: slab.polygons,
        });
    }

    volumes
}

fn contributor_shapes(airspaces: &[ParsedDocAirspace]) -> BTreeMap<String, Vec<AirspacePolygon>> {
    let mut by_id: BTreeMap<String, Vec<AirspacePolygon>> = BTreeMap::new();
    for a in airspaces {
        let mut sorted_comps = a.components.clone();
        sorted_comps.sort_by_key(|c| c.seq);
        let mut merged = Vec::new();
        for c in &sorted_comps {
            match c.op {
                GeomOp::Base | GeomOp::Union => {
                    merged = union_polygons(&merged, &c.polygons);
                }
                GeomOp::Subtr => {
                    merged = subtract_polygons(&merged, &c.polygons);
                }
            }
        }
        if !a.gml_id.is_empty() {
            by_id.insert(a.gml_id.clone(), merged);
        }
    }

    by_id
}

fn assemble(
    comps: Vec<RawVolumeComponent>,
    by_id: &BTreeMap<String, Vec<AirspacePolygon>>,
    description: &str,
) -> Vec<Slab3d> {
    let mut slabs: Vec<Slab3d> = Vec::new();
    for mut comp in comps {
        if comp.polygons.is_empty()
            && let Some(ref cid) = comp.contributor_id
            && let Some(contrib) = by_id.get(cid)
        {
            comp.polygons = contrib.clone();
        }
        if comp.polygons.is_empty() {
            continue;
        }
        reconcile_description(&mut comp, &mut slabs, description);
        match comp.op {
            GeomOp::Base | GeomOp::Union => {
                if comp.upper.value_ft > comp.lower.value_ft || comp.upper.datum != comp.lower.datum
                {
                    slabs.push(Slab3d {
                        polygons: comp.polygons,
                        lower: comp.lower,
                        upper: comp.upper,
                    });
                }
            }
            GeomOp::Subtr => {
                slabs = apply_3d_subtraction(slabs, &comp);
            }
        }
    }

    slabs
}

fn is_msl_like_datum(datum: AltitudeDatum) -> bool {
    matches!(datum, AltitudeDatum::Msl | AltitudeDatum::FlightLevel)
}

fn is_agl_like_datum(datum: AltitudeDatum) -> bool {
    matches!(datum, AltitudeDatum::Surface | AltitudeDatum::Agl)
}

fn compatible_datums(a: AltitudeDatum, b: AltitudeDatum) -> bool {
    a == b
        || (is_msl_like_datum(a) && is_msl_like_datum(b))
        || (is_agl_like_datum(a) && is_agl_like_datum(b))
}

fn apply_3d_subtraction(slabs: Vec<Slab3d>, sub: &RawVolumeComponent) -> Vec<Slab3d> {
    let sub_low = sub.lower.value_ft;
    let sub_high = sub.upper.value_ft;
    let mut next_slabs = Vec::with_capacity(slabs.len() + 2);

    for slab in slabs {
        let s_low = slab.lower.value_ft;
        let s_high = slab.upper.value_ft;
        let sub_strictly_below = (compatible_datums(sub.upper.datum, slab.lower.datum)
            && sub_high <= s_low)
            || (sub_high == 0 && is_agl_like_datum(sub.upper.datum));
        let sub_strictly_above =
            compatible_datums(sub.lower.datum, slab.upper.datum) && sub_low >= s_high;
        if sub_strictly_below || sub_strictly_above {
            next_slabs.push(slab);
            continue;
        }
        let outside = subtract_polygons(&slab.polygons, &sub.polygons);
        let overlap = intersect_polygons(&slab.polygons, &sub.polygons);
        if overlap.is_empty() {
            next_slabs.push(slab);
            continue;
        }
        if !outside.is_empty() {
            next_slabs.push(Slab3d {
                polygons: outside,
                lower: slab.lower,
                upper: slab.upper,
            });
        }
        let has_below_remainder = (compatible_datums(slab.lower.datum, sub.lower.datum)
            && sub_low > s_low)
            || (s_low == 0 && is_agl_like_datum(slab.lower.datum) && sub_low > 0);
        if has_below_remainder {
            next_slabs.push(Slab3d {
                polygons: overlap.clone(),
                lower: slab.lower,
                upper: sub.lower.with_exclusive(!sub.lower.exclusive),
            });
        }
        // Every finite cut leaves an unlimited remainder above it, even
        // when the cut exceeds the nominal interchange height.
        let has_above_remainder = sub.upper.datum != AltitudeDatum::Unlimited
            && (slab.upper.datum == AltitudeDatum::Unlimited
                || ((compatible_datums(sub.upper.datum, slab.upper.datum)
                    || (is_agl_like_datum(sub.upper.datum)
                        && is_msl_like_datum(slab.upper.datum)))
                    && sub_high < s_high));
        if has_above_remainder {
            next_slabs.push(Slab3d {
                polygons: overlap,
                lower: sub.upper.with_exclusive(!sub.upper.exclusive),
                upper: slab.upper,
            });
        }
    }
    next_slabs
}

// Some AIXM products supply a local floor as a UNION inside the main polygon.
// Only an explicit exclusion of that exact height and a contained footprint
// establish a step. A plain union remains additive.
fn reconcile_description(comp: &mut RawVolumeComponent, slabs: &mut [Slab3d], description: &str) {
    let excluded = |ft| {
        let clause = format!("AIRSPACE BELOW {ft} FEET AGL");
        description.contains(&format!("EXCLUDING THE {clause}"))
            || description.contains(&format!("EXCLUDING THAT {clause}"))
    };
    if comp.op == GeomOp::Subtr
        && comp.upper.datum == AltitudeDatum::Msl
        && excluded(comp.upper.value_ft)
    {
        comp.upper.narrative_datum = Some(AltitudeDatum::Agl);
    }
    if comp.op != GeomOp::Union {
        return;
    }
    if comp.upper.datum == AltitudeDatum::Msl
        && comp.upper.value_ft % 100 == 0
        && description.contains(&format!("SURFACE TO FL {}.", comp.upper.value_ft / 100))
        && slabs.iter().any(|s| {
            s.upper.datum == AltitudeDatum::FlightLevel && s.upper.value_ft == comp.upper.value_ft
        })
    {
        comp.upper.narrative_datum = Some(AltitudeDatum::FlightLevel);
    }
    if comp.lower.datum != AltitudeDatum::Agl || !excluded(comp.lower.value_ft) {
        return;
    }
    for slab in slabs {
        if slab.upper == comp.upper
            && is_agl_like_datum(slab.lower.datum)
            && slab.lower.value_ft < comp.lower.value_ft
            && subtract_polygons(&comp.polygons, &slab.polygons).is_empty()
        {
            slab.polygons = subtract_polygons(&slab.polygons, &comp.polygons);
        }
    }
}
