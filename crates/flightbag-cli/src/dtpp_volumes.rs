//! `flightbag build-dtpp-volumes`: packs the complete d-TPP edition of a cycle into one
//! `FBDTPP01` file per FAA volume, reading the plates from the FAA's bulk archives.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use flightbag_nasr::cycles::{CycleSpec, now_utc, resolve_cycle};
use flightbag_nasr::dtpp::fingerprint_local_dtpp_metafile;
use flightbag_nasr::dtpp::volumes::{
    AirportPositions, DEFAULT_MAX_VOLUME_PACK_BYTES, DtppPdfSource, DtppVolumeEdition, PdfFallback,
    parse_dtpp_volumes, write_dtpp_volume_packs,
};
use flightbag_nasr::fetch::UreqTransport;
use flightbag_nasr::waypoints::compile_nasr_waypoints_zip;

use crate::{CliError, Command};

/// Fewest volumes and plates a national edition must yield; fewer means the metafile or its
/// parsing broke, not that the FAA dropped most of its procedures.
const QA_MIN_VOLUMES: usize = 20;
const QA_MIN_PLATES: usize = 10_000;

/// Most plates fetched one by one when the bulk archives lack them.
const DEFAULT_MAX_FETCHES: usize = 200;

/// Parsed `flightbag build-dtpp-volumes` arguments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DtppVolumesArgs {
    /// Cycle (`YYYY-MM-DD`, `current` or `upcoming`).
    pub cycle: String,
    /// Local `d-TPP_Metafile.xml` of the cycle.
    pub metafile: PathBuf,
    /// Bulk plate archives, in the order plates are looked up.
    pub zips: Vec<PathBuf>,
    /// Cycle directory receiving the packs.
    pub out_dir: PathBuf,
    /// Cache of plates fetched one by one.
    pub cache_dir: PathBuf,
    /// Largest pack before a volume is split.
    pub max_pack_bytes: u64,
    /// Most plates fetched one by one; `0` turns per-plate downloads off.
    pub max_fetches: usize,
    /// Skips the national volume and plate floors (fixtures, partial editions).
    pub skip_qa_floors: bool,
    /// NASR 28-day subscription of the cycle, whose airport positions give each pack its
    /// `coverage`; without it, or when it cannot be read, packs advertise the national bounds.
    pub nasr_zip: Option<PathBuf>,
}

pub fn parse_build_dtpp_volumes(args: &[String]) -> Result<Command, CliError> {
    let mut cycle = None;
    let mut metafile = None;
    let mut zips = Vec::new();
    let mut out_dir = None;
    let mut cache_dir = PathBuf::from("data/cache");
    let mut max_pack_bytes = DEFAULT_MAX_VOLUME_PACK_BYTES;
    let mut max_fetches = DEFAULT_MAX_FETCHES;
    let mut skip_qa_floors = false;
    let mut nasr_zip = None;
    let mut rest = args.iter().skip(1);
    while let Some(flag) = rest.next() {
        match flag.as_str() {
            "-h" | "--help" => return Ok(Command::Help),
            "--skip-qa-floors" => {
                skip_qa_floors = true;
                continue;
            }
            _ => {}
        }
        let value = rest
            .next()
            .ok_or_else(|| CliError::Usage(format!("missing value for {flag}")))?;
        let number = |what: &str| {
            value
                .parse::<u64>()
                .map_err(|_| CliError::Usage(format!("invalid {what} '{value}'")))
        };
        match flag.as_str() {
            "--cycle" => cycle = Some(value.clone()),
            "--metafile" => metafile = Some(PathBuf::from(value)),
            "--zip" => zips.push(PathBuf::from(value)),
            "--out-dir" => out_dir = Some(PathBuf::from(value)),
            "--cache-dir" => cache_dir = PathBuf::from(value),
            "--nasr-zip" => nasr_zip = Some(PathBuf::from(value)),
            "--max-pack-bytes" => max_pack_bytes = number(flag)?,
            "--max-fetches" => {
                max_fetches = usize::try_from(number(flag)?)
                    .map_err(|_| CliError::Usage(format!("invalid {flag} '{value}'")))?;
            }
            other => {
                return Err(CliError::Usage(format!(
                    "unknown build-dtpp-volumes argument '{other}'"
                )));
            }
        }
    }
    Ok(Command::BuildDtppVolumes(DtppVolumesArgs {
        cycle: required(cycle, "--cycle")?,
        metafile: required(metafile, "--metafile")?,
        zips,
        out_dir: required(out_dir, "--out-dir")?,
        cache_dir,
        max_pack_bytes,
        max_fetches,
        skip_qa_floors,
        nasr_zip,
    }))
}

fn required<T>(value: Option<T>, flag: &str) -> Result<T, CliError> {
    value.ok_or_else(|| CliError::Usage(format!("build-dtpp-volumes requires {flag}")))
}

pub fn run_build_dtpp_volumes(args: &DtppVolumesArgs) -> Result<(), CliError> {
    let cycle = resolve_cycle(CycleSpec::parse(&args.cycle)?, now_utc())?;
    let upstream = fingerprint_local_dtpp_metafile(&cycle, &args.metafile)?;
    let volumes = parse_dtpp_volumes(&args.metafile, &cycle.airac_code)?;
    let plates: usize = volumes.iter().map(|v| v.records.len()).sum();
    tracing::info!(
        effective_date = %cycle.effective_date,
        airac = %cycle.airac_code,
        volumes = volumes.len(),
        plates,
        "parsed d-TPP volumes"
    );
    if !args.skip_qa_floors && (volumes.len() < QA_MIN_VOLUMES || plates < QA_MIN_PLATES) {
        return Err(CliError::QaFloor(format!(
            "d-TPP {}: {} volumes and {plates} plates; expected at least {QA_MIN_VOLUMES} and {QA_MIN_PLATES}",
            cycle.effective_date,
            volumes.len()
        )));
    }

    let transport = UreqTransport::new();
    let fallback = (args.max_fetches > 0).then(|| PdfFallback {
        transport: &transport,
        cycle: &cycle,
        cache_dir: args.cache_dir.join(&cycle.effective_date).join("dtpp_pdfs"),
        max_fetches: args.max_fetches,
        retry_pause: Duration::from_secs(5),
    });
    let mut source = DtppPdfSource::open(&args.zips, fallback)?;
    let airports = args
        .nasr_zip
        .as_deref()
        .and_then(airport_positions_blocking);
    let edition = DtppVolumeEdition {
        cycle: &cycle,
        upstream: &upstream,
        out_dir: &args.out_dir,
        max_pack_bytes: args.max_pack_bytes,
        airports: airports.as_ref(),
    };
    let written = write_dtpp_volume_packs(volumes, &mut source, &edition)?;

    let report = serde_json::json!({
        "authority": flightbag_nasr::dtpp::volumes::DTPP_VOLUME_AUTHORITY,
        "effective_date": cycle.effective_date,
        "upstream_sha256_hex": upstream.sha256_hex,
        "fetched_individually": source.fetched(),
        "plates": written.iter().map(|m| m.counts.plate_records).sum::<usize>(),
        "bytes": written.iter().map(|m| m.dtpp_binary.size_bytes).sum::<u64>(),
        "volumes": written.iter().map(|m| serde_json::json!({
            "volume": m.volume,
            "file": m.dtpp_binary.file,
            "title": m.title,
            "states": m.states,
            "airports": m.counts.airports,
            "plates": m.counts.plate_records,
            "size_bytes": m.dtpp_binary.size_bytes,
            "coverage_boxes": m.dtpp_binary.coverage.len(),
        })).collect::<Vec<_>>(),
    });
    let text = serde_json::to_string_pretty(&report).map_err(|e| CliError::Json(e.to_string()))?;
    writeln!(std::io::stdout().lock(), "{text}").map_err(|e| CliError::Json(e.to_string()))
}

/// Airport positions from the NASR archive at `path`. Coverage only describes the packs, so an
/// archive that cannot be read is reported and the edition built without it.
fn airport_positions_blocking(path: &Path) -> Option<AirportPositions> {
    match compile_nasr_waypoints_zip(path) {
        Ok(waypoints) => {
            let positions = AirportPositions::from_waypoints(&waypoints);
            tracing::info!(path = %path.display(), airports = positions.len(), "airport positions");
            Some(positions)
        }
        Err(err) => {
            tracing::warn!(path = %path.display(), %err, "no airport positions; packs keep the national bounds");
            None
        }
    }
}

#[cfg(test)]
mod tests;
