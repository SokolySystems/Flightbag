//! Geometry sampling for FAA segments in CRS84.
const EARTH_RADIUS_M: f64 = 6_371_000.0;
const METRES_PER_NM: f64 = 1_852.0;

#[derive(Clone, Debug, Default)]
pub(super) struct SegmentScratch {
    pub(super) kind: String,
    pub(super) positions: Vec<[f64; 2]>,
    pub(super) radius_val: Option<f64>,
    pub(super) radius_uom: String,
    pub(super) start_angle_deg: Option<f64>,
    pub(super) end_angle_deg: Option<f64>,
}

#[derive(Clone, Debug, Default)]
pub(super) struct PatchScratch {
    pub(super) current_ring: Vec<[f64; 2]>,
    pub(super) rings: Vec<Vec<[f64; 2]>>,
}

pub(super) fn append_segment_points(seg: &SegmentScratch, out_ring: &mut Vec<[f64; 2]>) {
    match seg.kind.as_str() {
        "CircleByCenterPoint" => {
            if let (Some(&[clon, clat]), Some(radius)) = (seg.positions.first(), seg.radius_val) {
                let radius_m = radius_to_metres(radius, &seg.radius_uom);
                let steps: usize = 64;
                for idx in 0..steps {
                    let math_deg = (idx as f64) * (360.0 / (steps as f64));
                    out_ring.push(geodesic_point_from_math_angle(
                        clon, clat, radius_m, math_deg,
                    ));
                }
            }
        }
        "ArcByCenterPoint" => {
            if let (Some(&[clon, clat]), Some(radius), Some(start_deg), Some(end_deg)) = (
                seg.positions.first(),
                seg.radius_val,
                seg.start_angle_deg,
                seg.end_angle_deg,
            ) {
                let radius_m = radius_to_metres(radius, &seg.radius_uom);
                let sweep = end_deg - start_deg;
                let steps = ((sweep.abs() / 3.0).ceil() as usize).clamp(8, 128);
                for idx in 0..=steps {
                    let frac = (idx as f64) / (steps as f64);
                    let math_deg = start_deg + frac * sweep;
                    out_ring.push(geodesic_point_from_math_angle(
                        clon, clat, radius_m, math_deg,
                    ));
                }
            }
        }
        _ => {
            out_ring.extend_from_slice(&seg.positions);
        }
    }
}

/// Evaluates a spherical geodesic offset at radius `dist_m` and GML `CRS84` math angle `math_deg`
/// (`0° = +East`, `+90° = +North`, matching FAA `ArcByCenterPoint` `startAngle`/`endAngle`).
pub(super) fn geodesic_point_from_math_angle(
    clon_deg: f64,
    clat_deg: f64,
    dist_m: f64,
    math_deg: f64,
) -> [f64; 2] {
    let bearing_rad = (90.0 - math_deg).to_radians();
    let ang_dist = dist_m / EARTH_RADIUS_M;
    let lat1 = clat_deg.to_radians();
    let lon1 = clon_deg.to_radians();

    let sin_lat2 = lat1.sin() * ang_dist.cos() + lat1.cos() * ang_dist.sin() * bearing_rad.cos();
    let lat2 = sin_lat2.clamp(-1.0, 1.0).asin();
    let y = bearing_rad.sin() * ang_dist.sin() * lat1.cos();
    let x = ang_dist.cos() - lat1.sin() * lat2.sin();
    let lon2 = lon1 + y.atan2(x);

    let mut lon_deg = lon2.to_degrees();
    if lon_deg > 180.0 {
        lon_deg -= 360.0;
    } else if lon_deg < -180.0 {
        lon_deg += 360.0;
    }
    [lon_deg, lat2.to_degrees()]
}

fn radius_to_metres(val: f64, uom: &str) -> f64 {
    match uom.to_ascii_uppercase().as_str() {
        "M" => val,
        "KM" => val * 1_000.0,
        "FT" => val * 0.3048,
        "MI" => val * 1_609.344,
        _ => val * METRES_PER_NM,
    }
}

pub(super) fn parse_lon_lat_pairs(text: &str) -> Vec<[f64; 2]> {
    let mut nums = text
        .split_whitespace()
        .filter_map(|tok| tok.parse::<f64>().ok());
    let mut pts = Vec::new();
    while let (Some(lon), Some(lat)) = (nums.next(), nums.next()) {
        pts.push([lon, lat]);
    }
    pts
}
