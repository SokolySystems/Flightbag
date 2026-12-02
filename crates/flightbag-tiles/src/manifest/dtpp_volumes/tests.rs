use std::fs;

use crate::ipfs::{ArtifactStorage, IpfsOptions};
use crate::manifest::build_rolling_manifest;

fn volume(slug: &str, title: &str, states: &[&str], sha: char) -> serde_json::Value {
    serde_json::json!({
        "schema_version": 1,
        "disclaimer": "test",
        "edition_id": format!("flightbag-us-dtpp-{slug}-2026-11-26"),
        "authority": "faa_dtpp_volume",
        "volume": slug.to_ascii_uppercase(),
        "title": title,
        "states": states,
        "airac_code": "2612",
        "cycle_index": 90,
        "effective_date": "2026-11-26",
        "expires_date": "2026-12-24",
        "effective_from_utc": "2026-11-26T09:01:00Z",
        "effective_until_utc": "2026-12-24T09:01:00Z",
        "upstream_url": "https://aeronav.faa.gov/d-tpp/2612/xml_data/d-TPP_Metafile.xml",
        "upstream_sha256_hex": "1".repeat(64),
        "dtpp_binary": {
            "file": format!("dtpp-{slug}.bin"),
            "size_bytes": 1000,
            "sha256_hex": sha.to_string().repeat(64),
            "bounds": [-179.9, 17.5, -64.0, 71.6]
        },
        "counts": { "airports": 1, "plate_records": 2, "unique_pdfs": 2 }
    })
}

#[test]
fn lists_each_volume_as_a_release_only_entry_with_title_and_states() {
    let root = std::env::temp_dir().join(format!(
        "flightbag_test_dtpp_volumes_{}",
        std::process::id()
    ));
    drop(fs::remove_dir_all(&root));
    let cycle_dir = root.join("2026-11-26");
    fs::create_dir_all(&cycle_dir).unwrap();
    for (slug, title, states, sha) in [
        ("se-3", "Southeast 3", &["FL", "PR", "VI"][..], 'c'),
        ("ne-1", "Northeast 1", &["CT", "MA"][..], 'a'),
    ] {
        let mut manifest = volume(slug, title, states, sha);
        if slug == "se-3" {
            // Built with airport positions; NE-1 stands for an edition built without.
            manifest["dtpp_binary"]["bounds"] = serde_json::json!([-87.6, 17.5, -64.6, 31.1]);
            manifest["dtpp_binary"]["coverage"] =
                serde_json::json!([[-87.6, 24.3, -79.8, 31.1], [-67.4, 17.8, -65.2, 18.7]]);
        }
        fs::write(
            cycle_dir.join(format!("dtpp_volume.{slug}.json")),
            serde_json::to_vec_pretty(&manifest).unwrap(),
        )
        .unwrap();
    }

    let out = root.join("manifest.json");
    let rolling = build_rolling_manifest(
        &root,
        "https://example.invalid/airac-{date}/{file}",
        &IpfsOptions::default(),
        &out,
    )
    .unwrap();
    let files: Vec<&str> = rolling.entries.iter().map(|e| e.file.as_str()).collect();
    assert_eq!(files, ["dtpp-ne-1.bin", "dtpp-se-3.bin"]);
    let ne1 = &rolling.entries[0];
    assert_eq!(ne1.authority, "faa_dtpp_volume");
    assert_eq!(ne1.title.as_deref(), Some("Northeast 1"));
    assert_eq!(ne1.states, ["CT", "MA"]);
    assert_eq!(ne1.storage, ArtifactStorage::ReleaseOnly);
    assert_eq!(
        ne1.url,
        "https://example.invalid/airac-2026-11-26/dtpp-ne-1.bin"
    );

    let json: serde_json::Value = serde_json::from_slice(&fs::read(&out).unwrap()).unwrap();
    assert_eq!(json["entries"][1]["title"], "Southeast 3");
    assert_eq!(json["entries"][1]["storage"], "release_only");
    assert_eq!(
        json["entries"][1]["bounds"],
        serde_json::json!([-87.6, 17.5, -64.6, 31.1])
    );
    assert_eq!(
        json["entries"][1]["coverage"],
        serde_json::json!([[-87.6, 24.3, -79.8, 31.1], [-67.4, 17.8, -65.2, 18.7]])
    );
    assert!(
        json["entries"][0].get("coverage").is_none(),
        "a volume without coverage lists bounds alone"
    );
    drop(fs::remove_dir_all(&root));
}

#[test]
fn entries_of_other_authorities_carry_no_title_or_states_keys() {
    let root =
        std::env::temp_dir().join(format!("flightbag_test_dtpp_legacy_{}", std::process::id()));
    drop(fs::remove_dir_all(&root));
    let cycle_dir = root.join("2026-11-26");
    fs::create_dir_all(&cycle_dir).unwrap();
    let mut legacy = volume("x", "x", &[], 'b');
    legacy["authority"] = "faa_dtpp".into();
    legacy["dtpp_binary"]["file"] = "dtpp_plates.bin".into();
    fs::write(
        cycle_dir.join("dtpp_faa_dtpp.json"),
        serde_json::to_vec(&legacy).unwrap(),
    )
    .unwrap();
    let out = root.join("manifest.json");
    build_rolling_manifest(&root, "{date}/{file}", &IpfsOptions::default(), &out).unwrap();
    let json: serde_json::Value = serde_json::from_slice(&fs::read(&out).unwrap()).unwrap();
    let entry = json["entries"][0].as_object().unwrap();
    assert_eq!(entry["authority"], "faa_dtpp");
    for key in ["title", "states", "coverage"] {
        assert!(!entry.contains_key(key), "{key}");
    }
    drop(fs::remove_dir_all(&root));
}
