//! Core `no_std` + `alloc` contracts for published, cycle-dated aeronautical
//! editions (`Flightbag`).
//!
//! > **Warning — Experimental Prototype (Not for Navigation or Flight):**
//! > This crate and its generated datasets are unverified research prototypes
//! > and must never be used for real-world navigation, flight planning, or
//! > operational flight decisions.
//!
//! `Flightbag` owns the **non-moving** aeronautical baseline shared across
//! experimental EFB/C2 prototypes (`sokoly.app`), cockpit display research
//! (`Indicate`), and closed-loop simulation (`Simulate`):
//! - [`AiracCycle`] and [`EditionManifest`]: 28-day ICAO/FAA AIRAC effective
//!   windows (`09:01Z` activation) and multi-authority SHA-256 digests.
//! - [`AirportSurfaceGraph`]: single-copy runway thresholds, taxiway edges,
//!   hold-short nodes and parking/gate spots.
//! - [`SpecialFlightRuleArea`] and [`GeorefChartRef`]: standing special flight
//!   rules and georeferenced terminal/enroute charts.

#![no_std]

extern crate alloc;

pub mod airport;
mod airspace;
mod cifp;
pub mod comms;
mod cycle;
mod edition;
mod geoid;
mod hex;
mod rules;
mod surface;
pub mod waypoints;

#[cfg(test)]
mod tests;

pub use airport::{
    AerodromeTier, AirportDatabase, AirportFrequency, AirportIds, AirportIdx,
    AirportLightingPolicy, AirportRecord, ApproachLightSystem, CELL_DEG, CompactCode,
    DEFAULT_VGSI_AZIMUTH_DEG, FrequencyRole, LAT_CELLS, LON_CELLS, LandingRunwayGeometry,
    LightGroupMask, LightingSchedule, MEAN_EARTH_RADIUS_M, RunwayEdgeLightIntensity,
    RunwayEndRecord, RunwayRecord, RunwaySurfaceKind, VgsiSide, VgsiSystem, facility_code_of,
    globe_visible_radius_deg, magnetic_heading_deg,
};
pub use airspace::{
    AirspaceClassification, AirspacePolygon, AirspaceVolume, AltitudeDatum,
    ControlledAirspaceClass, ControlledLocalType, METRES_PER_FOOT, SuaKind, VerticalLimit,
};
pub use cifp::{
    AirwayRouteClass, AltitudeConstraintKind, CifpAirway, CifpAirwayFix, CifpLegArc,
    CifpLegGuidance, CifpLegNavaid, CifpProcedure, CifpProcedureLeg, CifpTransition,
    CifpWaypointKind, LegLength, PathTerminator, ProcedureKind, ProcedurePhase,
    SpeedConstraintKind, TurnDirection,
};
pub use comms::{
    AgencyFreqSite, CommFrequencyRecord, CommFrequencyRole, CommIndex, FBCOMM01_MAGIC,
};
pub use cycle::{AIRAC_CYCLE_SECONDS, AiracCycle, FlightbagError};
pub use edition::{AuthoritySource, EditionManifest, SourceDigest};
pub use geoid::{
    VerticalDatum, egm96_undulation_deg, egm96_undulation_m, ellipsoidal_to_msl_egm96_m,
    msl_egm96_to_ellipsoidal_m,
};
pub use hex::lower_hex;
pub use rules::{ChartBounds, ChartKind, GeorefChartRef, SfraKind, SpecialFlightRuleArea};
pub use surface::{
    AirportSurfaceGraph, FacilityCode, HoldShortNode, ParkingKind, ParkingSpot, RunwayDesignator,
    RunwayEndSpec, StationLocationResolver, SurfaceNodeId, TaxiEdgeSpec,
};
pub use waypoints::{
    ALL_FLAGS, AUX_NONE, CATEGORY_BIT_AIRPORTS, CATEGORY_BIT_ALL, CATEGORY_BIT_FIXES,
    CATEGORY_BIT_NAVAIDS, CATEGORY_BIT_VFR, FLAG_APT_BEACON_PART_TIME, FLAG_APT_CROSS_RUNWAY,
    FLAG_APT_HARD_SURFACE, FLAG_APT_HAS_BEACON, FLAG_APT_HAS_FUEL, FLAG_APT_HAS_LIGHTING,
    FLAG_APT_LIGHTING_PART_TIME, FLAG_APT_LONG_RWY_OVER_8069, FLAG_APT_MILITARY, FLAG_APT_PRIVATE,
    FLAG_APT_TOWERED, FLAG_FIX_CNF, FLAG_FIX_COMPULSORY, FLAG_FIX_MILITARY, FLAG_FIX_REPORTING,
    FLAG_FIX_RNAV_WP, KIND_AIRPORT, KIND_DME, KIND_FIX, KIND_HELIPORT, KIND_NDB, KIND_NDB_DME,
    KIND_SEAPLANE, KIND_TACAN, KIND_VFR, KIND_VOR, KIND_VORDME, KIND_VORTAC, NavPointKind,
    NavPointRecord, SimWptIndex,
};
