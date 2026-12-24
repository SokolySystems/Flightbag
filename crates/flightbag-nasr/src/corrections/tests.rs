use std::collections::BTreeSet;

use super::*;
use crate::cycles::{CycleSpec, resolve_cycle};

/// The authorities whose manifests carry a correction; a row for another one would do nothing.
const CORRECTABLE: [&str; 5] = [
    "faa_nasr",
    "faa_nasr_waypoints",
    "faa_cifp",
    "faa_dtpp",
    "faa_airport_surface",
];

#[test]
fn every_row_names_one_cycle_of_a_correctable_authority() {
    let mut seen = BTreeSet::new();
    for row in CORRECTIONS {
        assert!(CORRECTABLE.contains(&row.authority), "{row:?}");
        assert!(row.number >= 1, "{row:?}");
        assert!(!row.reason.trim().is_empty(), "{row:?}");
        assert!(!row.reason.contains("  "), "{row:?}");
        assert!(
            seen.insert((row.authority, row.effective_date)),
            "a second row for {row:?} would never be found"
        );
        let spec = CycleSpec::parse(row.effective_date).expect("a date");
        let cycle = resolve_cycle(spec, time::OffsetDateTime::UNIX_EPOCH).expect("a cycle");
        assert_eq!(
            cycle.effective_date, row.effective_date,
            "{row:?} starts no cycle"
        );
    }
}

#[test]
fn a_correction_is_found_for_its_own_cycle_and_authority_only() {
    let found = correction_of("faa_cifp", "2026-12-24").expect("corrected");
    assert_eq!(found.number, 1);
    assert_eq!(correction_of("faa_cifp", "2027-01-21"), None);
    assert_eq!(correction_of("faa_nasr", "2026-12-24"), None);
}
