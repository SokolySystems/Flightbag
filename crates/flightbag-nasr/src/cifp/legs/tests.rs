//! The records are those of cycle 2613.

use flightbag_core::{
    CifpLegGuidance, CifpProcedureLeg, CifpWaypointKind, LegLength, SpeedConstraintKind,
    TurnDirection,
};

use super::super::{CompiledCifp, compile_cifp_bytes, encode_cifp_binary};
use super::{
    FBCIFP02_MAGIC, LEG_CENTER_HAS_COORDINATES, LEG_HAS_COORDINATES, LEG_LENGTH_IS_TIME,
    LEG_NAVAID_HAS_COORDINATES, encode_cifp_legs_binary, parse_rnp_milli_nm,
};

const HEADER: &str = "HDR01FAACIFP18      001P013203981082613  03-DEC-202612:18:09  U.S.A. DOT FAA";
const FISAX: &str = "SCANP PADLPACFISAX PA0    W     N58510238W158413114                       E0106     NAR           FISAX";
const CFNPX: &str = "SCANP PADLPACCFNPX PA0    A     N58523815W158474543                       E0106     NAR           CFNPX(CNF)";
const ARC: &str = "SCANP PADLPAFH01-Y ABROUS 030FISAXPAPC0EE BL010RF       0036101332    01530075    + 02800                 CFNPX PAPCA FS";
const KAYSE: &str = "SCANP PABEPACKAYSE PA0    C     N60520020W161453234                       E0092     NAR           KAYSE";
const IBET: &str = "SCANP PABEPAIIBET1   011150RW19RN60460657W1615047081925N60470649W1614945101306 08980510300E01105200106";
const FINAL: &str = "SCANP PABEPAFI19RY I      020KAYSEPAPC0E  F    CF IBETPA      0125006419200067PI  H 0180001800                      0 PS";
const HOLD: &str = "SCANP PAKNPAFB30   B      070OLLERPAEA0EE  R   HM                     0301T010    + 03000          230              0-DS";

fn compiled(lines: &[&str]) -> CompiledCifp {
    let file: Vec<String> = std::iter::once(&HEADER)
        .chain(lines)
        .map(|line| format!("{line:<132}"))
        .collect();
    compile_cifp_bytes(file.join("\n").as_bytes(), "2613", None).expect("compile ok")
}

fn only_leg(compiled: &CompiledCifp) -> &CifpProcedureLeg {
    &compiled.procedures[0].transitions[0].legs[0]
}

fn only_guidance(lines: &[&str]) -> CifpLegGuidance {
    let compiled = compiled(lines);
    assert_eq!(compiled.counts.unread_leg_fields, 0);
    only_leg(&compiled).guidance.clone()
}

#[test]
fn an_arc_has_its_centre_radius_turn_and_both_courses() {
    let guidance = only_guidance(&[FISAX, CFNPX, ARC]);
    assert_eq!(guidance.turn, Some(TurnDirection::Left));
    assert!(!guidance.is_fly_over);
    assert_eq!(guidance.rnp_milli_nm, Some(1_000));
    assert_eq!(guidance.course_decideg, Some(153));
    assert_eq!(guidance.length, Some(LegLength::DeciNm(75)));
    assert_eq!(guidance.navaid, None);
    let arc = guidance.arc.expect("an arc");
    assert_eq!(arc.center_ident, "CFNPX");
    assert_eq!(arc.center_kind, CifpWaypointKind::TerminalWaypoint);
    assert_eq!(arc.center_e6, Some((58_877_264, -158_795_953)));
    assert_eq!(arc.radius_milli_nm, 3_610);
    assert_eq!(arc.inbound_course_decideg, Some(1_332));
}

#[test]
fn a_final_leg_has_its_course_and_its_localizer() {
    let guidance = only_guidance(&[KAYSE, IBET, FINAL]);
    assert_eq!(guidance.course_decideg, Some(1_920));
    assert_eq!(guidance.length, Some(LegLength::DeciNm(67)));
    assert_eq!(guidance.turn, None);
    assert_eq!(guidance.arc, None);
    assert!(!guidance.is_fly_over);
    assert_eq!(guidance.speed_constraint, SpeedConstraintKind::None);
    let navaid = guidance.navaid.expect("a localizer");
    assert_eq!(navaid.ident, "IBET");
    assert_eq!(navaid.kind, CifpWaypointKind::Localizer);
    assert_eq!(navaid.position_e6, Some((60_768_492, -161_846_411)));
    assert_eq!(navaid.theta_decideg, Some(125));
    assert_eq!(navaid.rho_deci_nm, Some(64));
}

#[test]
fn a_hold_has_its_turn_its_inbound_course_and_its_time() {
    let guidance = only_guidance(&[HOLD]);
    assert_eq!(guidance.turn, Some(TurnDirection::Right));
    assert_eq!(guidance.course_decideg, Some(301));
    assert_eq!(guidance.length, Some(LegLength::DeciMinutes(10)));
    assert_eq!(guidance.speed_constraint, SpeedConstraintKind::AtOrBelow);
}

#[test]
fn a_field_that_cannot_be_read_is_counted_and_left_out() {
    // The hold's course as a true one, which must not pass for a magnetic one.
    let compiled = compiled(&[&HOLD.replace("0301T010", "030TT010")]);
    assert_eq!(compiled.counts.unread_leg_fields, 1);
    assert_eq!(only_leg(&compiled).guidance.course_decideg, None);
}

#[test]
fn navigation_performance_is_two_digits_and_an_exponent() {
    let read = ["010", "031", "152", "020", "013", "10", "0104"].map(parse_rnp_milli_nm);
    let expected = [
        Some(1_000),
        Some(300),
        Some(150),
        Some(2_000),
        Some(1),
        None,
        None,
    ];
    assert_eq!(read, expected);
}

#[test]
fn the_pack_has_the_documented_layout() {
    let compiled = compiled(&[FISAX, CFNPX, ARC, KAYSE, IBET, FINAL, HOLD]);
    let pack = encode_cifp_legs_binary(&compiled).expect("encode ok");
    let first = encode_cifp_binary(&compiled).expect("encode ok");
    assert_eq!(pack[..8], FBCIFP02_MAGIC);
    // Without airways all that is before the legs is as in `FBCIFP01`, but for the magic.
    let legs_at = 48 + 3 * 24 + 3 * 16;
    assert_eq!(pack[8..legs_at], first[8..legs_at]);
    assert_eq!(pack.len(), legs_at + 3 * 80);

    let u16_at = |at: usize| u16::from_le_bytes([pack[at], pack[at + 1]]);
    let i32_at = |at: usize| i32::from_le_bytes(pack[at..at + 4].try_into().expect("4 bytes"));
    // The final leg of KBET comes first, then the arc of PADL, then the hold of PAKN.
    let row = legs_at;
    assert_eq!(&pack[row..row + 12], b"KAYSE\0\0\0PACF");
    assert_eq!(
        u16_at(row + 16) & (LEG_HAS_COORDINATES | LEG_NAVAID_HAS_COORDINATES),
        LEG_HAS_COORDINATES | LEG_NAVAID_HAS_COORDINATES
    );
    assert_eq!([u16_at(row + 36), u16_at(row + 38)], [1_920, 67]);
    assert_eq!([u16_at(row + 40), u16_at(row + 42)], [u16::MAX, 0x8000]);
    assert_eq!([u16_at(row + 44), u16_at(row + 46)], [125, 64]);
    assert_eq!(&pack[row + 48..row + 56], b"IBETPA\x06\xFF");
    assert_eq!(
        [i32_at(row + 56), i32_at(row + 60)],
        [60_768_492, -161_846_411]
    );
    assert_eq!(i32_at(row + 64), 0);

    let row = legs_at + 80;
    assert_eq!(pack[row + 14], b'L');
    assert_ne!(u16_at(row + 16) & LEG_CENTER_HAS_COORDINATES, 0);
    assert_eq!(u16_at(row + 44), 1_332);
    assert_eq!([pack[row + 54], pack[row + 55]], [255, 4]);
    assert_eq!(i32_at(row + 64), 3_610);
    assert_eq!(
        [i32_at(row + 68), i32_at(row + 72)],
        [58_877_264, -158_795_953]
    );
    assert_eq!(u16_at(row + 76), 30);

    let row = legs_at + 160;
    assert_ne!(u16_at(row + 16) & LEG_LENGTH_IS_TIME, 0);
    assert_eq!([pack[row + 14], pack[row + 15]], [b'R', 3]);
    assert_eq!([u16_at(row + 18), u16_at(row + 38)], [230, 10]);
}
