use super::*;

fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_owned()).collect()
}

#[test]
fn parses_every_flag_and_repeated_zips_in_order() {
    let parsed = parse_build_dtpp_volumes(&args(&[
        "build-dtpp-volumes",
        "--cycle",
        "2026-11-26",
        "--metafile",
        "m.xml",
        "--zip",
        "A.zip",
        "--zip",
        "B.zip",
        "--out-dir",
        "out",
        "--max-pack-bytes",
        "1000",
        "--max-fetches",
        "0",
        "--nasr-zip",
        "nasr.zip",
        "--skip-qa-floors",
    ]))
    .unwrap();
    let Command::BuildDtppVolumes(parsed) = parsed else {
        panic!("expected build-dtpp-volumes, got {parsed:?}");
    };
    assert_eq!(
        parsed.zips,
        [PathBuf::from("A.zip"), PathBuf::from("B.zip")]
    );
    assert_eq!(parsed.max_pack_bytes, 1000);
    assert_eq!(parsed.max_fetches, 0);
    assert!(parsed.skip_qa_floors);
    assert_eq!(parsed.cache_dir, PathBuf::from("data/cache"));
    assert_eq!(parsed.nasr_zip, Some(PathBuf::from("nasr.zip")));
}

#[test]
fn rejects_missing_and_malformed_arguments() {
    let base = [
        "build-dtpp-volumes",
        "--cycle",
        "2026-11-26",
        "--out-dir",
        "out",
    ];
    assert!(
        parse_build_dtpp_volumes(&args(&base)).is_err(),
        "--metafile is required"
    );
    let mut bad = base.to_vec();
    bad.extend(["--metafile", "m.xml", "--max-pack-bytes", "lots"]);
    assert!(parse_build_dtpp_volumes(&args(&bad)).is_err());
    let mut unknown = base.to_vec();
    unknown.extend(["--metafile", "m.xml", "--airports", "KEWR"]);
    assert!(parse_build_dtpp_volumes(&args(&unknown)).is_err());
}
