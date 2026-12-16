//! Cycle-dated FAA NASR communication frequencies (`FBCOMM01`) for airports, TRACONs, and ARTCCs.
//!
//! `no_std + alloc` compatible; encoded either as a standalone `FBCOMM01` payload or as a trailing
//! backward-compatible extension appended to `SIMWPT02` (`nasr_waypoints.bin`).

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::f64::consts::PI;
use libm::{asin, cos, sin, sqrt};

/// Magic footer marking an appended `FBCOMM01` communication-frequency trailer at EOF.
pub const FBCOMM01_MAGIC: [u8; 8] = *b"FBCOMM01";

const FBCOMM01_VERSION: u32 = 1;
const EARTH_RADIUS_NM: f64 = 3_440.064_79;

/// Operational role of a published aeronautical VHF/UHF communication frequency.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum CommFrequencyRole {
    /// Automatic Terminal Information Service (`ATIS` / `D-ATIS`).
    Atis = 0,
    /// Automated Weather Observing / Surface Observing System (`AWOS` / `ASOS`).
    Awos = 1,
    /// Clearance Delivery / Pre-Taxi Clearance (`CLNC DEL`).
    Clearance = 2,
    /// Ground Control (`GND`).
    Ground = 3,
    /// Air Traffic Control Tower (`TWR` / `LCL`).
    Tower = 4,
    /// Common Traffic Advisory Frequency (`CTAF`).
    Ctaf = 5,
    /// Aeronautical Advisory Station (`UNICOM`).
    Unicom = 6,
    /// Air-to-Air / Airport Advisory (`MULTICOM`).
    Multicom = 7,
    /// Terminal Approach Control (`APCH`).
    Approach = 8,
    /// Terminal Departure Control (`DEP`).
    Departure = 9,
    /// Enroute Air Route Traffic Control Center (`ARTCC` / `RCAG`).
    Center = 10,
    /// Flight Service Station / Remote Communications Outlet (`FSS` / `RCO`).
    Fss = 11,
    /// Guard / Emergency (`EMERG`).
    Emergency = 12,
    /// Other FAA-published aeronautical service.
    Other = 13,
}

impl CommFrequencyRole {
    /// Short badge code suitable for compact UI rows.
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::Atis => "ATIS",
            Self::Awos => "AWOS",
            Self::Clearance => "CLNC",
            Self::Ground => "GND",
            Self::Tower => "TWR",
            Self::Ctaf => "CTAF",
            Self::Unicom => "UNICOM",
            Self::Multicom => "MULTICOM",
            Self::Approach => "APCH",
            Self::Departure => "DEP",
            Self::Center => "CTR",
            Self::Fss => "FSS",
            Self::Emergency => "EMERG",
            Self::Other => "COMM",
        }
    }

    /// Human-readable role label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Atis => "ATIS",
            Self::Awos => "AWOS / ASOS",
            Self::Clearance => "Clearance Delivery",
            Self::Ground => "Ground",
            Self::Tower => "Tower",
            Self::Ctaf => "CTAF",
            Self::Unicom => "UNICOM",
            Self::Multicom => "MULTICOM",
            Self::Approach => "Approach",
            Self::Departure => "Departure",
            Self::Center => "Center",
            Self::Fss => "Flight Service",
            Self::Emergency => "Emergency",
            Self::Other => "Control / Advisory",
        }
    }

    /// Cockpit operational sort order (Weather -> Clearance -> Ground -> Tower -> CTAF/UNICOM -> Terminal -> Enroute).
    #[must_use]
    pub const fn sort_rank(self) -> u8 {
        match self {
            Self::Atis => 0,
            Self::Awos => 1,
            Self::Clearance => 2,
            Self::Ground => 3,
            Self::Tower => 4,
            Self::Ctaf => 5,
            Self::Unicom => 6,
            Self::Multicom => 7,
            Self::Approach => 8,
            Self::Departure => 9,
            Self::Center => 10,
            Self::Fss => 11,
            Self::Other => 12,
            Self::Emergency => 13,
        }
    }

    /// Converts an encoded `u8` discriminant to [`Self`].
    #[must_use]
    pub const fn from_u8(val: u8) -> Option<Self> {
        match val {
            0 => Some(Self::Atis),
            1 => Some(Self::Awos),
            2 => Some(Self::Clearance),
            3 => Some(Self::Ground),
            4 => Some(Self::Tower),
            5 => Some(Self::Ctaf),
            6 => Some(Self::Unicom),
            7 => Some(Self::Multicom),
            8 => Some(Self::Approach),
            9 => Some(Self::Departure),
            10 => Some(Self::Center),
            11 => Some(Self::Fss),
            12 => Some(Self::Emergency),
            13 => Some(Self::Other),
            _ => None,
        }
    }
}

/// Single published VHF/UHF frequency entry with callsign, sector, operating hours, and remarks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommFrequencyRecord {
    /// Operational frequency role.
    pub role: CommFrequencyRole,
    /// Frequency in kilohertz (e.g. `118_300` for `118.30`, `134_375` for `134.375`).
    pub freq_khz: u32,
    /// Radio callsign (e.g. `"NEWARK TOWER"`, `"NEW YORK APPROACH"`, `"OAKLAND CENTER"`).
    pub callsign: String,
    /// Sectorization or radar fix/altitude note (e.g. `"HIGH"`, `"ARR"`, `"RWY 04/22"`).
    pub sector: String,
    /// Published facility hours or `"24"` when continuous.
    pub hours: String,
    /// Optional supplemental remark or phone number for AWOS/ATIS.
    pub remark: String,
}

impl CommFrequencyRecord {
    /// Returns true when the frequency lies inside the civil VHF aeronautical band (`108.000..=137.000 MHz`),
    /// or represents a phone-only (`freq_khz == 0`) civil clearance entry.
    #[must_use]
    pub const fn is_vhf(&self) -> bool {
        self.freq_khz == 0 || (self.freq_khz >= 108_000 && self.freq_khz <= 137_000)
    }

    /// Formats [`Self::freq_khz`] cleanly in MHz (2 decimals normally, 3 decimals for 25/8.33 kHz steps ending in `5`).
    /// Returns an empty string for phone-only (`freq_khz == 0`) entries.
    #[must_use]
    pub fn freq_mhz_string(&self) -> String {
        if self.freq_khz == 0 {
            return String::new();
        }
        let whole = self.freq_khz / 1_000;
        let frac = self.freq_khz % 1_000;
        if frac.is_multiple_of(10) {
            format!("{whole}.{:02}", frac / 10)
        } else {
            format!("{whole}.{frac:03}")
        }
    }
}

/// Georeferenced TRACON, ARTCC/RCAG, or FSS frequency site used for airspace/enroute lookups.
#[derive(Clone, Debug, PartialEq)]
pub struct AgencyFreqSite {
    /// Facility identifier (`"ZOA"`, `"N90"`, `"NCT"`, `"PHL"`, `"EWR"`, etc.).
    pub agency_id: String,
    /// Descriptive facility name (`"OAKLAND"`, `"NEW YORK TRACON"`, `"ANGELS CAMP"`, etc.).
    pub agency_name: String,
    /// Facility / RCAG antenna latitude in degrees.
    pub lat_deg: f64,
    /// Facility / RCAG antenna longitude in degrees.
    pub lon_deg: f64,
    /// Published frequencies transmitted from this site.
    pub frequencies: Vec<CommFrequencyRecord>,
}

/// Indexed FAA NASR communication frequencies by airport LID/ICAO and georeferenced ATC facility.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CommIndex {
    /// Airport/heliport frequencies keyed by uppercase identifier (`"EWR"`, `"N51"`, `"0J0"`).
    pub by_airport: BTreeMap<String, Vec<CommFrequencyRecord>>,
    /// Georeferenced ARTCC/RCAG, TRACON, ATCT-TRACON, and FSS communication sites.
    pub agency_sites: Vec<AgencyFreqSite>,
}

impl CommIndex {
    /// Looks up all published frequencies for an airport identifier (`"KEWR"` or `"EWR"`).
    #[must_use]
    pub fn airport_frequencies(&self, raw_code: &str) -> &[CommFrequencyRecord] {
        let code = raw_code.trim().to_ascii_uppercase();
        if code.is_empty() {
            return &[];
        }
        if let Some(list) = self.by_airport.get(&code) {
            return list;
        }
        if code.len() == 4
            && let Some(stripped) = code.strip_prefix('K')
            && let Some(list) = self.by_airport.get(stripped)
        {
            return list;
        }
        if code.len() == 3 {
            let k_code = format!("K{code}");
            if let Some(list) = self.by_airport.get(&k_code) {
                return list;
            }
        }
        &[]
    }

    /// Queries relevant VHF ATC/advisory frequencies for an airspace volume or controlling agency near `(lat_deg, lon_deg)`.
    #[must_use]
    pub fn agency_frequencies(
        &self,
        agency_or_ident: &str,
        lat_deg: f64,
        lon_deg: f64,
        lower_ft: i32,
        upper_ft: i32,
        max_results: usize,
    ) -> Vec<CommFrequencyRecord> {
        if max_results == 0 {
            return Vec::new();
        }
        let target_artcc = normalize_artcc_id(agency_or_ident);
        let tokens = search_tokens(agency_or_ident);
        let wants_low = lower_ft < 18_000;
        let wants_high = upper_ft >= 18_000;

        let mut scored_sites: Vec<(u8, f64, &AgencyFreqSite)> = Vec::new();
        for site in &self.agency_sites {
            let dist_nm = great_circle_nm(lat_deg, lon_deg, site.lat_deg, site.lon_deg);
            if dist_nm > 160.0 {
                continue;
            }
            let match_tier = site_match_tier(site, target_artcc, &tokens, agency_or_ident);
            if match_tier < 2 {
                scored_sites.push((match_tier, dist_nm, site));
            }
        }
        scored_sites.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));

        let mut out = Vec::new();
        let mut seen_khz = BTreeSet::new();

        for (_, _, site) in scored_sites {
            for rec in &site.frequencies {
                if !rec.is_vhf() || !sector_matches_band(&rec.sector, wants_low, wants_high) {
                    continue;
                }
                if seen_khz.insert(rec.freq_khz) {
                    out.push(rec.clone());
                    if out.len() >= max_results {
                        return out;
                    }
                }
            }
        }

        // Fall back to direct airport tower/CTAF/approach frequencies if the airspace names a terminal facility.
        for tok in &tokens {
            for rec in self.airport_frequencies(tok) {
                if !rec.is_vhf() {
                    continue;
                }
                if seen_khz.insert(rec.freq_khz) {
                    out.push(rec.clone());
                    if out.len() >= max_results {
                        return out;
                    }
                }
            }
        }
        out
    }

    /// Encodes the compact binary `FBCOMM01` payload (without the 16-byte EOF footer).
    #[must_use]
    pub fn encode_payload(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&FBCOMM01_VERSION.to_le_bytes());

        let apt_count = u32::try_from(self.by_airport.len()).unwrap_or(u32::MAX);
        out.extend_from_slice(&apt_count.to_le_bytes());
        for (code, recs) in self.by_airport.iter().take(apt_count as usize) {
            write_str_u8(&mut out, code);
            let rec_count = u16::try_from(recs.len()).unwrap_or(u16::MAX);
            out.extend_from_slice(&rec_count.to_le_bytes());
            for rec in recs.iter().take(rec_count as usize) {
                write_freq_record(&mut out, rec);
            }
        }

        let site_count = u32::try_from(self.agency_sites.len()).unwrap_or(u32::MAX);
        out.extend_from_slice(&site_count.to_le_bytes());
        for site in self.agency_sites.iter().take(site_count as usize) {
            write_str_u8(&mut out, &site.agency_id);
            write_str_u8(&mut out, &site.agency_name);
            let lat_e6 = (site.lat_deg.clamp(-90.0, 90.0) * 1_000_000.0) as i32;
            let lon_e6 = (site.lon_deg.clamp(-180.0, 180.0) * 1_000_000.0) as i32;
            out.extend_from_slice(&lat_e6.to_le_bytes());
            out.extend_from_slice(&lon_e6.to_le_bytes());
            let rec_count = u16::try_from(site.frequencies.len()).unwrap_or(u16::MAX);
            out.extend_from_slice(&rec_count.to_le_bytes());
            for rec in site.frequencies.iter().take(rec_count as usize) {
                write_freq_record(&mut out, rec);
            }
        }
        out
    }

    /// Encodes `self` as a self-delimited EOF trailer `[payload][payload_len: u64 LE][FBCOMM01]`.
    #[must_use]
    pub fn encode_trailer(&self) -> Vec<u8> {
        let mut trailer = self.encode_payload();
        let len_u64 = trailer.len() as u64;
        trailer.extend_from_slice(&len_u64.to_le_bytes());
        trailer.extend_from_slice(&FBCOMM01_MAGIC);
        trailer
    }

    /// Decodes a trailing `[payload][payload_len: u64 LE][FBCOMM01]` block from the tail of `bytes`.
    #[must_use]
    pub fn decode_trailer(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < 16 {
            return None;
        }
        let magic_start = bytes.len() - 8;
        if bytes.get(magic_start..)? != FBCOMM01_MAGIC {
            return None;
        }
        let len_start = magic_start - 8;
        let len_arr: [u8; 8] = bytes.get(len_start..magic_start)?.try_into().ok()?;
        let payload_len = usize::try_from(u64::from_le_bytes(len_arr)).ok()?;
        let payload_start = len_start.checked_sub(payload_len)?;
        let payload = bytes.get(payload_start..len_start)?;
        Self::decode_payload(payload)
    }

    /// Decodes a standalone `FBCOMM01` payload buffer.
    #[must_use]
    pub fn decode_payload(bytes: &[u8]) -> Option<Self> {
        let mut cur = 0_usize;
        let version = read_u32(bytes, &mut cur)?;
        if version != FBCOMM01_VERSION {
            return None;
        }

        let apt_count = usize::try_from(read_u32(bytes, &mut cur)?).ok()?;
        let mut by_airport = BTreeMap::new();
        for _ in 0..apt_count {
            let code = read_str_u8(bytes, &mut cur)?;
            let rec_count = usize::from(read_u16(bytes, &mut cur)?);
            let mut recs = Vec::with_capacity(rec_count);
            for _ in 0..rec_count {
                recs.push(read_freq_record(bytes, &mut cur)?);
            }
            by_airport.insert(code, recs);
        }

        let site_count = usize::try_from(read_u32(bytes, &mut cur)?).ok()?;
        let mut agency_sites = Vec::with_capacity(site_count);
        for _ in 0..site_count {
            let agency_id = read_str_u8(bytes, &mut cur)?;
            let agency_name = read_str_u8(bytes, &mut cur)?;
            let lat_e6 = read_i32(bytes, &mut cur)?;
            let lon_e6 = read_i32(bytes, &mut cur)?;
            let rec_count = usize::from(read_u16(bytes, &mut cur)?);
            let mut frequencies = Vec::with_capacity(rec_count);
            for _ in 0..rec_count {
                frequencies.push(read_freq_record(bytes, &mut cur)?);
            }
            agency_sites.push(AgencyFreqSite {
                agency_id,
                agency_name,
                lat_deg: f64::from(lat_e6) / 1_000_000.0,
                lon_deg: f64::from(lon_e6) / 1_000_000.0,
                frequencies,
            });
        }

        Some(Self {
            by_airport,
            agency_sites,
        })
    }
}

fn site_match_tier(
    site: &AgencyFreqSite,
    target_artcc: Option<&str>,
    tokens: &[String],
    raw_query: &str,
) -> u8 {
    let query_up = raw_query.trim().to_ascii_uppercase();
    if let Some(artcc) = target_artcc
        && site.agency_id == artcc
    {
        return 0;
    }
    if !query_up.is_empty() && (site.agency_id == query_up || site.agency_name == query_up) {
        return 0;
    }
    if tokens
        .iter()
        .any(|tok| site.agency_id == *tok || site.agency_name.contains(tok))
    {
        return 1;
    }
    2
}

fn sector_matches_band(sector: &str, wants_low: bool, wants_high: bool) -> bool {
    if sector.is_empty() || (wants_low && wants_high) {
        return true;
    }
    let up = sector.to_ascii_uppercase();
    let mentions_low = up.contains("LOW");
    let mentions_high = up.contains("HIGH");
    if !mentions_low && !mentions_high {
        return true;
    }
    (wants_low && mentions_low) || (wants_high && mentions_high)
}

fn search_tokens(raw: &str) -> Vec<String> {
    const STOP: [&str; 10] = [
        "ARTCC", "CENTER", "TRACON", "TOWER", "APPROACH", "APP", "DEP", "CNTL", "FAC", "ATC",
    ];
    raw.split(|c: char| !c.is_ascii_alphanumeric())
        .map(str::to_ascii_uppercase)
        .filter(|tok| tok.len() >= 3 && !STOP.contains(&tok.as_str()))
        .collect()
}

fn normalize_artcc_id(raw: &str) -> Option<&'static str> {
    let up = raw.trim().to_ascii_uppercase();
    const ARTCC_MAP: [(&str, &str); 22] = [
        ("ALBUQUERQUE", "ZAB"),
        ("ANCHORAGE", "ZAN"),
        ("CHICAGO", "ZAU"),
        ("BOSTON", "ZBW"),
        ("WASHINGTON", "ZDC"),
        ("DENVER", "ZDV"),
        ("FORT WORTH", "ZFW"),
        ("HONOLULU", "ZHN"),
        ("HOUSTON", "ZHU"),
        ("INDIANAPOLIS", "ZID"),
        ("JACKSONVILLE", "ZJX"),
        ("KANSAS CITY", "ZKC"),
        ("LOS ANGELES", "ZLA"),
        ("SALT LAKE", "ZLC"),
        ("MIAMI", "ZMA"),
        ("MEMPHIS", "ZME"),
        ("MINNEAPOLIS", "ZMP"),
        ("NEW YORK", "ZNY"),
        ("OAKLAND", "ZOA"),
        ("CLEVELAND", "ZOB"),
        ("SEATTLE", "ZSE"),
        ("ATLANTA", "ZTL"),
    ];
    for &(prefix, code) in &ARTCC_MAP {
        if up.contains(prefix) || up == code || up == format!("K{code}") {
            return Some(code);
        }
    }
    None
}

fn great_circle_nm(lat1_deg: f64, lon1_deg: f64, lat2_deg: f64, lon2_deg: f64) -> f64 {
    let deg_to_rad = PI / 180.0;
    let lat1 = lat1_deg * deg_to_rad;
    let lat2 = lat2_deg * deg_to_rad;
    let dlat = lat2 - lat1;
    let dlon = (lon2_deg - lon1_deg) * deg_to_rad;
    let sin_lat = sin(dlat * 0.5);
    let sin_lon = sin(dlon * 0.5);
    let h = sin_lat * sin_lat + cos(lat1) * cos(lat2) * sin_lon * sin_lon;
    2.0 * EARTH_RADIUS_NM * asin(sqrt(h.clamp(0.0, 1.0)))
}

fn write_freq_record(out: &mut Vec<u8>, rec: &CommFrequencyRecord) {
    out.push(rec.role as u8);
    out.extend_from_slice(&rec.freq_khz.to_le_bytes());
    write_str_u8(out, &rec.callsign);
    write_str_u8(out, &rec.sector);
    write_str_u8(out, &rec.hours);
    write_str_u8(out, &rec.remark);
}

fn read_freq_record(bytes: &[u8], cur: &mut usize) -> Option<CommFrequencyRecord> {
    let role_byte = read_u8(bytes, cur)?;
    let role = CommFrequencyRole::from_u8(role_byte).unwrap_or(CommFrequencyRole::Other);
    let freq_khz = read_u32(bytes, cur)?;
    let callsign = read_str_u8(bytes, cur)?;
    let sector = read_str_u8(bytes, cur)?;
    let hours = read_str_u8(bytes, cur)?;
    let remark = read_str_u8(bytes, cur)?;
    Some(CommFrequencyRecord {
        role,
        freq_khz,
        callsign,
        sector,
        hours,
        remark,
    })
}

fn write_str_u8(out: &mut Vec<u8>, s: &str) {
    let bytes = s.as_bytes();
    let max_len = bytes.len().min(255);
    let mut end = max_len;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    out.push(end as u8);
    if let Some(slice) = bytes.get(..end) {
        out.extend_from_slice(slice);
    }
}

fn read_u8(bytes: &[u8], cur: &mut usize) -> Option<u8> {
    let v = *bytes.get(*cur)?;
    *cur = cur.saturating_add(1);
    Some(v)
}

fn read_u16(bytes: &[u8], cur: &mut usize) -> Option<u16> {
    let slice: [u8; 2] = bytes.get(*cur..cur.checked_add(2)?)?.try_into().ok()?;
    *cur = cur.saturating_add(2);
    Some(u16::from_le_bytes(slice))
}

fn read_u32(bytes: &[u8], cur: &mut usize) -> Option<u32> {
    let slice: [u8; 4] = bytes.get(*cur..cur.checked_add(4)?)?.try_into().ok()?;
    *cur = cur.saturating_add(4);
    Some(u32::from_le_bytes(slice))
}

fn read_i32(bytes: &[u8], cur: &mut usize) -> Option<i32> {
    let slice: [u8; 4] = bytes.get(*cur..cur.checked_add(4)?)?.try_into().ok()?;
    *cur = cur.saturating_add(4);
    Some(i32::from_le_bytes(slice))
}

fn read_str_u8(bytes: &[u8], cur: &mut usize) -> Option<String> {
    let len = usize::from(read_u8(bytes, cur)?);
    let end = cur.checked_add(len)?;
    let slice = bytes.get(*cur..end)?;
    *cur = end;
    Some(String::from_utf8_lossy(slice).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::borrow::ToOwned;

    #[test]
    fn fbcomm01_trailer_roundtrips_and_matches_airports_and_agencies() {
        let mut by_airport = BTreeMap::new();
        by_airport.insert(
            "EWR".to_owned(),
            alloc::vec![
                CommFrequencyRecord {
                    role: CommFrequencyRole::Atis,
                    freq_khz: 115_700,
                    callsign: "NEWARK".to_owned(),
                    sector: "ARR".to_owned(),
                    hours: "24".to_owned(),
                    remark: String::new(),
                },
                CommFrequencyRecord {
                    role: CommFrequencyRole::Tower,
                    freq_khz: 118_300,
                    callsign: "NEWARK TOWER".to_owned(),
                    sector: String::new(),
                    hours: "24".to_owned(),
                    remark: String::new(),
                },
            ],
        );
        let agency_sites = alloc::vec![
            AgencyFreqSite {
                agency_id: "ZOA".to_owned(),
                agency_name: "ANGELS CAMP RCAG".to_owned(),
                lat_deg: 38.07,
                lon_deg: -120.54,
                frequencies: alloc::vec![
                    CommFrequencyRecord {
                        role: CommFrequencyRole::Center,
                        freq_khz: 126_850,
                        callsign: "OAKLAND CENTER".to_owned(),
                        sector: "LOW".to_owned(),
                        hours: "24".to_owned(),
                        remark: String::new(),
                    },
                    CommFrequencyRecord {
                        role: CommFrequencyRole::Center,
                        freq_khz: 132_950,
                        callsign: "OAKLAND CENTER".to_owned(),
                        sector: "HIGH".to_owned(),
                        hours: "24".to_owned(),
                        remark: String::new(),
                    },
                ],
            },
            AgencyFreqSite {
                agency_id: "ZNY".to_owned(),
                agency_name: "BARNEGAT RCAG".to_owned(),
                lat_deg: 39.75,
                lon_deg: -74.22,
                frequencies: alloc::vec![CommFrequencyRecord {
                    role: CommFrequencyRole::Center,
                    freq_khz: 133_500,
                    callsign: "NEW YORK CENTER".to_owned(),
                    sector: "LOW/HIGH".to_owned(),
                    hours: "24".to_owned(),
                    remark: String::new(),
                }],
            },
        ];
        let idx = CommIndex {
            by_airport,
            agency_sites,
        };
        let mut blob = b"SIMWPT02-PREFIX-DATA".to_vec();
        blob.extend_from_slice(&idx.encode_trailer());
        let decoded = CommIndex::decode_trailer(&blob).expect("decode trailer");
        assert_eq!(decoded, idx);

        let ewr = decoded.airport_frequencies("KEWR");
        assert_eq!(ewr.len(), 2);
        assert_eq!(ewr[1].freq_mhz_string(), "118.30");

        let walker_lo = decoded.agency_frequencies("OAKLAND ARTCC", 38.39, -119.55, 0, 13_499, 4);
        assert_eq!(walker_lo.len(), 1);
        assert_eq!(walker_lo[0].freq_khz, 126_850);
    }
}
