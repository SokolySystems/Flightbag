use super::*;

fn rect_poly(min_lon: f64, min_lat: f64, max_lon: f64, max_lat: f64) -> Vec<AirspacePolygon> {
    normalize_raw_rings(&[vec![
        [min_lon, min_lat],
        [max_lon, min_lat],
        [max_lon, max_lat],
        [min_lon, max_lat],
    ]])
}

#[test]
fn normalizes_wedding_cake_donuts_and_vfr_corridor_exclusions() {
    // Outer shelf 3000..10000 covering [-122.6..-122.0] overlaps inner core 0..10000 [-122.4..-122.2],
    // plus an EXCLUSION='1' VFR corridor split into 0..3300 and 4700..10000 inside [-122.35..-122.25].
    let core = RawClassShelf {
        ident: "SAN".into(),
        name: "SAN DIEGO CLASS B".into(),
        sector: Some("AREA A".into()),
        class: ControlledAirspaceClass::ClassB,
        local_type: ControlledLocalType::ClassB,
        lower: VerticalLimit::SURFACE,
        upper: VerticalLimit::msl_ft(10_000),
        hours: None,
        comm_name: None,
        exclusion: false,
        polygons: rect_poly(-122.4, 32.6, -122.2, 32.8),
    };
    let outer = RawClassShelf {
        ident: "SAN".into(),
        name: "SAN DIEGO CLASS B".into(),
        sector: Some("AREA B".into()),
        class: ControlledAirspaceClass::ClassB,
        local_type: ControlledLocalType::ClassB,
        lower: VerticalLimit::msl_ft(3_000),
        upper: VerticalLimit::msl_ft(10_000),
        hours: None,
        comm_name: None,
        exclusion: false,
        polygons: rect_poly(-122.6, 32.5, -122.0, 32.9),
    };
    let corr_low = RawClassShelf {
        ident: "SAN".into(),
        name: "SAN DIEGO CLASS B".into(),
        sector: Some("VFR CORRIDOR".into()),
        class: ControlledAirspaceClass::ClassB,
        local_type: ControlledLocalType::ClassB,
        lower: VerticalLimit::SURFACE,
        upper: VerticalLimit::msl_ft(3_300),
        hours: None,
        comm_name: None,
        exclusion: true,
        polygons: rect_poly(-122.35, 32.65, -122.25, 32.75),
    };
    let corr_high = RawClassShelf {
        lower: VerticalLimit::msl_ft(4_700),
        upper: VerticalLimit::msl_ft(10_000),
        ..corr_low.clone()
    };

    let result = normalize_complex_shelves(vec![core, outer, corr_low, corr_high]);
    assert_eq!(result.len(), 4);

    // Outer shelf should now have an interior cutout where the full-height core sits!
    let norm_outer = result
        .iter()
        .find(|s| s.sector.as_deref() == Some("AREA B"));
    assert!(norm_outer.is_some_and(|s| s.polygons.iter().any(|p| !p.interiors.is_empty())));

    // Full-height core should have an interior cutout where the VFR corridor sits!
    let norm_core = result
        .iter()
        .find(|s| s.sector.as_deref() == Some("AREA A"));
    assert!(norm_core.is_some_and(|s| s.polygons.iter().any(|p| !p.interiors.is_empty())));
}

#[test]
fn nominal_transition_steps_retain_their_source() {
    let e2_ceil = parse_upper_limit(
        ControlledLocalType::ClassE2Surface,
        VerticalLimit::SURFACE,
        "-9998",
        "",
        "",
        "AA",
    );
    assert_eq!(
        e2_ceil,
        Some(VerticalLimit::agl_ft(700).with_source(LimitSource::AndAbove))
    );
    let e5_ceil = parse_upper_limit(
        ControlledLocalType::ClassE5Transition,
        VerticalLimit::agl_ft(700),
        "-9998",
        "",
        "",
        "AA",
    );
    assert_eq!(
        e5_ceil,
        Some(VerticalLimit::msl_ft(18_000).with_source(LimitSource::AndAbove))
    );
    let upper = |value, code, desc| {
        parse_upper_limit(
            ControlledLocalType::ClassE5Transition,
            VerticalLimit::SURFACE,
            value,
            "FT",
            code,
            desc,
        )
    };
    assert_eq!(
        upper("-9998", "", "ANI").unwrap().source,
        LimitSource::Unspecified
    );
    assert_eq!(
        upper("18000", "MSL", "TI").unwrap().source,
        LimitSource::Defined
    );
    assert_eq!(
        upper("", "UNLTD", "").unwrap().datum,
        AltitudeDatum::Unlimited
    );
    assert!(upper("bad", "MSL", "TI").is_none());
    assert!(parse_lower_limit("bad", "FT", "SFC", "").is_none());
    assert_eq!(
        parse_lower_limit("350", "FL", "STD", ""),
        Some(VerticalLimit::flight_level(350))
    );
}

fn sea_shelves() -> Vec<RawClassShelf> {
    // Class B: core 0..10000 on [-122.4..-122.3], shelf 1100..10000 on [-122.3..-122.2].
    let sea_a = RawClassShelf {
        ident: "SEA".into(),
        name: "SEATTLE CLASS B".into(),
        sector: Some("AREA A".into()),
        class: ControlledAirspaceClass::ClassB,
        local_type: ControlledLocalType::ClassB,
        lower: VerticalLimit::SURFACE,
        upper: VerticalLimit::msl_ft(10_000),
        hours: None,
        comm_name: None,
        exclusion: false,
        polygons: rect_poly(-122.4, 47.4, -122.3, 47.6),
    };
    let sea_b = RawClassShelf {
        sector: Some("AREA B".into()),
        lower: VerticalLimit::msl_ft(1_100),
        polygons: rect_poly(-122.3, 47.4, -122.2, 47.6),
        ..sea_a.clone()
    };
    // Boeing Field Class D 0..2500 spanning across AREA A, AREA B, and outside [-122.35..-122.15].
    let bfi_d = RawClassShelf {
        ident: "BFI".into(),
        name: "BOEING FIELD CLASS D".into(),
        sector: None,
        class: ControlledAirspaceClass::ClassD,
        local_type: ControlledLocalType::ClassD,
        lower: VerticalLimit::SURFACE,
        upper: VerticalLimit::msl_ft(2_500),
        hours: None,
        comm_name: None,
        exclusion: false,
        polygons: rect_poly(-122.35, 47.45, -122.15, 47.55),
    };
    // Part-time Tacoma Narrows Class D (0..2800) + identical Class E2 (0..700 AGL) + E4 tab.
    let tiw_d = RawClassShelf {
        ident: "TIW".into(),
        name: "TACOMA NARROWS CLASS D".into(),
        sector: None,
        class: ControlledAirspaceClass::ClassD,
        local_type: ControlledLocalType::ClassD,
        lower: VerticalLimit::SURFACE,
        upper: VerticalLimit::msl_ft(2_800),
        hours: None,
        comm_name: None,
        exclusion: false,
        polygons: rect_poly(-122.65, 47.2, -122.55, 47.3),
    };
    let tiw_e2 = RawClassShelf {
        class: ControlledAirspaceClass::ClassE,
        local_type: ControlledLocalType::ClassE2Surface,
        upper: VerticalLimit::agl_ft(700),
        ..tiw_d.clone()
    };
    let tiw_e4 = RawClassShelf {
        class: ControlledAirspaceClass::ClassE,
        local_type: ControlledLocalType::ClassE4Extension,
        upper: VerticalLimit::agl_ft(700),
        polygons: rect_poly(-122.60, 47.22, -122.50, 47.28),
        ..tiw_d.clone()
    };

    vec![sea_a, sea_b, bfi_d, tiw_d, tiw_e2, tiw_e4]
}

#[test]
fn precedence_clips_class_d_beneath_class_b_and_deduplicates_part_time_e2() {
    let resolved = apply_regulatory_precedence(sea_shelves());
    let bfi_ceilings: Vec<i32> = resolved
        .iter()
        .filter(|s| s.ident == "BFI")
        .map(|s| s.upper.value_ft)
        .collect();
    // BFI under AREA A disappeared; BFI under AREA B clipped to 1100 (exclusive [-11]); BFI east of AREA B stayed 2500.
    assert_eq!(bfi_ceilings.len(), 2);
    assert!(bfi_ceilings.contains(&1_100));
    assert!(bfi_ceilings.contains(&2_500));
    let clipped_bfi = resolved
        .iter()
        .find(|s| s.ident == "BFI" && s.upper.value_ft == 1_100);
    assert!(clipped_bfi.is_some_and(|s| s.upper.exclusive));

    let ani_floor = parse_lower_limit("500", "FT", "MSL", "ANI").unwrap();
    assert!(ani_floor.exclusive);
    assert_eq!(ani_floor.value_ft, 500);
    let tni_ceil = parse_upper_limit(
        ControlledLocalType::ClassD,
        VerticalLimit::SURFACE,
        "3000",
        "FT",
        "MSL",
        "TNI",
    )
    .unwrap();
    assert!(tni_ceil.exclusive);
    assert_eq!(tni_ceil.value_ft, 3_000);
    // Duplicate TIW E2 vanished completely; TIW E4 retained only its approach tab outside TIW D.
    assert!(
        !resolved
            .iter()
            .any(|s| s.ident == "TIW" && s.local_type == ControlledLocalType::ClassE2Surface)
    );
    assert!(
        resolved
            .iter()
            .any(|s| s.ident == "TIW" && s.local_type == ControlledLocalType::ClassE4Extension)
    );
}

#[test]
fn preserves_local_relief_cutouts_and_trims_outer_wedges_from_sfc_cores() {
    // 1. KORF-style local relief shelf (2000..4000) contained inside outer ring (1200..4000).
    let orf_outer = RawClassShelf {
        ident: "ORF".into(),
        name: "NORFOLK CLASS C".into(),
        sector: Some("OUTER".into()),
        class: ControlledAirspaceClass::ClassC,
        local_type: ControlledLocalType::ClassC,
        lower: VerticalLimit::msl_ft(1_200),
        upper: VerticalLimit::msl_ft(4_000),
        hours: None,
        comm_name: None,
        exclusion: false,
        polygons: rect_poly(-76.40, 36.75, -76.00, 37.05),
    };
    let orf_ngu_relief = RawClassShelf {
        sector: Some("NGU CUTOUT".into()),
        lower: VerticalLimit::msl_ft(2_000),
        polygons: rect_poly(-76.33, 36.90, -76.26, 36.97),
        ..orf_outer.clone()
    };
    let orf_norm = normalize_complex_shelves(vec![orf_outer, orf_ngu_relief]);
    assert!(
        orf_norm
            .iter()
            .any(|s| s.sector.as_deref() == Some("NGU CUTOUT") && !s.polygons.is_empty())
    );

    // 2. KSNA-style inner SFC core (0..4400) partially overlapped by outer wedge (1500..5400).
    let sna_core = RawClassShelf {
        ident: "SNA".into(),
        name: "JOHN WAYNE CLASS C".into(),
        sector: Some("CORE".into()),
        class: ControlledAirspaceClass::ClassC,
        local_type: ControlledLocalType::ClassC,
        lower: VerticalLimit::SURFACE,
        upper: VerticalLimit::msl_ft(4_400),
        hours: None,
        comm_name: None,
        exclusion: false,
        polygons: rect_poly(-117.92, 33.62, -117.82, 33.72),
    };
    let sna_wedge = RawClassShelf {
        sector: Some("WEDGE 54/15".into()),
        lower: VerticalLimit::msl_ft(1_500),
        upper: VerticalLimit::msl_ft(5_400),
        polygons: rect_poly(-117.84, 33.55, -117.74, 33.66),
        ..sna_core.clone()
    };
    let sna_norm = normalize_complex_shelves(vec![sna_core.clone(), sna_wedge]);
    let core_after = sna_norm
        .iter()
        .find(|s| s.sector.as_deref() == Some("CORE"));
    let wedge_after = sna_norm
        .iter()
        .find(|s| s.sector.as_deref() == Some("WEDGE 54/15"));
    assert!(core_after.is_some_and(|c| {
        (polygons_area_deg2(&c.polygons) - polygons_area_deg2(&sna_core.polygons)).abs() < 1e-9
    }));
    assert!(
        wedge_after
            .is_some_and(|w| { intersect_polygons(&w.polygons, &sna_core.polygons).is_empty() })
    );
}

#[test]
fn shared_footprints_keep_disjoint_bravo_bands_without_an_exclusion_flag() {
    for (ident, sector, bottom, lower_top, upper_base, top) in [
        ("SAN", "AREA D", 1800, 3200, 6800, 10000),
        ("SAN", "AREA F", 0, 3200, 4800, 10000),
        ("MSY", "AREA F", 0, 1000, 2000, 7000),
    ] {
        let lower = RawClassShelf {
            ident: ident.into(),
            name: format!("{ident} CLASS B"),
            sector: Some(sector.into()),
            class: ControlledAirspaceClass::ClassB,
            local_type: ControlledLocalType::ClassB,
            lower: if bottom == 0 {
                VerticalLimit::SURFACE
            } else {
                VerticalLimit::msl_ft(bottom)
            },
            upper: VerticalLimit::msl_ft(lower_top),
            hours: None,
            comm_name: None,
            exclusion: false,
            polygons: rect_poly(-117.32, 32.82, -117.29, 32.88),
        };
        let upper = RawClassShelf {
            lower: VerticalLimit::msl_ft(upper_base),
            upper: VerticalLimit::msl_ft(top),
            ..lower.clone()
        };
        let bands = normalize_volumes(vec![upper, lower], None);
        let mut limits: Vec<_> = bands
            .iter()
            .map(|v| (v.lower.value_ft, v.upper.value_ft))
            .collect();
        limits.sort_unstable();
        assert_eq!(limits, vec![(bottom, lower_top), (upper_base, top)]);
        assert!(bands.iter().all(|v| !v.polygons.is_empty()));
    }
}
