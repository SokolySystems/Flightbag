//! The OurAirports public-domain CSVs (`airports`, `runways`,
//! `airport-frequencies`) read into airport records outside the US.

use std::collections::BTreeMap;
use std::io::Cursor;

use flightbag_core::airport::geometry::bearing_and_distance;
use flightbag_core::{
    AirportIds, AirportLightingPolicy, AirportRecord, ApproachLightSystem, AuthoritySource,
    CompactCode, DEFAULT_VGSI_AZIMUTH_DEG, FrequencyRole, RunwayEdgeLightIntensity,
    RunwaySurfaceKind, VgsiSystem,
};

use super::AirportsCompileError;
use super::assemble::{
    FEET_TO_M, ListedFrequency, MIN_RUNWAY_FT, RecordParts, SurveyedEnd, SurveyedRunway, khz_of_mhz,
};
use crate::waypoints::csv_table::CsvStream;

/// Small or short airports kept whatever their OurAirports type, for the
/// approaches or polar stations they are known for.
pub const ICONIC_AIRPORTS: [&str; 13] = [
    "VNLK", "LOWI", "LXGB", "TNCM", "SBRJ", "NZQN", "TFFJ", "VQPR", "LPMA", "LFLJ", "LSZS", "SAWH",
    "NZSP",
];

const DEFAULT_WIDTH_M: f32 = 30.0;

/// The OurAirports CSV texts of one snapshot.
#[derive(Debug, Clone, Copy)]
pub struct OurAirportsCsv<'a> {
    /// `airports.csv`.
    pub airports: &'a str,
    /// `runways.csv`.
    pub runways: &'a str,
    /// `airport-frequencies.csv`, when frequencies are wanted.
    pub frequencies: Option<&'a str>,
    /// The date the snapshot was taken, `[year, month, day]`.
    pub snapshot_ymd: [u16; 3],
}

/// Display names and the IATA code OurAirports gives a US airport, for
/// enriching FAA records that carry neither.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OurAirportsName {
    /// Airport name in mixed case.
    pub name: String,
    /// City served in mixed case.
    pub municipality: String,
    /// IATA code, when assigned.
    pub iata: Option<CompactCode>,
}

/// Parses the snapshot's kept airports into records with
/// [`AuthoritySource::RegionalAip`], in `airports.csv` order.
///
/// # Errors
///
/// Returns [`AirportsCompileError`] if required CSV columns are missing or
/// quoting is malformed.
pub fn parse_our_airports(
    csv: &OurAirportsCsv<'_>,
) -> Result<Vec<AirportRecord>, AirportsCompileError> {
    let runways = read_runways(csv.runways)?;
    let frequencies = match csv.frequencies {
        Some(text) => read_frequencies(text)?,
        None => BTreeMap::new(),
    };
    let mut reader = Cursor::new(csv.airports.as_bytes());
    let mut stream = CsvStream::new(&mut reader, "airports.csv")?;
    let columns = AirportColumns::new(&stream)?;
    let mut records = Vec::new();
    while stream.next_row(&mut reader)? {
        let kind = stream.col(columns.kind).trim();
        let ident = stream.col(columns.ident).trim();
        let wanted = matches!(kind, "large_airport" | "medium_airport")
            || (kind != "closed" && ICONIC_AIRPORTS.contains(&ident));
        if !wanted || stream.col(columns.country).trim() == "US" {
            continue;
        }
        let airport_id = stream.col(columns.id).trim();
        let Some(site_runways) = runways.get(airport_id) else {
            continue;
        };
        let listed = frequencies.get(airport_id).cloned().unwrap_or_default();
        records.extend(
            columns
                .parts(&stream, site_runways, listed, csv.snapshot_ymd)
                .and_then(RecordParts::finish),
        );
    }
    Ok(records)
}

/// Names and IATA codes of US rows, keyed by every code the row lists.
///
/// # Errors
///
/// Returns [`AirportsCompileError`] if required columns are missing or quoting is malformed.
pub fn our_airports_us_names(
    airports: &str,
) -> Result<BTreeMap<CompactCode, OurAirportsName>, AirportsCompileError> {
    let mut reader = Cursor::new(airports.as_bytes());
    let mut stream = CsvStream::new(&mut reader, "airports.csv")?;
    let columns = AirportColumns::new(&stream)?;
    let mut out = BTreeMap::new();
    while stream.next_row(&mut reader)? {
        if stream.col(columns.country).trim() != "US" || stream.col(columns.kind).trim() == "closed"
        {
            continue;
        }
        let entry = OurAirportsName {
            name: stream.col(columns.name).trim().to_owned(),
            municipality: stream.col(columns.municipality).trim().to_owned(),
            iata: CompactCode::parse(stream.col(columns.iata)),
        };
        for index in [columns.local, columns.icao, columns.gps, columns.ident] {
            if let Some(code) = CompactCode::parse(stream.col(index)) {
                out.entry(code).or_insert_with(|| entry.clone());
            }
        }
    }
    Ok(out)
}

struct AirportColumns {
    id: usize,
    ident: usize,
    kind: usize,
    name: usize,
    lat: usize,
    lon: usize,
    elevation: usize,
    country: usize,
    region: usize,
    municipality: usize,
    icao: usize,
    iata: usize,
    gps: usize,
    local: usize,
}

impl AirportColumns {
    fn new(stream: &CsvStream) -> Result<Self, AirportsCompileError> {
        let [id, ident, kind, name, lat, lon, elevation] = stream.require_cols([
            "id",
            "ident",
            "type",
            "name",
            "latitude_deg",
            "longitude_deg",
            "elevation_ft",
        ])?;
        let [country, region, municipality, icao, iata, gps, local] = stream.require_cols([
            "iso_country",
            "iso_region",
            "municipality",
            "icao_code",
            "iata_code",
            "gps_code",
            "local_code",
        ])?;
        Ok(Self {
            id,
            ident,
            kind,
            name,
            lat,
            lon,
            elevation,
            country,
            region,
            municipality,
            icao,
            iata,
            gps,
            local,
        })
    }

    fn parts(
        &self,
        stream: &CsvStream,
        runways: &[SurveyedRunway],
        frequencies: Vec<ListedFrequency>,
        effective_ymd: [u16; 3],
    ) -> Option<RecordParts> {
        let icao = [self.icao, self.gps, self.ident]
            .into_iter()
            .find_map(|idx| CompactCode::parse(stream.col(idx)).filter(CompactCode::is_icao_like));
        let ident = CompactCode::parse(stream.col(self.ident));
        let local = ident.filter(|code| Some(*code) != icao);
        let ids = AirportIds::new(icao, local, CompactCode::parse(stream.col(self.iata)))?;
        let elevation_msl_m = stream
            .number(self.elevation)
            .map(|ft| (ft * FEET_TO_M) as f32)
            .or_else(|| {
                runways
                    .iter()
                    .flat_map(|r| r.ends)
                    .find_map(|end| end.elevation_msl_m)
            })?;
        Some(RecordParts {
            ids,
            name: stream.col(self.name).trim().to_owned(),
            municipality: stream.col(self.municipality).trim().to_owned(),
            country: stream.col(self.country).trim().to_owned(),
            region: stream.col(self.region).trim().to_owned(),
            lat_deg: stream.number(self.lat)?,
            lon_deg: stream.number(self.lon)?,
            elevation_msl_m,
            mag_var_deg: estimated_variation_deg(runways),
            towered: frequencies.iter().any(|f| f.role == FrequencyRole::Tower),
            authority: AuthoritySource::RegionalAip,
            effective_ymd,
            lighting: AirportLightingPolicy::default(),
            runways: runways.to_vec(),
            frequencies,
        })
    }
}

fn estimated_variation_deg(runways: &[SurveyedRunway]) -> f32 {
    let mut sum = 0.0;
    let mut count = 0_u32;
    for runway in runways {
        let [a, b] = runway.ends;
        for (end, other) in [(a, b), (b, a)] {
            let text = end.designator.as_str();
            if text.ends_with('T') {
                continue;
            }
            let digits: String = text.chars().take_while(char::is_ascii_digit).collect();
            let Some(number) = digits.parse::<u32>().ok().filter(|n| (1..=36).contains(n)) else {
                continue;
            };
            let (bearing, _) =
                bearing_and_distance((end.lat_deg, end.lon_deg), (other.lat_deg, other.lon_deg));
            let offset =
                (bearing.to_degrees() - f64::from(number) * 10.0 + 180.0).rem_euclid(360.0) - 180.0;
            sum += offset;
            count = count.wrapping_add(1);
        }
    }
    if count == 0 {
        0.0
    } else {
        (sum / f64::from(count)) as f32
    }
}

fn read_runways(text: &str) -> Result<BTreeMap<String, Vec<SurveyedRunway>>, AirportsCompileError> {
    let mut reader = Cursor::new(text.as_bytes());
    let mut stream = CsvStream::new(&mut reader, "runways.csv")?;
    let [airport, length, width, surface, lighted, closed] = stream.require_cols([
        "airport_ref",
        "length_ft",
        "width_ft",
        "surface",
        "lighted",
        "closed",
    ])?;
    let le = stream.require_cols([
        "le_ident",
        "le_latitude_deg",
        "le_longitude_deg",
        "le_elevation_ft",
        "le_displaced_threshold_ft",
    ])?;
    let he = stream.require_cols([
        "he_ident",
        "he_latitude_deg",
        "he_longitude_deg",
        "he_elevation_ft",
        "he_displaced_threshold_ft",
    ])?;
    let mut out: BTreeMap<String, Vec<SurveyedRunway>> = BTreeMap::new();
    while stream.next_row(&mut reader)? {
        let long_enough = stream.number(length).is_some_and(|ft| ft >= MIN_RUNWAY_FT);
        let (Some(a), Some(b)) = (surveyed_end(&stream, le), surveyed_end(&stream, he)) else {
            continue;
        };
        let id = CompactCode::parse(&format!("{}/{}", a.designator, b.designator));
        let (true, Some(id)) = (long_enough && stream.col(closed).trim() != "1", id) else {
            continue;
        };
        let length_m = stream
            .number(length)
            .map_or(0.0, |ft| (ft * FEET_TO_M) as f32);
        let surface_kind = RunwaySurfaceKind::from_code(stream.col(surface));
        let edge_lights = if stream.col(lighted).trim() == "1" {
            if surface_kind.is_hard() && length_m >= 2_400.0 {
                RunwayEdgeLightIntensity::High
            } else {
                RunwayEdgeLightIntensity::Medium
            }
        } else {
            RunwayEdgeLightIntensity::None
        };
        out.entry(stream.col(airport).trim().to_owned())
            .or_default()
            .push(SurveyedRunway {
                id,
                length_m,
                width_m: stream
                    .number(width)
                    .map_or(DEFAULT_WIDTH_M, |ft| (ft * FEET_TO_M) as f32),
                surface: surface_kind,
                edge_lights,
                ends: [a, b],
            });
    }
    Ok(out)
}

fn surveyed_end(
    stream: &CsvStream,
    [ident, lat, lon, elevation, displaced]: [usize; 5],
) -> Option<SurveyedEnd> {
    Some(SurveyedEnd {
        designator: CompactCode::parse(stream.col(ident))?,
        lat_deg: stream.number(lat)?,
        lon_deg: stream.number(lon)?,
        elevation_msl_m: stream.number(elevation).map(|ft| (ft * FEET_TO_M) as f32),
        displaced_threshold_m: stream
            .number(displaced)
            .map_or(0.0, |ft| (ft * FEET_TO_M) as f32),
        glidepath_deg: None,
        has_ils: false,
        vgsi: VgsiSystem::None,
        vgsi_azimuth_deg: DEFAULT_VGSI_AZIMUTH_DEG,
        approach_lights: ApproachLightSystem::None,
        has_reil: false,
        has_centerline_lights: false,
        has_tdz_lights: false,
    })
}

fn read_frequencies(
    text: &str,
) -> Result<BTreeMap<String, Vec<ListedFrequency>>, AirportsCompileError> {
    let mut reader = Cursor::new(text.as_bytes());
    let mut stream = CsvStream::new(&mut reader, "airport-frequencies.csv")?;
    let [airport, kind, mhz] = stream.require_cols(["airport_ref", "type", "frequency_mhz"])?;
    let mut out: BTreeMap<String, Vec<ListedFrequency>> = BTreeMap::new();
    while stream.next_row(&mut reader)? {
        let role = match stream.col(kind).trim().to_ascii_uppercase().as_str() {
            "TWR" => FrequencyRole::Tower,
            "GND" => FrequencyRole::Ground,
            "APP" => FrequencyRole::Approach,
            "DEP" => FrequencyRole::Departure,
            "CTAF" => FrequencyRole::Ctaf,
            "UNIC" | "UNICOM" => FrequencyRole::Unicom,
            "ATIS" => FrequencyRole::Atis,
            "AWOS" | "ASOS" => FrequencyRole::Awos,
            _ => continue,
        };
        let Some(khz) = khz_of_mhz(stream.col(mhz)) else {
            continue;
        };
        let airport_key = stream.col(airport).trim();
        let secondary = out
            .get(airport_key)
            .is_some_and(|listed| listed.iter().any(|f| f.role == role));
        out.entry(airport_key.to_owned())
            .or_default()
            .push(ListedFrequency {
                role,
                secondary,
                khz,
            });
    }
    Ok(out)
}
