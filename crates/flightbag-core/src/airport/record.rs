//! Where an airport's runways, synthesized tower, and reference point sit
//! in either vertical datum, plus surface graphs and surveyed landing geometry.

use alloc::vec::Vec;
use core::f64::consts::FRAC_PI_2;

use libm::sqrt;
use world_core::{Ecef, GeodeticPosition, WGS84};

use super::geometry::{bearing_and_distance, offset_deg, rem_euclid_f64};
use super::lighting::{
    AirportLightingPolicy, ApproachLightSystem, DEFAULT_VGSI_AZIMUTH_DEG, RunwayEdgeLightIntensity,
    VgsiSystem,
};
use super::model::{
    AirportRecord, CompactCode, FrequencyRole, RunwayEndRecord, RunwayRecord, RunwaySurfaceKind,
};
use crate::{
    AirportSurfaceGraph, AuthoritySource, RunwayDesignator, RunwayEndSpec, VerticalDatum,
    egm96_undulation_m, msl_egm96_to_ellipsoidal_m,
};

/// Default visual/instrument glidepath when none is published (`3.0°`).
const DEFAULT_GLIDEPATH_DEG: f64 = 3.0;

/// Surveyed 3D landing geometry for one runway end, preserving displaced
/// landing threshold, opposite-end slope, published glidepath angle, and
/// navdata authority provenance.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LandingRunwayGeometry {
    /// Runway-end designator (`01`, `22L`, `07`, `02T`).
    pub designator: CompactCode,
    /// Physical pavement start `(lat, lon, ellipsoidal_height_m)` in the selected datum.
    pub pavement_start: GeodeticPosition,
    /// Landing threshold `(lat, lon, ellipsoidal_height_m)`, displaced inward by
    /// [`Self::displaced_threshold_m`] along the runway chord.
    pub threshold: GeodeticPosition,
    /// Opposite physical pavement end `(lat, lon, ellipsoidal_height_m)`.
    pub far_end: GeodeticPosition,
    /// Full physical pavement length between the two surveyed ends, metres.
    pub full_length_m: f64,
    /// Published displaced landing threshold distance from [`Self::pavement_start`], metres.
    pub displaced_threshold_m: f64,
    /// Published displaced landing threshold distance at the opposite end (`far_end`), metres.
    pub reciprocal_displaced_m: f64,
    /// Landing distance available from [`Self::threshold`] to [`Self::far_end`], metres.
    pub landing_length_m: f64,
    /// Published runway width, metres.
    pub width_m: f64,
    /// True bearing (`rad`, `[0, 2π)`) at [`Self::threshold`] toward [`Self::far_end`].
    pub true_bearing_rad: f64,
    /// Published visual/approach glidepath angle (`rad`).
    pub glidepath_rad: f64,
    /// Surveyed pavement-start elevation above MSL, metres.
    pub start_elevation_msl_m: f64,
    /// Landing-threshold elevation above MSL, metres.
    pub threshold_elevation_msl_m: f64,
    /// Surveyed opposite-end elevation above MSL, metres.
    pub far_elevation_msl_m: f64,
    /// Published aerodrome reference elevation (`ARP`, highest usable landing-area point), metres MSL.
    pub field_elevation_msl_m: f64,
    /// Runway surface classification (`Asphalt`, `PavedTurf`, `Turf`, `Gravel`, ...).
    pub surface: RunwaySurfaceKind,
    /// Navdata authority this runway geometry came from.
    pub authority: AuthoritySource,
    /// Effective date `[year, month, day]` of [`Self::authority`]'s edition.
    pub effective_ymd: [u16; 3],
    /// Whether an air traffic control tower operates at this airport.
    pub towered: bool,
    /// Runway edge lighting intensity class (`HIRL` / `MIRL` / `LIRL` / `NSTD` / `None`).
    pub edge_lights: RunwayEdgeLightIntensity,
    /// An ILS (or LOC/GS family) approach serves the primary threshold.
    pub has_ils: bool,
    /// Visual glide slope indicator serving the primary threshold.
    pub vgsi: VgsiSystem,
    /// Usable VGSI horizontal half-sectors `[left_deg, right_deg]` for the primary threshold.
    pub vgsi_azimuth_deg: [u8; 2],
    /// Approach lighting system serving the primary threshold.
    pub approach_lights: ApproachLightSystem,
    /// Runway End Identifier Lights (`REIL`) serving the primary threshold.
    pub has_reil: bool,
    /// Runway Centerline Lights (`RCLL`) available for the primary threshold.
    pub has_centerline_lights: bool,
    /// Touchdown Zone Lights (`TDZL`) available for the primary threshold.
    pub has_tdz_lights: bool,
    /// An ILS (or LOC/GS family) approach serves the reciprocal threshold.
    pub reciprocal_has_ils: bool,
    /// Visual glide slope indicator serving the reciprocal threshold.
    pub reciprocal_vgsi: VgsiSystem,
    /// Usable VGSI horizontal half-sectors `[left_deg, right_deg]` for the reciprocal threshold.
    pub reciprocal_vgsi_azimuth_deg: [u8; 2],
    /// Approach lighting system serving the reciprocal threshold.
    pub reciprocal_approach_lights: ApproachLightSystem,
    /// Runway End Identifier Lights (`REIL`) serving the reciprocal threshold.
    pub reciprocal_has_reil: bool,
    /// Runway Centerline Lights (`RCLL`) available for the reciprocal threshold.
    pub reciprocal_has_centerline_lights: bool,
    /// Touchdown Zone Lights (`TDZL`) available for the reciprocal threshold.
    pub reciprocal_has_tdz_lights: bool,
    /// Airport-wide lighting schedule and Pilot-Controlled Lighting (PCL) policy.
    pub lighting_policy: AirportLightingPolicy,
}

/// Vertical tolerance band (`±3 m`) around surveyed runway-end and field (`ARP`) elevations
/// for DO-315B onboard terrain database fusion.
const ONBOARD_DEM_MARGIN_M: f64 = 3.0;
/// Maximum deviation from surveyed bounds before a DEM sample is rejected as unrelated/corrupt.
const ONBOARD_DEM_REJECT_M: f64 = 12.0;

impl LandingRunwayGeometry {
    /// Builds [`LandingRunwayGeometry`] from a [`RunwayEndSpec`] whose threshold height is
    /// expressed directly on the ellipsoid (`EllipsoidWgs84`).
    #[must_use]
    pub fn from_runway_end_spec(spec: &RunwayEndSpec) -> Self {
        Self::from_runway_end_spec_in_datum(spec, VerticalDatum::EllipsoidWgs84)
    }

    /// Builds [`LandingRunwayGeometry`] from a [`RunwayEndSpec`] whose threshold height is
    /// expressed in `datum`.
    #[must_use]
    pub fn from_runway_end_spec_in_datum(spec: &RunwayEndSpec, datum: VerticalDatum) -> Self {
        let thr_lat = spec.threshold.latitude_deg;
        let thr_lon = spec.threshold.longitude_deg;
        let thr_h = spec.threshold.ellipsoidal_height_m;
        let thr_msl = match datum {
            VerticalDatum::OrthometricMslEgm96 => {
                thr_h - egm96_undulation_m(thr_lat.to_radians(), thr_lon.to_radians())
            }
            VerticalDatum::EllipsoidWgs84 => thr_h,
        };
        let (far_lat, far_lon) =
            offset_deg((thr_lat, thr_lon), spec.true_bearing_rad, spec.length_m);
        Self {
            pavement_start: GeodeticPosition::wgs84(thr_lat, thr_lon, thr_h),
            threshold: GeodeticPosition::wgs84(thr_lat, thr_lon, thr_h),
            far_end: GeodeticPosition::wgs84(far_lat, far_lon, thr_h),
            designator: CompactCode::parse(spec.designator.as_str()).unwrap_or_default(),
            full_length_m: spec.length_m,
            displaced_threshold_m: 0.0,
            reciprocal_displaced_m: 0.0,
            landing_length_m: spec.length_m,
            width_m: spec.width_m,
            true_bearing_rad: spec.true_bearing_rad,
            glidepath_rad: DEFAULT_GLIDEPATH_DEG.to_radians(),
            start_elevation_msl_m: thr_msl,
            threshold_elevation_msl_m: thr_msl,
            far_elevation_msl_m: thr_msl,
            field_elevation_msl_m: thr_msl,
            surface: RunwaySurfaceKind::Paved,
            authority: AuthoritySource::OpenStreetMap,
            effective_ymd: [1970, 1, 1],
            towered: false,
            edge_lights: RunwayEdgeLightIntensity::None,
            has_ils: false,
            vgsi: VgsiSystem::None,
            vgsi_azimuth_deg: DEFAULT_VGSI_AZIMUTH_DEG,
            approach_lights: ApproachLightSystem::None,
            has_reil: false,
            has_centerline_lights: false,
            has_tdz_lights: false,
            reciprocal_has_ils: false,
            reciprocal_vgsi: VgsiSystem::None,
            reciprocal_vgsi_azimuth_deg: DEFAULT_VGSI_AZIMUTH_DEG,
            reciprocal_approach_lights: ApproachLightSystem::None,
            reciprocal_has_reil: false,
            reciprocal_has_centerline_lights: false,
            reciprocal_has_tdz_lights: false,
            lighting_policy: AirportLightingPolicy::default(),
        }
    }

    /// Whether runway edge lighting is installed.
    #[must_use]
    pub const fn is_lighted(&self) -> bool {
        self.edge_lights.is_lighted()
    }

    /// Physical MSL envelope `[min_msl_m, max_msl_m]` bounded by the surveyed runway ends
    /// and the published aerodrome elevation (`ARP`).
    #[must_use]
    pub fn valid_surface_msl_range(&self) -> (f64, f64) {
        let lo = self.start_elevation_msl_m.min(self.far_elevation_msl_m) - ONBOARD_DEM_MARGIN_M;
        let hi = self
            .start_elevation_msl_m
            .max(self.far_elevation_msl_m)
            .max(self.field_elevation_msl_m)
            + ONBOARD_DEM_MARGIN_M;
        (lo, hi)
    }

    /// Refines longitudinal endpoint and displaced-threshold elevations from an onboard
    /// terrain database (`sample_msl(lat_deg, lon_deg)`), gated by [`Self::valid_surface_msl_range`].
    #[must_use]
    pub fn with_onboard_dem(
        &self,
        datum: VerticalDatum,
        mut sample_msl: impl FnMut(f64, f64) -> Option<f64>,
    ) -> Self {
        let (lo, hi) = self.valid_surface_msl_range();
        let mut refine = |point: GeodeticPosition, surveyed_msl: f64| -> (GeodeticPosition, f64) {
            let (lat, lon) = (point.latitude_deg, point.longitude_deg);
            let Some(dem_msl) = sample_msl(lat, lon).filter(|h| h.is_finite()) else {
                return (point, surveyed_msl);
            };
            if dem_msl < lo - ONBOARD_DEM_REJECT_M || dem_msl > hi + ONBOARD_DEM_REJECT_M {
                return (point, surveyed_msl);
            }
            let msl = dem_msl.clamp(lo, hi);
            (
                GeodeticPosition::wgs84(lat, lon, ellipsoidal_m(datum, lat, lon, msl)),
                msl,
            )
        };
        let (pavement_start, start_elevation_msl_m) =
            refine(self.pavement_start, self.start_elevation_msl_m);
        let (threshold, threshold_elevation_msl_m) =
            refine(self.threshold, self.threshold_elevation_msl_m);
        let (far_end, far_elevation_msl_m) = refine(self.far_end, self.far_elevation_msl_m);
        Self {
            pavement_start,
            threshold,
            far_end,
            start_elevation_msl_m,
            threshold_elevation_msl_m,
            far_elevation_msl_m,
            ..*self
        }
    }
}

/// How far abeam the primary runway's midpoint a synthesized tower stands.
const TOWER_ABEAM_M: f64 = 180.0;
/// Synthesized tower cab height above the field: towered, then CTAF.
const TOWER_CAB_M: (f32, f32) = (38.0, 14.0);

fn ellipsoidal_m(datum: VerticalDatum, lat_deg: f64, lon_deg: f64, msl_m: f64) -> f64 {
    match datum {
        VerticalDatum::OrthometricMslEgm96 => {
            msl_egm96_to_ellipsoidal_m(lat_deg.to_radians(), lon_deg.to_radians(), msl_m)
        }
        VerticalDatum::EllipsoidWgs84 => msl_m,
    }
}

impl RunwayEndRecord {
    /// The runway end on WGS84 at its surveyed elevation, as an ellipsoidal height in `datum`.
    #[must_use]
    pub fn threshold_position(&self, datum: VerticalDatum) -> GeodeticPosition {
        let height = ellipsoidal_m(
            datum,
            self.lat_deg,
            self.lon_deg,
            f64::from(self.elevation_msl_m),
        );
        GeodeticPosition::wgs84(self.lat_deg, self.lon_deg, height)
    }
}

impl RunwayRecord {
    /// The two ends as `Flightbag` runway-end specs, each threshold at its
    /// runway end with height supplied by `height_m`, bearing and length
    /// measured between the surveyed ends. `None` for an end whose designator
    /// [`RunwayDesignator`] rejects.
    pub fn end_specs(
        &self,
        height_m: impl Fn(&RunwayEndRecord) -> f64,
    ) -> [Option<RunwayEndSpec>; 2] {
        let [a, b] = &self.ends;
        let (bearing_ab, length) =
            bearing_and_distance((a.lat_deg, a.lon_deg), (b.lat_deg, b.lon_deg));
        let (bearing_ba, _) = bearing_and_distance((b.lat_deg, b.lon_deg), (a.lat_deg, a.lon_deg));
        let spec = |end: &RunwayEndRecord, bearing: f64| {
            Some(RunwayEndSpec {
                designator: RunwayDesignator::parse(end.designator.as_str()).ok()?,
                threshold: GeodeticPosition::wgs84(end.lat_deg, end.lon_deg, height_m(end)),
                true_bearing_rad: bearing,
                length_m: length,
                width_m: f64::from(self.width_m),
            })
        };
        [spec(a, bearing_ab), spec(b, bearing_ba)]
    }

    /// The 3D midpoint between the two ends on WGS84, degrees.
    fn midpoint_deg(&self) -> (f64, f64) {
        let [a, b] = &self.ends;
        let ea = WGS84.to_ecef(a.lat_deg, a.lon_deg, 0.0);
        let eb = WGS84.to_ecef(b.lat_deg, b.lon_deg, 0.0);
        let mid_ecef = Ecef {
            x_m: 0.5 * (ea.x_m + eb.x_m),
            y_m: 0.5 * (ea.y_m + eb.y_m),
            z_m: 0.5 * (ea.z_m + eb.z_m),
        };
        let (lat_deg, lon_deg, _) = WGS84.from_ecef(mid_ecef);
        (lat_deg, lon_deg)
    }
}

impl AirportRecord {
    /// The aerodrome reference point at the field elevation, as an ellipsoidal height in `datum`.
    #[must_use]
    pub fn arp_position(&self, datum: VerticalDatum) -> GeodeticPosition {
        let height = ellipsoidal_m(
            datum,
            self.lat_deg,
            self.lon_deg,
            f64::from(self.elevation_msl_m),
        );
        GeodeticPosition::wgs84(self.lat_deg, self.lon_deg, height)
    }

    /// The longest runway.
    #[must_use]
    pub fn primary_runway(&self) -> Option<&RunwayRecord> {
        self.runways
            .iter()
            .max_by(|a, b| a.length_m.total_cmp(&b.length_m))
    }

    /// Synthesized field/tower camera viewpoint abeam the primary runway's midpoint at field
    /// elevation plus cab height (38 m towered, 14 m CTAF), expressed in `datum`.
    #[must_use]
    pub fn field_tower_viewpoint(&self, datum: VerticalDatum) -> GeodeticPosition {
        let (lat, lon) = self
            .primary_runway()
            .map_or((self.lat_deg, self.lon_deg), |runway| {
                let [_, b] = &runway.ends;
                let mid = runway.midpoint_deg();
                let (bearing, _) = bearing_and_distance(mid, (b.lat_deg, b.lon_deg));
                offset_deg(
                    mid,
                    rem_euclid_f64(bearing + FRAC_PI_2, core::f64::consts::TAU),
                    TOWER_ABEAM_M,
                )
            });
        let cab = if self.towered {
            TOWER_CAB_M.0
        } else {
            TOWER_CAB_M.1
        };
        let msl = f64::from(self.elevation_msl_m + cab);
        GeodeticPosition::wgs84(lat, lon, ellipsoidal_m(datum, lat, lon, msl))
    }

    /// The frequency to call first, megahertz: tower when present, else CTAF, else UNICOM.
    #[must_use]
    pub fn primary_frequency_mhz(&self) -> Option<(FrequencyRole, f64)> {
        [
            FrequencyRole::Tower,
            FrequencyRole::Ctaf,
            FrequencyRole::Unicom,
        ]
        .into_iter()
        .find_map(|role| {
            self.frequencies
                .iter()
                .find(|frequency| frequency.role == role)
                .map(|frequency| (role, frequency.mhz()))
        })
    }

    /// The [`AirportSurfaceGraph`] synthesized from surveyed runway ends in `datum`
    /// (with empty taxiways, hold-shorts, and stands).
    #[must_use]
    pub fn to_surface_graph(&self, datum: VerticalDatum) -> AirportSurfaceGraph {
        let runway_ends: Vec<RunwayEndSpec> = self
            .runways
            .iter()
            .flat_map(|runway| {
                runway.end_specs(|end| {
                    ellipsoidal_m(
                        datum,
                        end.lat_deg,
                        end.lon_deg,
                        f64::from(end.elevation_msl_m),
                    )
                })
            })
            .flatten()
            .collect();
        AirportSurfaceGraph {
            facility: self.facility,
            reference_point: self.arp_position(datum),
            runway_ends,
            taxi_edges: Vec::new(),
            hold_short_nodes: Vec::new(),
            parking_spots: Vec::new(),
        }
    }

    /// Surveyed 3D landing geometry for runway end `designator` (`"01"`, `"22L"`, `"07"`, `"02T"`),
    /// accounting for published [`RunwayEndRecord::displaced_threshold_m`], opposite-end elevation
    /// grade, and [`RunwayEndRecord::glidepath_deg`] in `datum`.
    #[must_use]
    pub fn landing_runway(
        &self,
        designator: &str,
        datum: VerticalDatum,
    ) -> Option<LandingRunwayGeometry> {
        let (runway, end, far) = self.find_runway_end(designator)?;
        let a_ecef = WGS84.to_ecef(end.lat_deg, end.lon_deg, 0.0);
        let b_ecef = WGS84.to_ecef(far.lat_deg, far.lon_deg, 0.0);
        let dx = b_ecef.x_m - a_ecef.x_m;
        let dy = b_ecef.y_m - a_ecef.y_m;
        let dz = b_ecef.z_m - a_ecef.z_m;
        let full_length_m = sqrt(dx * dx + dy * dy + dz * dz);
        let clamp_disp = |raw: f32, span: f64| {
            if raw.is_finite() {
                f64::from(raw).clamp(0.0, (span - 60.0).max(0.0))
            } else {
                0.0
            }
        };
        let displaced_threshold_m = clamp_disp(end.displaced_threshold_m, full_length_m);
        let frac = if full_length_m > 1.0 {
            displaced_threshold_m / full_length_m
        } else {
            0.0
        };
        let (thr_lat, thr_lon, _) = WGS84.from_ecef(Ecef {
            x_m: a_ecef.x_m + dx * frac,
            y_m: a_ecef.y_m + dy * frac,
            z_m: a_ecef.z_m + dz * frac,
        });
        let (start_elevation_msl_m, far_elevation_msl_m) = (
            f64::from(end.elevation_msl_m),
            f64::from(far.elevation_msl_m),
        );
        let threshold_elevation_msl_m =
            start_elevation_msl_m + (far_elevation_msl_m - start_elevation_msl_m) * frac;
        let (true_bearing_rad, landing_length_m) =
            bearing_and_distance((thr_lat, thr_lon), (far.lat_deg, far.lon_deg));
        let reciprocal_displaced_m = clamp_disp(far.displaced_threshold_m, landing_length_m);
        let gp_deg = f64::from(end.glidepath_deg);
        let glidepath_rad = if (0.5..=12.0).contains(&gp_deg) {
            gp_deg
        } else {
            DEFAULT_GLIDEPATH_DEG
        }
        .to_radians();
        let field_elevation_msl_m = if self.elevation_msl_m.is_finite() {
            f64::from(self.elevation_msl_m)
        } else {
            start_elevation_msl_m.max(far_elevation_msl_m)
        };
        let geo = |lat: f64, lon: f64, msl: f64| {
            GeodeticPosition::wgs84(lat, lon, ellipsoidal_m(datum, lat, lon, msl))
        };
        Some(LandingRunwayGeometry {
            designator: end.designator,
            pavement_start: geo(end.lat_deg, end.lon_deg, start_elevation_msl_m),
            threshold: geo(thr_lat, thr_lon, threshold_elevation_msl_m),
            far_end: geo(far.lat_deg, far.lon_deg, far_elevation_msl_m),
            full_length_m,
            displaced_threshold_m,
            reciprocal_displaced_m,
            landing_length_m,
            width_m: f64::from(runway.width_m),
            true_bearing_rad,
            glidepath_rad,
            start_elevation_msl_m,
            threshold_elevation_msl_m,
            far_elevation_msl_m,
            field_elevation_msl_m,
            surface: runway.surface,
            authority: self.authority,
            effective_ymd: self.effective_ymd,
            towered: self.towered,
            edge_lights: runway.edge_lights,
            has_ils: end.has_ils,
            vgsi: end.vgsi,
            vgsi_azimuth_deg: end.vgsi_azimuth_deg,
            approach_lights: end.approach_lights,
            has_reil: end.has_reil,
            has_centerline_lights: end.has_centerline_lights,
            has_tdz_lights: end.has_tdz_lights,
            reciprocal_has_ils: far.has_ils,
            reciprocal_vgsi: far.vgsi,
            reciprocal_vgsi_azimuth_deg: far.vgsi_azimuth_deg,
            reciprocal_approach_lights: far.approach_lights,
            reciprocal_has_reil: far.has_reil,
            reciprocal_has_centerline_lights: far.has_centerline_lights,
            reciprocal_has_tdz_lights: far.has_tdz_lights,
            lighting_policy: self.lighting,
        })
    }

    fn find_runway_end<'a>(
        &'a self,
        designator: &str,
    ) -> Option<(&'a RunwayRecord, &'a RunwayEndRecord, &'a RunwayEndRecord)> {
        let target = designator.trim();
        let parsed_target = RunwayDesignator::parse(target).ok();
        let matches_end = |end: &RunwayEndRecord| {
            end.designator.as_str().eq_ignore_ascii_case(target)
                || RunwayDesignator::parse(end.designator.as_str())
                    .ok()
                    .zip(parsed_target)
                    .is_some_and(|(a, b)| a == b)
        };
        self.runways.iter().find_map(|rwy| {
            let [a, b] = &rwy.ends;
            if matches_end(a) {
                Some((rwy, a, b))
            } else if matches_end(b) {
                Some((rwy, b, a))
            } else {
                None
            }
        })
    }
}
