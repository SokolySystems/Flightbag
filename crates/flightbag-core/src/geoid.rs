//! The EGM96 geoid and vertical datum conversions (`h = H + N`).

mod table;

use libm::{floor, fmod};
use table::{COLUMNS, EGM96_DECIMETRES, ROWS, SPACING_DEG};

/// Reference vertical surface for terrain elevation, obstacle heights, or
/// aerodrome field elevations.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum VerticalDatum {
    /// Mean sea level (the EGM96 geoid), as published DEMs (Terrarium) and
    /// FAA NASR field elevations report.
    #[default]
    OrthometricMslEgm96,
    /// Height above the WGS84 reference ellipsoid.
    EllipsoidWgs84,
}

impl VerticalDatum {
    /// Converts `raw_m` in `self` to a WGS84 ellipsoidal height in metres.
    #[must_use]
    pub fn to_ellipsoidal_m(self, lat_deg: f64, lon_deg: f64, raw_m: f64) -> f64 {
        let undulation = egm96_undulation_deg(lat_deg, lon_deg);
        match self {
            Self::OrthometricMslEgm96 => raw_m + undulation,
            Self::EllipsoidWgs84 => raw_m,
        }
    }

    /// Converts `raw_m` in `self` to an EGM96 orthometric MSL height in metres.
    #[must_use]
    pub fn to_orthometric_m(self, lat_deg: f64, lon_deg: f64, raw_m: f64) -> f64 {
        let undulation = egm96_undulation_deg(lat_deg, lon_deg);
        match self {
            Self::OrthometricMslEgm96 => raw_m,
            Self::EllipsoidWgs84 => raw_m - undulation,
        }
    }

    /// Returns `(ellipsoidal_m, orthometric_m)` for `raw_m` in this datum.
    #[must_use]
    pub fn heights_m(self, lat_deg: f64, lon_deg: f64, raw_m: f64) -> (f64, f64) {
        let undulation = egm96_undulation_deg(lat_deg, lon_deg);
        match self {
            Self::OrthometricMslEgm96 => (raw_m + undulation, raw_m),
            Self::EllipsoidWgs84 => (raw_m, raw_m - undulation),
        }
    }
}

/// EGM96 geoid undulation `N` at a geodetic latitude and longitude in radians,
/// metres: mean sea level is `N` above the WGS84 ellipsoid, so `h = H + N`.
#[must_use]
pub fn egm96_undulation_m(lat_rad: f64, lon_rad: f64) -> f64 {
    if !(lat_rad.is_finite() && lon_rad.is_finite()) {
        return 0.0;
    }
    egm96_undulation_deg(lat_rad.to_degrees(), lon_rad.to_degrees())
}

/// EGM96 geoid undulation `N` at a geodetic latitude and longitude in degrees,
/// metres: mean sea level is `N` above the WGS84 ellipsoid, so `h = H + N`.
#[must_use]
pub fn egm96_undulation_deg(lat_deg: f64, lon_deg: f64) -> f64 {
    if !(lat_deg.is_finite() && lon_deg.is_finite()) {
        return 0.0;
    }
    let last_row = (ROWS - 1) as f64;
    let row = ((90.0 - lat_deg) / SPACING_DEG).clamp(0.0, last_row);
    let mut lon_wrapped = fmod(lon_deg, 360.0);
    if lon_wrapped < 0.0 {
        lon_wrapped += 360.0;
    }
    let column = lon_wrapped / SPACING_DEG;
    let row_floor = floor(row);
    let col_floor = floor(column);
    // `row` is clamped and `column` lies in `0..72`, so both truncations fit.
    let row0 = (row_floor as usize).min(ROWS - 2);
    let column0 = (col_floor as usize) % COLUMNS;
    let column1 = (column0 + 1) % COLUMNS;
    let fy = row - row0 as f64;
    let fx = column - col_floor;
    let north = lerp(node(row0, column0), node(row0, column1), fx);
    let south = lerp(node(row0 + 1, column0), node(row0 + 1, column1), fx);
    lerp(north, south, fy)
}

/// Converts EGM96 orthometric MSL height (metres) to WGS84 ellipsoidal height.
#[must_use]
pub fn msl_egm96_to_ellipsoidal_m(lat_rad: f64, lon_rad: f64, msl_m: f64) -> f64 {
    msl_m + egm96_undulation_m(lat_rad, lon_rad)
}

/// Converts WGS84 ellipsoidal height (metres) to EGM96 orthometric MSL height.
#[must_use]
pub fn ellipsoidal_to_msl_egm96_m(lat_rad: f64, lon_rad: f64, ellipsoidal_m: f64) -> f64 {
    ellipsoidal_m - egm96_undulation_m(lat_rad, lon_rad)
}

fn node(row: usize, column: usize) -> f64 {
    EGM96_DECIMETRES
        .get(row * COLUMNS + column)
        .map_or(0.0, |&decimetres| f64::from(decimetres) * 0.1)
}

fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn egm96_key_locations_and_bounds() {
        for (lat, lon) in [(39.13, -75.47), (40.69, -74.17)] {
            let n = egm96_undulation_deg(lat, lon);
            assert!((-37.0..=-30.0).contains(&n), "{lat},{lon}: {n}");
        }
        assert!(egm96_undulation_deg(4.5, 78.5) < -95.0);
        assert!(egm96_undulation_deg(-6.0, 147.0) > 60.0);
        assert!(egm96_undulation_deg(60.0, -25.0) > 50.0);
        assert_eq!(egm96_undulation_m(f64::NAN, 0.0), 0.0);
        assert_eq!(egm96_undulation_m(0.0, f64::INFINITY), 0.0);

        let expected = EGM96_DECIMETRES
            .get(10 * COLUMNS + 57)
            .copied()
            .unwrap_or_default();
        assert_eq!(egm96_undulation_deg(40.0, -75.0), f64::from(expected) * 0.1);
        assert_eq!(egm96_undulation_deg(40.0, 285.0), f64::from(expected) * 0.1);
    }

    #[test]
    fn vertical_datum_round_trip() {
        let msl =
            ellipsoidal_to_msl_egm96_m(39.13_f64.to_radians(), -75.47_f64.to_radians(), 250.0);
        let back = msl_egm96_to_ellipsoidal_m(39.13_f64.to_radians(), -75.47_f64.to_radians(), msl);
        assert!((back - 250.0).abs() <= 1e-12);

        let (ell, ortho) = VerticalDatum::OrthometricMslEgm96.heights_m(39.13, -75.47, 100.0);
        assert_eq!(ortho, 100.0);
        assert!(ell < 100.0);
    }
}
