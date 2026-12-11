//! Small-distance 3D tangent-plane geodesy for runways and great-circle
//! distance for the globe index, free of polar `1 / cos(lat)` singularities.

use core::f64::consts::TAU;

use libm::{asin, atan2, cos, fmod, hypot, sin, sqrt};
use world_core::{GeodeticPosition, LocalTangentPlane, Ned};

/// Mean Earth radius, metres (IUGG).
pub const MEAN_EARTH_RADIUS_M: f64 = 6_371_008.8;

/// Wrapped Euclidean remainder in `[0, modulus)`.
pub(crate) fn rem_euclid_f64(value: f64, modulus: f64) -> f64 {
    let rem = fmod(value, modulus);
    if rem < 0.0 { rem + modulus.abs() } else { rem }
}

/// Initial true bearing at `from` (radians, `[0, 2π)`) and WGS84 chord
/// distance (metres) to `to` (`(lat_deg, lon_deg)`), accurate to `< 0.05 m`
/// over runway lengths anywhere on Earth including right across `±90°`.
#[must_use]
pub fn bearing_and_distance(from: (f64, f64), to: (f64, f64)) -> (f64, f64) {
    let Ok(local) = LocalTangentPlane::new(GeodeticPosition::wgs84(from.0, from.1, 0.0)) else {
        return (0.0, 0.0);
    };
    let Ok(ned) = local.to_ned(GeodeticPosition::wgs84(to.0, to.1, 0.0)) else {
        return (0.0, 0.0);
    };
    let horiz = hypot(ned.east_m, ned.north_m);
    let bearing = if horiz > 0.0 {
        rem_euclid_f64(atan2(ned.east_m, ned.north_m), TAU)
    } else {
        0.0
    };
    (bearing, hypot(horiz, ned.down_m))
}

/// The point `(lat_deg, lon_deg)` reached by stepping `distance_m` from
/// `origin` (`(lat_deg, lon_deg)`) along `bearing_rad` in the 3D WGS84
/// tangent plane at `origin`.
#[must_use]
pub fn offset_deg(origin: (f64, f64), bearing_rad: f64, distance_m: f64) -> (f64, f64) {
    let Ok(local) = LocalTangentPlane::new(GeodeticPosition::wgs84(origin.0, origin.1, 0.0)) else {
        return origin;
    };
    let moved = local.to_geodetic(Ned {
        north_m: distance_m * cos(bearing_rad),
        east_m: distance_m * sin(bearing_rad),
        down_m: 0.0,
    });
    (moved.latitude_deg, moved.longitude_deg)
}

/// Central angle between two points on the sphere, radians (haversine).
#[must_use]
pub fn central_angle_rad(a: (f64, f64), b: (f64, f64)) -> f64 {
    let (lat_a, lat_b) = (a.0.to_radians(), b.0.to_radians());
    let d_lat = lat_b - lat_a;
    let d_lon = (b.1 - a.1).to_radians();
    let s_lat = sin(d_lat * 0.5);
    let s_lon = sin(d_lon * 0.5);
    let h = s_lat * s_lat + cos(lat_a) * cos(lat_b) * s_lon * s_lon;
    2.0 * asin(sqrt(h).clamp(0.0, 1.0))
}
