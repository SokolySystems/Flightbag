use super::*;

fn args(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| (*s).to_owned()).collect()
}

#[test]
fn packs_are_positional_and_flags_have_defaults() {
    let parsed = parse_terrain_seams(&args(&[
        "terrain-seams",
        "dem-world.pmtiles",
        "--report-only",
        "https://h/dem-z3-0-7.pmtiles",
    ]))
    .unwrap();
    assert_eq!(
        parsed,
        Command::TerrainSeams(SeamArgs {
            packs: vec![
                "dem-world.pmtiles".into(),
                "https://h/dem-z3-0-7.pmtiles".into()
            ],
            samples: 4,
            min_compared: 1,
            report_only: true,
        })
    );
    let tuned = parse_terrain_seams(&args(&[
        "terrain-seams",
        "--samples",
        "2",
        "--min-compared",
        "30",
        "p",
    ]))
    .unwrap();
    assert!(matches!(
        tuned,
        Command::TerrainSeams(SeamArgs {
            samples: 2,
            min_compared: 30,
            report_only: false,
            ..
        })
    ));
    for bad in [
        &["terrain-seams"][..],
        &["terrain-seams", "--samples", "0", "p"],
        &["terrain-seams", "--samples"],
        &["terrain-seams", "--min-compared", "x", "p"],
        &["terrain-seams", "--pack", "p"],
    ] {
        assert!(parse_terrain_seams(&args(bad)).is_err(), "{bad:?}");
    }
}

#[test]
fn packs_are_named_by_their_file() {
    assert_eq!(pack_slug("out/dem-z3-0-7.pmtiles"), Some("z3-0-7"));
    assert_eq!(pack_slug("https://h/r/dem-world.pmtiles"), Some("world"));
    assert_eq!(pack_slug("world.pmtiles"), None);
    let missing = run_terrain_seams(&SeamArgs {
        packs: vec!["dem-nowhere.pmtiles".into()],
        samples: 1,
        min_compared: 1,
        report_only: true,
    });
    assert!(matches!(missing, Err(CliError::Usage(_))));
}
