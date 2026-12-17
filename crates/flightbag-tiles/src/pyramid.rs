//! Zoom-progressive MVT 2.1 tile pyramid builder (`z2..=10`) with watertight 3D manifold
//! slicing, same-class shared-ceiling dissolution, and ground-contact inner-rim highlighting.

use std::collections::BTreeMap;

use flightbag_core::{
    AirspaceClassification, AirspacePolygon, AirspaceVolume, AltitudeDatum,
    ControlledAirspaceClass, ControlledLocalType, SuaKind, VerticalLimit,
};
use flightbag_nasr::GeoBbox;
use flightbag_nasr::boolean2d::{
    close_micro_gaps, intersect_polygons, polygons_bbox, prune_thin_slivers, subtract_polygons,
    union_polygons,
};

use crate::clip::{
    BoundaryChain, ProjectedPolygon, boundary_chains, clip_chains_to_tile,
    clip_filtered_chains_to_tile, clip_polygons_to_tile, covered_tiles, project_polygon,
    tile_extent,
};
use crate::mvt::{AttributeValue, EncodedFeature, FeatureGeometry, MvtLayerInput, encode_tile};

/// Lowest zoom level stored in `airspace.pmtiles`.
pub const MIN_ZOOM: u8 = 2;

/// Highest zoom level stored in `airspace.pmtiles` (overscaled seamlessly at `z11+`).
pub const MAX_ZOOM: u8 = 10;

mod attributes;
mod manifold;
#[cfg(test)]
mod tests;

use attributes::{build_poly_attributes, emit_boundary_features};
use manifold::{build_manifold_groups, can_manifold_slice, slice_manifold_group};

/// Morphological gap-closing radius (`~40 m`) welding NASR sector digitization micro-gaps (`0.1–35 m`)
/// between abutting same-class shelves so shared ceilings (`ttop`) have zero internal walls or seams.
const SECTOR_GAP_CLOSE_DEG: f64 = 3.6e-4;

/// Mercator `[0, 1]^2` distance tolerance (`~60 m`) matching stepped Class D/E roof edges to their
/// outer lateral perimeter while suppressing internal Class B/C step-cut chords.
const PERIMETER_FILTER_TOL_MERC: f64 = 2.5e-6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ManifoldPart {
    Full,
    Walls { emit_surface_rim: bool },
    Floor,
    Roof,
}

impl ManifoldPart {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Walls { .. } => "walls",
            Self::Floor => "floor",
            Self::Roof => "roof",
        }
    }
}

struct PreparedPrimitive<'a> {
    id: u64,
    template: &'a AirspaceVolume,
    include_sector: bool,
    min_zoom: u8,
    is_enroute_blanket: bool,
    part: ManifoldPart,
    lower: VerticalLimit,
    upper: VerticalLimit,
    sector_upper: VerticalLimit,
    display_upper: VerticalLimit,
    projected: Vec<ProjectedPolygon>,
    /// Outline of `projected` less the edges its own rings share.
    chains: Vec<BoundaryChain>,
    /// Outline of the region whose edges `chains` may draw; `None` draws all of them.
    outer_perimeter_filter: Option<Vec<BoundaryChain>>,
    min_mx: f64,
    min_my: f64,
    max_mx: f64,
    max_my: f64,
}

/// Builds the complete `(zoom, x, y) -> raw .mvt bytes` pyramid from `volumes`.
pub fn build_mvt_pyramid(volumes: &[AirspaceVolume]) -> BTreeMap<(u8, u32, u32), Vec<u8>> {
    build_mvt_pyramid_with_comms(volumes, None)
}

/// Builds `(zoom, x, y) -> raw .mvt bytes` pyramid from `volumes`, enriching each airspace feature
/// with `"freqs"` from `comms` when provided.
pub fn build_mvt_pyramid_with_comms(
    volumes: &[AirspaceVolume],
    comms: Option<&flightbag_core::CommIndex>,
) -> BTreeMap<(u8, u32, u32), Vec<u8>> {
    let primitives = prepare_primitives(volumes);

    let mut encoded_tiles = BTreeMap::new();
    for ((zoom, tx, ty), indices) in covered_primitives(&primitives) {
        let mut poly_features = Vec::with_capacity(indices.len());
        let mut line_features = Vec::with_capacity(indices.len());

        for p_idx in indices {
            let Some(prim) = primitives.get(p_idx) else {
                continue;
            };
            let tile_polys = clip_polygons_to_tile(&prim.projected, zoom, tx, ty);
            let tile_lines = match prim.outer_perimeter_filter {
                Some(ref outer_filter) => clip_filtered_chains_to_tile(
                    &prim.chains,
                    outer_filter,
                    PERIMETER_FILTER_TOL_MERC,
                    zoom,
                    tx,
                    ty,
                ),
                None => clip_chains_to_tile(&prim.chains, zoom, tx, ty),
            };
            if tile_polys.is_empty() && tile_lines.is_empty() {
                continue;
            }
            let base_attrs = build_poly_attributes(prim, comms);
            if !tile_polys.is_empty() {
                poly_features.push(EncodedFeature {
                    id: prim.id,
                    attributes: base_attrs.clone(),
                    geometry: FeatureGeometry::Polygons(tile_polys),
                });
            }
            if !tile_lines.is_empty() {
                emit_boundary_features(prim, &base_attrs, tile_lines, &mut line_features);
            }
        }

        if poly_features.is_empty() && line_features.is_empty() {
            continue;
        }

        let mvt_bytes = encode_tile(&[
            MvtLayerInput {
                name: "airspace".to_owned(),
                extent: tile_extent(zoom),
                features: poly_features,
            },
            MvtLayerInput {
                name: "airspace_boundary".to_owned(),
                extent: tile_extent(zoom),
                features: line_features,
            },
        ]);
        if !mvt_bytes.is_empty() {
            encoded_tiles.insert((zoom, tx, ty), mvt_bytes);
        }
    }

    encoded_tiles
}

fn covered_primitives(
    primitives: &[PreparedPrimitive<'_>],
) -> BTreeMap<(u8, u32, u32), Vec<usize>> {
    let mut tile_buckets: BTreeMap<(u8, u32, u32), Vec<usize>> = BTreeMap::new();
    for (p_idx, prim) in primitives.iter().enumerate() {
        for zoom in prim.min_zoom..=MAX_ZOOM {
            let Some((x0, y0, x1, y1)) =
                covered_tiles(prim.min_mx, prim.min_my, prim.max_mx, prim.max_my, zoom)
            else {
                continue;
            };
            for tx in x0..=x1 {
                for ty in y0..=y1 {
                    tile_buckets.entry((zoom, tx, ty)).or_default().push(p_idx);
                }
            }
        }
    }

    tile_buckets
}

fn prepare_primitives(volumes: &[AirspaceVolume]) -> Vec<PreparedPrimitive<'_>> {
    let groups = build_manifold_groups(volumes);
    let mut out = Vec::with_capacity(volumes.len());
    let mut next_id: u64 = 1;

    for group in groups {
        if can_manifold_slice(&group) {
            slice_manifold_group(&group, &mut next_id, &mut out);
        } else {
            for vol in group {
                let Some((min_zoom, is_enroute_blanket)) = zoom_eligibility(vol) else {
                    continue;
                };

                push_projected_primitive(
                    &mut out,
                    &mut next_id,
                    PrimitiveSpec {
                        template: vol,
                        include_sector: true,
                        min_zoom,
                        is_enroute_blanket,
                        part: ManifoldPart::Full,
                        lower: vol.lower,
                        upper: vol.upper,
                        sector_upper: vol.upper,
                        display_upper: display_ceiling(vol),
                        outer_perimeter_filter: None,
                    },
                    &vol.polygons,
                );
            }
        }
    }

    out
}

struct PrimitiveSpec<'a> {
    template: &'a AirspaceVolume,
    include_sector: bool,
    min_zoom: u8,
    is_enroute_blanket: bool,
    part: ManifoldPart,
    lower: VerticalLimit,
    upper: VerticalLimit,
    sector_upper: VerticalLimit,
    display_upper: VerticalLimit,
    outer_perimeter_filter: Option<Vec<ProjectedPolygon>>,
}

fn push_projected_primitive<'a>(
    out: &mut Vec<PreparedPrimitive<'a>>,
    next_id: &mut u64,
    spec: PrimitiveSpec<'a>,
    polygons: &[AirspacePolygon],
) {
    let proj: Vec<ProjectedPolygon> = polygons.iter().filter_map(project_polygon).collect();
    let Some(first) = proj.first() else {
        return;
    };
    let (mut min_mx, mut min_my, mut max_mx, mut max_my) =
        (first.min_mx, first.min_my, first.max_mx, first.max_my);
    for p in &proj {
        min_mx = min_mx.min(p.min_mx);
        min_my = min_my.min(p.min_my);
        max_mx = max_mx.max(p.max_mx);
        max_my = max_my.max(p.max_my);
    }
    let id = *next_id;
    *next_id = next_id.wrapping_add(1);
    out.push(PreparedPrimitive {
        id,
        template: spec.template,
        include_sector: spec.include_sector,
        min_zoom: spec.min_zoom,
        is_enroute_blanket: spec.is_enroute_blanket,
        part: spec.part,
        lower: spec.lower,
        upper: spec.upper,
        sector_upper: spec.sector_upper,
        display_upper: spec.display_upper,
        chains: boundary_chains(&proj),
        projected: proj,
        outer_perimeter_filter: spec.outer_perimeter_filter.as_deref().map(boundary_chains),
        min_mx,
        min_my,
        max_mx,
        max_my,
    });
}

fn is_msl_like(datum: AltitudeDatum) -> bool {
    matches!(datum, AltitudeDatum::Msl | AltitudeDatum::FlightLevel)
}

fn is_agl_like(datum: AltitudeDatum) -> bool {
    matches!(datum, AltitudeDatum::Surface | AltitudeDatum::Agl)
}

fn is_solid_surface_rim_class(classification: AirspaceClassification) -> bool {
    matches!(
        classification,
        AirspaceClassification::Controlled {
            class: ControlledAirspaceClass::ClassB | ControlledAirspaceClass::ClassC,
            ..
        } | AirspaceClassification::SpecialUse(SuaKind::Prohibited | SuaKind::Restricted)
    )
}

fn is_dashed_perimeter_class(classification: AirspaceClassification) -> bool {
    matches!(
        classification,
        AirspaceClassification::Controlled {
            class: ControlledAirspaceClass::ClassD,
            ..
        } | AirspaceClassification::Controlled {
            local_type: ControlledLocalType::ClassE2Surface
                | ControlledLocalType::ClassE3Extension
                | ControlledLocalType::ClassE4Extension,
            ..
        } | AirspaceClassification::SpecialUse(SuaKind::NationalSecurityArea)
    )
}

/// Determines the minimum zoom at which `vol` enters the vector pyramid, and whether it is a
/// continental/enroute Class E blanket (`1,200 ft+` `CLASS_E5`/`E6`/`E7`).
fn zoom_eligibility(vol: &AirspaceVolume) -> Option<(u8, bool)> {
    match vol.classification {
        AirspaceClassification::Controlled { class, local_type } => match class {
            ControlledAirspaceClass::ClassB => Some((2, false)),
            ControlledAirspaceClass::ClassC => Some((3, false)),
            ControlledAirspaceClass::ClassD => Some((5, false)),
            ControlledAirspaceClass::ClassE => match local_type {
                ControlledLocalType::ClassE2Surface
                | ControlledLocalType::ClassE3Extension
                | ControlledLocalType::ClassE4Extension => Some((6, false)),
                ControlledLocalType::ClassE5Transition => {
                    if vol.lower.value_ft < 1_200 && is_agl_like(vol.lower.datum) {
                        Some((7, false))
                    } else if approx_footprint_deg2(vol) <= 4.0 {
                        Some((7, true))
                    } else {
                        None
                    }
                }
                ControlledLocalType::ClassE6Enroute | ControlledLocalType::ClassEOther => {
                    if approx_footprint_deg2(vol) <= 12.0 {
                        Some((6, true))
                    } else {
                        None
                    }
                }
                ControlledLocalType::ClassB
                | ControlledLocalType::ClassC
                | ControlledLocalType::ClassD => Some((5, false)),
            },
        },
        AirspaceClassification::SpecialUse(sua) => match sua {
            SuaKind::Prohibited
            | SuaKind::Restricted
            | SuaKind::Warning
            | SuaKind::Moa
            | SuaKind::Alert => Some((2, false)),
            SuaKind::NationalSecurityArea => Some((5, false)),
        },
    }
}

fn approx_footprint_deg2(vol: &AirspaceVolume) -> f64 {
    let mut total = 0.0;
    for poly in &vol.polygons {
        if let Some(b) = flightbag_nasr::GeoBbox::from_positions(&poly.exterior) {
            total += (b.max_lon - b.min_lon).max(0.0) * (b.max_lat - b.min_lat).max(0.0);
        }
    }
    total
}

// Chart transition bands describe the visible Class E step only. Flight levels and other
// finite SUA ceilings keep the source altitude, even when the floor itself is above FL180.
fn display_ceiling(vol: &AirspaceVolume) -> VerticalLimit {
    if vol.upper.source == flightbag_core::LimitSource::Defined {
        return vol.upper;
    }
    match vol.classification {
        AirspaceClassification::Controlled {
            local_type: ControlledLocalType::ClassE5Transition,
            ..
        } if is_agl_like(vol.lower.datum)
            && vol.lower.value_ft > 0
            && vol.lower.value_ft < 1_200 =>
        {
            VerticalLimit::agl_ft(1_200)
        }
        AirspaceClassification::Controlled {
            local_type:
                ControlledLocalType::ClassE2Surface
                | ControlledLocalType::ClassE3Extension
                | ControlledLocalType::ClassE4Extension,
            ..
        } if vol.lower.value_ft == 0
            && vol.upper.datum == AltitudeDatum::Msl
            && vol.upper.value_ft == 18_000 =>
        {
            VerticalLimit::agl_ft(700)
        }
        _ => vol.upper,
    }
}
