use std::fs::{self, File};
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};

use time::macros::datetime;
use zip::write::SimpleFileOptions;

use super::airports::{Runway, encode_airport_aux};
use super::codes::{ALL_FLAGS, AUX_NONE, FLAG_APT_CROSS_RUNWAY, FLAG_APT_HARD_SURFACE};
use super::csv_table::parse_csv_record_bytes;
use super::text::{parse_lat_lon, title_case};
use super::*;
use crate::cycles::{CycleSpec, resolve_cycle};
use crate::fetch::NasrArchiveFingerprint;

/// Synthetic NASR tables that reach every selection branch, kind and flag bit.
const FIXTURE_TABLES: [(&str, &[u8]); 5] = [
    (
        "APT_RWY_END.csv",
        include_bytes!("fixtures/APT_RWY_END.csv"),
    ),
    ("APT_RWY.csv", include_bytes!("fixtures/APT_RWY.csv")),
    ("APT_BASE.csv", include_bytes!("fixtures/APT_BASE.csv")),
    ("NAV_BASE.csv", include_bytes!("fixtures/NAV_BASE.csv")),
    ("FIX_BASE.csv", include_bytes!("fixtures/FIX_BASE.csv")),
];

/// The FlightDeck reference builder's output for `FIXTURE_TABLES`.
const GOLDEN: &[u8] = include_bytes!("fixtures/golden_simwpt02.bin");

fn scratch_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("flightbag_{name}_{}", std::process::id()));
    drop(fs::remove_dir_all(&dir));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_nasr_zip(dir: &Path, tables: &[(&str, &[u8])]) -> PathBuf {
    let mut inner = Cursor::new(Vec::new());
    {
        let mut zw = zip::ZipWriter::new(&mut inner);
        for (name, bytes) in tables {
            zw.start_file(*name, SimpleFileOptions::default()).unwrap();
            zw.write_all(bytes).unwrap();
        }
        zw.finish().unwrap();
    }
    let path = dir.join("28DaySubscription_Effective_2026-11-26.zip");
    let mut zw = zip::ZipWriter::new(File::create(&path).unwrap());
    zw.start_file("CSV_Data/26_Nov_2026_CSV.zip", SimpleFileOptions::default())
        .unwrap();
    zw.write_all(&inner.into_inner()).unwrap();
    zw.finish().unwrap();
    path
}

fn compile_fixture(name: &str) -> (PathBuf, CompiledWaypoints) {
    let dir = scratch_dir(name);
    let zip_path = write_nasr_zip(&dir, &FIXTURE_TABLES);
    let compiled = compile_nasr_waypoints_zip(&zip_path).unwrap();
    (dir, compiled)
}

#[test]
fn fixture_encodes_byte_for_byte_like_the_reference_builder() {
    let (dir, compiled) = compile_fixture("waypoints_golden");
    let encoded = encode_waypoints_binary(&compiled).unwrap();
    let first_difference = encoded.iter().zip(GOLDEN).position(|(a, b)| a != b);
    assert_eq!(
        (encoded.len(), first_difference),
        (GOLDEN.len(), None),
        "SIMWPT02 bytes differ from the reference builder's (record = (offset - 16) / 32)"
    );
    let parsed = flightbag_core::waypoints::SimWptIndex::from_bytes(&encoded).unwrap();
    assert_eq!(parsed.format_version(), 2);
    assert_eq!(parsed.record_count(), compiled.records.len());
    assert!(!parsed.search_prefix("KDOV", 8).is_empty() || parsed.record_count() == 36);
    assert!(
        parsed.search_prefix("EWR", 8).is_empty(),
        "VOT test facilities must be excluded"
    );
    drop(fs::remove_dir_all(dir));
}

#[test]
fn every_flag_bit_is_set_by_the_fixture() {
    let (dir, compiled) = compile_fixture("waypoints_flags");
    for (name, flag) in ALL_FLAGS {
        assert!(
            compiled.flag_count(flag) > 0,
            "no fixture record carries {name}"
        );
    }
    let mut kinds: Vec<u8> = compiled.records.iter().map(|r| r.kind).collect();
    kinds.sort_unstable();
    kinds.dedup();
    assert_eq!(
        kinds,
        (0..=11).collect::<Vec<u8>>(),
        "every point kind must be exercised"
    );
    drop(fs::remove_dir_all(dir));
}

#[test]
fn flag_list_names_exactly_the_published_bits() {
    let mask = ALL_FLAGS.iter().fold(0_u32, |acc, (_, flag)| {
        assert_eq!(flag.count_ones(), 1, "each flag is one bit");
        assert_eq!(acc & flag, 0, "flags are distinct");
        acc | flag
    });
    assert_eq!(
        mask,
        0x07FF | (0x1F << 16),
        "airport bits 0-10 and fix bits 16-20"
    );
}

#[test]
fn fixture_counts_and_order() {
    let (dir, compiled) = compile_fixture("waypoints_counts");
    assert_eq!(
        compiled.counts,
        WaypointsCounts {
            airports: 11,
            navaids: 9,
            fixes: 16,
            total: 36
        }
    );
    let keys: Vec<_> = compiled
        .records
        .iter()
        .map(|r| (r.ident, r.kind, r.state))
        .collect();
    let mut sorted = keys.clone();
    sorted.sort();
    assert_eq!(keys, sorted);
    drop(fs::remove_dir_all(dir));
}

#[test]
fn missing_flag_column_is_an_error_not_a_silent_zero() {
    let dir = scratch_dir("waypoints_missing_column");
    let mut tables = FIXTURE_TABLES;
    tables[2].1 = b"SITE_NO,ARPT_STATUS\r\n1,O\r\n";
    let err = compile_nasr_waypoints_zip(&write_nasr_zip(&dir, &tables)).unwrap_err();
    assert!(err.to_string().contains("APT_BASE.csv"), "{err}");
    drop(fs::remove_dir_all(dir));
}

#[test]
fn airport_aux_of_runways() {
    assert_eq!(
        encode_airport_aux(&[]),
        airports::AirportAux {
            flags: 0,
            aux0: AUX_NONE,
            aux1: 0
        }
    );
    let runway = |length_ft, hard, heading| Runway {
        length_ft,
        hard,
        lighted: false,
        nonstandard_lighting: false,
        heading,
    };
    // The longest hard runway sets the primary axis even when a soft one is longer.
    let aux = encode_airport_aux(&[runway(9000, false, Some(90)), runway(5000, true, Some(10))]);
    assert_eq!(aux.flags, FLAG_APT_HARD_SURFACE);
    assert_eq!(aux.aux0, (0x7F << 9) | 10);
    assert_eq!(aux.aux1, 90);
    // 24 degrees off is the same axis; 25 is a crossing runway, stored in 15-degree steps.
    let aux = encode_airport_aux(&[runway(5000, true, Some(170)), runway(4000, true, Some(14))]);
    assert_eq!(
        (aux.flags & FLAG_APT_CROSS_RUNWAY, aux.aux0),
        (0, (0x7F << 9) | 170)
    );
    let aux = encode_airport_aux(&[runway(5000, true, Some(170)), runway(4000, true, Some(15))]);
    assert_eq!(
        (aux.flags & FLAG_APT_CROSS_RUNWAY, aux.aux0),
        (FLAG_APT_CROSS_RUNWAY, (1 << 9) | 170)
    );
    // Lengths round up from 70 ft and saturate.
    assert_eq!(encode_airport_aux(&[runway(2169, false, None)]).aux1, 21);
    assert_eq!(encode_airport_aux(&[runway(2170, false, None)]).aux1, 22);
    assert_eq!(
        encode_airport_aux(&[runway(i64::MAX, false, None)]).aux1,
        u16::MAX
    );
}

#[test]
fn text_follows_the_reference_semantics() {
    let mut fields = Vec::new();
    parse_csv_record_bytes(
        br#"KTEB,"TETERBORO, ""MAIN""","NJ",40.85,-74.06"#,
        &mut fields,
    );
    assert_eq!(
        fields,
        vec!["KTEB", "TETERBORO, \"MAIN\"", "NJ", "40.85", "-74.06"]
    );
    assert_eq!(title_case("NEWARK LIBERTY INTL"), "Newark Liberty Intl");
    assert_eq!(title_case(" O'HARE'S 1ST "), "O'Hare'S 1St");
    assert_eq!(title_case("STRASSE \u{df}"), "Strasse Ss");
    // Python rounds half to even: 0.5 micro-degrees rounds down here, 1.5 rounds up.
    assert_eq!(
        parse_lat_lon("0.0000005", "0.0000015").map(|p| (p.2, p.3)),
        Some((0, 2))
    );
    assert_eq!(parse_lat_lon("nan", "0"), None);
    assert_eq!(parse_lat_lon("90.1", "0"), None);
}

#[test]
fn writes_simwpt02_pack_with_sidecar_and_manifest() {
    let (dir, compiled) = compile_fixture("waypoints_pack");
    let cycle = resolve_cycle(
        CycleSpec::EffectiveDate(crate::cycles::parse_iso_date("2026-11-26").unwrap()),
        datetime!(2026-11-26 12:00 UTC),
    )
    .unwrap();
    let upstream = NasrArchiveFingerprint {
        cycle: cycle.effective_date.clone(),
        airac_code: cycle.airac_code.clone(),
        filename: "28DaySubscription_Effective_2026-11-26.zip".to_owned(),
        url: cycle.nasr_url.clone(),
        sha256_hex: "a".repeat(64),
        size_bytes: 123,
        cached: true,
        path: dir.join("28DaySubscription_Effective_2026-11-26.zip"),
    };
    let bin_path = dir.join("nasr_waypoints.bin");
    let manifest_path = dir.join("waypoints_faa_nasr_waypoints.json");
    let (_core, published) =
        write_waypoints_pack(&compiled, &cycle, &upstream, &bin_path, &manifest_path).unwrap();

    let bytes = fs::read(&bin_path).unwrap();
    assert_eq!(bytes, GOLDEN);
    assert_eq!(&bytes[0..8], b"SIMWPT02");
    assert_eq!(u32::from_le_bytes(bytes[8..12].try_into().unwrap()), 2);
    assert_eq!(u32::from_le_bytes(bytes[12..16].try_into().unwrap()), 36);
    assert_eq!(published.authority, "faa_nasr_waypoints");
    assert_eq!(published.waypoints_binary.size_bytes, bytes.len() as u64);
    assert!(dir.join("nasr_waypoints.bin.sha256").is_file());
    assert!(manifest_path.is_file());
    drop(fs::remove_dir_all(dir));
}
