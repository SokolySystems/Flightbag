use alloc::string::String;
use alloc::vec;

use crate::{
    AircraftClass, AircraftModelEntry, AircraftTypeDatabase, AircraftTypePackMetadata,
    AircraftTypeRecord, BUILTIN_PACK, EngineType, FaaWeightClass, IcaoWtc, ManufacturerAlias,
    decode_builtin,
};

fn sample_db() -> AircraftTypeDatabase {
    let metadata = AircraftTypePackMetadata {
        edition: String::from("JO 7360.1K"),
        effective_date: String::from("2025-06-12"),
        notices: vec![String::from("JO 7360.7")],
        source_sha256: String::from("0123456789abcdef"),
    };
    let aliases = vec![
        ManufacturerAlias {
            code: String::from("BEECH"),
            full_names: vec![String::from("Beech Aircraft Corporation (United States)")],
        },
        ManufacturerAlias {
            code: String::from("CESSNA"),
            full_names: vec![String::from("Cessna Aircraft Company (United States)")],
        },
        ManufacturerAlias {
            code: String::from("TEXTRON"),
            full_names: vec![String::from("Textron Aviation Inc (United States)")],
        },
        ManufacturerAlias {
            code: String::from("VAN'S"),
            full_names: vec![String::from("Van's Aircraft Inc (United States)")],
        },
    ];
    let records = vec![
        AircraftTypeRecord {
            designator: String::from("B350"),
            non_icao: false,
            class: AircraftClass::FixedWing,
            engine_count: 2,
            engine_type: EngineType::Turboprop,
            faa_weight: FaaWeightClass::SmallPlus,
            icao_wtc: IcaoWtc::LightOrMedium,
            cwt: Some(b'H'),
            srs: 3,
            lahso: 7,
            models: vec![AircraftModelEntry {
                manufacturer_code: String::from("BEECH"),
                model: String::from("300 (B300) Super King Air 350"),
            }],
        },
        AircraftTypeRecord {
            designator: String::from("BE35"),
            non_icao: false,
            class: AircraftClass::FixedWing,
            engine_count: 1,
            engine_type: EngineType::Piston,
            faa_weight: FaaWeightClass::Small,
            icao_wtc: IcaoWtc::Light,
            cwt: Some(b'I'),
            srs: 1,
            lahso: 3,
            models: vec![AircraftModelEntry {
                manufacturer_code: String::from("BEECH"),
                model: String::from("35 Bonanza"),
            }],
        },
        AircraftTypeRecord {
            designator: String::from("C172"),
            non_icao: false,
            class: AircraftClass::FixedWing,
            engine_count: 1,
            engine_type: EngineType::Piston,
            faa_weight: FaaWeightClass::Small,
            icao_wtc: IcaoWtc::Light,
            cwt: Some(b'I'),
            srs: 1,
            lahso: 1,
            models: vec![
                AircraftModelEntry {
                    manufacturer_code: String::from("CESSNA"),
                    model: String::from("172"),
                },
                AircraftModelEntry {
                    manufacturer_code: String::from("CESSNA"),
                    model: String::from("R172"),
                },
            ],
        },
        AircraftTypeRecord {
            designator: String::from("C72R"),
            non_icao: false,
            class: AircraftClass::FixedWing,
            engine_count: 1,
            engine_type: EngineType::Piston,
            faa_weight: FaaWeightClass::Small,
            icao_wtc: IcaoWtc::Light,
            cwt: Some(b'I'),
            srs: 1,
            lahso: 1,
            models: vec![AircraftModelEntry {
                manufacturer_code: String::from("CESSNA"),
                model: String::from("172RG Cutlass RG"),
            }],
        },
        AircraftTypeRecord {
            designator: String::from("RV10"),
            non_icao: false,
            class: AircraftClass::FixedWing,
            engine_count: 1,
            engine_type: EngineType::Piston,
            faa_weight: FaaWeightClass::Small,
            icao_wtc: IcaoWtc::Light,
            cwt: Some(b'I'),
            srs: 1,
            lahso: 0,
            models: vec![AircraftModelEntry {
                manufacturer_code: String::from("VAN'S"),
                model: String::from("RV-10"),
            }],
        },
    ];
    AircraftTypeDatabase::from_parts(metadata, aliases, records)
}

#[test]
fn binary_pack_round_trips_deterministically() {
    let db = sample_db();
    let bytes = db.encode_bytes().unwrap();
    let decoded = AircraftTypeDatabase::from_bytes(&bytes).unwrap();
    assert_eq!(decoded, db);
    assert_eq!(decoded.encode_bytes().unwrap(), bytes);
    assert!(AircraftTypeDatabase::from_bytes(b"BAD").is_err());
}

#[test]
fn lookup_handles_case_whitespace_and_star() {
    let db = sample_db();
    let b350 = db.lookup(" b350* ").unwrap();
    assert_eq!(b350.icao_wtc, IcaoWtc::LightOrMedium);
    assert_eq!(b350.icao_wtc.as_code(), "L/M");
    assert!(b350.icao_wtc.is_ambiguous());
    assert!(db.lookup("NOPE").is_none());
}

#[test]
fn matcher_resolves_specific_variants_without_false_prefix_collisions() {
    let db = sample_db();
    for (mfr, mdl, exp) in [
        ("BEECH", "B350", "B350"),
        ("CESSNA", "172RG", "C72R"),
        ("CESSNA", "R172K", "C172"),
        ("TEXTRON AVIATION INC", "172S", "C172"),
        ("VANS AIRCRAFT INC", "RV-10", "RV10"),
    ] {
        let hit = db.resolve_manufacturer_model(Some(mfr), Some(mdl)).unwrap();
        assert_eq!(hit.record.designator, exp, "{mfr} {mdl}");
    }
}

#[test]
fn builtin_pack_decodes_and_re_encodes_deterministically() {
    let fresh = decode_builtin().unwrap();
    assert!(fresh.records().len() >= 2_700, "{}", fresh.records().len());
    assert!(
        fresh.manufacturer_aliases().len() >= 1_500,
        "{}",
        fresh.manufacturer_aliases().len()
    );
    assert_eq!(fresh.metadata().edition, "JO 7360.1K");
    assert_eq!(fresh.metadata().effective_date, "2025-06-12");
    assert!(
        fresh
            .metadata()
            .notices
            .contains(&String::from("JO 7360.7"))
    );
    assert_eq!(fresh.encode_bytes().unwrap(), BUILTIN_PACK);
}

#[test]
fn builtin_preserves_dual_wtc_specials_and_notices() {
    let db = decode_builtin().unwrap();
    for code in ["BE20", "B350", "AT8T", "JS31", "M28", "SW4", "HAWK"] {
        let rec = db.lookup(code).expect(code);
        assert_eq!(rec.icao_wtc, IcaoWtc::LightOrMedium, "{code}");
        assert!(rec.icao_wtc.is_ambiguous(), "{code}");
    }
    assert_eq!(db.lookup("A388").unwrap().icao_wtc, IcaoWtc::Super);
    assert_eq!(db.lookup("B748").unwrap().icao_wtc, IcaoWtc::Heavy);
    assert_eq!(db.lookup("B738").unwrap().icao_wtc, IcaoWtc::Medium);
    assert_eq!(db.lookup("GLF6").unwrap().icao_wtc, IcaoWtc::Medium);
    assert_eq!(db.lookup("C172").unwrap().icao_wtc, IcaoWtc::Light);
    assert_eq!(db.lookup("ZZZZ").unwrap().icao_wtc, IcaoWtc::Unspecified);
    let el2 = db.lookup("EL2").unwrap();
    assert!(el2.non_icao);
    assert_eq!(el2.icao_wtc, IcaoWtc::Light);
}

#[test]
fn resolves_ga_and_transport_airframes_from_real_jo7360_data() {
    let db = decode_builtin().unwrap();
    let cases = [
        ("CESSNA", "R172K", "C172"),
        ("CESSNA", "172RG", "C72R"),
        ("CESSNA", "R182", "C82R"),
        ("CESSNA", "TR182", "C82T"),
        ("CESSNA", "177RG", "C77R"),
        ("CESSNA", "P210N", "P210"),
        ("CESSNA", "T210N", "T210"),
        ("CESSNA", "210N", "C210"),
        ("CESSNA", "525A", "C25A"),
        ("CESSNA", "525", "C525"),
        ("TEXTRON AVIATION INC", "172S", "C172"),
        ("BEECH", "B350", "B350"),
        ("BEECH", "B300", "B350"),
        ("BEECH", "B200", "BE20"),
        ("BEECH", "V35B", "BE35"),
        ("BEECH", "A36", "BE36"),
        ("BEECH", "F33A", "BE33"),
        ("PIPER", "PA-28-181", "P28A"),
        ("PIPER", "PA-28-235", "P28B"),
        ("PIPER", "PA-28R-201", "P28R"),
        ("PIPER", "PA-32R-301", "P32R"),
        ("MOONEY", "M20J", "M20P"),
        ("MOONEY", "M20K", "M20T"),
        ("CIRRUS DESIGN CORP", "SR22T", "S22T"),
        ("CIRRUS DESIGN CORP", "SR22", "SR22"),
        ("DAHER", "TBM 940", "TBM9"),
        ("SOCATA", "TBM 700", "TBM7"),
        ("PILATUS", "PC-12/47E", "PC12"),
        ("VANS AIRCRAFT INC", "RV-10", "RV10"),
    ];
    for (mfr, mdl, expected) in cases {
        let m = db
            .resolve_manufacturer_model(Some(mfr), Some(mdl))
            .unwrap_or_else(|| panic!("no match for {mfr} / {mdl}"));
        assert_eq!(
            m.record.designator, expected,
            "{mfr} / {mdl} matched {:?} ({})",
            m.matched_manufacturer, m.matched_model
        );
    }
}
