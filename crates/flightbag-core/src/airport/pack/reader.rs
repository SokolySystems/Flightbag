//! Decoding a `SIMAPT01` pack with a bounds-checked cursor.

use alloc::boxed::Box;
use alloc::vec::Vec;

use super::{
    AIRPORT_HARD, AIRPORT_TOWERED, COORD_SCALE, END_CENTERLINE, END_DISPLACED, END_GLIDEPATH,
    END_ILS, END_MAGNETIC, END_REIL, END_TDZ, END_VGSI_SECTOR, IMPLIED_GLIDEPATH_DEG,
    LGT_HAS_CONT_GROUPS, LGT_HAS_PCL_FREQ, LGT_HAS_PCL_GROUPS, LGT_SCHEDULE_MASK, MAGIC,
    RUNWAY_EDGE_MASK, RUNWAY_ID_IMPLIED, VERSION, authority_of, crc32,
};
use crate::FlightbagError;
use crate::airport::lighting::{
    AirportLightingPolicy, ApproachLightSystem, DEFAULT_VGSI_AZIMUTH_DEG, LightGroupMask,
    LightingSchedule, RunwayEdgeLightIntensity, VgsiSystem,
};
use crate::airport::model::{
    AerodromeTier, AirportFrequency, AirportIds, AirportRecord, CompactCode, FrequencyRole,
    RunwayEndRecord, RunwayRecord, RunwaySurfaceKind, facility_code_of, magnetic_heading_deg,
};

fn corrupt(detail: &'static str) -> FlightbagError {
    FlightbagError::InvalidAirportPack(detail)
}

/// Decodes every record of a `SIMAPT01` pack, checking its magic, version,
/// length, and CRC-32 first.
///
/// # Errors
///
/// Returns [`FlightbagError::InvalidAirportPack`] if the header, CRC-32, or any
/// record field is invalid or truncated.
pub fn decode_records(bytes: &[u8]) -> Result<Vec<AirportRecord>, FlightbagError> {
    let mut header = Reader(bytes);
    if header.take(MAGIC.len())? != MAGIC.as_slice() {
        return Err(corrupt("airport pack: bad magic"));
    }
    let version = header.u16()?;
    if version != VERSION {
        return Err(corrupt("airport pack: unsupported version"));
    }
    header.u16()?;
    let count = header.u32()?;
    let length =
        usize::try_from(header.u32()?).map_err(|_| corrupt("airport pack: payload too long"))?;
    let crc = header.u32()?;
    let payload = header.take(length)?;
    if !header.0.is_empty() {
        return Err(corrupt("airport pack: trailing bytes after payload"));
    }
    if crc32(payload) != crc {
        return Err(corrupt("airport pack: CRC-32 mismatch"));
    }
    let mut reader = Reader(payload);
    let mut records = Vec::with_capacity(usize::try_from(count).unwrap_or(0).min(payload.len()));
    for _ in 0..count {
        records.push(reader.airport()?);
    }
    if !reader.0.is_empty() {
        return Err(corrupt("airport pack: payload longer than its records"));
    }
    Ok(records)
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], FlightbagError> {
        let (head, rest) = self
            .0
            .split_at_checked(n)
            .ok_or_else(|| corrupt("airport pack: truncated"))?;
        self.0 = rest;
        Ok(head)
    }
    fn array<const N: usize>(&mut self) -> Result<[u8; N], FlightbagError> {
        self.take(N)?
            .try_into()
            .map_err(|_| corrupt("airport pack: truncated"))
    }
    fn u8(&mut self) -> Result<u8, FlightbagError> {
        let [byte] = self.array::<1>()?;
        Ok(byte)
    }
    fn u16(&mut self) -> Result<u16, FlightbagError> {
        Ok(u16::from_le_bytes(self.array()?))
    }
    fn u32(&mut self) -> Result<u32, FlightbagError> {
        Ok(u32::from_le_bytes(self.array()?))
    }
    fn f32(&mut self) -> Result<f32, FlightbagError> {
        Ok(f32::from_le_bytes(self.array()?))
    }
    fn coord(&mut self) -> Result<f64, FlightbagError> {
        Ok(f64::from(i32::from_le_bytes(self.array()?)) / COORD_SCALE)
    }
    fn code(&mut self) -> Result<Option<CompactCode>, FlightbagError> {
        let length = usize::from(self.u8()?);
        if length == 0 {
            return Ok(None);
        }
        let text = core::str::from_utf8(self.take(length)?)
            .map_err(|_| corrupt("airport pack: code not UTF-8"))?;
        CompactCode::parse(text)
            .map(Some)
            .ok_or_else(|| corrupt("airport pack: invalid code"))
    }
    fn required_code(&mut self) -> Result<CompactCode, FlightbagError> {
        self.code()?
            .ok_or_else(|| corrupt("airport pack: empty required code"))
    }
    fn text(&mut self) -> Result<Box<str>, FlightbagError> {
        let length = usize::from(self.u16()?);
        let bytes = self.take(length)?;
        core::str::from_utf8(bytes)
            .map(Box::from)
            .map_err(|_| corrupt("airport pack: text not UTF-8"))
    }

    fn airport(&mut self) -> Result<AirportRecord, FlightbagError> {
        let primary = self.required_code()?;
        let (icao, faa_lid, iata) = (self.code()?, self.code()?, self.code()?);
        let name = self.text()?;
        let municipality = self.text()?;
        let country_iso2 = self.array::<2>()?;
        let region_code = self.required_code()?;
        let (lat_deg, lon_deg) = (self.coord()?, self.coord()?);
        let (elevation_msl_m, mag_var_deg) = (self.f32()?, self.f32()?);
        let flags = self.u8()?;
        let tier =
            AerodromeTier::from_u8(self.u8()?).ok_or_else(|| corrupt("airport pack: bad tier"))?;
        let longest_runway_m = self.f32()?;
        let authority =
            authority_of(self.u8()?).ok_or_else(|| corrupt("airport pack: bad authority"))?;
        let effective_ymd = [self.u16()?, self.u16()?, self.u16()?];
        let lighting = self.lighting_policy()?;
        let runway_count = self.u8()?;
        let runways = (0..runway_count)
            .map(|_| self.runway(mag_var_deg))
            .collect::<Result<Box<[_]>, _>>()?;
        let frequency_count = self.u8()?;
        let frequencies = (0..frequency_count)
            .map(|_| {
                let role = FrequencyRole::from_u8(self.u8()?)
                    .ok_or_else(|| corrupt("airport pack: bad frequency role"))?;
                Ok(AirportFrequency {
                    role,
                    khz: self.u32()?,
                })
            })
            .collect::<Result<Box<[_]>, FlightbagError>>()?;
        Ok(AirportRecord {
            ids: AirportIds {
                primary,
                icao,
                faa_lid,
                iata,
            },
            facility: facility_code_of(primary)
                .ok_or_else(|| corrupt("airport pack: no facility form of primary code"))?,
            name,
            municipality,
            country_iso2,
            region_code,
            lat_deg,
            lon_deg,
            elevation_msl_m,
            mag_var_deg,
            towered: flags & AIRPORT_TOWERED != 0,
            tier,
            longest_runway_m,
            hard_surface: flags & AIRPORT_HARD != 0,
            authority,
            effective_ymd,
            lighting,
            runways,
            frequencies,
        })
    }

    fn lighting_policy(&mut self) -> Result<AirportLightingPolicy, FlightbagError> {
        let lgt_flags = self.u8()?;
        let schedule = LightingSchedule::from_u8(lgt_flags & LGT_SCHEDULE_MASK)
            .ok_or_else(|| corrupt("airport pack: bad lighting schedule"))?;
        let pcl_freq_khz = if lgt_flags & LGT_HAS_PCL_FREQ != 0 {
            Some(self.u32()?)
        } else {
            None
        };
        let pcl_groups = if lgt_flags & LGT_HAS_PCL_GROUPS != 0 {
            LightGroupMask(self.u8()?)
        } else {
            LightGroupMask::NONE
        };
        let continuous_groups = if lgt_flags & LGT_HAS_CONT_GROUPS != 0 {
            LightGroupMask(self.u8()?)
        } else {
            LightGroupMask::NONE
        };
        Ok(AirportLightingPolicy {
            schedule,
            pcl_freq_khz,
            pcl_groups,
            continuous_groups,
        })
    }

    fn runway(&mut self, mag_var_deg: f32) -> Result<RunwayRecord, FlightbagError> {
        let flags = self.u8()?;
        let edge_lights = RunwayEdgeLightIntensity::from_u8(flags & RUNWAY_EDGE_MASK)
            .ok_or_else(|| corrupt("airport pack: bad edge light intensity"))?;
        let explicit_id = if flags & RUNWAY_ID_IMPLIED == 0 {
            Some(self.required_code()?)
        } else {
            None
        };
        let (length_m, width_m) = (self.f32()?, self.f32()?);
        let surface = RunwaySurfaceKind::from_u8(self.u8()?)
            .ok_or_else(|| corrupt("airport pack: bad runway surface"))?;
        let ends = [self.end(mag_var_deg)?, self.end(mag_var_deg)?];
        let [a, b] = &ends;
        let id = match explicit_id {
            Some(id) => id,
            None => CompactCode::joined(a.designator, b.designator)
                .ok_or_else(|| corrupt("airport pack: runway id does not fit"))?,
        };
        Ok(RunwayRecord {
            id,
            length_m,
            width_m,
            surface,
            edge_lights,
            ends,
        })
    }

    fn end(&mut self, mag_var_deg: f32) -> Result<RunwayEndRecord, FlightbagError> {
        let designator = self.required_code()?;
        let (lat_deg, lon_deg) = (self.coord()?, self.coord()?);
        let (elevation_msl_m, true_heading_deg) = (self.f32()?, self.f32()?);
        let flags = self.u8()?;
        let vgsi = VgsiSystem::from_u8(self.u8()?)
            .ok_or_else(|| corrupt("airport pack: bad VGSI code"))?;
        let approach_lights = ApproachLightSystem::from_u8(self.u8()?)
            .ok_or_else(|| corrupt("airport pack: bad approach lighting code"))?;
        let vgsi_azimuth_deg = if flags & END_VGSI_SECTOR != 0 {
            [self.u8()?, self.u8()?]
        } else {
            DEFAULT_VGSI_AZIMUTH_DEG
        };
        let mut optional = |bit: u8, implied: f32| -> Result<f32, FlightbagError> {
            if flags & bit != 0 {
                self.f32()
            } else {
                Ok(implied)
            }
        };
        let displaced_threshold_m = optional(END_DISPLACED, 0.0)?;
        let glidepath_deg = optional(END_GLIDEPATH, IMPLIED_GLIDEPATH_DEG)?;
        let magnetic_heading_deg = optional(
            END_MAGNETIC,
            magnetic_heading_deg(true_heading_deg, mag_var_deg),
        )?;
        Ok(RunwayEndRecord {
            designator,
            lat_deg,
            lon_deg,
            elevation_msl_m,
            displaced_threshold_m,
            true_heading_deg,
            magnetic_heading_deg,
            glidepath_deg,
            has_ils: flags & END_ILS != 0,
            vgsi,
            vgsi_azimuth_deg,
            approach_lights,
            has_reil: flags & END_REIL != 0,
            has_centerline_lights: flags & END_CENTERLINE != 0,
            has_tdz_lights: flags & END_TDZ != 0,
        })
    }
}
