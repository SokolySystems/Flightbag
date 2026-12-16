//! Canonical `SIMWPT01` / `SIMWPT02` (`nasr_waypoints.bin`) schema, constants,
//! binary parser, and `1° × 1°` spatial grid index.

use alloc::borrow::ToOwned;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use libm::floor;

/// Binary magic header of `SIMWPT01` legacy packs.
pub const SIMWPT01_MAGIC: [u8; 8] = *b"SIMWPT01";
/// Binary magic header of `SIMWPT02` packs.
pub const SIMWPT02_MAGIC: [u8; 8] = *b"SIMWPT02";
/// Schema version of the legacy `SIMWPT01` binary format.
pub const SIMWPT01_VERSION: u32 = 1;
/// Schema version of the `SIMWPT02` binary format.
pub const SIMWPT02_VERSION: u32 = 2;
/// Fixed header size in bytes (`magic[8] + version u32 + count u32`).
pub const HEADER_SIZE: usize = 16;
/// Byte stride per encoded record in `SIMWPT01`.
pub const V1_RECORD_STRIDE: usize = 24;
/// Byte stride per encoded record in `SIMWPT02`.
pub const V2_RECORD_STRIDE: usize = 32;
/// Size of one encoded `SIMWPT02` record.
pub const RECORD_BYTES: usize = V2_RECORD_STRIDE;

/// Land aerodrome (`APT_BASE.csv` site type `A`).
pub const KIND_AIRPORT: u8 = 0;
/// Co-located VOR and TACAN.
pub const KIND_VORTAC: u8 = 1;
/// VOR with DME.
pub const KIND_VORDME: u8 = 2;
/// VHF Omnidirectional Range station (`VOR`).
pub const KIND_VOR: u8 = 3;
/// TACAN.
pub const KIND_TACAN: u8 = 4;
/// Non-directional beacon.
pub const KIND_NDB: u8 = 5;
/// IFR fix or RNAV waypoint.
pub const KIND_FIX: u8 = 6;
/// VFR waypoint.
pub const KIND_VFR: u8 = 7;
/// Stand-alone DME.
pub const KIND_DME: u8 = 8;
/// NDB with DME.
pub const KIND_NDB_DME: u8 = 9;
/// Heliport (`APT_BASE.csv` site type `H`).
pub const KIND_HELIPORT: u8 = 10;
/// Seaplane base (`APT_BASE.csv` site type `C`).
pub const KIND_SEAPLANE: u8 = 11;

/// Bitmask filter selecting aeronautical feature categories for viewport rendering and picking.
pub const CATEGORY_BIT_AIRPORTS: u32 = 1 << 0;
/// Bitmask flag for VHF/TACAN/DME/NDB navaids.
pub const CATEGORY_BIT_NAVAIDS: u32 = 1 << 1;
/// Bitmask flag for IFR / RNAV waypoints and reporting fixes.
pub const CATEGORY_BIT_FIXES: u32 = 1 << 2;
/// Bitmask flag for VFR waypoints.
pub const CATEGORY_BIT_VFR: u32 = 1 << 3;
/// Default bitmask enabling all point categories.
pub const CATEGORY_BIT_ALL: u32 =
    CATEGORY_BIT_AIRPORTS | CATEGORY_BIT_NAVAIDS | CATEGORY_BIT_FIXES | CATEGORY_BIT_VFR;

/// Airport operational flag: operating ATCT control tower (`TWR_TYPE_CODE` starts with `ATCT`).
pub const FLAG_APT_TOWERED: u32 = 1 << 0;
/// Airport operational flag: at least one hard-surfaced runway >= 1,500 ft.
pub const FLAG_APT_HARD_SURFACE: u32 = 1 << 1;
/// Airport operational flag: fuel/services available (FAA outer cardinal tick marks).
pub const FLAG_APT_HAS_FUEL: u32 = 1 << 2;
/// Airport operational flag: rotating beacon operating sunset to sunrise (FAA 12 o'clock star).
pub const FLAG_APT_HAS_BEACON: u32 = 1 << 3;
/// Airport operational flag: runway lighting installed (`L` or `*L`).
pub const FLAG_APT_HAS_LIGHTING: u32 = 1 << 4;
/// Airport operational flag: part-time / pilot-controlled lighting limitations (`*L`).
pub const FLAG_APT_LIGHTING_PART_TIME: u32 = 1 << 5;
/// Airport operational flag: private-use landing facility (`R`-in-circle).
pub const FLAG_APT_PRIVATE: u32 = 1 << 6;
/// Airport operational flag: exclusive military facility without joint civil use (double ring).
pub const FLAG_APT_MILITARY: u32 = 1 << 7;
/// Airport operational flag: hard-surfaced runway longer than 8,069 ft.
pub const FLAG_APT_LONG_RWY_OVER_8069: u32 = 1 << 8;
/// Airport operational flag: a runway crosses the primary runway by 25 degrees or more.
pub const FLAG_APT_CROSS_RUNWAY: u32 = 1 << 9;
/// Airport operational flag: rotating beacon has part-time / on-request schedule or remarks.
pub const FLAG_APT_BEACON_PART_TIME: u32 = 1 << 10;

/// Fix operational flag: compulsory ATC reporting point.
pub const FLAG_FIX_COMPULSORY: u32 = 1 << 16;
/// Fix operational flag: RNAV waypoint (`WP`, `MW`, `NRS`).
pub const FLAG_FIX_RNAV_WP: u32 = 1 << 17;
/// Fix operational flag: conventional reporting fix (`RP`, `MR`, `RADAR`).
pub const FLAG_FIX_REPORTING: u32 = 1 << 18;
/// Fix operational flag: Computer Navigation Fix (`CN`).
pub const FLAG_FIX_CNF: u32 = 1 << 19;
/// Fix operational flag: military fix (`MR`, `MW`).
pub const FLAG_FIX_MILITARY: u32 = 1 << 20;

/// Every flag the compiler sets, by name.
pub const ALL_FLAGS: [(&str, u32); 16] = [
    ("APT_TOWERED", FLAG_APT_TOWERED),
    ("APT_HARD_SURFACE", FLAG_APT_HARD_SURFACE),
    ("APT_HAS_FUEL", FLAG_APT_HAS_FUEL),
    ("APT_HAS_BEACON", FLAG_APT_HAS_BEACON),
    ("APT_HAS_LIGHTING", FLAG_APT_HAS_LIGHTING),
    ("APT_LIGHTING_PART_TIME", FLAG_APT_LIGHTING_PART_TIME),
    ("APT_PRIVATE", FLAG_APT_PRIVATE),
    ("APT_MILITARY", FLAG_APT_MILITARY),
    ("APT_LONG_RWY_OVER_8069", FLAG_APT_LONG_RWY_OVER_8069),
    ("APT_CROSS_RUNWAY", FLAG_APT_CROSS_RUNWAY),
    ("APT_BEACON_PART_TIME", FLAG_APT_BEACON_PART_TIME),
    ("FIX_COMPULSORY", FLAG_FIX_COMPULSORY),
    ("FIX_RNAV_WP", FLAG_FIX_RNAV_WP),
    ("FIX_REPORTING", FLAG_FIX_REPORTING),
    ("FIX_CNF", FLAG_FIX_CNF),
    ("FIX_MILITARY", FLAG_FIX_MILITARY),
];

/// `aux0` of a point without a runway alignment or magnetic variation.
pub const AUX_NONE: u16 = 0xFFFF;

/// Navigation feature classification decoded from `SIMWPT01`/`SIMWPT02` or planetary gazetteers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum NavPointKind {
    /// Civil, military, or joint-use land aerodrome.
    Airport,
    /// Co-located VOR + TACAN facility.
    Vortac,
    /// Co-located VOR + DME facility.
    VorDme,
    /// VHF Omnidirectional Range station.
    Vor,
    /// Tactical Air Navigation facility.
    Tacan,
    /// Low/Medium frequency Non-Directional Beacon.
    Ndb,
    /// IFR/RNAV waypoint, reporting point, or CNF.
    Fix,
    /// Visual flight rules charted waypoint.
    VfrWaypoint,
    /// Standalone DME station.
    Dme,
    /// Co-located NDB + DME facility.
    NdbDme,
    /// Public or military heliport.
    Heliport,
    /// Public or military seaplane base.
    SeaplaneBase,
    /// Named off-world lunar or martian landmark.
    PlanetarySite,
}

impl NavPointKind {
    /// Decodes a `SIMWPT01`/`SIMWPT02` `u8` kind discriminator (`0..=11`).
    #[must_use]
    pub const fn from_pack_code(code: u8) -> Option<Self> {
        match code {
            KIND_AIRPORT => Some(Self::Airport),
            KIND_VORTAC => Some(Self::Vortac),
            KIND_VORDME => Some(Self::VorDme),
            KIND_VOR => Some(Self::Vor),
            KIND_TACAN => Some(Self::Tacan),
            KIND_NDB => Some(Self::Ndb),
            KIND_FIX => Some(Self::Fix),
            KIND_VFR => Some(Self::VfrWaypoint),
            KIND_DME => Some(Self::Dme),
            KIND_NDB_DME => Some(Self::NdbDme),
            KIND_HELIPORT => Some(Self::Heliport),
            KIND_SEAPLANE => Some(Self::SeaplaneBase),
            _ => None,
        }
    }

    /// Canonical wire string representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Airport => "airport",
            Self::Vortac => "vortac",
            Self::VorDme => "vor_dme",
            Self::Vor => "vor",
            Self::Tacan => "tacan",
            Self::Ndb => "ndb",
            Self::Fix => "fix",
            Self::VfrWaypoint => "vfr",
            Self::Dme => "dme",
            Self::NdbDme => "ndb_dme",
            Self::Heliport => "heliport",
            Self::SeaplaneBase => "seaplane",
            Self::PlanetarySite => "site",
        }
    }

    /// Category bitmask bit (`CATEGORY_BIT_*`) controlling layer visibility.
    #[must_use]
    pub const fn category_bit(self) -> u32 {
        match self {
            Self::Airport | Self::Heliport | Self::SeaplaneBase | Self::PlanetarySite => {
                CATEGORY_BIT_AIRPORTS
            }
            Self::Vortac
            | Self::VorDme
            | Self::Vor
            | Self::Tacan
            | Self::Dme
            | Self::Ndb
            | Self::NdbDme => CATEGORY_BIT_NAVAIDS,
            Self::Fix => CATEGORY_BIT_FIXES,
            Self::VfrWaypoint => CATEGORY_BIT_VFR,
        }
    }

    /// Prominence tie-breaker rank (lower = more prominent).
    #[must_use]
    pub const fn prominence_rank(self) -> u16 {
        match self {
            Self::Airport | Self::PlanetarySite => 0,
            Self::Vortac => 1,
            Self::VorDme => 2,
            Self::Vor => 3,
            Self::Tacan | Self::Dme => 4,
            Self::Ndb | Self::NdbDme => 5,
            Self::SeaplaneBase | Self::Heliport => 6,
            Self::Fix => 7,
            Self::VfrWaypoint => 8,
        }
    }
}

/// Single parsed `SIMWPT01` / `SIMWPT02` aeronautical point record.
#[derive(Clone, Debug, PartialEq)]
pub struct NavPointRecord {
    /// Uppercase identifier (ICAO, FAA LID, navaid ID, or 5-letter fix).
    pub ident: String,
    /// Decoded feature class.
    pub kind: NavPointKind,
    /// Two-letter state/region code (`"NJ"`, `"CA"`, etc.).
    pub state: String,
    /// Descriptive name and frequency/ARTCC detail.
    pub name: String,
    /// Geodetic latitude (`deg`).
    pub lat_deg: f64,
    /// Geodetic longitude (`deg`).
    pub lon_deg: f64,
    /// Packed operational bitflags (`FLAG_*`, zero when parsed from legacy `SIMWPT01`).
    pub flags: u32,
    /// Packed primary & crossing runway headings (`0..=179`, `0x1FF` unknown) for airports,
    /// or encoded magnetic variation `(deg + 180)` (`0..=360`) for navaids (`AUX_NONE` unknown).
    pub aux0: u16,
    /// Packed longest runway length in hundreds of feet (`0` when N/A).
    pub aux1: u16,
}

impl NavPointRecord {
    /// Decodes published NASR station magnetic variation in signed degrees (`+East / -West`).
    #[must_use]
    pub fn navaid_mag_var_deg(&self) -> Option<f64> {
        let is_navaid = matches!(
            self.kind,
            NavPointKind::Vortac
                | NavPointKind::VorDme
                | NavPointKind::Vor
                | NavPointKind::Tacan
                | NavPointKind::Dme
                | NavPointKind::Ndb
                | NavPointKind::NdbDme
        );
        if is_navaid && self.aux0 <= 360 {
            Some(f64::from(i32::from(self.aux0) - 180))
        } else {
            None
        }
    }
}

/// Indexed in-memory store over `SIMWPT01`/`SIMWPT02` with binary prefix search
/// and `1° × 1°` spatial bucket lookup.
#[derive(Clone, Debug)]
pub struct SimWptIndex {
    version: u32,
    records: Vec<NavPointRecord>,
    grid: BTreeMap<(i16, i16), Vec<u32>>,
    comms: Option<crate::comms::CommIndex>,
}

impl SimWptIndex {
    /// Parses a `SIMWPT01` (`24 B` stride) or `SIMWPT02` (`32 B` stride) buffer safely.
    #[must_use]
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let magic = bytes.get(0..8)?;
        let version = read_u32_le(bytes, 8)?;
        let stride = match (magic, version) {
            (m, v) if m == SIMWPT01_MAGIC && v == SIMWPT01_VERSION => V1_RECORD_STRIDE,
            (m, v) if m == SIMWPT02_MAGIC && v == SIMWPT02_VERSION => V2_RECORD_STRIDE,
            _ => return None,
        };
        let count_u32 = read_u32_le(bytes, 12)?;
        if count_u32 == 0 {
            return None;
        }
        let count = usize::try_from(count_u32).ok()?;
        let table_bytes = count.checked_mul(stride)?;
        let pool_offset = HEADER_SIZE.checked_add(table_bytes)?;
        if pool_offset > bytes.len() {
            return None;
        }

        let mut records = Vec::with_capacity(count);
        let mut grid: BTreeMap<(i16, i16), Vec<u32>> = BTreeMap::new();

        for i in 0..count {
            let base = HEADER_SIZE.checked_add(i.checked_mul(stride)?)?;
            let rec_slice = bytes.get(base..base + stride)?;
            if let Some(rec) =
                decode_record(rec_slice, bytes, pool_offset, stride == V2_RECORD_STRIDE)
                && let Ok(idx_u32) = u32::try_from(records.len())
            {
                let bucket = bucket_key(rec.lat_deg, rec.lon_deg);
                grid.entry(bucket).or_default().push(idx_u32);
                records.push(rec);
            }
        }
        let comms = crate::comms::CommIndex::decode_trailer(bytes);
        Some(Self {
            version,
            records,
            grid,
            comms,
        })
    }

    /// Embedded FAA NASR communication frequencies (`FBCOMM01` trailer), when present.
    #[must_use]
    pub const fn comms(&self) -> Option<&crate::comms::CommIndex> {
        self.comms.as_ref()
    }

    /// Binary format version (`1` for `SIMWPT01`, `2` for `SIMWPT02`).
    #[must_use]
    pub const fn format_version(&self) -> u32 {
        self.version
    }

    /// All decoded records in table order.
    #[must_use]
    pub fn records(&self) -> &[NavPointRecord] {
        &self.records
    }

    /// Supplements `SIMWPT01` records lacking `flags`/`aux0`/`aux1` using a `SIMWPT02` buffer.
    pub fn supplement_v2_metadata_from_bytes(&mut self, v2_bytes: &[u8]) -> usize {
        if self.version >= 2 {
            return 0;
        }
        let Some(v2) = Self::from_bytes(v2_bytes) else {
            return 0;
        };
        if v2.version < 2 {
            return 0;
        }
        let mut exact: BTreeMap<(&str, NavPointKind), (u32, u16, u16)> = BTreeMap::new();
        let mut apts: BTreeMap<&str, (u32, u16, u16)> = BTreeMap::new();
        let is_apt = |k| {
            matches!(
                k,
                NavPointKind::Airport | NavPointKind::Heliport | NavPointKind::SeaplaneBase
            )
        };
        for rec in &v2.records {
            let meta = (rec.flags, rec.aux0, rec.aux1);
            exact.insert((rec.ident.as_str(), rec.kind), meta);
            if is_apt(rec.kind) {
                apts.entry(rec.ident.as_str()).or_insert(meta);
            }
        }
        let mut updated = 0_usize;
        for rec in &mut self.records {
            if rec.flags != 0 || rec.aux0 != AUX_NONE || rec.aux1 != 0 {
                continue;
            }
            let found = exact
                .get(&(rec.ident.as_str(), rec.kind))
                .copied()
                .or_else(|| {
                    is_apt(rec.kind)
                        .then(|| apts.get(rec.ident.as_str()).copied())
                        .flatten()
                });
            if let Some((flags, aux0, aux1)) = found {
                (rec.flags, rec.aux0, rec.aux1) = (flags, aux0, aux1);
                updated = updated.wrapping_add(1);
            }
        }
        if updated > 0 {
            self.version = 2;
        }
        updated
    }

    /// Total number of decoded records.
    #[must_use]
    pub fn record_count(&self) -> usize {
        self.records.len()
    }

    /// Queries all records inside `[min_lat_deg, max_lat_deg] × [min_lon_deg, max_lon_deg]`.
    #[must_use]
    pub fn query_bbox(
        &self,
        min_lat_deg: f64,
        min_lon_deg: f64,
        max_lat_deg: f64,
        max_lon_deg: f64,
        category_mask: u32,
    ) -> Vec<&NavPointRecord> {
        if self.records.is_empty() || category_mask == 0 {
            return Vec::new();
        }
        let lat_lo = min_lat_deg.clamp(-90.0, 90.0);
        let lat_hi = max_lat_deg.clamp(-90.0, 90.0);
        if lat_lo > lat_hi {
            return Vec::new();
        }
        let row_lo = floor(lat_lo) as i16;
        let row_hi = floor(lat_hi) as i16;
        let wrap = min_lon_deg > max_lon_deg;
        let mut out = Vec::new();
        let mut collect_lon_band = |band_lo: f64, band_hi: f64| {
            let col_lo = floor(band_lo.clamp(-180.0, 180.0)) as i16;
            let col_hi = floor(band_hi.clamp(-180.0, 180.0)) as i16;
            for row in row_lo..=row_hi {
                for col in col_lo..=col_hi {
                    let Some(indices) = self.grid.get(&(row, col)) else {
                        continue;
                    };
                    for &idx in indices {
                        let Some(rec) = self.records.get(idx as usize) else {
                            continue;
                        };
                        if (rec.kind.category_bit() & category_mask) != 0
                            && rec.lat_deg >= lat_lo
                            && rec.lat_deg <= lat_hi
                            && rec.lon_deg >= band_lo
                            && rec.lon_deg <= band_hi
                        {
                            out.push(rec);
                        }
                    }
                }
            }
        };
        if wrap {
            collect_lon_band(min_lon_deg, 180.0);
            collect_lon_band(-180.0, max_lon_deg);
        } else {
            collect_lon_band(min_lon_deg, max_lon_deg);
        }
        out
    }

    /// Binary prefix search on lexicographically sorted identifiers.
    #[must_use]
    pub fn search_prefix(&self, raw_prefix: &str, max_scan: usize) -> Vec<&NavPointRecord> {
        let prefix = raw_prefix.trim().to_ascii_uppercase();
        if prefix.is_empty() || self.records.is_empty() {
            return Vec::new();
        }
        let lo = self
            .records
            .partition_point(|r| r.ident.as_str() < prefix.as_str());
        let mut out = Vec::new();
        let end = lo.saturating_add(max_scan).min(self.records.len());
        if let Some(slice) = self.records.get(lo..end) {
            for rec in slice {
                if !rec.ident.starts_with(&prefix) {
                    break;
                }
                out.push(rec);
            }
        }
        out
    }
}

fn bucket_key(lat_deg: f64, lon_deg: f64) -> (i16, i16) {
    (
        floor(lat_deg.clamp(-89.999, 89.999)) as i16,
        floor(lon_deg.clamp(-180.0, 179.999)) as i16,
    )
}

fn decode_record(
    rec_slice: &[u8],
    full_bytes: &[u8],
    pool_offset: usize,
    is_v2: bool,
) -> Option<NavPointRecord> {
    let ident_raw = rec_slice.get(0..8)?;
    let ident_len = ident_raw.iter().position(|&b| b == 0).unwrap_or(8);
    let ident = core::str::from_utf8(ident_raw.get(0..ident_len)?)
        .ok()?
        .to_owned();
    let kind_code = *rec_slice.get(8)?;
    let kind = NavPointKind::from_pack_code(kind_code)?;
    let name_len = usize::from(*rec_slice.get(9)?);
    let state = decode_state(*rec_slice.get(10)?, *rec_slice.get(11)?);
    let lat_e6 = read_i32_le(rec_slice, 12)?;
    let lon_e6 = read_i32_le(rec_slice, 16)?;
    let str_off = usize::try_from(read_u32_le(rec_slice, 20)?).ok()?;
    let (flags, aux0, aux1) = if is_v2 {
        (
            read_u32_le(rec_slice, 24)?,
            read_u16_le(rec_slice, 28)?,
            read_u16_le(rec_slice, 30)?,
        )
    } else {
        (0, AUX_NONE, 0)
    };
    let lat_deg = f64::from(lat_e6) / 1_000_000.0;
    let lon_deg = f64::from(lon_e6) / 1_000_000.0;
    if !lat_deg.is_finite() || !lon_deg.is_finite() {
        return None;
    }
    let name = decode_pool_name(full_bytes, pool_offset, str_off, name_len, &ident);
    Some(NavPointRecord {
        ident,
        kind,
        state,
        name,
        lat_deg,
        lon_deg,
        flags,
        aux0,
        aux1,
    })
}

fn decode_state(b0: u8, b1: u8) -> String {
    [b0, b1]
        .into_iter()
        .filter(|b| *b != 0 && b.is_ascii())
        .map(char::from)
        .collect()
}

fn decode_pool_name(
    full_bytes: &[u8],
    pool_offset: usize,
    str_off: usize,
    name_len: usize,
    fallback: &str,
) -> String {
    let Some(end) = pool_offset
        .checked_add(str_off)
        .and_then(|s| s.checked_add(name_len))
    else {
        return fallback.to_owned();
    };
    full_bytes
        .get(pool_offset + str_off..end)
        .and_then(|s| core::str::from_utf8(s).ok())
        .filter(|s| !s.is_empty())
        .map_or_else(|| fallback.to_owned(), str::to_owned)
}

fn read_u16_le(bytes: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        bytes.get(offset..offset + 2)?.try_into().ok()?,
    ))
}

fn read_u32_le(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        bytes.get(offset..offset + 4)?.try_into().ok()?,
    ))
}

fn read_i32_le(bytes: &[u8], offset: usize) -> Option<i32> {
    Some(i32::from_le_bytes(
        bytes.get(offset..offset + 4)?.try_into().ok()?,
    ))
}
