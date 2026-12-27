//! What an avionics system flies a procedure leg by: its reader for `PD`, `PE` and `PF` records,
//! and the `FBCIFP02` pack (`cifp_legs.bin`) that carries it.
//!
//! `FBCIFP02` stands beside `FBCIFP01`, whose rows have no room for it. All numbers are
//! little-endian. The header (48 bytes) and the airway, procedure and transition tables (16, 24
//! and 16 bytes a row) are those of `FBCIFP01` but for the magic. These two tables differ:
//!
//! Airway fix, 28 bytes. Altitudes are in feet, unrounded.
//!
//! | Offset | Type | Content |
//! |---|---|---|
//! | 0 | 8 bytes | ident, padded with zeros |
//! | 8 | 2 bytes | ICAO region |
//! | 10 | `u8` | [`CifpWaypointKind`](flightbag_core::CifpWaypointKind) |
//! | 11 | `u8` | 1 when the airway is broken after this fix |
//! | 12, 16 | `i32` | latitude and longitude, degrees × 10⁶ |
//! | 20 | `u16` | minimum altitude in the order of the fixes; 0 without a break after the fix: the authority does not know it |
//! | 22 | `u16` | minimum altitude against the order of the fixes, 0 when the same |
//! | 24 | `u16` | maximum altitude, 0 when unspecified |
//! | 26 | 2 bytes | reserved, 0 |
//!
//! Procedure leg, 80 bytes. `u16` fields marked * hold `0xFFFF` when the record has none.
//!
//! | Offset | Type | Content |
//! |---|---|---|
//! | 0 | 8 bytes | ident of the fix, padded with zeros |
//! | 8 | 2 bytes | ICAO region of the fix |
//! | 10 | 2 bytes | path and terminator |
//! | 12 | `u8` | [`CifpWaypointKind`](flightbag_core::CifpWaypointKind) of the fix |
//! | 13 | `u8` | [`AltitudeConstraintKind`](flightbag_core::AltitudeConstraintKind) |
//! | 14 | `u8` | turn: `L`, `R`, `E` (either) or 0 |
//! | 15 | `u8` | [`SpeedConstraintKind`] |
//! | 16 | `u16` | flags, see the `LEG_*` constants |
//! | 18 | `u16` | speed, knots |
//! | 20, 24 | `i32` | latitude and longitude of the fix, degrees × 10⁶ |
//! | 28, 32 | `u32` | first and second altitude, feet |
//! | 36 | `u16`* | course, heading or radial, magnetic degrees × 10 |
//! | 38 | `u16`* | length: NM × 10, or minutes × 10 with [`LEG_LENGTH_IS_TIME`] |
//! | 40 | `u16`* | required navigation performance, NM × 1000 |
//! | 42 | `i16` | vertical angle, degrees × 100; `-32768` when the record has none |
//! | 44 | `u16`* | theta: radial or bearing from the navaid to the fix, magnetic degrees × 10; on `RF` the course at the start of the arc |
//! | 46 | `u16`* | rho: distance from the navaid to the fix, NM × 10 |
//! | 48 | 4 bytes | ident of the recommended navaid, padded with zeros |
//! | 52 | 2 bytes | ICAO region of the navaid |
//! | 54 | `u8` | kind of the navaid, 255 when there is none |
//! | 55 | `u8` | kind of the arc's centre, 255 when there is none |
//! | 56, 60 | `i32` | latitude and longitude of the navaid |
//! | 64 | `u32` | radius of an `RF` arc, NM × 1000, 0 on other legs |
//! | 68, 72 | `i32` | latitude and longitude of the arc's centre |
//! | 76 | `u16` | sequence number |
//! | 78 | 2 bytes | reserved, 0 |

use std::path::Path;

use flightbag_core::{
    CifpAirwayFix, CifpLegArc, CifpLegGuidance, CifpLegNavaid, CifpProcedureLeg, LegLength,
    SpeedConstraintKind, TurnDirection,
};

use super::{
    CifpCompileError, CompiledCifp, FixDictionary, ascii_trim, col_byte, cols, encode_header,
    encode_index_tables, pad_ident, two_bytes, write_with_digest,
};

/// Binary magic header of `cifp_legs.bin`.
pub const FBCIFP02_MAGIC: [u8; 8] = *b"FBCIFP02";

/// Schema version of the `FBCIFP02` binary format.
pub const FBCIFP02_VERSION: u32 = 1;

/// Leg flag: the fix has coordinates.
pub const LEG_HAS_COORDINATES: u16 = 1 << 0;
/// Leg flag: the leg belongs to the missed approach.
pub const LEG_IS_MISSED_APPROACH: u16 = 1 << 1;
/// Leg flag: the fix is an initial approach fix.
pub const LEG_IS_IAF: u16 = 1 << 2;
/// Leg flag: the fix is the final approach fix.
pub const LEG_IS_FAF: u16 = 1 << 3;
/// Leg flag: the fix is the missed approach point.
pub const LEG_IS_MAPT: u16 = 1 << 4;
/// Leg flag: the fix is overflown before the turn to the next leg.
pub const LEG_IS_FLY_OVER: u16 = 1 << 5;
/// Leg flag: the turn direction holds until the leg's path is captured.
pub const LEG_TURN_BEFORE_CAPTURE: u16 = 1 << 6;
/// Leg flag: the length is a time.
pub const LEG_LENGTH_IS_TIME: u16 = 1 << 7;
/// Leg flag: the recommended navaid has coordinates.
pub const LEG_NAVAID_HAS_COORDINATES: u16 = 1 << 8;
/// Leg flag: the centre of the arc has coordinates.
pub const LEG_CENTER_HAS_COORDINATES: u16 = 1 << 9;

const NONE_U16: u16 = u16::MAX;
const NO_KIND: u8 = 255;

/// One field of a record: blank, read, or there but not readable.
struct FieldReader<'a> {
    line: &'a [u8],
    unread: usize,
}

impl FieldReader<'_> {
    fn read<T>(&mut self, from: usize, to: usize, parse: impl Fn(&str) -> Option<T>) -> Option<T> {
        let raw = ascii_trim(cols(self.line, from, to));
        if raw.is_empty() {
            return None;
        }
        let value = parse(&raw);
        if value.is_none() {
            self.unread = self.unread.saturating_add(1);
        }
        value
    }

    fn number(&mut self, from: usize, to: usize) -> Option<u16> {
        self.read(from, to, |raw| raw.parse().ok())
    }

    /// A magnetic course in tenths of a degree. A true one ends in `T` and is not read as magnetic.
    fn course(&mut self, from: usize, to: usize) -> Option<u16> {
        self.read(from, to, |raw| {
            raw.parse().ok().filter(|&tenths: &u16| tenths <= 3_600)
        })
    }
}

/// Two digits and the number of places the decimal point moves left: `152` is 0.15 NM.
fn parse_rnp_milli_nm(raw: &str) -> Option<u16> {
    let (digits, exponent) = raw.split_at_checked(2)?;
    let scale = match exponent {
        "0" => 1_000,
        "1" => 100,
        "2" => 10,
        "3" => 1,
        _ => return None,
    };
    digits.parse::<u16>().ok()?.checked_mul(scale)
}

fn parse_length(raw: &str) -> Option<LegLength> {
    match raw.strip_prefix('T') {
        Some(minutes) => minutes.parse().ok().map(LegLength::DeciMinutes),
        None => raw.parse().ok().map(LegLength::DeciNm),
    }
}

/// Reads what a primary `PD`, `PE` or `PF` record says about flying its leg, and the number of
/// its fields that are neither blank nor readable.
pub(super) fn read_leg_guidance(
    line: &[u8],
    airport_ident: &str,
    dict: &FixDictionary,
) -> (CifpLegGuidance, usize) {
    let mut fields = FieldReader { line, unread: 0 };
    let turn = fields.read(44, 44, |raw| match raw {
        "L" => Some(TurnDirection::Left),
        "R" => Some(TurnDirection::Right),
        "E" => Some(TurnDirection::Either),
        _ => None,
    });
    let theta_decideg = fields.course(63, 66);
    let rho_deci_nm = fields.number(67, 70);
    let has_speed = !ascii_trim(cols(line, 100, 102)).is_empty();

    let arc = (cols(line, 48, 49) == b"RF").then(|| {
        let ident = ascii_trim(cols(line, 107, 111));
        let region = two_bytes(cols(line, 113, 114));
        let (kind, position_e6) = dict.resolve(airport_ident, &ident, region, cols(line, 115, 116));
        CifpLegArc {
            center_ident: ident,
            center_kind: kind,
            center_e6: position_e6,
            radius_milli_nm: fields
                .read(57, 62, |raw| raw.parse().ok())
                .unwrap_or_default(),
            inbound_course_decideg: theta_decideg,
        }
    });
    let navaid_ident = ascii_trim(cols(line, 51, 54));
    let navaid = (!navaid_ident.is_empty()).then(|| {
        let icao_region = two_bytes(cols(line, 55, 56));
        let (kind, position_e6) = dict.resolve_navaid(
            airport_ident,
            &navaid_ident,
            icao_region,
            cols(line, 79, 80),
        );
        CifpLegNavaid {
            ident: navaid_ident,
            icao_region,
            kind,
            position_e6,
            theta_decideg,
            rho_deci_nm,
        }
    });

    let guidance = CifpLegGuidance {
        icao_region: two_bytes(cols(line, 35, 36)),
        is_fly_over: matches!(col_byte(line, 41), Some(b'Y' | b'B')),
        turn,
        turn_before_capture: col_byte(line, 50) == Some(b'Y'),
        course_decideg: fields.course(71, 74),
        length: fields.read(75, 78, parse_length),
        rnp_milli_nm: fields.read(45, 47, parse_rnp_milli_nm),
        vertical_angle_centideg: fields.read(103, 106, |raw| raw.parse().ok()),
        speed_constraint: match col_byte(line, 118) {
            _ if !has_speed => SpeedConstraintKind::None,
            Some(b'+') => SpeedConstraintKind::AtOrAbove,
            Some(b'-') => SpeedConstraintKind::AtOrBelow,
            _ => SpeedConstraintKind::At,
        },
        navaid,
        arc,
    };
    (guidance, fields.unread)
}

/// Encodes `compiled` into a deterministic `FBCIFP02` binary image (`cifp_legs.bin`).
///
/// # Errors
///
/// Returns [`CifpCompileError::Encode`] if a table or an altitude exceeds the format's bounds.
pub fn encode_cifp_legs_binary(compiled: &CompiledCifp) -> Result<Vec<u8>, CifpCompileError> {
    let mut out = Vec::new();
    encode_header(&mut out, compiled, FBCIFP02_MAGIC, FBCIFP02_VERSION)?;
    encode_index_tables(&mut out, compiled, encode_airway_fix)?;
    let transitions = compiled.procedures.iter().flat_map(|p| &p.transitions);
    for leg in transitions.flat_map(|t| &t.legs) {
        encode_leg(&mut out, leg);
    }
    Ok(out)
}

fn encode_airway_fix(out: &mut Vec<u8>, fix: &CifpAirwayFix) -> Result<(), CifpCompileError> {
    out.extend_from_slice(&pad_ident::<8>(&fix.fix_ident));
    out.extend_from_slice(&fix.icao_region);
    out.push(fix.kind.code());
    out.push(u8::from(fix.segment_break_after));
    push_position(out, Some((fix.latitude_e6, fix.longitude_e6)));
    for altitude_ft in [fix.min_alt_ft, fix.min_alt_reverse_ft, fix.max_alt_ft] {
        let feet = u16::try_from(altitude_ft).map_err(|_| {
            CifpCompileError::Encode(format!("altitude {altitude_ft} at {}", fix.fix_ident))
        })?;
        out.extend_from_slice(&feet.to_le_bytes());
    }
    out.extend_from_slice(&[0; 2]);
    Ok(())
}

fn push_position(out: &mut Vec<u8>, position_e6: Option<(i32, i32)>) {
    let (latitude, longitude) = position_e6.unwrap_or_default();
    out.extend_from_slice(&latitude.to_le_bytes());
    out.extend_from_slice(&longitude.to_le_bytes());
}

fn leg_flags(leg: &CifpProcedureLeg) -> u16 {
    let guidance = &leg.guidance;
    let navaid = guidance.navaid.as_ref();
    let arc = guidance.arc.as_ref();
    [
        (LEG_HAS_COORDINATES, leg.has_coordinates),
        (LEG_IS_MISSED_APPROACH, leg.is_missed_approach),
        (LEG_IS_IAF, leg.is_iaf),
        (LEG_IS_FAF, leg.is_faf),
        (LEG_IS_MAPT, leg.is_mapt),
        (LEG_IS_FLY_OVER, guidance.is_fly_over),
        (LEG_TURN_BEFORE_CAPTURE, guidance.turn_before_capture),
        (
            LEG_LENGTH_IS_TIME,
            matches!(guidance.length, Some(LegLength::DeciMinutes(_))),
        ),
        (
            LEG_NAVAID_HAS_COORDINATES,
            navaid.is_some_and(|n| n.position_e6.is_some()),
        ),
        (
            LEG_CENTER_HAS_COORDINATES,
            arc.is_some_and(|a| a.center_e6.is_some()),
        ),
    ]
    .into_iter()
    .filter(|&(_, set)| set)
    .fold(0, |flags, (flag, _)| flags | flag)
}

fn encode_leg(out: &mut Vec<u8>, leg: &CifpProcedureLeg) {
    let guidance = &leg.guidance;
    let navaid = guidance.navaid.as_ref();
    let arc = guidance.arc.as_ref();
    let theta = match arc {
        Some(arc) => arc.inbound_course_decideg,
        None => navaid.and_then(|n| n.theta_decideg),
    };
    let length = guidance.length.map(|length| match length {
        LegLength::DeciNm(value) | LegLength::DeciMinutes(value) => value,
    });

    out.extend_from_slice(&pad_ident::<8>(&leg.fix_ident));
    out.extend_from_slice(&guidance.icao_region);
    out.extend_from_slice(&leg.path_terminator.0);
    out.push(leg.kind.code());
    out.push(leg.alt_constraint.code());
    out.push(guidance.turn.map_or(0, TurnDirection::code));
    out.push(guidance.speed_constraint.code());
    out.extend_from_slice(&leg_flags(leg).to_le_bytes());
    out.extend_from_slice(&leg.speed_limit_kt.to_le_bytes());
    push_position(out, Some((leg.latitude_e6, leg.longitude_e6)));
    out.extend_from_slice(&leg.alt1_ft.to_le_bytes());
    out.extend_from_slice(&leg.alt2_ft.to_le_bytes());
    for value in [guidance.course_decideg, length, guidance.rnp_milli_nm] {
        out.extend_from_slice(&value.unwrap_or(NONE_U16).to_le_bytes());
    }
    let vertical_angle = guidance.vertical_angle_centideg.unwrap_or(i16::MIN);
    out.extend_from_slice(&vertical_angle.to_le_bytes());
    for value in [theta, navaid.and_then(|n| n.rho_deci_nm)] {
        out.extend_from_slice(&value.unwrap_or(NONE_U16).to_le_bytes());
    }
    out.extend_from_slice(&pad_ident::<4>(navaid.map_or("", |n| &n.ident)));
    out.extend_from_slice(&navaid.map_or([0; 2], |n| n.icao_region));
    out.push(navaid.map_or(NO_KIND, |n| n.kind.code()));
    out.push(arc.map_or(NO_KIND, |a| a.center_kind.code()));
    push_position(out, navaid.and_then(|n| n.position_e6));
    out.extend_from_slice(&arc.map_or(0, |a| a.radius_milli_nm).to_le_bytes());
    push_position(out, arc.and_then(|a| a.center_e6));
    out.extend_from_slice(&leg.seq_num.to_le_bytes());
    out.extend_from_slice(&[0; 2]);
}

/// Writes the `FBCIFP02` pack to `path` and its digest to `<path>.sha256`, and returns the size.
///
/// # Errors
///
/// Returns [`CifpCompileError`] if encoding or file writing fails.
pub fn write_cifp_legs_pack(compiled: &CompiledCifp, path: &Path) -> Result<u64, CifpCompileError> {
    let bytes = encode_cifp_legs_binary(compiled)?;
    write_with_digest(path, &bytes)?;
    Ok(bytes.len() as u64)
}

#[cfg(test)]
mod tests;
