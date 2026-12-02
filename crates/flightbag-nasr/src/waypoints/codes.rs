//! Point kinds and operational flag bits of `SIMWPT02` records, as the app decodes them.

/// Land aerodrome (`APT_BASE.csv` site type `A`).
pub const KIND_AIRPORT: u8 = 0;
/// Co-located VOR and TACAN.
pub const KIND_VORTAC: u8 = 1;
/// VOR with DME.
pub const KIND_VORDME: u8 = 2;
/// VOR, or a VOR test facility (`VOT`).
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

/// Airport with an operating control tower (`TWR_TYPE_CODE` starts with `ATCT`).
pub const FLAG_APT_TOWERED: u32 = 1 << 0;
/// At least one hard-surfaced runway of 1,500 ft or more.
pub const FLAG_APT_HARD_SURFACE: u32 = 1 << 1;
/// Fuel available (`FUEL_TYPES` non-empty and not `NONE`).
pub const FLAG_APT_HAS_FUEL: u32 = 1 << 2;
/// Rotating beacon operating sunset to sunrise.
pub const FLAG_APT_HAS_BEACON: u32 = 1 << 3;
/// At least one lighted runway.
pub const FLAG_APT_HAS_LIGHTING: u32 = 1 << 4;
/// Runway lighting is non-standard or part-time.
pub const FLAG_APT_LIGHTING_PART_TIME: u32 = 1 << 5;
/// Private-use facility.
pub const FLAG_APT_PRIVATE: u32 = 1 << 6;
/// Military facility without joint civil use.
pub const FLAG_APT_MILITARY: u32 = 1 << 7;
/// Hard-surfaced runway longer than 8,069 ft.
pub const FLAG_APT_LONG_RWY_OVER_8069: u32 = 1 << 8;
/// A runway crosses the primary runway by 25 degrees or more.
pub const FLAG_APT_CROSS_RUNWAY: u32 = 1 << 9;
/// Beacon on a part-time schedule or described only in remarks.
pub const FLAG_APT_BEACON_PART_TIME: u32 = 1 << 10;

/// Compulsory reporting point.
pub const FLAG_FIX_COMPULSORY: u32 = 1 << 16;
/// RNAV waypoint.
pub const FLAG_FIX_RNAV_WP: u32 = 1 << 17;
/// Reporting point.
pub const FLAG_FIX_REPORTING: u32 = 1 << 18;
/// Computer navigation fix (`CN`).
pub const FLAG_FIX_CNF: u32 = 1 << 19;
/// Military fix (`MR`, `MW`).
pub const FLAG_FIX_MILITARY: u32 = 1 << 20;

/// Every flag the compiler sets, by name. QA floors and tests walk this list, so a flag left out
/// of it is a flag nothing checks.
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
