//! Removes overlapping shelves and preserves exclusion footprints.
use super::*;

pub(super) fn normalize_complex_shelves(shelves: Vec<RawClassShelf>) -> Vec<RawClassShelf> {
    let mut groups: BTreeMap<(String, ControlledLocalType), Vec<RawClassShelf>> = BTreeMap::new();
    let mut ungrouped = Vec::new();

    for shelf in shelves {
        if shelf.ident.is_empty() {
            ungrouped.push(shelf);
        } else {
            groups
                .entry((shelf.ident.clone(), shelf.local_type))
                .or_default()
                .push(shelf);
        }
    }

    let mut out = Vec::with_capacity(ungrouped.len() + groups.len() * 4);
    for ((_ident, local_type), group) in groups {
        // 1. Where EXCLUSION='1' shelves exist (e.g. King Salmon 600..2600 or San Diego VFR corridor
        //    0..3300 + 4700..10000), subtract their lateral union from EXCLUSION='0' rows so the
        //    exclusion-modified shelves cleanly replace that footprint without overlapping.
        let mut excl_footprint: Vec<AirspacePolygon> = Vec::new();
        for item in group.iter().filter(|s| s.exclusion) {
            excl_footprint = union_polygons(&excl_footprint, &item.polygons);
        }

        let mut cleaned: Vec<RawClassShelf> = Vec::with_capacity(group.len());
        for mut item in group {
            if !item.exclusion && !excl_footprint.is_empty() {
                item.polygons = subtract_polygons(&item.polygons, &excl_footprint);
            }
            if item.polygons.is_empty() {
                continue;
            }
            if let Some(existing) = cleaned.iter_mut().find(|s| {
                s.exclusion == item.exclusion && s.lower == item.lower && s.upper == item.upper
            }) {
                existing.polygons = union_polygons(&existing.polygons, &item.polygons);
            } else {
                cleaned.push(item);
            }
        }

        if matches!(
            local_type,
            ControlledLocalType::ClassB | ControlledLocalType::ClassC | ControlledLocalType::ClassD
        ) && cleaned.len() > 1
        {
            resolve_overlaps(&mut cleaned);
        }

        for item in cleaned {
            if !item.polygons.is_empty() {
                out.push(item);
            }
        }
    }

    out.extend(ungrouped);
    out
}

// A corridor can have separate floors above and below it at the very same
// coordinates, even when neither row carries the EXCLUSION flag.
fn overlap_in_height(a: &RawClassShelf, b: &RawClassShelf) -> bool {
    let comparable = |lo: VerticalLimit, hi: VerticalLimit| {
        lo.datum == hi.datum
            || (lo.datum == AltitudeDatum::Surface && hi.datum == AltitudeDatum::Msl)
    };
    comparable(a.lower, b.upper)
        && comparable(b.lower, a.upper)
        && a.lower.value_ft < b.upper.value_ft
        && b.lower.value_ft < a.upper.value_ft
}

// Local cutouts own their footprint. For partial overlaps the lower shelf
// takes the shared strip so taller outer sectors do not cover the core.
fn resolve_overlaps(cleaned: &mut [RawClassShelf]) {
    let snapshot = cleaned.to_vec();
    let areas: Vec<f64> = snapshot
        .iter()
        .map(|s| polygons_area_deg2(&s.polygons))
        .collect();
    let bboxes: Vec<Option<GeoBbox>> = snapshot
        .iter()
        .map(|s| polygons_bbox(&s.polygons))
        .collect();

    for (idx, item) in cleaned.iter_mut().enumerate() {
        if item.exclusion {
            continue;
        }
        let Some(item_bbox) = bboxes.get(idx).copied().flatten() else {
            continue;
        };
        let area_item = areas.get(idx).copied().unwrap_or(0.0);
        for (other_idx, other) in snapshot.iter().enumerate() {
            if idx == other_idx || other.exclusion || !overlap_in_height(item, other) {
                continue;
            }
            let Some(other_bbox) = bboxes.get(other_idx).copied().flatten() else {
                continue;
            };
            if !item_bbox.intersects(other_bbox) {
                continue;
            }
            let inter = intersect_polygons(
                snapshot
                    .get(idx)
                    .map_or([].as_slice(), |s| s.polygons.as_slice()),
                &other.polygons,
            );
            let inter_area = polygons_area_deg2(&inter);
            if inter_area <= 1e-9 {
                continue;
            }
            let area_other = areas.get(other_idx).copied().unwrap_or(0.0);
            let other_is_local_cutout =
                area_other < 0.65 * area_item && inter_area > 0.55 * area_other;
            let item_is_local_cutout =
                area_item < 0.65 * area_other && inter_area > 0.55 * area_item;

            let other_wins = if other_is_local_cutout {
                true
            } else if item_is_local_cutout {
                false
            } else {
                (other.lower.value_ft, -other.upper.value_ft, other_idx)
                    < (item.lower.value_ft, -item.upper.value_ft, idx)
            };
            if other_wins {
                item.polygons = subtract_polygons(&item.polygons, &other.polygons);
            }
        }
    }
}

/// Applies `14 CFR § 71.9` overlapping controlled airspace precedence
/// (`Class B > Class C > Class D > Class E2/E3/E4`) so underlying Class C/D cylinders clip
/// cleanly beneath overlying Class B/C shelves (`[-25]`, `[-30]`) and part-time `CLASS_E2`
/// surface areas do not duplicate active `CLASS_D` footprints.
pub(super) fn apply_regulatory_precedence(shelves: Vec<RawClassShelf>) -> Vec<RawClassShelf> {
    let mut tier_b = Vec::new();
    let mut tier_c = Vec::new();
    let mut tier_d = Vec::new();
    let mut tier_e_sfc = Vec::new();
    let mut unranked = Vec::new();

    for shelf in shelves {
        match shelf.class {
            ControlledAirspaceClass::ClassB => tier_b.push(shelf),
            ControlledAirspaceClass::ClassC => tier_c.push(shelf),
            ControlledAirspaceClass::ClassD => tier_d.push(shelf),
            ControlledAirspaceClass::ClassE
                if matches!(
                    shelf.local_type,
                    ControlledLocalType::ClassE2Surface
                        | ControlledLocalType::ClassE3Extension
                        | ControlledLocalType::ClassE4Extension
                ) =>
            {
                tier_e_sfc.push(shelf);
            }
            ControlledAirspaceClass::ClassE => unranked.push(shelf),
        }
    }

    let mut cutters: Vec<(GeoBbox, RawClassShelf)> = Vec::new();
    for shelf in &tier_b {
        if let Some(bbox) = polygons_bbox(&shelf.polygons) {
            cutters.push((bbox, shelf.clone()));
        }
    }

    let resolved_c = subtract_tier_against_cutters(tier_c, &cutters);
    for shelf in &resolved_c {
        if let Some(bbox) = polygons_bbox(&shelf.polygons) {
            cutters.push((bbox, shelf.clone()));
        }
    }

    let resolved_d = subtract_tier_against_cutters(tier_d, &cutters);
    for shelf in &resolved_d {
        if let Some(bbox) = polygons_bbox(&shelf.polygons) {
            cutters.push((bbox, shelf.clone()));
        }
    }

    let resolved_e_sfc = subtract_tier_against_cutters(tier_e_sfc, &cutters);

    let mut out = Vec::with_capacity(
        tier_b.len() + resolved_c.len() + resolved_d.len() + resolved_e_sfc.len() + unranked.len(),
    );
    out.extend(tier_b);
    out.extend(resolved_c);
    out.extend(resolved_d);
    out.extend(resolved_e_sfc);
    out.extend(unranked);
    out
}

fn subtract_tier_against_cutters(
    tier: Vec<RawClassShelf>,
    cutters: &[(GeoBbox, RawClassShelf)],
) -> Vec<RawClassShelf> {
    if tier.is_empty() || cutters.is_empty() {
        return tier;
    }
    let mut fragments = tier;
    for (cutter_bbox, cutter) in cutters {
        let mut next = Vec::with_capacity(fragments.len());
        for frag in fragments {
            next.extend(subtract_3d_precedence(frag, cutter, *cutter_bbox));
        }
        fragments = next;
        if fragments.is_empty() {
            break;
        }
    }
    fragments
}

fn is_msl_like(datum: AltitudeDatum) -> bool {
    datum == AltitudeDatum::Msl
}

fn is_zero_or_msl(limit: VerticalLimit) -> bool {
    limit.value_ft == 0 || is_msl_like(limit.datum)
}

fn subtract_3d_precedence(
    subject: RawClassShelf,
    cutter: &RawClassShelf,
    cutter_bbox: GeoBbox,
) -> Vec<RawClassShelf> {
    let Some(subj_bbox) = polygons_bbox(&subject.polygons) else {
        return Vec::new();
    };
    if !subj_bbox.intersects(cutter_bbox) {
        return vec![subject];
    }

    // Surface Class E2/E3/E4 extending to the 700 ft AGL transition floor is completely superseded
    // wherever a surface-based Class B/C/D core (`0 SFC .. >= 1,200 ft MSL`) occupies the footprint.
    if subject.lower.value_ft == 0
        && subject.upper.datum == AltitudeDatum::Agl
        && subject.upper.value_ft <= 700
    {
        if cutter.lower.value_ft == 0
            && is_msl_like(cutter.upper.datum)
            && cutter.upper.value_ft >= 1_200
        {
            let outside = subtract_polygons(&subject.polygons, &cutter.polygons);
            if outside.is_empty() {
                return Vec::new();
            }
            let mut rem = subject;
            rem.polygons = outside;
            return vec![rem];
        }
        return vec![subject];
    }

    if !is_zero_or_msl(subject.lower)
        || !is_msl_like(subject.upper.datum)
        || !is_zero_or_msl(cutter.lower)
        || !is_msl_like(cutter.upper.datum)
    {
        return vec![subject];
    }

    let (s_low, s_high) = (subject.lower.value_ft, subject.upper.value_ft);
    let (c_low, c_high) = (cutter.lower.value_ft, cutter.upper.value_ft);
    if c_high <= s_low || c_low >= s_high {
        return vec![subject];
    }

    if c_low <= s_low && c_high >= s_high {
        let outside = subtract_polygons(&subject.polygons, &cutter.polygons);
        if outside.is_empty() {
            return Vec::new();
        }
        let mut rem = subject;
        rem.polygons = outside;
        return vec![rem];
    }

    let inside = intersect_polygons(&subject.polygons, &cutter.polygons);
    if inside.is_empty() {
        return vec![subject];
    }
    let outside = subtract_polygons(&subject.polygons, &cutter.polygons);
    let mut pieces = Vec::with_capacity(3);
    if !outside.is_empty() {
        let mut rem = subject.clone();
        rem.polygons = outside;
        pieces.push(rem);
    }
    if c_low > s_low {
        let mut below = subject.clone();
        below.upper = cutter.lower.with_exclusive(!cutter.lower.exclusive);
        below.polygons = inside.clone();
        pieces.push(below);
    }
    if c_high < s_high {
        let mut above = subject;
        above.lower = cutter.upper.with_exclusive(!cutter.upper.exclusive);
        above.polygons = inside;
        pieces.push(above);
    }
    pieces
}
