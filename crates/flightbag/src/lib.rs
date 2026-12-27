//! Umbrella crate for `Flightbag`: cycle-dated, cryptographically
//! fingerprinted non-moving aeronautical data shared across experimental
//! EFB/C2 prototypes (`sokoly.app`), cockpit display research (`Indicate`),
//! 3D/2D cartography (`maplibre-rs`), and simulation (`Simulate`).
//!
//! > **Warning — Experimental Prototype (Not for Navigation or Flight):**
//! > This crate and its generated datasets are unverified research prototypes
//! > and must never be used for real-world navigation, flight planning, or
//! > operational flight decisions.

#![no_std]

#[cfg(feature = "aircraft")]
pub use flightbag_aircraft as aircraft;
pub use flightbag_core as core;
pub use flightbag_core::{
    AIRAC_CYCLE_SECONDS, AerodromeTier, AiracCycle, AirportDatabase, AirportFrequency, AirportIds,
    AirportIdx, AirportLightingPolicy, AirportRecord, AirportSurfaceGraph, AirspaceClassification,
    AirspacePolygon, AirspaceVolume, AirwayRouteClass, AltitudeConstraintKind, AltitudeDatum,
    ApproachLightSystem, AuthoritySource, CELL_DEG, ChartBounds, ChartKind, CifpAirway,
    CifpAirwayFix, CifpLegArc, CifpLegGuidance, CifpLegNavaid, CifpProcedure, CifpProcedureLeg,
    CifpTransition, CifpWaypointKind, CompactCode, ControlledAirspaceClass, ControlledLocalType,
    DEFAULT_VGSI_AZIMUTH_DEG, EditionManifest, FacilityCode, FlightbagError, FrequencyRole,
    GeorefChartRef, HoldShortNode, LAT_CELLS, LON_CELLS, LandingRunwayGeometry, LegLength,
    LightGroupMask, LightingSchedule, MEAN_EARTH_RADIUS_M, METRES_PER_FOOT, NavPointKind,
    NavPointRecord, ParkingKind, ParkingSpot, PathTerminator, ProcedureKind, ProcedurePhase,
    RunwayDesignator, RunwayEdgeLightIntensity, RunwayEndRecord, RunwayEndSpec, RunwayRecord,
    RunwaySurfaceKind, SfraKind, SimWptIndex, SourceDigest, SpecialFlightRuleArea,
    SpeedConstraintKind, StationLocationResolver, SuaKind, SurfaceNodeId, TaxiEdgeSpec,
    TurnDirection, VerticalDatum, VerticalLimit, VgsiSide, VgsiSystem, airport,
    egm96_undulation_deg, egm96_undulation_m, ellipsoidal_to_msl_egm96_m, facility_code_of,
    globe_visible_radius_deg, magnetic_heading_deg, msl_egm96_to_ellipsoidal_m, waypoints,
};
