use flightbag_nasr::charts::resolve_chart_cycle;
use flightbag_nasr::cycles::CycleSpec;
use sha2::{Digest, Sha256};
use time::macros::datetime;

use super::*;
use crate::window::build_cycle_index;
use crate::{IpfsOptions, build_rolling_manifest};

const AUTHORITY: &str = "faa_vfr_sectional_chartpack";

/// Writes two small fake sheet packs and their catalogue under `root/split`.
fn split_output(root: &Path, tamper: bool) -> PathBuf {
    let split = root.join("split");
    fs::create_dir_all(&split).unwrap();
    let mut sheets = Vec::new();
    for (id, name, bounds) in [
        ("new-york", "New York", [-77.0, 40.0, -71.0, 44.0]),
        ("point-barrow", "Point Barrow", [-162.0, 68.0, -147.0, 72.0]),
    ] {
        let bytes = format!("MLCHART1 {id}").into_bytes();
        fs::write(split.join(format!("{id}.chartpack")), &bytes).unwrap();
        let sha = if tamper {
            "0".repeat(64)
        } else {
            flightbag_core::lower_hex(&Sha256::digest(&bytes))
        };
        sheets.push(serde_json::json!({
            "id": id, "name": name, "file": format!("{id}.chartpack"),
            "bytes": bytes.len(), "sha256": sha, "bounds_deg": bounds, "max_zoom": 12
        }));
    }
    let catalogue = serde_json::json!({
        "format": "chartpack-catalogue", "version": 1, "title": "T", "sheets": sheets
    });
    let path = split.join("catalogue.json");
    fs::write(&path, serde_json::to_vec(&catalogue).unwrap()).unwrap();
    path
}

fn source(catalogue: &Path) -> ChartSetSource<'_> {
    ChartSetSource {
        catalogue,
        authority: AUTHORITY,
        file_prefix: "sectional-",
        upstream_url: "https://aeronav.faa.gov/visual/10-29-2026/All_Files/Sectional.zip",
        upstream_sha256_hex: "c4832ca4e41fa329e90a9d59fe390b3891d0324c87d784f9927541253c56f9fc",
    }
}

#[test]
fn every_sheet_is_a_release_entry_with_its_bounds_and_stays_off_the_site() {
    let root = std::env::temp_dir().join("flightbag_test_chart_set");
    drop(fs::remove_dir_all(&root));
    let catalogue = split_output(&root, false);
    let cycle = resolve_chart_cycle(CycleSpec::Current, datetime!(2026-11-12 12:00 UTC)).unwrap();
    let cycles = root.join("cycles");
    let cycle_dir = cycles.join(&cycle.effective_date);
    let written = write_chart_set(&source(&catalogue), &cycle, &cycle_dir).unwrap();
    assert_eq!(written.len(), 2);
    assert!(
        cycle_dir
            .join("sectional-new-york.chartpack.sha256")
            .is_file()
    );
    assert!(
        cycle_dir
            .join(format!("chart_{AUTHORITY}.point-barrow.json"))
            .is_file()
    );

    let manifest = build_rolling_manifest(
        &cycles,
        "https://example.invalid/airac-{date}/{file}",
        &IpfsOptions::default(),
        &root.join("manifest.json"),
    )
    .unwrap();
    let sheets: Vec<_> = manifest
        .entries
        .iter()
        .filter(|e| e.authority == AUTHORITY)
        .collect();
    assert_eq!(sheets.len(), 2);
    let barrow = sheets
        .iter()
        .find(|e| e.file == "sectional-point-barrow.chartpack")
        .unwrap();
    assert_eq!(barrow.bounds, [-162.0, 68.0, -147.0, 72.0]);
    assert_eq!(barrow.storage, ArtifactStorage::ReleaseOnly);
    assert_eq!(
        barrow.url,
        "https://example.invalid/airac-2026-10-29/sectional-point-barrow.chartpack"
    );

    let index = build_cycle_index(&manifest, "2026-11-12T12:00:00Z", u64::MAX);
    let listed = serde_json::to_value(&index).unwrap();
    let edition = &listed["editions"][AUTHORITY]["current"];
    assert!(
        edition["site_path"].is_null(),
        "a chart-set sheet must not be staged on the site"
    );
    assert!(edition["release_url"].is_string());
    drop(fs::remove_dir_all(&root));
}

#[test]
fn a_sheet_that_differs_from_the_catalogue_is_refused() {
    let root = std::env::temp_dir().join("flightbag_test_chart_set_tampered");
    drop(fs::remove_dir_all(&root));
    let catalogue = split_output(&root, true);
    let cycle = resolve_chart_cycle(CycleSpec::Current, datetime!(2026-11-12 12:00 UTC)).unwrap();
    let result = write_chart_set(&source(&catalogue), &cycle, &root.join("cycles/2026-10-29"));
    assert!(result.is_err());
    drop(fs::remove_dir_all(&root));
}
