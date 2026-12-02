use super::*;

#[test]
fn http_dates_name_the_edition_day() {
    assert_eq!(
        http_date("Fri, 11 Sep 2026 10:00:00 GMT").unwrap(),
        "2026-09-11"
    );
    assert!(http_date("yesterday").is_err());
}

#[test]
fn build_arguments_are_all_required_and_plan_takes_only_a_source() {
    let args = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    let plan = parse_terrain(&args(&["terrain-plan", "--source", "p.pmtiles"]), false).unwrap();
    assert_eq!(
        plan,
        Command::TerrainPlan(TerrainArgs {
            source: "p.pmtiles".into(),
            build: None
        })
    );
    assert!(
        parse_terrain(
            &args(&["terrain-plan", "--source", "p", "--pack", "world"]),
            false
        )
        .is_err()
    );
    assert!(
        parse_terrain(
            &args(&["terrain-build", "--source", "p", "--pack", "world"]),
            true
        )
        .is_err()
    );
    let build = parse_terrain(
        &args(&[
            "terrain-build",
            "--source",
            "p",
            "--etag",
            "\"e\"",
            "--pack",
            "world",
            "--url-base",
            "https://x.invalid/t",
            "--out-dir",
            "out",
            "--max-bytes",
            "9",
        ]),
        true,
    )
    .unwrap();
    let Command::TerrainBuild(TerrainArgs { build: Some(b), .. }) = build else {
        panic!()
    };
    assert_eq!((b.pack.as_str(), b.max_bytes), ("world", 9));
}
