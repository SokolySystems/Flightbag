//! Authoritative FAA Order JO 7360.1 aircraft type designators and manufacturer aliases.
//!
//! > **Warning — Experimental Prototype (Not for Navigation or Flight):**
//! > Derived from FAA Order JO 7360.1 (U.S. Government Public Domain); never use
//! > as a substitute for official preflight planning or ATC directives.

use alloc::string::String;
use alloc::vec::Vec;

use crate::{AircraftPackError, matcher, pack};

/// ICAO Item 9 Wake Turbulence Category from FAA Order JO 7360.1 Section 2-6.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum IcaoWtc {
    /// `Light` (`L`): MTOW 15,400 lb / 7,000 kg or less.
    #[default]
    Light,
    /// `Light/Medium` (`L/M`): variants span the 15,400 lb / 7,000 kg threshold.
    LightOrMedium,
    /// `Medium` (`M`): MTOW > 15,400 lb and < 300,000 lb.
    Medium,
    /// `Medium/Heavy` (`M/H`): variants span the 300,000 lb / 136,000 kg threshold.
    MediumOrHeavy,
    /// `Heavy` (`H`): MTOW 300,000 lb / 136,000 kg or more (excluding Super).
    Heavy,
    /// `Super` (`J`): designated Super aircraft (e.g. `A388`).
    Super,
    /// Empty WTC (special designators such as `BALL`, `GLID`, `ZZZZ`, or electric/new entrants).
    Unspecified,
}

impl IcaoWtc {
    /// Returns the JO 7360.1 code string (`"L"`, `"L/M"`, `"M"`, `"M/H"`, `"H"`, `"J"`, or `""`).
    #[must_use]
    pub const fn as_code(self) -> &'static str {
        match self {
            Self::Light => "L",
            Self::LightOrMedium => "L/M",
            Self::Medium => "M",
            Self::MediumOrHeavy => "M/H",
            Self::Heavy => "H",
            Self::Super => "J",
            Self::Unspecified => "",
        }
    }

    /// Returns `true` when variants of this type span two ICAO wake turbulence categories.
    #[must_use]
    pub const fn is_ambiguous(self) -> bool {
        matches!(self, Self::LightOrMedium | Self::MediumOrHeavy)
    }

    /// Conservative single-letter ICAO Item 9 default (`"L"`, `"M"`, `"H"`, or `"J"`).
    #[must_use]
    pub const fn default_single_code(self) -> &'static str {
        match self {
            Self::Light | Self::LightOrMedium | Self::Unspecified => "L",
            Self::Medium | Self::MediumOrHeavy => "M",
            Self::Heavy => "H",
            Self::Super => "J",
        }
    }
}

/// Aircraft airframe class from FAA Order JO 7360.1 Appendix A.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum AircraftClass {
    /// Landplane fixed-wing aircraft.
    #[default]
    FixedWing,
    /// Amphibian (`@Fixed-wing` in JO 7360.1).
    Amphibian,
    /// Seaplane / floatplane (`$Fixed-wing` in JO 7360.1).
    Seaplane,
    /// Rotorcraft helicopter.
    Helicopter,
    /// Autogyro / gyroplane.
    Gyroplane,
    /// Tiltrotor / powered-lift airframe.
    PoweredLift,
    /// Special designator without a fixed airframe class (`BALL`, `GLID`, `ZZZZ`, etc.).
    Special,
}

/// Propulsion engine type code from JO 7360.1 Section 2-10.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum EngineType {
    /// Reciprocating piston (`P`).
    #[default]
    Piston,
    /// Turboprop / turboshaft (`T`).
    Turboprop,
    /// Turbojet / turbofan (`J`).
    Jet,
    /// Electric propulsion (`E`).
    Electric,
    /// Rocket propulsion (`R`).
    Rocket,
    /// Unspecified or special designator.
    Unknown,
}

/// FAA weight class from JO 7360.1 Section 2-10 (`S`, `S+`, `L`, `H`, `J`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FaaWeightClass {
    /// `S` — Small aircraft, single/multi <= 12,500 lb.
    #[default]
    Small,
    /// `S+` — Small-plus, 12,500 < MTOW <= 41,000 lb.
    SmallPlus,
    /// `L` — Large aircraft, > 41,000 lb and < 300,000 lb.
    Large,
    /// `H` — Heavy aircraft, MTOW >= 300,000 lb.
    Heavy,
    /// `J` — Super aircraft (`A388`).
    Super,
    /// Unspecified or special designator.
    Unknown,
}

/// One manufacturer common name and model label assigned to a designator.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AircraftModelEntry {
    /// JO 7360.1 Appendix D manufacturer common name (e.g. `"CESSNA"`, `"VAN'S"`).
    pub manufacturer_code: String,
    /// Aircraft model label from Appendix A (e.g. `"172 Skyhawk"`, `"PA-28R-201 Arrow 3"`).
    pub model: String,
}

/// Authoritative record for one aircraft type designator in FAA Order JO 7360.1.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AircraftTypeRecord {
    /// 2..=4 character aircraft type designator (without trailing `*`).
    pub designator: String,
    /// `true` when marked `*` (U.S. non-ICAO / interim Notice designator).
    pub non_icao: bool,
    /// Aircraft class.
    pub class: AircraftClass,
    /// Engine count (`0` when unspecified).
    pub engine_count: u8,
    /// Engine propulsion type.
    pub engine_type: EngineType,
    /// FAA weight class.
    pub faa_weight: FaaWeightClass,
    /// ICAO Wake Turbulence Category (including `L/M` and `M/H` dual categories).
    pub icao_wtc: IcaoWtc,
    /// Consolidated Wake Turbulence category byte (`b'A'..=b'I'`), if assigned.
    pub cwt: Option<u8>,
    /// Same Runway Separation category (`1..=3`, or `0` if unassigned).
    pub srs: u8,
    /// Land and Hold Short Operations group (`1..=10`, or `0` if unassigned).
    pub lahso: u8,
    /// Associated manufacturer + model pairs from Appendix A / active Notices.
    pub models: Vec<AircraftModelEntry>,
}

/// Appendix D mapping from a JO 7360.1 manufacturer common name to full legal company names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManufacturerAlias {
    /// Manufacturer common name used in Appendix A/B/C/D (e.g. `"TEXTRON"`).
    pub code: String,
    /// Full legal company names listed in Appendix D (e.g. `"Textron Aviation Inc (United States)"`).
    pub full_names: Vec<String>,
}

/// Source provenance embedded inside an `ACTYP01` binary pack.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AircraftTypePackMetadata {
    /// Governing baseline order edition (e.g. `"JO 7360.1K"`).
    pub edition: String,
    /// Baseline effective date in ISO `YYYY-MM-DD` form.
    pub effective_date: String,
    /// Active supplemental Notice identifiers folded into this pack (e.g. `["JO 7360.7"]`).
    pub notices: Vec<String>,
    /// Lowercase SHA-256 hex digest of the baseline PDF.
    pub source_sha256: String,
}

/// Matched aircraft type designator from manufacturer/model lookup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AircraftTypeMatch<'a> {
    /// Authoritative JO 7360.1 record.
    pub record: &'a AircraftTypeRecord,
    /// Matched JO 7360.1 manufacturer common name.
    pub matched_manufacturer: &'a str,
    /// Matched JO 7360.1 model string.
    pub matched_model: &'a str,
    /// Deterministic match score (`0..=100`, higher is more specific).
    pub score: u16,
}

/// Queryable aircraft type designator catalog decoded from an `ACTYP01` pack.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AircraftTypeDatabase {
    pub(crate) metadata: AircraftTypePackMetadata,
    pub(crate) aliases: Vec<ManufacturerAlias>,
    pub(crate) records: Vec<AircraftTypeRecord>,
}

impl AircraftTypeDatabase {
    /// Constructs a database from raw components, sorting `records` by `designator` for binary search.
    #[must_use]
    pub fn from_parts(
        metadata: AircraftTypePackMetadata,
        aliases: Vec<ManufacturerAlias>,
        mut records: Vec<AircraftTypeRecord>,
    ) -> Self {
        records.sort_by(|a, b| a.designator.cmp(&b.designator));
        Self {
            metadata,
            aliases,
            records,
        }
    }

    /// Returns pack edition metadata and active Notice provenance.
    #[must_use]
    pub const fn metadata(&self) -> &AircraftTypePackMetadata {
        &self.metadata
    }

    /// Returns all sorted aircraft type records.
    #[must_use]
    pub fn records(&self) -> &[AircraftTypeRecord] {
        &self.records
    }

    /// Returns all Appendix D manufacturer aliases.
    #[must_use]
    pub fn manufacturer_aliases(&self) -> &[ManufacturerAlias] {
        &self.aliases
    }

    /// Looks up a record by ICAO / FAA type designator (case-insensitive, trims whitespace and trailing `*`).
    #[must_use]
    pub fn lookup(&self, designator: &str) -> Option<&AircraftTypeRecord> {
        let trimmed = designator.trim();
        let stripped = trimmed.strip_suffix('*').unwrap_or(trimmed);
        if stripped.is_empty() || stripped.len() > 8 {
            return None;
        }
        let upper = stripped.to_ascii_uppercase();
        let idx = self
            .records
            .binary_search_by(|r| r.designator.as_str().cmp(upper.as_str()))
            .ok()?;
        self.records.get(idx)
    }

    /// Decodes an `ACTYP01` binary aircraft type pack with full bounds verification.
    ///
    /// # Errors
    ///
    /// Returns [`AircraftPackError`] if header or records are invalid.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, AircraftPackError> {
        pack::decode_pack(bytes)
    }

    /// Serializes the database into deterministic `ACTYP01` binary format.
    ///
    /// # Errors
    ///
    /// Returns [`AircraftPackError`] if string/table counts overflow `u16`/`u8` limits.
    pub fn encode_bytes(&self) -> Result<Vec<u8>, AircraftPackError> {
        pack::encode_pack(self)
    }

    /// Resolves a manufacturer and model string from a civil registry to an authoritative type designator.
    #[must_use]
    pub fn resolve_manufacturer_model(
        &self,
        manufacturer: Option<&str>,
        model: Option<&str>,
    ) -> Option<AircraftTypeMatch<'_>> {
        matcher::resolve(self, manufacturer, model)
    }
}
