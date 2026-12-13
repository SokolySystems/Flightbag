//! Embedded global `SIMAPT01` aerodrome database pack and host loader.
//!
//! > **Warning — Experimental Prototype (Not for Navigation or Flight):**
//! > Unverified research dataset; never use for real-world navigation or flight.

#![no_std]

#[cfg(feature = "std")]
extern crate std;

use flightbag_core::{AirportDatabase, FlightbagError, airport};

#[cfg(feature = "std")]
use core::fmt;
#[cfg(feature = "std")]
use std::path::Path;
#[cfg(feature = "std")]
use std::sync::{Arc, OnceLock};

/// Embedded `SIMAPT01` binary airport pack (`global_airports.bin`).
pub const BUILTIN_PACK: &[u8] = include_bytes!("../data/global_airports.bin");

/// Decodes the embedded pack afresh, ensuring surveyed polar aerodromes (`NZSP`).
///
/// # Errors
///
/// Returns [`FlightbagError::InvalidAirportPack`] if the embedded pack is invalid.
pub fn decode_builtin() -> Result<AirportDatabase, FlightbagError> {
    decode_pack_with_surveyed(BUILTIN_PACK)
}

/// Decodes a `SIMAPT01` pack buffer and applies surveyed polar overrides (`NZSP`).
///
/// # Errors
///
/// Returns [`FlightbagError::InvalidAirportPack`] if `bytes` is invalid.
pub fn decode_pack_with_surveyed(bytes: &[u8]) -> Result<AirportDatabase, FlightbagError> {
    let mut records = airport::pack::decode_records(bytes)?;
    airport::surveyed::upsert_nzsp(&mut records);
    Ok(AirportDatabase::from_records(records))
}

/// Failure reading or decoding an external `SIMAPT01` pack file.
#[cfg(feature = "std")]
#[derive(Debug)]
pub enum AirportPackLoadError {
    /// I/O error reading the pack file.
    Io(std::io::Error),
    /// Pack bytes failed `SIMAPT01` validation.
    Pack(FlightbagError),
}

#[cfg(feature = "std")]
impl fmt::Display for AirportPackLoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "failed to read airport pack: {err}"),
            Self::Pack(err) => write!(f, "invalid airport pack: {err}"),
        }
    }
}

#[cfg(feature = "std")]
impl std::error::Error for AirportPackLoadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            Self::Pack(err) => Some(err),
        }
    }
}

/// Reads, CRC-verifies, and indexes a `SIMAPT01` pack file from disk,
/// preserving surveyed polar stations (`NZSP`).
///
/// # Errors
///
/// Returns [`AirportPackLoadError`] if the file cannot be read or decoded.
#[cfg(feature = "std")]
pub fn from_pack_file(path: &Path) -> Result<AirportDatabase, AirportPackLoadError> {
    let bytes = std::fs::read(path).map_err(AirportPackLoadError::Io)?;
    decode_pack_with_surveyed(&bytes).map_err(AirportPackLoadError::Pack)
}

/// Cached process-wide airport database, honouring `FLIGHTBAG_AIRPORT_PACK` when
/// set on native hosts and falling back to [`decode_builtin`].
#[cfg(feature = "std")]
#[must_use]
pub fn builtin() -> &'static Arc<AirportDatabase> {
    static BUILTIN: OnceLock<Arc<AirportDatabase>> = OnceLock::new();
    BUILTIN.get_or_init(|| load_from_env_or_builtin("FLIGHTBAG_AIRPORT_PACK"))
}

/// Loads the airport database from the path named by `env_var` on native hosts,
/// else `FLIGHTBAG_AIRPORT_PACK`, else [`decode_builtin`].
#[cfg(feature = "std")]
#[must_use]
pub fn load_from_env_or_builtin(env_var: &str) -> Arc<AirportDatabase> {
    #[cfg(not(target_arch = "wasm32"))]
    for var in [env_var, "FLIGHTBAG_AIRPORT_PACK"] {
        if let Some(path) = std::env::var_os(var)
            && let Ok(db) = from_pack_file(Path::new(&path))
        {
            return Arc::new(db);
        }
    }
    let _ = env_var;
    Arc::new(decode_builtin().unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use core::f64::consts::TAU;

    use flightbag_core::airport::geometry::{bearing_and_distance, offset_deg};
    use flightbag_core::{
        AerodromeTier, AirportIdx, ApproachLightSystem, AuthoritySource, FrequencyRole,
        LightGroupMask, RunwayEdgeLightIntensity, VerticalDatum, VgsiSide, VgsiSystem,
        egm96_undulation_m, globe_visible_radius_deg,
    };
    use world_core::WGS84;

    use super::*;

    fn db() -> &'static AirportDatabase {
        builtin()
    }

    fn code(idx: AirportIdx) -> &'static str {
        db().get(idx).unwrap().ids.primary.as_str()
    }

    #[test]
    fn the_builtin_pack_decodes_thousands_of_airports_worldwide() {
        let fresh = decode_builtin().unwrap();
        assert!(fresh.len() >= 6_000, "{} airports", fresh.len());
        assert!(
            fresh.runway_count() >= 9_000,
            "{} runways",
            fresh.runway_count()
        );
        assert_eq!(db().len(), fresh.len());
        let faa = fresh
            .records()
            .iter()
            .filter(|r| r.authority == AuthoritySource::FaaNasr)
            .count();
        assert!(
            faa >= 4_000 && fresh.len() - faa >= 3_000,
            "{faa} FAA of {}",
            fresh.len()
        );
        assert!(
            fresh
                .records()
                .iter()
                .filter(|r| r.authority == AuthoritySource::FaaNasr)
                .all(|r| r.effective_ymd == [2026, 11, 26])
        );
    }

    #[test]
    fn the_builtin_pack_re_encodes_byte_for_byte() {
        assert_eq!(db().to_pack_bytes().unwrap(), BUILTIN_PACK);
    }

    #[test]
    fn airports_answer_to_icao_faa_and_iata_codes() {
        for (query, primary) in [
            ("KEWR", "KEWR"),
            ("ewr", "KEWR"),
            ("47N", "47N"),
            ("DOV", "KDOV"),
            ("KDOV", "KDOV"),
            ("JFK", "KJFK"),
            ("KSFO", "KSFO"),
            ("ORD", "KORD"),
            ("OSH", "KOSH"),
            ("EGLL", "EGLL"),
            ("LHR", "EGLL"),
            ("RJTT", "RJTT"),
            ("HND", "RJTT"),
            ("LFPG", "LFPG"),
            ("CDG", "LFPG"),
            ("YSSY", "YSSY"),
            ("VNLK", "VNLK"),
            ("LOWI", "LOWI"),
            ("KADW", "KADW"),
            ("PGUA", "PGUA"),
            ("NZSP", "NZSP"),
            ("NPX", "NZSP"),
        ] {
            let (_, record) = db().by_code(query).unwrap();
            assert_eq!(record.ids.primary.as_str(), primary, "{query}");
        }
        assert!(db().by_code("").is_none());
        assert!(db().by_code("QQQQQ").is_none());
    }

    #[test]
    fn central_jersey_carries_its_surveyed_nasr_runway() {
        let (_, n47) = db().by_code("47N").unwrap();
        assert!((n47.elevation_msl_m - 26.18).abs() < 0.01);
        assert!((n47.mag_var_deg + 13.0).abs() < 1e-6);
        assert!(!n47.towered);
        assert_eq!(
            n47.primary_frequency_mhz(),
            Some((FrequencyRole::Ctaf, 122.7))
        );
        let r07 = n47
            .landing_runway("07", VerticalDatum::OrthometricMslEgm96)
            .unwrap();
        assert!((r07.displaced_threshold_m - 176.8).abs() < 1.0);
        let p_ecef = WGS84.to_ecef(
            r07.pavement_start.latitude_deg,
            r07.pavement_start.longitude_deg,
            r07.pavement_start.ellipsoidal_height_m,
        );
        let t_ecef = WGS84.to_ecef(
            r07.threshold.latitude_deg,
            r07.threshold.longitude_deg,
            r07.threshold.ellipsoidal_height_m,
        );
        let chord_shift = ((t_ecef.x_m - p_ecef.x_m).powi(2)
            + (t_ecef.y_m - p_ecef.y_m).powi(2)
            + (t_ecef.z_m - p_ecef.z_m).powi(2))
        .sqrt();
        assert!((chord_shift - r07.displaced_threshold_m).abs() < 0.2);
        assert!((r07.full_length_m - r07.landing_length_m - r07.displaced_threshold_m).abs() < 0.2);
        assert!(r07.far_elevation_msl_m < r07.start_elevation_msl_m - 5.0);
        assert!((r07.glidepath_rad.to_degrees() - 3.4).abs() < 0.05);
    }

    #[test]
    fn towered_fields_and_search_work_worldwide() {
        let (_, kewr) = db().by_code("KEWR").unwrap();
        assert!(kewr.towered);
        assert_eq!(kewr.tier, AerodromeTier::Tier1Major);
        assert_eq!(
            kewr.primary_frequency_mhz(),
            Some((FrequencyRole::Tower, 118.3))
        );
        let r22l = kewr
            .landing_runway("22L", VerticalDatum::OrthometricMslEgm96)
            .unwrap();
        assert!(r22l.displaced_threshold_m > 200.0);
        assert!(r22l.landing_length_m < r22l.full_length_m - 200.0);

        let markers = db().query_globe_visible(40.0, -74.0, 2.0, 200);
        assert!(markers.len() <= 200 && markers.len() > 50);
        let codes: std::vec::Vec<&str> = markers.iter().map(|&idx| code(idx)).collect();
        for featured in ["47N", "KEWR", "KDOV", "KJFK", "KORD"] {
            assert!(codes.contains(&featured), "{featured}");
        }
        assert!(globe_visible_radius_deg(9.0) < 1.0);
        let n47_idx = db()
            .nearest(40.5245, -74.5984, 5.0, AerodromeTier::Tier4Minor)
            .unwrap();
        assert_eq!(code(n47_idx), "47N");
        let antimeridian = db().nearest(-17.75, 177.45, 50.0, AerodromeTier::Tier2Regional);
        assert_eq!(antimeridian.map(code), Some("NFFN"));

        let curated = db().search("", 5);
        assert_eq!(
            curated
                .iter()
                .map(|&i| code(i))
                .collect::<std::vec::Vec<_>>(),
            ["KEWR", "47N", "KDOV", "KJFK", "KSFO"]
        );
        assert_eq!(code(*db().search("hnd", 5).first().unwrap()), "RJTT");
        assert_eq!(code(*db().search("heathrow", 5).first().unwrap()), "EGLL");
        assert_eq!(
            code(*db().search("central jersey", 5).first().unwrap()),
            "47N"
        );
        assert!(db().search("zzzzzzzz", 5).is_empty());
    }

    #[test]
    fn flightbag_graphs_and_polar_nzsp_are_exact() {
        let (_, egll) = db().by_code("EGLL").unwrap();
        let graph = egll.to_surface_graph(VerticalDatum::OrthometricMslEgm96);
        assert_eq!(graph.facility.as_str(), "EGLL");
        assert_eq!(graph.runway_ends.len(), 4);
        for end in &graph.runway_ends {
            let n = egm96_undulation_m(
                end.threshold.latitude_deg.to_radians(),
                end.threshold.longitude_deg.to_radians(),
            );
            assert!(end.threshold.ellipsoidal_height_m > 0.0 || n != 0.0);
        }
        let tower = egll.field_tower_viewpoint(VerticalDatum::OrthometricMslEgm96);
        let runway = egll.primary_runway().unwrap();
        let [a, b] = &runway.ends;
        let mid = ((a.lat_deg + b.lat_deg) * 0.5, (a.lon_deg + b.lon_deg) * 0.5);
        let (_, dist) = bearing_and_distance(mid, (tower.latitude_deg, tower.longitude_deg));
        assert!((dist - 180.0).abs() < 1.0, "{dist}");

        let (nzsp_idx, nzsp) = db().by_code("NZSP").unwrap();
        assert_eq!(
            db().search("South Pole", 5).first().copied(),
            Some(nzsp_idx)
        );
        assert_eq!(
            db().nearest(-90.0, 0.0, 10.0, AerodromeTier::Tier1Major),
            Some(nzsp_idx)
        );
        assert_eq!(nzsp.runways.len(), 1);
        let across_pole = offset_deg((-89.9975, 139.2729), 200.0_f64.to_radians(), 3_658.0);
        let (brg, len) = bearing_and_distance((-89.9975, 139.2729), across_pole);
        assert!((brg.to_degrees() % TAU.to_degrees() - 200.0).abs() < 1e-4);
        assert!((len - 3_658.0).abs() < 0.05);
    }

    #[test]
    fn nasr_lighting_and_vgsi_round_trip_for_acceptance_airports() {
        let datum = VerticalDatum::OrthometricMslEgm96;

        // 47N: P2L 3.4 deg / 3.3 deg + LIRL
        let (_, n47) = db().by_code("47N").unwrap();
        let n47_07 = n47.landing_runway("07", datum).unwrap();
        assert_eq!(n47_07.edge_lights, RunwayEdgeLightIntensity::Low);
        assert_eq!(
            n47_07.vgsi,
            VgsiSystem::Apapi2 {
                side: VgsiSide::Left
            }
        );
        assert!((n47_07.glidepath_rad.to_degrees() - 3.4).abs() < 0.05);
        assert_eq!(
            n47_07.reciprocal_vgsi,
            VgsiSystem::Apapi2 {
                side: VgsiSide::Left
            }
        );
        let n47_25 = n47.landing_runway("25", datum).unwrap();
        assert!((n47_25.glidepath_rad.to_degrees() - 3.3).abs() < 0.05);

        // N51: P2L + REIL + MIRL + PAPI OPR CONSLY + CTAF PCL for MIRL & REIL
        let (_, n51) = db().by_code("N51").unwrap();
        let n51_04 = n51.landing_runway("04", datum).unwrap();
        assert_eq!(n51_04.edge_lights, RunwayEdgeLightIntensity::Medium);
        assert_eq!(
            n51_04.vgsi,
            VgsiSystem::Apapi2 {
                side: VgsiSide::Left
            }
        );
        assert!(n51_04.has_reil && n51_04.reciprocal_has_reil);
        assert!(n51_04.lighting_policy.pcl_freq_khz.is_some());
        assert!(
            n51_04
                .lighting_policy
                .pcl_groups
                .contains(LightGroupMask::EDGE)
        );
        assert!(
            n51_04
                .lighting_policy
                .pcl_groups
                .contains(LightGroupMask::REIL)
        );
        assert!(
            n51_04
                .lighting_policy
                .continuous_groups
                .contains(LightGroupMask::VGSI)
        );
        assert!(
            !n51_04
                .lighting_policy
                .pcl_groups
                .contains(LightGroupMask::VGSI)
        );

        // SMQ: 12 P2R 3.0 deg, 30 P2L 4.0 deg, REIL, MIRL, PCL 118.325 MHz
        let (_, smq) = db().by_code("SMQ").unwrap();
        let smq_12 = smq.landing_runway("12", datum).unwrap();
        assert_eq!(smq_12.edge_lights, RunwayEdgeLightIntensity::Medium);
        assert_eq!(
            smq_12.vgsi,
            VgsiSystem::Apapi2 {
                side: VgsiSide::Right
            }
        );
        assert!((smq_12.glidepath_rad.to_degrees() - 3.0).abs() < 0.05);
        assert!(smq_12.has_reil);
        assert_eq!(smq_12.lighting_policy.pcl_freq_khz, Some(118_325));
        assert!(
            smq_12
                .lighting_policy
                .pcl_groups
                .contains(LightGroupMask::VGSI)
        );
        let smq_30 = smq.landing_runway("30", datum).unwrap();
        assert_eq!(
            smq_30.vgsi,
            VgsiSystem::Apapi2 {
                side: VgsiSide::Left
            }
        );
        assert!((smq_30.glidepath_rad.to_degrees() - 4.0).abs() < 0.05);

        // KEWR: 11/29 P4R, 04R/22L ALSF2, 04L MALSR, 29 VGSI azimuth 4 deg left
        let (_, kewr) = db().by_code("KEWR").unwrap();
        let ewr_11 = kewr.landing_runway("11", datum).unwrap();
        assert_eq!(
            ewr_11.vgsi,
            VgsiSystem::Papi4 {
                side: VgsiSide::Right
            }
        );
        assert_eq!(
            ewr_11.reciprocal_vgsi,
            VgsiSystem::Papi4 {
                side: VgsiSide::Right
            }
        );
        let ewr_29 = kewr.landing_runway("29", datum).unwrap();
        assert_eq!(ewr_29.vgsi_azimuth_deg, [4, 10]);
        let ewr_04r = kewr.landing_runway("04R", datum).unwrap();
        assert_eq!(ewr_04r.approach_lights, ApproachLightSystem::Alsf2);
        assert_eq!(
            ewr_04r.reciprocal_approach_lights,
            ApproachLightSystem::Alsf2
        );
        assert!((ewr_04r.glidepath_rad.to_degrees() - 2.95).abs() < 0.02);
        let ewr_04l = kewr.landing_runway("04L", datum).unwrap();
        assert_eq!(ewr_04l.approach_lights, ApproachLightSystem::Malsr);

        // KDOV: 01 ALSF2 + RCLL + TDZL, 19 ALSF1
        let (_, kdov) = db().by_code("KDOV").unwrap();
        let dov_01 = kdov.landing_runway("01", datum).unwrap();
        assert_eq!(dov_01.edge_lights, RunwayEdgeLightIntensity::High);
        assert_eq!(dov_01.approach_lights, ApproachLightSystem::Alsf2);
        assert!(dov_01.has_centerline_lights && dov_01.has_tdz_lights);
        assert_eq!(
            dov_01.reciprocal_approach_lights,
            ApproachLightSystem::Alsf1
        );

        // KACY: 22 V4L (2-bar left VASI)
        let (_, kacy) = db().by_code("KACY").unwrap();
        let acy_22 = kacy.landing_runway("22", datum).unwrap();
        assert_eq!(
            acy_22.vgsi,
            VgsiSystem::Vasi {
                bars: 2,
                side: VgsiSide::Left
            }
        );
    }
}
