use super::*;
use crate::dtpp::ParsedDtppRecord;

/// A plate at airport `faa` (`icao` may be empty) in `state`.
fn plate(faa: &str, icao: &str, state: &str) -> DtppVolumeRecord {
    DtppVolumeRecord {
        record: ParsedDtppRecord {
            airport_ident: if icao.is_empty() { faa } else { icao }.to_owned(),
            faa_ident: faa.to_owned(),
            icao_ident: icao.to_owned(),
            chart_code: "IAP".to_owned(),
            chart_name: format!("RNAV (GPS) RWY 1 {faa}"),
            pdf_name: format!("{faa}.PDF"),
            cifp_ident: String::new(),
        },
        state: state.to_owned(),
    }
}

fn volume(records: Vec<DtppVolumeRecord>) -> DtppVolume {
    DtppVolume {
        id: "XX-1".to_owned(),
        records,
    }
}

#[test]
fn each_state_gets_its_airports_padded_and_rounded_outward() {
    let positions = AirportPositions::from_entries([
        ("KEWR", 40.6925, -74.168_667, "NJ"),
        ("KACY", 39.457_583, -74.577_167, "NJ"),
        ("KLGA", 40.777_245, -73.872_608, "NY"),
    ]);
    let vol = volume(vec![
        plate("EWR", "KEWR", "NJ"),
        plate("EWR", "KEWR", "NJ"),
        plate("ACY", "KACY", "NJ"),
        plate("LGA", "KLGA", "NY"),
    ]);
    let coverage = volume_coverage(&vol, &positions).unwrap();
    assert_eq!(
        coverage.boxes,
        [
            [-74.778, 39.257, -73.968, 40.893],
            [-74.073, 40.577, -73.672, 40.978],
        ]
    );
    assert_eq!(coverage.bounds, [-74.778, 39.257, -73.672, 40.978]);
    assert!(coverage.unplaced.is_empty());
}

#[test]
fn a_state_either_side_of_the_antimeridian_is_split_there() {
    // Shemya and Adak lie west of 180°, Anchorage and Barrow east of it.
    let positions = AirportPositions::from_entries([
        ("PASY", 52.712, 174.114, "AK"),
        ("PADK", 51.878, -176.646, "AK"),
        ("PANC", 61.174, -149.998, "AK"),
        ("PABR", 71.285, -156.766, "AK"),
    ]);
    let vol = volume(vec![
        plate("SYA", "PASY", "AK"),
        plate("ADK", "PADK", "AK"),
        plate("ANC", "PANC", "AK"),
        plate("BRW", "PABR", "AK"),
    ]);
    let coverage = volume_coverage(&vol, &positions).unwrap();
    assert_eq!(
        coverage.boxes,
        [
            [173.914, 51.678, 180.0, 71.485],
            [-180.0, 51.678, -149.798, 71.485],
        ]
    );
    assert_eq!(
        coverage.bounds,
        [-180.0, 51.678, 180.0, 71.485],
        "bounds never wraps, so it spans every longitude"
    );
    for b in &coverage.boxes {
        assert!(b[0] < b[2] && b[1] < b[3] && b[0] >= -180.0 && b[2] <= 180.0);
    }
}

#[test]
fn padding_past_the_antimeridian_splits_off_a_sliver() {
    let positions = AirportPositions::from_entries([("PAAT", 52.83, 179.9, "AK")]);
    let coverage = volume_coverage(&volume(vec![plate("ATU", "PAAT", "AK")]), &positions).unwrap();
    assert_eq!(
        coverage.boxes,
        [[179.7, 52.63, 180.0, 53.03], [-180.0, 52.63, -179.9, 53.03]]
    );
}

#[test]
fn lookup_falls_back_to_the_faa_ident_and_checks_the_state() {
    let positions = AirportPositions::from_entries([
        // Filed by FAA identifier: no four-letter ICAO code.
        ("Z13", 60.9, -161.43, "AK"),
        // The same identifier elsewhere is not this airport.
        ("ABC", 30.0, -90.0, "LA"),
        // NASR files Midway as `QM`; the d-TPP records say `UM`.
        ("PMDY", 28.2, -177.38, "QM"),
    ]);
    let vol = volume(vec![
        plate("Z13", "PFZK", "AK"),
        plate("ABC", "", "TX"),
        plate("MDY", "PMDY", "UM"),
    ]);
    let coverage = volume_coverage(&vol, &positions).unwrap();
    assert_eq!(coverage.boxes.len(), 2);
    assert_eq!(coverage.unplaced, ["ABC"]);
}

#[test]
fn no_position_at_all_gives_no_coverage() {
    let vol = volume(vec![plate("EWR", "KEWR", "NJ")]);
    assert_eq!(volume_coverage(&vol, &AirportPositions::default()), None);
}
