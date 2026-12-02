use std::collections::BTreeMap;
use std::fs;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use sha2::{Digest, Sha256};
use time::macros::datetime;
use zip::write::SimpleFileOptions;

use super::*;
use crate::cycles::{CycleSpec, ResolvedCycle, parse_iso_date, resolve_cycle};
use crate::dtpp::{
    CompiledDtpp, DEFAULT_DTPP_BOUNDS, DtppCatalogEntry, DtppCounts, encode_dtpp_binary,
    fingerprint_local_dtpp_metafile,
};
use crate::fetch::{FetchError, Transport, TransportResponse, UpstreamValidators};

const METAFILE: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<digital_tpp cycle="2612" from_edate="0901Z  11/26/26" to_edate="0901Z  12/24/26">
  <state_code ID="NJ" state_fullname="NEW JERSEY">
    <city_name ID="NEWARK" volume="NE-2">
      <airport_name ID="NEWARK LIBERTY INTL" apt_ident="EWR" icao_ident="KEWR">
        <record><chart_code>MIN</chart_code><chart_name>TAKEOFF MINIMUMS</chart_name><pdf_name>NETO.PDF</pdf_name><faanfd18/></record>
        <record><chart_code>STR</chart_code><chart_name>PHLBO FOUR</chart_name><pdf_name>00285PHLBO.PDF</pdf_name><faanfd18>PHLBO4</faanfd18></record>
        <record><chart_code>APD</chart_code><chart_name>AIRPORT DIAGRAM</chart_name><pdf_name>00285AD.PDF</pdf_name><faanfd18/></record>
        <record><useraction>D</useraction><chart_code>IAP</chart_code><chart_name>VOR RWY 11</chart_name><pdf_name>DELETED_JOB.PDF</pdf_name><faanfd18/></record>
        <record><chart_code>IAP</chart_code><chart_name>ILS OR LOC RWY 22L</chart_name><pdf_name>00285IL22L.PDF</pdf_name><faanfd18>I22L</faanfd18></record>
      </airport_name>
    </city_name>
  </state_code>
  <state_code ID="NY" state_fullname="NEW YORK">
    <city_name ID="NEW YORK" volume="NE-2">
      <airport_name ID="LA GUARDIA" apt_ident="LGA" icao_ident="KLGA">
        <record><chart_code>STR</chart_code><chart_name>PHLBO FOUR</chart_name><pdf_name>00285PHLBO.PDF</pdf_name><faanfd18>PHLBO4</faanfd18></record>
        <record><chart_code>DP</chart_code><chart_name>LGA SEVEN</chart_name><pdf_name>00289LGA.PDF</pdf_name><faanfd18/></record>
      </airport_name>
    </city_name>
  </state_code>
  <state_code ID="TX" state_fullname="TEXAS">
    <city_name ID="AUSTIN" volume="SC-5">
      <airport_name ID="AUSTIN-BERGSTROM INTL" apt_ident="AUS" icao_ident="KAUS">
        <record><chart_code>ODP</chart_code><chart_name>TAKEOFF OBSTACLE NOTES</chart_name><pdf_name>06042ODP.PDF</pdf_name><faanfd18/></record>
      </airport_name>
    </city_name>
  </state_code>
</digital_tpp>
"#;

fn pdf(tag: &str) -> Vec<u8> {
    format!("%PDF-1.4\n{tag}\n").into_bytes()
}

/// Writes `entries` into a zip at `path`, under the directory prefix the FAA's E archive uses.
fn write_zip(path: &Path, entries: &[(&str, Vec<u8>)]) {
    let mut zip = zip::ZipWriter::new(fs::File::create(path).unwrap());
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (name, bytes) in entries {
        zip.start_file(*name, options).unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap();
}

struct Fixture {
    dir: PathBuf,
    xml: PathBuf,
    zips: Vec<PathBuf>,
}

fn fixture(name: &str) -> Fixture {
    let dir = std::env::temp_dir().join(format!(
        "flightbag_dtpp_volumes_{name}_{}",
        std::process::id()
    ));
    drop(fs::remove_dir_all(&dir));
    fs::create_dir_all(&dir).unwrap();
    let xml = dir.join("d-TPP_Metafile.xml");
    fs::write(&xml, METAFILE).unwrap();
    let a = dir.join("DDTPPA_261126.zip");
    write_zip(
        &a,
        &[
            ("00285AD.PDF", pdf("EWR AD")),
            ("00285IL22L.PDF", pdf("EWR I22L")),
            ("00285PHLBO.PDF", pdf("PHLBO 4")),
            ("NETO.PDF", pdf("NE TO")),
        ],
    );
    let b = dir.join("DDTPPB_261126.zip");
    write_zip(
        &b,
        &[
            ("00289LGA.PDF", pdf("LGA 7")),
            ("06042ODP.PDF", pdf("AUS ODP")),
            ("compare_pdf\\00285AD_CMP.PDF", pdf("compare")),
        ],
    );
    Fixture {
        dir,
        xml,
        zips: vec![a, b],
    }
}

fn cycle_2612() -> ResolvedCycle {
    resolve_cycle(
        CycleSpec::EffectiveDate(parse_iso_date("2026-11-26").unwrap()),
        datetime!(2026-11-26 12:00 UTC),
    )
    .unwrap()
}

fn build(fx: &Fixture, out: &str, max_pack_bytes: u64) -> Vec<PublishedDtppVolumeManifest> {
    build_placed(fx, out, max_pack_bytes, None)
}

fn build_placed(
    fx: &Fixture,
    out: &str,
    max_pack_bytes: u64,
    airports: Option<&AirportPositions>,
) -> Vec<PublishedDtppVolumeManifest> {
    let cycle = cycle_2612();
    let upstream = fingerprint_local_dtpp_metafile(&cycle, &fx.xml).unwrap();
    let volumes = parse_dtpp_volumes(&fx.xml, "2612").unwrap();
    let mut source = DtppPdfSource::open(&fx.zips, None).unwrap();
    let out_dir = fx.dir.join(out);
    let edition = DtppVolumeEdition {
        cycle: &cycle,
        upstream: &upstream,
        out_dir: &out_dir,
        max_pack_bytes,
        airports,
    };
    write_dtpp_volume_packs(volumes, &mut source, &edition).unwrap()
}

fn read_catalog(path: &Path) -> (Vec<u8>, Vec<DtppCatalogEntry>, usize) {
    let bytes = fs::read(path).unwrap();
    assert_eq!(&bytes[0..8], b"FBDTPP01");
    let json_len = u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize;
    let catalog = serde_json::from_slice(&bytes[12..12 + json_len]).unwrap();
    (bytes, catalog, 12 + json_len)
}

#[test]
fn parses_volumes_with_states_stars_and_without_deleted_or_minimums() {
    let fx = fixture("parse");
    let volumes = parse_dtpp_volumes(&fx.xml, "2612").unwrap();
    let ids: Vec<&str> = volumes.iter().map(|v| v.id.as_str()).collect();
    assert_eq!(ids, ["NE-2", "SC-5"]);
    let ne2 = &volumes[0];
    assert_eq!(ne2.states(), ["NJ", "NY"]);
    assert_eq!(ne2.title(), "Northeast 2");
    assert_eq!(ne2.file_name(), "dtpp-ne-2.bin");
    let codes: Vec<(&str, &str)> = ne2
        .records
        .iter()
        .map(|r| {
            (
                r.record.airport_ident.as_str(),
                r.record.chart_code.as_str(),
            )
        })
        .collect();
    assert_eq!(
        codes,
        [
            ("KEWR", "APD"),
            ("KEWR", "IAP"),
            ("KEWR", "STAR"),
            ("KLGA", "DP"),
            ("KLGA", "STAR")
        ]
    );
    assert!(
        ne2.records
            .iter()
            .all(|r| r.record.pdf_name != "DELETED_JOB.PDF")
    );
    assert!(matches!(
        parse_dtpp_volumes(&fx.xml, "2613"),
        Err(DtppCompileError::CycleMismatch { .. })
    ));
    drop(fs::remove_dir_all(&fx.dir));
}

#[test]
fn titles_known_regions_and_passes_unknown_ones_through() {
    assert_eq!(volume_title("SC-2"), "South Central 2");
    assert_eq!(volume_title("PC-1"), "Pacific 1");
    assert_eq!(volume_title("NE-1A"), "Northeast 1A");
    assert_eq!(volume_title("ZZ-9"), "ZZ-9");
}

#[test]
fn writes_one_reproducible_pack_per_volume_with_shared_plates_once() {
    let fx = fixture("pack");
    let first = build(&fx, "one", DEFAULT_MAX_VOLUME_PACK_BYTES);
    let second = build(&fx, "two", DEFAULT_MAX_VOLUME_PACK_BYTES);
    assert_eq!(first, second);
    let files: Vec<&str> = first.iter().map(|m| m.dtpp_binary.file.as_str()).collect();
    assert_eq!(files, ["dtpp-ne-2.bin", "dtpp-sc-5.bin"]);
    for m in &first {
        let a = fs::read(fx.dir.join("one").join(&m.dtpp_binary.file)).unwrap();
        let b = fs::read(fx.dir.join("two").join(&m.dtpp_binary.file)).unwrap();
        assert_eq!(
            a, b,
            "{} must be byte-identical across builds",
            m.dtpp_binary.file
        );
        assert_eq!(m.authority, DTPP_VOLUME_AUTHORITY);
        assert!(
            fx.dir
                .join("one")
                .join(format!(
                    "dtpp_volume.{}.json",
                    m.volume.to_ascii_lowercase()
                ))
                .is_file()
        );
    }

    let ne2 = &first[0];
    assert_eq!(ne2.states, ["NJ", "NY"]);
    assert_eq!(ne2.title, "Northeast 2");
    assert_eq!(ne2.counts.airports, 2);
    assert_eq!(ne2.counts.plate_records, 5);
    assert_eq!(
        ne2.counts.unique_pdfs, 4,
        "the STAR both airports share is packed once"
    );
    let (bytes, catalog, base) = read_catalog(&fx.dir.join("one/dtpp-ne-2.bin"));
    for entry in &catalog {
        let blob = &bytes[base + entry.rel_offset as usize..][..entry.length as usize];
        assert!(blob.starts_with(b"%PDF-"));
        assert_eq!(
            flightbag_core::lower_hex(&Sha256::digest(blob)),
            entry.sha256_hex
        );
    }
    let sidecar = fs::read_to_string(fx.dir.join("one/dtpp-ne-2.bin.sha256")).unwrap();
    assert_eq!(
        sidecar,
        format!("{}  dtpp-ne-2.bin\n", ne2.dtpp_binary.sha256_hex)
    );
    drop(fs::remove_dir_all(&fx.dir));
}

#[test]
fn streamed_pack_equals_the_in_memory_encoder() {
    let fx = fixture("encode");
    let catalog = vec![DtppCatalogEntry {
        airport_ident: "KEWR".into(),
        faa_ident: "EWR".into(),
        icao_ident: "KEWR".into(),
        chart_code: "APD".into(),
        chart_name: "AIRPORT DIAGRAM".into(),
        pdf_name: "00285AD.PDF".into(),
        cifp_ident: String::new(),
        rel_offset: 0,
        length: 15,
        sha256_hex: "0".repeat(64),
    }];
    let blob = pdf("EWR AD");
    let compiled = CompiledDtpp {
        airac_code: "2612".into(),
        catalog: catalog.clone(),
        pdf_blobs: vec![blob.clone()],
        bounds: DEFAULT_DTPP_BOUNDS,
        counts: DtppCounts::default(),
    };
    let path = fx.dir.join("streamed.bin");
    let (size, sha) = write_fbdtpp01(&path, &catalog, &[blob.as_slice()]).unwrap();
    let expected = encode_dtpp_binary(&compiled).unwrap();
    assert_eq!(fs::read(&path).unwrap(), expected);
    assert_eq!(size, expected.len() as u64);
    assert_eq!(sha, flightbag_core::lower_hex(&Sha256::digest(&expected)));
    drop(fs::remove_dir_all(&fx.dir));
}

#[test]
fn splits_a_volume_over_the_limit_by_airport() {
    let fx = fixture("split");
    // Room for KEWR's plates and catalog, not for KLGA's as well.
    let manifests = build(&fx, "out", 2_000);
    let volumes: Vec<&str> = manifests.iter().map(|m| m.volume.as_str()).collect();
    assert_eq!(volumes, ["NE-2A", "NE-2B", "SC-5"]);
    let files: Vec<&str> = manifests
        .iter()
        .map(|m| m.dtpp_binary.file.as_str())
        .collect();
    assert_eq!(files, ["dtpp-ne-2a.bin", "dtpp-ne-2b.bin", "dtpp-sc-5.bin"]);
    assert_eq!(manifests[0].states, ["NJ"]);
    assert_eq!(manifests[1].states, ["NY"]);
    assert_eq!(manifests[1].title, "Northeast 2B");
    assert!(manifests.iter().all(|m| m.dtpp_binary.size_bytes <= 2_000));
    let (_, catalog, _) = read_catalog(&fx.dir.join("out/dtpp-ne-2b.bin"));
    assert_eq!(
        catalog.len(),
        2,
        "the shared STAR is in every part that uses it"
    );

    let volumes = parse_dtpp_volumes(&fx.xml, "2612").unwrap();
    let too_small = split_volume(volumes[0].clone(), |_| Some(10_000), 2_000);
    assert!(matches!(too_small, Err(DtppCompileError::Encode(_))));
    drop(fs::remove_dir_all(&fx.dir));
}

struct PlateServer {
    plates: BTreeMap<String, Vec<u8>>,
    failures_left: std::sync::Mutex<u32>,
}

impl Transport for PlateServer {
    fn get_blocking(
        &self,
        url: &str,
        _range: Option<&str>,
    ) -> Result<TransportResponse, FetchError> {
        let mut failures = self.failures_left.lock().unwrap();
        if *failures > 0 {
            *failures -= 1;
            return Ok(TransportResponse {
                status: 503,
                body: Box::new(Cursor::new(Vec::new())),
                validators: UpstreamValidators::default(),
            });
        }
        let body = self
            .plates
            .iter()
            .find(|(name, _)| url.ends_with(&format!("/2612/{name}")))
            .map(|(_, bytes)| bytes.clone());
        Ok(TransportResponse {
            status: if body.is_some() { 200 } else { 404 },
            body: Box::new(Cursor::new(body.unwrap_or_default())),
            validators: UpstreamValidators::default(),
        })
    }
}

#[test]
fn fetches_plates_missing_from_the_archives_with_retries_and_a_cap() {
    let fx = fixture("fallback");
    let cycle = cycle_2612();
    let server = PlateServer {
        plates: BTreeMap::from([("LATE.PDF".to_owned(), pdf("late"))]),
        failures_left: std::sync::Mutex::new(2),
    };
    let fallback = |max_fetches| PdfFallback {
        transport: &server,
        cycle: &cycle,
        cache_dir: fx.dir.join("cache"),
        max_fetches,
        retry_pause: Duration::ZERO,
    };
    let mut source = DtppPdfSource::open(&fx.zips, Some(fallback(1))).unwrap();
    assert_eq!(
        source.size_hint("00285AD.PDF"),
        Some(pdf("EWR AD").len() as u64)
    );
    assert_eq!(source.read("00285AD.PDF").unwrap(), pdf("EWR AD"));
    assert_eq!(
        source.read("LATE.PDF").unwrap(),
        pdf("late"),
        "two 503s are retried"
    );
    assert_eq!(source.fetched(), 1);
    assert!(
        source.read("OTHER.PDF").is_err(),
        "past the cap nothing more is fetched"
    );

    let mut offline = DtppPdfSource::open(&fx.zips, None).unwrap();
    assert!(offline.read("LATE.PDF").is_err());
    drop(fs::remove_dir_all(&fx.dir));
}

#[test]
fn pacific_territories_get_their_own_codes_not_the_metafile_placeholder() {
    for (state, city, expected) in [
        ("XX", "TAMUNING,GU", "GU"),
        ("XX", "SAIPAN ISLAND,MP", "MP"),
        ("XX", "PAGO PAGO,AS", "AS"),
        ("XX", "MIDWAY ATOLL,QM", "UM"),
        ("XX", "WAKE ISLAND,QW", "UM"),
        ("XX", "SOMEWHERE", ""),
        ("HI", "HONOLULU", "HI"),
        ("TX", "AUSTIN,XY", "TX"),
    ] {
        assert_eq!(airport_state(state, city), expected, "{state} {city}");
    }
    let xml = METAFILE.replace(
        r#"<state_code ID="TX" state_fullname="TEXAS">
    <city_name ID="AUSTIN" volume="SC-5">"#,
        r#"<state_code ID="XX" state_fullname="PACIFIC TERRITORIES">
    <city_name ID="YIGO,GU" volume="SC-5">"#,
    );
    assert_ne!(xml, METAFILE);
    let path = std::env::temp_dir().join(format!("dtpp-territories-{}.xml", std::process::id()));
    fs::write(&path, xml).unwrap();
    let volumes = parse_dtpp_volumes(&path, "2612").unwrap();
    fs::remove_file(&path).unwrap();
    let territory = volumes.iter().find(|v| v.id == "SC-5").unwrap();
    assert_eq!(territory.states(), ["GU"]);
}

#[test]
fn bulk_archive_index_strips_folders_and_ignores_case_and_non_pdfs() {
    // Plates are looked up by bare upper-case file name, whatever folder or case the archive
    // stores them under; directories and other files never enter the index.
    let dir = std::env::temp_dir().join(format!("dtpp-zip-index-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("bulk.zip");
    write_zip(
        &path,
        &[
            ("plates/sub/00285ad.pdf", pdf("nested")),
            ("compare_pdf\\00285IL22L.PDF", pdf("backslash")),
            ("README.TXT", b"not a plate".to_vec()),
        ],
    );
    let mut source = DtppPdfSource::open(&[path], None).unwrap();
    assert_eq!(source.read("00285AD.PDF").unwrap(), pdf("nested"));
    assert_eq!(source.read("00285IL22L.PDF").unwrap(), pdf("backslash"));
    assert_eq!(source.size_hint("README.TXT"), None);
    drop(fs::remove_dir_all(&dir));
}

#[test]
fn entity_references_and_prefixed_names_parse_as_before() {
    // The XML reader hands text, entity references and names to the parser separately; a chart
    // name with `&amp;` and a namespace-prefixed attribute must read exactly as written.
    let xml = METAFILE
        .replace("PHLBO FOUR", "PHLBO FOUR &amp; &lt;ALT&gt;")
        .replace(r#"apt_ident="AUS""#, r#"x:apt_ident="AUS""#);
    assert_ne!(xml, METAFILE);
    let path = std::env::temp_dir().join(format!("dtpp-entities-{}.xml", std::process::id()));
    fs::write(&path, xml).unwrap();
    let volumes = parse_dtpp_volumes(&path, "2612").unwrap();
    fs::remove_file(&path).unwrap();
    let names: Vec<&str> = volumes
        .iter()
        .flat_map(|v| v.records.iter())
        .map(|r| r.record.chart_name.as_str())
        .collect();
    assert!(names.contains(&"PHLBO FOUR & <ALT>"), "{names:?}");
    let austin = volumes.iter().find(|v| v.id == "SC-5").unwrap();
    assert_eq!(austin.records[0].record.airport_ident, "KAUS");
}

#[test]
fn airport_positions_change_the_manifests_and_never_the_packs() {
    let fx = fixture("coverage");
    let national = build(&fx, "national", DEFAULT_MAX_VOLUME_PACK_BYTES);
    // LGA is left out: its state then has no box, and the rest still do.
    let positions = AirportPositions::from_entries([
        ("KEWR", 40.6925, -74.168_667, "NJ"),
        ("KAUS", 30.194_528, -97.669_889, "TX"),
    ]);
    let max = DEFAULT_MAX_VOLUME_PACK_BYTES;
    let placed = build_placed(&fx, "placed", max, Some(&positions));
    assert_eq!(national.len(), placed.len());
    for (a, b) in national.iter().zip(&placed) {
        let file = &a.dtpp_binary.file;
        for name in [file.clone(), format!("{file}.sha256")] {
            assert_eq!(
                fs::read(fx.dir.join("national").join(&name)).unwrap(),
                fs::read(fx.dir.join("placed").join(&name)).unwrap(),
                "{name} must not depend on airport positions"
            );
        }
        assert_eq!(a.dtpp_binary.bounds, DEFAULT_DTPP_BOUNDS);
        assert!(a.dtpp_binary.coverage.is_empty());
        let mut same = b.clone();
        same.dtpp_binary.bounds = a.dtpp_binary.bounds;
        same.dtpp_binary.coverage.clear();
        assert_eq!(&same, a, "only bounds and coverage may differ");
    }
    let nj = [-74.369, 40.492, -73.968, 40.893];
    assert_eq!(
        (
            placed[0].dtpp_binary.coverage.as_slice(),
            placed[0].dtpp_binary.bounds
        ),
        (&[nj][..], nj)
    );
    let tx = [-97.87, 29.994, -97.469, 30.395];
    assert_eq!(placed[1].dtpp_binary.coverage, [tx]);
    let text = fs::read_to_string(fx.dir.join("national/dtpp_volume.ne-2.json")).unwrap();
    assert!(!text.contains("coverage"), "no positions, no coverage key");
    drop(fs::remove_dir_all(&fx.dir));
}
