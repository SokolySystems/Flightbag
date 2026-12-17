use super::*;
use flightbag_core::VerticalLimit;
use flightbag_nasr::boolean2d::normalize_raw_rings;

fn rect_poly(min_lon: f64, min_lat: f64, max_lon: f64, max_lat: f64) -> Vec<AirspacePolygon> {
    normalize_raw_rings(&[vec![
        [min_lon, min_lat],
        [max_lon, min_lat],
        [max_lon, max_lat],
        [min_lon, max_lat],
    ]])
}

#[test]
fn slices_class_b_wedding_cake_and_dissolves_micro_gap_same_ceiling_sectors() {
    // Inner core 0..7000 + two adjacent shelves 1500..7000 and 3000..7000 separated by a 16 m crack!
    let core = AirspaceVolume {
        airspace_key: "JFK B".into(),
        ident: "JFK".into(),
        name: "NEW YORK CLASS B".into(),
        sector: Some("AREA A".into()),
        classification: AirspaceClassification::Controlled {
            class: ControlledAirspaceClass::ClassB,
            local_type: ControlledLocalType::ClassB,
        },
        lower: VerticalLimit::SURFACE,
        upper: VerticalLimit::msl_ft(7_000),
        hours_of_use: None,
        controlling_agency: None,
        polygons: rect_poly(-74.05, 40.60, -73.95, 40.70),
    };
    let shelf_15 = AirspaceVolume {
        sector: Some("AREA E".into()),
        lower: VerticalLimit::msl_ft(1_500),
        polygons: subtract_polygons(&rect_poly(-74.15, 40.55, -73.95, 40.75), &core.polygons),
        ..core.clone()
    };
    // Separated by 1.5e-4 deg (~15 m) micro-gap from shelf_15, sharing ceiling 7000 ft!
    let shelf_30 = AirspaceVolume {
        sector: Some("AREA H".into()),
        lower: VerticalLimit::msl_ft(3_000),
        polygons: rect_poly(-73.949_85, 40.55, -73.85, 40.75),
        ..core.clone()
    };

    let vols = vec![core, shelf_15, shelf_30];
    let prims = prepare_primitives(&vols);

    let roofs: Vec<_> = prims
        .iter()
        .filter(|p| p.part == ManifoldPart::Roof)
        .collect();
    // All 3 sectors share ttop = 7000 ft -> must dissolve into ONE single hole-free roof!
    assert_eq!(roofs.len(), 1);
    assert!(roofs.first().is_some_and(|r| {
        r.upper.value_ft == 7_000
            && r.projected.len() == 1
            && r.projected.iter().all(|poly| poly.interiors.is_empty())
    }));

    // Stepped floors at 1500 ft and 3000 ft must both remain distinct!
    let floors: Vec<i32> = prims
        .iter()
        .filter(|p| p.part == ManifoldPart::Floor)
        .map(|p| p.lower.value_ft)
        .collect();
    assert_eq!(floors, vec![1_500, 3_000]);

    // Inner SFC core must emit `emit_surface_rim: true` on the [0, 1500] wall band only.
    let sfc_walls: Vec<_> = prims
        .iter()
        .filter(|p| {
            matches!(
                p.part,
                ManifoldPart::Walls {
                    emit_surface_rim: true
                }
            )
        })
        .collect();
    assert_eq!(sfc_walls.len(), 1);
    assert!(sfc_walls.first().is_some_and(|w| w.lower.value_ft == 0));
}

#[test]
fn preserves_ani_lower_exclusive_and_sector_ceiling_on_ny_class_b() {
    let core = AirspaceVolume {
        airspace_key: "JFK B".into(),
        ident: "JFK".into(),
        name: "NEW YORK CLASS B".into(),
        sector: Some("AREA A".into()),
        classification: AirspaceClassification::Controlled {
            class: ControlledAirspaceClass::ClassB,
            local_type: ControlledLocalType::ClassB,
        },
        lower: VerticalLimit::SURFACE,
        upper: VerticalLimit::msl_ft(7_000),
        hours_of_use: None,
        controlling_agency: None,
        polygons: rect_poly(-74.05, 40.60, -73.95, 40.70),
    };
    let shelf_ani_05 = AirspaceVolume {
        sector: Some("AREA B".into()),
        lower: VerticalLimit::msl_ft(500).with_exclusive(true),
        polygons: subtract_polygons(&rect_poly(-74.10, 40.55, -73.95, 40.75), &core.polygons),
        ..core.clone()
    };
    let shelf_15 = AirspaceVolume {
        sector: Some("AREA E".into()),
        lower: VerticalLimit::msl_ft(1_500),
        polygons: rect_poly(-73.95, 40.55, -73.85, 40.75),
        ..core.clone()
    };

    let vols = [core, shelf_ani_05, shelf_15];
    let prims = prepare_primitives(&vols);
    let walls_0 = prims
        .iter()
        .find(|p| matches!(p.part, ManifoldPart::Walls { .. }) && p.lower.value_ft == 0);
    assert!(walls_0.is_some_and(|w| {
        w.sector_upper.value_ft == 7_000 && !w.lower.exclusive && !w.sector_upper.exclusive
    }));

    let floor_05 = prims
        .iter()
        .find(|p| p.part == ManifoldPart::Floor && p.lower.value_ft == 500);
    assert!(floor_05.is_some_and(|f| {
        f.sector_upper.value_ft == 7_000 && f.lower.exclusive && !f.sector_upper.exclusive
    }));

    let floor_15 = prims
        .iter()
        .find(|p| p.part == ManifoldPart::Floor && p.lower.value_ft == 1_500);
    assert!(floor_15.is_some_and(|f| {
        f.sector_upper.value_ft == 7_000 && !f.lower.exclusive && !f.sector_upper.exclusive
    }));
}

#[test]
fn slices_agl_floored_moa_with_airstrip_cutouts_into_single_hole_free_roof() {
    let cutout_circle = rect_poly(-118.10, 35.40, -118.02, 35.48);
    let moa_outer = AirspaceVolume {
        airspace_key: "ISABELLA MOA".into(),
        ident: "ISABELLA MOA".into(),
        name: "ISABELLA MOA, CA".into(),
        sector: Some("PART 1".into()),
        classification: AirspaceClassification::SpecialUse(SuaKind::Moa),
        lower: VerticalLimit::agl_ft(200),
        upper: VerticalLimit::msl_ft(18_000),
        hours_of_use: None,
        controlling_agency: None,
        polygons: subtract_polygons(&rect_poly(-118.40, 35.20, -117.80, 35.70), &cutout_circle),
    };
    let moa_above_strip = AirspaceVolume {
        sector: Some("PART 2".into()),
        lower: VerticalLimit::agl_ft(1_500),
        polygons: cutout_circle,
        ..moa_outer.clone()
    };

    let vols = [moa_outer, moa_above_strip];
    let prims = prepare_primitives(&vols);
    let roofs: Vec<_> = prims
        .iter()
        .filter(|p| p.part == ManifoldPart::Roof)
        .collect();
    // Single seamless 18,000 ft roof with zero interior 3 NM cylinder rings!
    assert_eq!(roofs.len(), 1);
    assert!(roofs.first().is_some_and(|r| {
        r.projected.len() == 1 && r.projected.iter().all(|p| p.interiors.is_empty())
    }));
}

#[test]
fn source_datums_survive_equal_metres_and_only_finite_limits_emit_a_ceiling() {
    for (upper, datum, rim) in [
        (VerticalLimit::unlimited(60_000), "unl", false),
        (VerticalLimit::flight_level(600), "fl", true),
        (VerticalLimit::msl_ft(60_000), "msl", true),
        (VerticalLimit::msl_ft(100_000), "msl", true),
    ] {
        let volumes = [AirspaceVolume {
            airspace_key: "R".into(),
            ident: "R".into(),
            name: "Test".into(),
            sector: None,
            classification: AirspaceClassification::SpecialUse(SuaKind::Restricted),
            lower: VerticalLimit::flight_level(350),
            upper,
            hours_of_use: None,
            controlling_agency: None,
            polygons: rect_poly(-118.40, 35.20, -117.80, 35.70),
        }];
        let primitives = prepare_primitives(&volumes);
        let prim = primitives.first().unwrap();
        let attrs = build_poly_attributes(prim, None);
        for (field, expected) in [
            ("source_lower_datum", "fl"),
            ("source_upper_datum", datum),
            ("sector_upper_datum", datum),
            ("upper_datum", "msl"),
        ] {
            assert!(attrs.contains(&(field.into(), AttributeValue::String(expected.into()))));
        }
        assert_eq!(prim.display_upper, upper);
        let mut lines = Vec::new();
        emit_boundary_features(prim, &attrs, vec![vec![(0, 0), (1, 1)]], &mut lines);
        let has_role = |role: &str| {
            lines.iter().any(|l| {
                l.attributes
                    .contains(&("boundary_role".into(), AttributeValue::String(role.into())))
            })
        };
        assert!(has_role("floor"));
        assert_eq!(has_role("ceiling"), rim);
    }
}

#[test]
fn class_e_transition_band_is_separate_from_sector_ceiling() {
    let mut volumes = [AirspaceVolume {
        airspace_key: "E5".into(),
        ident: String::new(),
        name: "Transition".into(),
        sector: None,
        classification: AirspaceClassification::Controlled {
            class: ControlledAirspaceClass::ClassE,
            local_type: ControlledLocalType::ClassE5Transition,
        },
        lower: VerticalLimit::agl_ft(700),
        upper: VerticalLimit::msl_ft(18_000).with_source(flightbag_core::LimitSource::AndAbove),
        hours_of_use: None,
        controlling_agency: None,
        polygons: rect_poly(-118.40, 35.20, -117.80, 35.70),
    }];
    let primitives = prepare_primitives(&volumes);
    let prim = primitives.first().unwrap();
    assert_eq!(prim.display_upper, VerticalLimit::agl_ft(1_200));
    assert_eq!(prim.sector_upper, volumes[0].upper);
    let attrs = build_poly_attributes(prim, None);
    assert!(attrs.contains(&(
        "sector_upper_descriptor".into(),
        AttributeValue::String("AA".into())
    )));
    volumes[0].upper = VerticalLimit::msl_ft(18_000);
    let explicit = prepare_primitives(&volumes);
    assert_eq!(explicit[0].display_upper, volumes[0].upper);
}

#[test]
fn adjacent_named_warning_areas_do_not_inherit_each_others_ceiling() {
    let low = AirspaceVolume {
        airspace_key: "W-220B".into(),
        ident: "W-220B".into(),
        name: "W-220B LOW OLIKTOK, AK".into(),
        sector: None,
        classification: AirspaceClassification::SpecialUse(SuaKind::Warning),
        lower: VerticalLimit::SURFACE,
        upper: VerticalLimit::msl_ft(2_000),
        hours_of_use: None,
        controlling_agency: None,
        polygons: rect_poly(-150.12, 70.45, -149.64, 70.60),
    };
    let high = AirspaceVolume {
        name: "W-220B HIGH OLIKTOK, AK".into(),
        lower: low.upper,
        upper: VerticalLimit::msl_ft(10_000),
        ..low.clone()
    };
    let volumes = [low, high];
    let surfaces = prepare_primitives(&volumes);
    for v in &volumes {
        assert!(
            surfaces
                .iter()
                .any(|p| p.template.name == v.name && p.lower == v.lower && p.upper == v.upper)
        );
    }
}

#[test]
fn adjacent_surface_sectors_keep_their_own_identity_and_top() {
    let short = AirspaceVolume {
        airspace_key: "ABC C".into(),
        ident: "ABC".into(),
        name: "ABC CLASS C".into(),
        sector: None,
        classification: AirspaceClassification::Controlled {
            class: ControlledAirspaceClass::ClassC,
            local_type: ControlledLocalType::ClassC,
        },
        lower: VerticalLimit::SURFACE,
        upper: VerticalLimit::msl_ft(3200),
        hours_of_use: None,
        controlling_agency: None,
        polygons: rect_poly(-98., 33., -97.9, 33.1),
    };
    let tall = AirspaceVolume {
        upper: VerticalLimit::msl_ft(5000),
        polygons: rect_poly(-97.9, 33., -97.8, 33.1),
        ..short.clone()
    };
    let adjacent = AirspaceVolume {
        airspace_key: "XYZ C".into(),
        ident: "XYZ".into(),
        name: "XYZ CLASS C".into(),
        polygons: rect_poly(-97.8, 33., -97.7, 33.1),
        ..tall.clone()
    };
    let volumes = [short, tall, adjacent];
    let prims = prepare_primitives(&volumes);
    let mut labels: Vec<_> = prims
        .iter()
        .filter(|p| {
            p.lower.value_ft == 0
                && matches!(p.part, ManifoldPart::Walls { .. } | ManifoldPart::Full)
        })
        .map(|p| (p.template.ident.as_str(), p.sector_upper.value_ft))
        .collect();
    labels.sort_unstable();
    assert_eq!(labels, vec![("ABC", 3200), ("ABC", 5000), ("XYZ", 5000)]);
}

#[test]
fn both_references_survive_when_adjoining_sua_components_have_the_same_numeric_ceiling() {
    let main = AirspaceVolume {
        airspace_key: "R-2301W".into(),
        ident: "R-2301W".into(),
        name: "AJO WEST".into(),
        sector: None,
        classification: AirspaceClassification::SpecialUse(SuaKind::Restricted),
        lower: VerticalLimit::SURFACE,
        upper: VerticalLimit::flight_level(800),
        hours_of_use: None,
        controlling_agency: None,
        polygons: rect_poly(-114., 32., -113.8, 32.1),
    };
    let local = AirspaceVolume {
        lower: VerticalLimit::msl_ft(3000),
        upper: VerticalLimit::msl_ft(80000),
        polygons: rect_poly(-114.2, 32., -114., 32.1),
        ..main.clone()
    };
    let volumes = [main, local];
    let prims = prepare_primitives(&volumes);
    assert_eq!(prims.len(), 2);
    for v in &volumes {
        assert!(
            prims
                .iter()
                .any(|p| p.lower == v.lower && p.upper == v.upper && p.sector_upper == v.upper)
        );
    }
}

#[test]
fn terrain_constraints_and_datum_conflicts_reach_both_rims() {
    let mut upper = VerticalLimit::msl_ft(11_000);
    upper.minimum_agl_ft = Some(3_000);
    let mut lower = VerticalLimit::msl_ft(1_200);
    lower.minimum_agl_ft = Some(500);
    lower.narrative_datum = Some(AltitudeDatum::Agl);
    let mut volumes = [AirspaceVolume {
        airspace_key: "R".into(),
        ident: "R".into(),
        name: "Test".into(),
        sector: None,
        classification: AirspaceClassification::SpecialUse(SuaKind::Restricted),
        lower,
        upper,
        hours_of_use: None,
        controlling_agency: None,
        polygons: rect_poly(-118.40, 35.20, -117.80, 35.70),
    }];
    let primitives = prepare_primitives(&volumes);
    assert_eq!(primitives.len(), 1);
    let prim = &primitives[0];
    let attrs = build_poly_attributes(prim, None);
    let mut lines = Vec::new();
    emit_boundary_features(prim, &attrs, vec![vec![(0, 0), (1, 1)]], &mut lines);
    assert_eq!(lines.len(), 2);
    for properties in std::iter::once(&attrs).chain(lines.iter().map(|l| &l.attributes)) {
        assert!(properties.contains(&("upper_min_agl_ft".into(), AttributeValue::Int(3000))));
        assert!(properties.contains(&("lower_min_agl_ft".into(), AttributeValue::Int(500))));
        assert!(properties.iter().any(|(key, value)| {
            key == "notes"
                && matches!(value, AttributeValue::String(s) if s.contains("1200 ft AGL"))
        }));
    }

    let mut floor = VerticalLimit::agl_ft(1000);
    floor.minimum_agl_ft = Some(200);
    volumes[0].lower = floor;
    let conditional = prepare_primitives(&volumes);
    assert_eq!(conditional[0].lower.value_ft, 1000);
    let attrs = build_poly_attributes(&conditional[0], None);
    assert!(!attrs.iter().any(|(k, _)| k == "lower_min_agl_ft"));
    assert!(attrs.iter().any(|(k, v)| k == "notes"
        && matches!(v, AttributeValue::String(note) if note.contains("200 ft AGL"))));
}
