use alloc::boxed::Box;
use alloc::vec;
use libm::sqrt;
use world_core::WGS84;

use super::pack::crc32;
use super::{
    AerodromeTier, AirportDatabase, AirportFrequency, AirportIds, AirportLightingPolicy,
    AirportRecord, ApproachLightSystem, CompactCode, DEFAULT_VGSI_AZIMUTH_DEG, FrequencyRole,
    LightGroupMask, LightingSchedule, RunwayEdgeLightIntensity, RunwayEndRecord, RunwayRecord,
    RunwaySurfaceKind, VgsiSide, VgsiSystem, facility_code_of, magnetic_heading_deg,
};
use crate::{AuthoritySource, FlightbagError, VerticalDatum};

fn sample_airport() -> AirportRecord {
    let ids = AirportIds::new(
        CompactCode::parse("KTWO"),
        CompactCode::parse("T02"),
        CompactCode::parse("TWO"),
    )
    .unwrap();
    let facility = facility_code_of(ids.primary).unwrap();
    let region_code = CompactCode::parse("US-CA").unwrap();
    let end_09 = RunwayEndRecord {
        designator: CompactCode::parse("09").unwrap(),
        lat_deg: 34.0,
        lon_deg: -118.02,
        elevation_msl_m: 97.536,
        displaced_threshold_m: 150.0,
        true_heading_deg: 90.0,
        magnetic_heading_deg: magnetic_heading_deg(90.0, 11.0),
        glidepath_deg: 3.0,
        has_ils: true,
        vgsi: VgsiSystem::Papi4 {
            side: VgsiSide::Left,
        },
        vgsi_azimuth_deg: [8, 7],
        approach_lights: ApproachLightSystem::Alsf2,
        has_reil: false,
        has_centerline_lights: true,
        has_tdz_lights: true,
    };
    let end_27 = RunwayEndRecord {
        designator: CompactCode::parse("27").unwrap(),
        lat_deg: 34.0,
        lon_deg: -117.98,
        elevation_msl_m: 100.584,
        displaced_threshold_m: 0.0,
        true_heading_deg: 270.0,
        magnetic_heading_deg: magnetic_heading_deg(270.0, 11.0),
        glidepath_deg: 3.4,
        has_ils: false,
        vgsi: VgsiSystem::Apapi2 {
            side: VgsiSide::Right,
        },
        vgsi_azimuth_deg: DEFAULT_VGSI_AZIMUTH_DEG,
        approach_lights: ApproachLightSystem::Malsr,
        has_reil: true,
        has_centerline_lights: false,
        has_tdz_lights: false,
    };
    let runway = RunwayRecord {
        id: CompactCode::parse("09/27").unwrap(),
        length_m: 3048.0,
        width_m: 45.72,
        surface: RunwaySurfaceKind::Asphalt,
        edge_lights: RunwayEdgeLightIntensity::High,
        ends: [end_09, end_27],
    };
    let mut rec = AirportRecord {
        ids,
        facility,
        name: "East Intl".into(),
        municipality: "Easton".into(),
        country_iso2: *b"US",
        region_code,
        lat_deg: 34.0,
        lon_deg: -118.0,
        elevation_msl_m: 100.0,
        mag_var_deg: 11.0,
        towered: true,
        tier: AerodromeTier::Tier1Major,
        longest_runway_m: 3048.0,
        hard_surface: true,
        authority: AuthoritySource::FaaNasr,
        effective_ymd: [2026, 10, 29],
        lighting: AirportLightingPolicy {
            schedule: LightingSchedule::SeeRemarks,
            pcl_freq_khz: Some(118_325),
            pcl_groups: LightGroupMask::EDGE.union(LightGroupMask::REIL),
            continuous_groups: LightGroupMask::VGSI,
        },
        runways: Box::from([runway]),
        frequencies: Box::from([AirportFrequency {
            role: FrequencyRole::Tower,
            khz: 118_300,
        }]),
    };
    rec.classify();
    rec
}

#[test]
fn crc32_matches_the_ieee_check_value() {
    assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    assert_eq!(crc32(b""), 0);
}

#[test]
fn a_pack_round_trips_records_to_the_centimetre() {
    let original = AirportDatabase::from_records(vec![sample_airport()]);
    let bytes = original.to_pack_bytes().unwrap();
    assert_eq!(bytes.get(..8), Some(b"SIMAPT01".as_slice()));
    let decoded = AirportDatabase::from_pack_bytes(&bytes).unwrap();
    assert_eq!(decoded.len(), original.len());
    assert_eq!(
        decoded.to_pack_bytes().unwrap(),
        bytes,
        "re-encoding is byte-identical"
    );
    let a = original.records().first().unwrap();
    let b = decoded.records().first().unwrap();
    assert!((a.lat_deg - b.lat_deg).abs() <= 5e-8 && (a.lon_deg - b.lon_deg).abs() <= 5e-8);
    let r09 = b
        .landing_runway("09", VerticalDatum::OrthometricMslEgm96)
        .unwrap();
    let a_ecef = WGS84.to_ecef(
        r09.pavement_start.latitude_deg,
        r09.pavement_start.longitude_deg,
        r09.pavement_start.ellipsoidal_height_m,
    );
    let t_ecef = WGS84.to_ecef(
        r09.threshold.latitude_deg,
        r09.threshold.longitude_deg,
        r09.threshold.ellipsoidal_height_m,
    );
    let chord_shift = sqrt(
        (t_ecef.x_m - a_ecef.x_m).powi(2)
            + (t_ecef.y_m - a_ecef.y_m).powi(2)
            + (t_ecef.z_m - a_ecef.z_m).powi(2),
    );
    assert!((chord_shift - r09.displaced_threshold_m).abs() < 0.5);
    assert_eq!(r09.edge_lights, RunwayEdgeLightIntensity::High);
    assert_eq!(
        r09.vgsi,
        VgsiSystem::Papi4 {
            side: VgsiSide::Left
        }
    );
    assert_eq!(r09.vgsi_azimuth_deg, [8, 7]);
    assert_eq!(r09.approach_lights, ApproachLightSystem::Alsf2);
    assert!(r09.has_centerline_lights && r09.has_tdz_lights && !r09.has_reil);
    assert_eq!(
        r09.reciprocal_vgsi,
        VgsiSystem::Apapi2 {
            side: VgsiSide::Right
        }
    );
    assert_eq!(r09.reciprocal_approach_lights, ApproachLightSystem::Malsr);
    assert!(r09.reciprocal_has_reil);
    assert_eq!(r09.lighting_policy.pcl_freq_khz, Some(118_325));
    assert!(
        r09.lighting_policy
            .continuous_groups
            .contains(LightGroupMask::VGSI)
    );
}

#[test]
fn an_odd_magnetic_heading_and_runway_id_survive_the_pack() {
    let mut rec = sample_airport();
    let mut runway = *rec.runways.first().unwrap();
    runway.id = CompactCode::parse("NE/SW").unwrap();
    runway.ends[0].magnetic_heading_deg = 1.25;
    rec.runways = vec![runway].into_boxed_slice();
    let bytes = AirportDatabase::from_records(vec![rec])
        .to_pack_bytes()
        .unwrap();
    let decoded = AirportDatabase::from_pack_bytes(&bytes).unwrap();
    let runway = decoded.records().first().unwrap().runways.first().unwrap();
    assert_eq!(runway.id.as_str(), "NE/SW");
    assert_eq!(runway.ends[0].magnetic_heading_deg, 1.25);
}

#[test]
fn damaged_packs_are_rejected() {
    let bytes = AirportDatabase::from_records(vec![sample_airport()])
        .to_pack_bytes()
        .unwrap();
    let rejected = |buf: &[u8]| {
        matches!(
            AirportDatabase::from_pack_bytes(buf),
            Err(FlightbagError::InvalidAirportPack(_))
        )
    };
    let mut flipped = bytes.clone();
    if let Some(last) = flipped.last_mut() {
        *last ^= 0x40;
    }
    assert!(rejected(&flipped), "CRC catches a flipped bit");
    assert!(rejected(bytes.get(..bytes.len() - 1).unwrap_or(&[])));
    let mut magic = bytes.clone();
    if let Some(b0) = magic.get_mut(0) {
        *b0 = b'X';
    }
    assert!(rejected(&magic));
    let mut version = bytes.clone();
    if let Some(b8) = version.get_mut(8) {
        *b8 = 9;
    }
    assert!(rejected(&version));
    let mut trailing = bytes.clone();
    trailing.push(0);
    assert!(rejected(&trailing));
    assert!(rejected(&[]));
}
