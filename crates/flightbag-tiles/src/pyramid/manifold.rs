//! Exposed surfaces of adjoining sectors. Slice only where the planes have a common ordering.
use super::*;

/// A shared wall carries one name and one sector ceiling. Nearby airports
/// and sectors with different ceilings need separate labels and pick results.
pub(super) fn build_manifold_groups(volumes: &[AirspaceVolume]) -> Vec<Vec<&AirspaceVolume>> {
    let mut bc_buckets: BTreeMap<_, Vec<(&AirspaceVolume, GeoBbox)>> = BTreeMap::new();
    let mut keyed_groups: BTreeMap<_, Vec<&AirspaceVolume>> = BTreeMap::new();

    for vol in volumes {
        if zoom_eligibility(vol).is_none() {
            continue;
        }
        let identity = (
            vol.classification,
            vol.airspace_key.as_str(),
            vol.name.as_str(),
        );
        if matches!(
            vol.classification,
            AirspaceClassification::Controlled {
                class: ControlledAirspaceClass::ClassB | ControlledAirspaceClass::ClassC,
                ..
            }
        ) {
            if let Some(bb) = polygons_bbox(&vol.polygons) {
                bc_buckets
                    .entry((identity, vol.upper))
                    .or_default()
                    .push((vol, bb));
            }
        } else {
            let ceiling = matches!(
                vol.classification,
                AirspaceClassification::Controlled {
                    class: ControlledAirspaceClass::ClassD,
                    ..
                } | AirspaceClassification::SpecialUse(_)
            )
            .then_some(vol.upper);
            keyed_groups
                .entry((identity, ceiling))
                .or_default()
                .push(vol);
        }
    }

    let mut groups: Vec<Vec<&AirspaceVolume>> = Vec::new();
    let pad = SECTOR_GAP_CLOSE_DEG * 2.5;
    for items in bc_buckets.into_values() {
        let count = items.len();
        let mut parent: Vec<usize> = (0..count).collect();
        for i in 0..count {
            let Some((_, bb_i)) = items.get(i).copied() else {
                continue;
            };
            let exp_i = GeoBbox {
                min_lon: bb_i.min_lon - pad,
                min_lat: bb_i.min_lat - pad,
                max_lon: bb_i.max_lon + pad,
                max_lat: bb_i.max_lat + pad,
            };
            for j in (i + 1)..count {
                let Some((_, bb_j)) = items.get(j).copied() else {
                    continue;
                };
                if exp_i.intersects(bb_j) {
                    uf_union(&mut parent, i, j);
                }
            }
        }
        let mut comps: BTreeMap<usize, Vec<&AirspaceVolume>> = BTreeMap::new();
        for (idx, (vol, _)) in items.into_iter().enumerate() {
            let root = uf_find(&mut parent, idx);
            comps.entry(root).or_default().push(vol);
        }
        groups.extend(comps.into_values());
    }

    groups.extend(keyed_groups.into_values());
    groups
}

fn uf_find(parent: &mut [usize], mut x: usize) -> usize {
    while let Some(&p) = parent.get(x) {
        if p == x {
            break;
        }
        if let Some(&gp) = parent.get(p)
            && let Some(slot) = parent.get_mut(x)
        {
            *slot = gp;
        }
        x = p;
    }
    x
}

fn uf_union(parent: &mut [usize], a: usize, b: usize) {
    let ra = uf_find(parent, a);
    let rb = uf_find(parent, b);
    if ra != rb
        && let Some(slot) = parent.get_mut(rb)
    {
        *slot = ra;
    }
}

pub(super) fn can_manifold_slice(group: &[&AirspaceVolume]) -> bool {
    let Some(&first) = group.first() else {
        return false;
    };
    if group.len() < 2 {
        return false;
    }
    let Some(first_zoom) = zoom_eligibility(first) else {
        return false;
    };
    let common_valid = group.iter().all(|vol| {
        let top = display_ceiling(vol);
        // A terrain-dependent bound can cross its neighbours within a tile.
        zoom_eligibility(vol) == Some(first_zoom)
            && vol.lower.minimum_agl_ft.is_none()
            && vol.upper.minimum_agl_ft.is_none()
            && vol.lower.narrative_datum.is_none()
            && vol.upper.narrative_datum.is_none()
            && is_msl_like(top.datum)
            && top.value_ft > vol.lower.value_ft
    });
    if !common_valid {
        return false;
    }
    let all_msl_or_zero = group
        .iter()
        .all(|vol| vol.lower.value_ft == 0 || is_msl_like(vol.lower.datum));
    let all_agl_floors = group.iter().all(|vol| is_agl_like(vol.lower.datum));
    all_msl_or_zero || all_agl_floors
}

fn slice_geometry(
    group: &[&AirspaceVolume],
    close_sector_gaps: bool,
    filter_dashed_roof_seams: bool,
) -> Slabs {
    let mut z_planes = Vec::with_capacity(group.len() * 2);
    for vol in group {
        let eff_upper_ft = display_ceiling(vol).value_ft;
        z_planes.push(vol.lower.value_ft);
        z_planes.push(eff_upper_ft);
    }
    z_planes.sort_unstable();
    z_planes.dedup();

    let slab_count = z_planes.len().saturating_sub(1);
    let mut unions: Vec<Vec<AirspacePolygon>> = Vec::with_capacity(slab_count);
    let mut full_outer_union: Vec<AirspacePolygon> = Vec::new();
    for window in z_planes.windows(2) {
        let (Some(&z_low), Some(&z_high)) = (window.first(), window.get(1)) else {
            continue;
        };
        let mut slab_union: Vec<AirspacePolygon> = Vec::new();
        for vol in group {
            let eff_upper_ft = display_ceiling(vol).value_ft;
            if vol.lower.value_ft <= z_low && eff_upper_ft >= z_high {
                slab_union = union_polygons(&slab_union, &vol.polygons);
            }
        }
        let closed_slab = if close_sector_gaps {
            close_micro_gaps(&slab_union, SECTOR_GAP_CLOSE_DEG)
        } else {
            slab_union
        };
        if filter_dashed_roof_seams {
            full_outer_union = union_polygons(&full_outer_union, &closed_slab);
        }
        unions.push(closed_slab);
    }

    let outer_proj: Option<Vec<ProjectedPolygon>> = if filter_dashed_roof_seams && unions.len() > 1
    {
        Some(
            full_outer_union
                .iter()
                .filter_map(project_polygon)
                .collect(),
        )
    } else {
        None
    };

    Slabs {
        z_planes,
        unions,
        outer_proj,
        close_sector_gaps,
    }
}

struct Slabs {
    z_planes: Vec<i32>,
    unions: Vec<Vec<AirspacePolygon>>,
    outer_proj: Option<Vec<ProjectedPolygon>>,
    close_sector_gaps: bool,
}

impl Slabs {
    fn terrace(&self, slab: &[AirspacePolygon], adjacent: Option<usize>) -> Vec<AirspacePolygon> {
        let Some(neighbor) = adjacent
            .and_then(|i| self.unions.get(i))
            .filter(|v| !v.is_empty())
        else {
            return slab.to_vec();
        };
        let diff = subtract_polygons(slab, neighbor);
        if self.close_sector_gaps {
            prune_thin_slivers(&diff, SECTOR_GAP_CLOSE_DEG)
        } else {
            diff
        }
    }
}

// A height at an internal slab boundary need not be a published sector ceiling.
fn plane(group: &[&AirspaceVolume], feet: i32, lower: bool) -> VerticalLimit {
    group
        .iter()
        .map(|v| if lower { v.lower } else { v.upper })
        .chain(group.iter().map(|v| if lower { v.upper } else { v.lower }))
        .find(|limit| limit.value_ft == feet)
        .unwrap_or_else(|| VerticalLimit::msl_ft(feet))
}

fn emit_floors<'a>(
    group: &[&'a AirspaceVolume],
    spec: &PrimitiveSpec<'a>,
    floors: Vec<AirspacePolygon>,
    close_sector_gaps: bool,
    next_id: &mut u64,
    out: &mut Vec<PreparedPrimitive<'a>>,
) {
    if floors.is_empty() {
        return;
    }
    let mut buckets: BTreeMap<(VerticalLimit, VerticalLimit), Vec<&AirspaceVolume>> =
        BTreeMap::new();
    for &vol in group {
        if vol.lower.value_ft == spec.lower.value_ft {
            buckets.entry((vol.lower, vol.upper)).or_default().push(vol);
        }
    }
    if buckets.is_empty() {
        buckets.insert((spec.lower, spec.upper), Vec::new());
    }
    let single = buckets.len() == 1;
    for ((lower, sector_upper), vols) in buckets {
        let floor = PrimitiveSpec {
            part: ManifoldPart::Floor,
            lower,
            sector_upper,
            outer_perimeter_filter: None,
            ..*spec
        };
        if single {
            push_projected_primitive(out, next_id, floor, &floors);
            return;
        }
        let mut bucket = Vec::new();
        for vol in vols {
            bucket = union_polygons(&bucket, &vol.polygons);
        }
        let clipped = intersect_polygons(&floors, &bucket);
        let polys = if close_sector_gaps {
            prune_thin_slivers(&clipped, SECTOR_GAP_CLOSE_DEG)
        } else {
            clipped
        };
        push_projected_primitive(out, next_id, floor, &polys);
    }
}

pub(super) fn slice_manifold_group<'a>(
    group: &[&'a AirspaceVolume],
    next_id: &mut u64,
    out: &mut Vec<PreparedPrimitive<'a>>,
) {
    let rep = group
        .iter()
        .copied()
        .find(|v| v.lower.value_ft == 0)
        .or_else(|| group.first().copied());
    let Some(rep) = rep else {
        return;
    };
    let Some((min_zoom, is_enroute_blanket)) = zoom_eligibility(rep) else {
        return;
    };
    let emit_solid_sfc = is_solid_surface_rim_class(rep.classification);
    let filter_dashed_roof_seams = is_dashed_perimeter_class(rep.classification);
    let close_sector_gaps = matches!(
        rep.classification,
        AirspaceClassification::Controlled {
            class: ControlledAirspaceClass::ClassB | ControlledAirspaceClass::ClassC,
            ..
        }
    );

    let slabs = slice_geometry(group, close_sector_gaps, filter_dashed_roof_seams);
    for (i, slab) in slabs.unions.iter().enumerate() {
        let (Some(&lo), Some(&hi)) = (slabs.z_planes.get(i), slabs.z_planes.get(i + 1)) else {
            continue;
        };
        if slab.is_empty() {
            continue;
        }
        let lower = plane(group, lo, true);
        let upper = plane(group, hi, false);
        let sector_upper = group
            .iter()
            .find(|v| v.lower == lower)
            .map_or(upper, |v| v.upper);
        let spec = PrimitiveSpec {
            template: rep,
            include_sector: false,
            min_zoom,
            is_enroute_blanket,
            part: ManifoldPart::Walls {
                emit_surface_rim: lower.datum == AltitudeDatum::Surface && emit_solid_sfc,
            },
            lower,
            upper,
            sector_upper,
            display_upper: upper,
            outer_perimeter_filter: None,
        };
        if lo > 0 {
            let floors = slabs.terrace(slab, i.checked_sub(1));
            emit_floors(group, &spec, floors, close_sector_gaps, next_id, out);
        }
        let roof = slabs.terrace(slab, Some(i + 1));
        if !roof.is_empty() {
            let mut matches = group.iter().filter(|v| v.upper.value_ft == hi).peekable();
            let exclusive = matches.peek().is_some() && matches.all(|v| v.upper.exclusive);
            let roof_spec = PrimitiveSpec {
                part: ManifoldPart::Roof,
                upper: upper.with_exclusive(exclusive),
                sector_upper: upper.with_exclusive(exclusive),
                outer_perimeter_filter: slabs.outer_proj.clone(),
                ..spec
            };
            push_projected_primitive(out, next_id, roof_spec, &roof);
        }
        push_projected_primitive(out, next_id, spec, slab);
    }
}
