//! High-extent (`8192`) Web Mercator projection and buffered `[-160, 8352]` tile clipping for
//! `airport_surface.pmtiles`.

use std::collections::BTreeMap;

use flightbag_nasr::surface::{
    AirportSurfaceDataset, SurfaceLabelFeature, SurfaceMarkingLineFeature, SurfacePavementFeature,
    SurfacePolygonGeom, SurfaceSpecialFeature, SurfaceStandFeature,
};
use i_overlay::core::fill_rule::FillRule;
use i_overlay::core::overlay_rule::OverlayRule;
use i_overlay::float::overlay::FloatOverlay;

use crate::clip::lon_lat_to_mercator01;
use crate::mvt::{
    AttributeValue, EncodedFeature, FeatureGeometry, MvtLayerInput, TilePolygon, encode_tile,
};

/// MVT extent for `airport_surface.pmtiles` (`8192`, sub-decimetre precision at z15).
pub const SURFACE_EXTENT: u32 = 8_192;
const EXTENT_F: f64 = 8_192.0;
const CLIP_BUFFER: f64 = 160.0;
const CLIP_MIN: f64 = -CLIP_BUFFER;
const CLIP_MAX: f64 = EXTENT_F + CLIP_BUFFER;

struct MercPoly {
    min_mx: f64,
    min_my: f64,
    max_mx: f64,
    max_my: f64,
    exterior: Vec<[f64; 2]>,
    interiors: Vec<Vec<[f64; 2]>>,
}

struct MercMultiPoly {
    min_mx: f64,
    min_my: f64,
    max_mx: f64,
    max_my: f64,
    polys: Vec<MercPoly>,
}

struct MercMultiLine {
    min_mx: f64,
    min_my: f64,
    max_mx: f64,
    max_my: f64,
    lines: Vec<Vec<[f64; 2]>>,
}

struct ProjectedPavement<'a> {
    feat: &'a SurfacePavementFeature,
    geom: MercMultiPoly,
}

struct ProjectedSpecial<'a> {
    feat: &'a SurfaceSpecialFeature,
    geom: MercMultiPoly,
}

struct ProjectedStand<'a> {
    feat: &'a SurfaceStandFeature,
    geom: MercMultiPoly,
}

struct ProjectedLine<'a> {
    feat: &'a SurfaceMarkingLineFeature,
    geom: MercMultiLine,
}

struct ProjectedLabel<'a> {
    feat: &'a SurfaceLabelFeature,
    mx: f64,
    my: f64,
}

/// Tiles all 5 vector layers of `dataset` across `z11..=15` into MVT byte payloads keyed by `(z, x, y)`.
pub fn compile_surface_tiles(dataset: &AirportSurfaceDataset) -> BTreeMap<(u8, u32, u32), Vec<u8>> {
    let pavement: Vec<_> = dataset
        .pavement
        .iter()
        .filter_map(|feat| {
            project_multipoly(&feat.polys).map(|geom| ProjectedPavement { feat, geom })
        })
        .collect();
    let lines: Vec<_> = dataset
        .markings_line
        .iter()
        .filter_map(|feat| project_multiline(&feat.lines).map(|geom| ProjectedLine { feat, geom }))
        .collect();
    let special: Vec<_> = dataset
        .special
        .iter()
        .filter_map(|feat| {
            project_multipoly(&feat.polys).map(|geom| ProjectedSpecial { feat, geom })
        })
        .collect();
    let stands: Vec<_> = dataset
        .stands
        .iter()
        .filter_map(|feat| {
            project_multipoly(std::slice::from_ref(&feat.poly))
                .map(|geom| ProjectedStand { feat, geom })
        })
        .collect();
    let labels: Vec<_> = dataset
        .labels
        .iter()
        .map(|feat| {
            let [mx, my] = lon_lat_to_mercator01(feat.lon, feat.lat);
            ProjectedLabel { feat, mx, my }
        })
        .collect();

    let mut all_tiles = BTreeMap::new();
    for zoom in 11u8..=15 {
        let zoom_tiles = compile_zoom_level(zoom, &pavement, &lines, &special, &stands, &labels);
        all_tiles.extend(zoom_tiles);
    }
    all_tiles
}

fn compile_zoom_level(
    zoom: u8,
    pavement: &[ProjectedPavement<'_>],
    lines: &[ProjectedLine<'_>],
    special: &[ProjectedSpecial<'_>],
    stands: &[ProjectedStand<'_>],
    labels: &[ProjectedLabel<'_>],
) -> BTreeMap<(u8, u32, u32), Vec<u8>> {
    #[derive(Default)]
    struct TileBuckets<'a> {
        pavement: Vec<(usize, &'a ProjectedPavement<'a>)>,
        lines: Vec<(usize, &'a ProjectedLine<'a>)>,
        special: Vec<(usize, &'a ProjectedSpecial<'a>)>,
        stands: Vec<(usize, &'a ProjectedStand<'a>)>,
        labels: Vec<(usize, &'a ProjectedLabel<'a>)>,
    }

    let mut per_tile = BTreeMap::<(u32, u32), TileBuckets<'_>>::new();

    for (idx, item) in pavement.iter().enumerate() {
        if let Some((x0, y0, x1, y1)) = covered_tiles_8k(
            item.geom.min_mx,
            item.geom.min_my,
            item.geom.max_mx,
            item.geom.max_my,
            zoom,
        ) {
            for tx in x0..=x1 {
                for ty in y0..=y1 {
                    per_tile
                        .entry((tx, ty))
                        .or_default()
                        .pavement
                        .push((idx, item));
                }
            }
        }
    }

    if zoom >= 12 {
        for (idx, item) in lines.iter().enumerate() {
            if let Some((x0, y0, x1, y1)) = covered_tiles_8k(
                item.geom.min_mx,
                item.geom.min_my,
                item.geom.max_mx,
                item.geom.max_my,
                zoom,
            ) {
                for tx in x0..=x1 {
                    for ty in y0..=y1 {
                        per_tile
                            .entry((tx, ty))
                            .or_default()
                            .lines
                            .push((idx, item));
                    }
                }
            }
        }
        for (idx, item) in special.iter().enumerate() {
            if let Some((x0, y0, x1, y1)) = covered_tiles_8k(
                item.geom.min_mx,
                item.geom.min_my,
                item.geom.max_mx,
                item.geom.max_my,
                zoom,
            ) {
                for tx in x0..=x1 {
                    for ty in y0..=y1 {
                        per_tile
                            .entry((tx, ty))
                            .or_default()
                            .special
                            .push((idx, item));
                    }
                }
            }
        }
        for (idx, item) in labels.iter().enumerate() {
            if let Some((x0, y0, x1, y1)) =
                covered_tiles_8k(item.mx, item.my, item.mx, item.my, zoom)
            {
                for tx in x0..=x1 {
                    for ty in y0..=y1 {
                        per_tile
                            .entry((tx, ty))
                            .or_default()
                            .labels
                            .push((idx, item));
                    }
                }
            }
        }
    }

    if zoom >= 13 {
        for (idx, item) in stands.iter().enumerate() {
            if let Some((x0, y0, x1, y1)) = covered_tiles_8k(
                item.geom.min_mx,
                item.geom.min_my,
                item.geom.max_mx,
                item.geom.max_my,
                zoom,
            ) {
                for tx in x0..=x1 {
                    for ty in y0..=y1 {
                        per_tile
                            .entry((tx, ty))
                            .or_default()
                            .stands
                            .push((idx, item));
                    }
                }
            }
        }
    }

    let entries: Vec<((u32, u32), TileBuckets<'_>)> = per_tile.into_iter().collect();
    let workers = std::thread::available_parallelism()
        .map_or(4, std::num::NonZeroUsize::get)
        .clamp(1, 8);
    let chunk_size = (entries.len() / workers).max(1);
    let mut out = BTreeMap::new();

    std::thread::scope(|scope| {
        let handles: Vec<_> = entries
            .chunks(chunk_size)
            .map(|slice| {
                scope.spawn(move || {
                    let mut local = Vec::new();
                    for ((tx, ty), b) in slice {
                        if let Some(mvt) = encode_single_tile(
                            zoom,
                            *tx,
                            *ty,
                            &b.pavement,
                            &b.lines,
                            &b.special,
                            &b.stands,
                            &b.labels,
                        ) {
                            local.push(((zoom, *tx, *ty), mvt));
                        }
                    }
                    local
                })
            })
            .collect();
        for h in handles {
            if let Ok(vec) = h.join() {
                for (coord, payload) in vec {
                    out.insert(coord, payload);
                }
            }
        }
    });
    out
}

#[allow(clippy::too_many_arguments)]
fn encode_single_tile(
    zoom: u8,
    tx: u32,
    ty: u32,
    pavement: &[(usize, &ProjectedPavement<'_>)],
    lines: &[(usize, &ProjectedLine<'_>)],
    special: &[(usize, &ProjectedSpecial<'_>)],
    stands: &[(usize, &ProjectedStand<'_>)],
    labels: &[(usize, &ProjectedLabel<'_>)],
) -> Option<Vec<u8>> {
    let pave_feats = encode_polygon_layer(
        pavement
            .iter()
            .map(|&(id, p)| (id, &p.geom, pavement_attrs(p.feat))),
        zoom,
        tx,
        ty,
    );
    let line_feats = encode_line_layer(lines, zoom, tx, ty);
    let sp_feats = encode_polygon_layer(
        special
            .iter()
            .map(|&(id, s)| (id, &s.geom, special_attrs(s.feat))),
        zoom,
        tx,
        ty,
    );
    let stand_feats = encode_polygon_layer(
        stands
            .iter()
            .map(|&(id, st)| (id, &st.geom, stand_attrs(st.feat))),
        zoom,
        tx,
        ty,
    );
    let label_feats = encode_point_layer(labels, zoom, tx, ty);

    let mut layers = Vec::with_capacity(5);
    if !pave_feats.is_empty() {
        layers.push(MvtLayerInput {
            name: "pavement".to_owned(),
            extent: SURFACE_EXTENT,
            features: pave_feats,
        });
    }
    if !line_feats.is_empty() {
        layers.push(MvtLayerInput {
            name: "markings_line".to_owned(),
            extent: SURFACE_EXTENT,
            features: line_feats,
        });
    }
    if !sp_feats.is_empty() {
        layers.push(MvtLayerInput {
            name: "special".to_owned(),
            extent: SURFACE_EXTENT,
            features: sp_feats,
        });
    }
    if !stand_feats.is_empty() {
        layers.push(MvtLayerInput {
            name: "stands".to_owned(),
            extent: SURFACE_EXTENT,
            features: stand_feats,
        });
    }
    if !label_feats.is_empty() {
        layers.push(MvtLayerInput {
            name: "labels".to_owned(),
            extent: SURFACE_EXTENT,
            features: label_feats,
        });
    }
    if layers.is_empty() {
        None
    } else {
        Some(encode_tile(&layers))
    }
}

fn pavement_attrs(f: &SurfacePavementFeature) -> Vec<(String, AttributeValue)> {
    vec![
        ("kind".to_owned(), AttributeValue::String(f.kind.clone())),
        ("icao".to_owned(), AttributeValue::String(f.icao.clone())),
        ("name".to_owned(), AttributeValue::String(f.name.clone())),
        (
            "surface".to_owned(),
            AttributeValue::String(f.surface.clone()),
        ),
        ("chart_only".to_owned(), AttributeValue::Int(f.chart_only)),
    ]
}

fn special_attrs(f: &SurfaceSpecialFeature) -> Vec<(String, AttributeValue)> {
    vec![
        ("kind".to_owned(), AttributeValue::String(f.kind.clone())),
        ("icao".to_owned(), AttributeValue::String(f.icao.clone())),
        ("label".to_owned(), AttributeValue::String(f.label.clone())),
        (
            "cs_text".to_owned(),
            AttributeValue::String(f.cs_text.clone()),
        ),
        ("chart_only".to_owned(), AttributeValue::Int(f.chart_only)),
    ]
}

fn stand_attrs(f: &SurfaceStandFeature) -> Vec<(String, AttributeValue)> {
    vec![
        ("icao".to_owned(), AttributeValue::String(f.icao.clone())),
        ("name".to_owned(), AttributeValue::String(f.name.clone())),
        (
            "icao_code".to_owned(),
            AttributeValue::String(f.icao_code.clone()),
        ),
        ("chart_only".to_owned(), AttributeValue::Int(f.chart_only)),
    ]
}

fn encode_polygon_layer<'a>(
    items: impl Iterator<Item = (usize, &'a MercMultiPoly, Vec<(String, AttributeValue)>)>,
    zoom: u8,
    tx: u32,
    ty: u32,
) -> Vec<EncodedFeature> {
    let clip_rect = vec![
        [CLIP_MIN, CLIP_MIN],
        [CLIP_MAX, CLIP_MIN],
        [CLIP_MAX, CLIP_MAX],
        [CLIP_MIN, CLIP_MAX],
    ];
    let n = f64::from(1_u32 << zoom);
    let pad = CLIP_BUFFER / EXTENT_F;
    let t_min_mx = (f64::from(tx) - pad) / n;
    let t_max_mx = (f64::from(tx) + 1.0 + pad) / n;
    let t_min_my = (f64::from(ty) - pad) / n;
    let t_max_my = (f64::from(ty) + 1.0 + pad) / n;

    let mut features = Vec::new();
    for (idx, mpoly, attributes) in items {
        let mut tile_polys = Vec::new();
        for poly in &mpoly.polys {
            if poly.max_mx < t_min_mx
                || poly.min_mx > t_max_mx
                || poly.max_my < t_min_my
                || poly.min_my > t_max_my
            {
                continue;
            }
            let ext_t = to_tile_8k_ring(&poly.exterior, n, tx, ty);
            if ext_t.len() < 3 {
                continue;
            }
            let mut shape = Vec::with_capacity(1 + poly.interiors.len());
            shape.push(ext_t);
            for h in &poly.interiors {
                let ht = to_tile_8k_ring(h, n, tx, ty);
                if ht.len() >= 3 {
                    shape.push(ht);
                }
            }
            let clipped = FloatOverlay::with_subj_and_clip(&[shape], &clip_rect)
                .overlay(OverlayRule::Intersect, FillRule::EvenOdd);
            for cs in clipped {
                let Some((ext_f, holes_f)) = cs.split_first() else {
                    continue;
                };
                let exterior = clean_quantized_ring(ext_f);
                if exterior.len() < 3 {
                    continue;
                }
                let interiors = holes_f
                    .iter()
                    .map(|h| clean_quantized_ring(h))
                    .filter(|h| h.len() >= 3)
                    .collect();
                tile_polys.push(TilePolygon {
                    exterior,
                    interiors,
                });
            }
        }
        if !tile_polys.is_empty() {
            features.push(EncodedFeature {
                id: (idx as u64) + 1,
                attributes,
                geometry: FeatureGeometry::Polygons(tile_polys),
            });
        }
    }
    features
}

fn encode_line_layer(
    items: &[(usize, &ProjectedLine<'_>)],
    zoom: u8,
    tx: u32,
    ty: u32,
) -> Vec<EncodedFeature> {
    let n = f64::from(1_u32 << zoom);
    let mut features = Vec::new();
    for &(idx, item) in items {
        let mut parts = Vec::new();
        for merc_line in &item.geom.lines {
            let mut cur_part: Vec<(i32, i32)> = Vec::new();
            let mut last_clipped: Option<[f64; 2]> = None;
            for pair in merc_line.windows(2) {
                let [ma, mb] = pair else { continue };
                let ta = merc_to_8k(*ma, n, tx, ty);
                let tb = merc_to_8k(*mb, n, tx, ty);
                if let Some((ca, cb)) = clip_segment_rect(ta, tb, CLIP_MIN, CLIP_MAX) {
                    let disconnected = last_clipped
                        .is_some_and(|prev| (prev[0] - ca[0]).hypot(prev[1] - ca[1]) > 0.5);
                    if disconnected && cur_part.len() >= 2 {
                        parts.push(std::mem::take(&mut cur_part));
                    } else if disconnected {
                        cur_part.clear();
                    }
                    let qa = (ca[0].round() as i32, ca[1].round() as i32);
                    let qb = (cb[0].round() as i32, cb[1].round() as i32);
                    if cur_part.last().copied() != Some(qa) {
                        cur_part.push(qa);
                    }
                    if cur_part.last().copied() != Some(qb) {
                        cur_part.push(qb);
                    }
                    last_clipped = Some(cb);
                } else {
                    if cur_part.len() >= 2 {
                        parts.push(std::mem::take(&mut cur_part));
                    } else {
                        cur_part.clear();
                    }
                    last_clipped = None;
                }
            }
            if cur_part.len() >= 2 {
                parts.push(cur_part);
            }
        }
        if !parts.is_empty() {
            let f = item.feat;
            features.push(EncodedFeature {
                id: (idx as u64) + 1,
                attributes: vec![
                    ("kind".to_owned(), AttributeValue::String(f.kind.clone())),
                    ("icao".to_owned(), AttributeValue::String(f.icao.clone())),
                    ("freq".to_owned(), AttributeValue::String(f.freq.clone())),
                    ("on_runway".to_owned(), AttributeValue::Int(f.on_runway)),
                    ("chart_only".to_owned(), AttributeValue::Int(f.chart_only)),
                ],
                geometry: FeatureGeometry::Lines(parts),
            });
        }
    }
    features
}

fn encode_point_layer(
    items: &[(usize, &ProjectedLabel<'_>)],
    zoom: u8,
    tx: u32,
    ty: u32,
) -> Vec<EncodedFeature> {
    let n = f64::from(1_u32 << zoom);
    let mut features = Vec::new();
    for &(idx, item) in items {
        let [px, py] = merc_to_8k([item.mx, item.my], n, tx, ty);
        if (CLIP_MIN..=CLIP_MAX).contains(&px) && (CLIP_MIN..=CLIP_MAX).contains(&py) {
            let f = item.feat;
            features.push(EncodedFeature {
                id: (idx as u64) + 1,
                attributes: vec![
                    ("kind".to_owned(), AttributeValue::String(f.kind.clone())),
                    ("icao".to_owned(), AttributeValue::String(f.icao.clone())),
                    ("name".to_owned(), AttributeValue::String(f.name.clone())),
                    (
                        "badge_id".to_owned(),
                        AttributeValue::String(f.badge_id.clone()),
                    ),
                    ("on_runway".to_owned(), AttributeValue::Int(f.on_runway)),
                    ("chart_only".to_owned(), AttributeValue::Int(f.chart_only)),
                    (
                        "cs_text".to_owned(),
                        AttributeValue::String(f.cs_text.clone()),
                    ),
                ],
                geometry: FeatureGeometry::Points(vec![(px.round() as i32, py.round() as i32)]),
            });
        }
    }
    features
}

fn project_multipoly(raw: &[SurfacePolygonGeom]) -> Option<MercMultiPoly> {
    let mut polys = Vec::with_capacity(raw.len());
    let (mut min_mx, mut min_my, mut max_mx, mut max_my) = (
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    );
    for p in raw {
        let ext: Vec<[f64; 2]> = p
            .exterior
            .iter()
            .map(|&[lon, lat]| lon_lat_to_mercator01(lon, lat))
            .collect();
        if ext.len() < 3 {
            continue;
        }
        let (mut pminx, mut pminy, mut pmaxx, mut pmaxy) = (
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
        );
        for &[mx, my] in &ext {
            pminx = pminx.min(mx);
            pminy = pminy.min(my);
            pmaxx = pmaxx.max(mx);
            pmaxy = pmaxy.max(my);
        }
        min_mx = min_mx.min(pminx);
        min_my = min_my.min(pminy);
        max_mx = max_mx.max(pmaxx);
        max_my = max_my.max(pmaxy);
        let interiors = p
            .interiors
            .iter()
            .map(|h| {
                h.iter()
                    .map(|&[lon, lat]| lon_lat_to_mercator01(lon, lat))
                    .collect::<Vec<_>>()
            })
            .filter(|h| h.len() >= 3)
            .collect();
        polys.push(MercPoly {
            min_mx: pminx,
            min_my: pminy,
            max_mx: pmaxx,
            max_my: pmaxy,
            exterior: ext,
            interiors,
        });
    }
    if polys.is_empty() {
        None
    } else {
        Some(MercMultiPoly {
            min_mx,
            min_my,
            max_mx,
            max_my,
            polys,
        })
    }
}

fn project_multiline(raw: &[Vec<[f64; 2]>]) -> Option<MercMultiLine> {
    let mut lines = Vec::new();
    let (mut min_mx, mut min_my, mut max_mx, mut max_my) = (
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    );
    for line in raw {
        if line.len() < 2 {
            continue;
        }
        let mline: Vec<[f64; 2]> = line
            .iter()
            .map(|&[lon, lat]| {
                let [mx, my] = lon_lat_to_mercator01(lon, lat);
                min_mx = min_mx.min(mx);
                min_my = min_my.min(my);
                max_mx = max_mx.max(mx);
                max_my = max_my.max(my);
                [mx, my]
            })
            .collect();
        lines.push(mline);
    }
    if lines.is_empty() {
        None
    } else {
        Some(MercMultiLine {
            min_mx,
            min_my,
            max_mx,
            max_my,
            lines,
        })
    }
}

fn covered_tiles_8k(
    min_mx: f64,
    min_my: f64,
    max_mx: f64,
    max_my: f64,
    zoom: u8,
) -> Option<(u32, u32, u32, u32)> {
    let n = 1_u32 << zoom;
    let nf = f64::from(n);
    let pad = CLIP_BUFFER / EXTENT_F;
    let x0 = ((min_mx * nf - pad).floor() as i64).clamp(0, i64::from(n) - 1) as u32;
    let x1 = ((max_mx * nf + pad).floor() as i64).clamp(0, i64::from(n) - 1) as u32;
    let y0 = ((min_my * nf - pad).floor() as i64).clamp(0, i64::from(n) - 1) as u32;
    let y1 = ((max_my * nf + pad).floor() as i64).clamp(0, i64::from(n) - 1) as u32;
    if x0 <= x1 && y0 <= y1 {
        Some((x0, y0, x1, y1))
    } else {
        None
    }
}

#[inline]
fn merc_to_8k(m: [f64; 2], n: f64, tx: u32, ty: u32) -> [f64; 2] {
    [
        (m[0] * n - f64::from(tx)) * EXTENT_F,
        (m[1] * n - f64::from(ty)) * EXTENT_F,
    ]
}

fn to_tile_8k_ring(ring: &[[f64; 2]], n: f64, tx: u32, ty: u32) -> Vec<[f64; 2]> {
    ring.iter().map(|&m| merc_to_8k(m, n, tx, ty)).collect()
}

fn clean_quantized_ring(ring: &[[f64; 2]]) -> Vec<(i32, i32)> {
    let mut out = Vec::with_capacity(ring.len());
    for &[x, y] in ring {
        let pt = (x.round() as i32, y.round() as i32);
        if out.last().copied() != Some(pt) {
            out.push(pt);
        }
    }
    if out.len() > 3 && out.first() == out.last() {
        out.pop();
    }
    if out.len() < 3 {
        return Vec::new();
    }
    let mut area2 = 0_i64;
    let mut prev = out.last().copied().unwrap_or((0, 0));
    for &cur in &out {
        area2 += i64::from(prev.0) * i64::from(cur.1) - i64::from(cur.0) * i64::from(prev.1);
        prev = cur;
    }
    if area2 == 0 { Vec::new() } else { out }
}

fn clip_segment_rect(
    a: [f64; 2],
    b: [f64; 2],
    min_v: f64,
    max_v: f64,
) -> Option<([f64; 2], [f64; 2])> {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let (mut t0, mut t1) = (0.0_f64, 1.0_f64);
    for (p, q) in [
        (-dx, a[0] - min_v),
        (dx, max_v - a[0]),
        (-dy, a[1] - min_v),
        (dy, max_v - a[1]),
    ] {
        if p.abs() < 1e-12 {
            if q < 0.0 {
                return None;
            }
        } else {
            let r = q / p;
            if p < 0.0 {
                if r > t1 {
                    return None;
                }
                t0 = t0.max(r);
            } else {
                if r < t0 {
                    return None;
                }
                t1 = t1.min(r);
            }
        }
    }
    Some((
        [a[0] + t0 * dx, a[1] + t0 * dy],
        [a[0] + t1 * dx, a[1] + t1 * dy],
    ))
}
