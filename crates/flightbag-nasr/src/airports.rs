//! FAA NASR (`APT_BASE`, `APT_RWY`, `APT_RWY_END`, `FRQ`) and OurAirports CSV
//! compilation into canonical [`flightbag_core::AirportDatabase`] (`SIMAPT01`) records.

mod assemble;
mod compile;
mod faa_nasr;
mod nasr_zip;
mod our_airports;
mod remarks;

#[cfg(test)]
mod tests;

use thiserror::Error;

pub use compile::{AirportRenewalSource, RenewalScope, compile_airports, renew_airport_database};
pub use faa_nasr::{FaaNasrCsv, parse_faa_nasr};
pub use nasr_zip::parse_faa_nasr_zip;
pub use our_airports::{
    ICONIC_AIRPORTS, OurAirportsCsv, OurAirportsName, our_airports_us_names, parse_our_airports,
};

/// Errors produced when parsing FAA NASR or OurAirports airport tables or
/// encoding/renewing `SIMAPT01` packs.
#[derive(Debug, Error)]
pub enum AirportsCompileError {
    /// CSV streaming or required-column failure.
    #[error(transparent)]
    Csv(#[from] crate::waypoints::WaypointsCompileError),
    /// Binary pack encoding/decoding failure.
    #[error(transparent)]
    Pack(#[from] flightbag_core::FlightbagError),
}
