//! `flightbag build-airports`: compiles a global `SIMAPT01` v2 airport pack
//! from an FAA NASR 28-day subscription archive plus OurAirports CSVs.

use std::fs;
use std::path::PathBuf;

use flightbag_nasr::cycles::{CycleSpec, now_utc, resolve_cycle};
use flightbag_nasr::fetch::{Transport, UreqTransport, fetch_nasr_zip, fingerprint_local_zip};
use flightbag_nasr::{
    OurAirportsCsv, compile_airports, our_airports_us_names, parse_faa_nasr_zip, parse_our_airports,
};

use crate::{CliError, Command};

const OA_BASE_URL: &str = "https://davidmegginson.github.io/ourairports-data";

/// Parsed arguments for `flightbag build-airports`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BuildAirportsArgs {
    pub(crate) cycle: String,
    pub(crate) cache_dir: PathBuf,
    pub(crate) out_path: PathBuf,
    pub(crate) nasr_zip: Option<PathBuf>,
    pub(crate) ourairports_dir: Option<PathBuf>,
}

pub(crate) fn parse_build_airports(args: &[String]) -> Result<Command, CliError> {
    let mut cycle = "current".to_owned();
    let mut cache_dir = PathBuf::from(".cache/flightbag");
    let mut out_path = PathBuf::from("crates/flightbag-airports/data/global_airports.bin");
    let mut nasr_zip = None;
    let mut ourairports_dir = None;
    let mut idx = 1_usize;
    while let Some(arg) = args.get(idx).map(String::as_str) {
        match arg {
            "-h" | "--help" => return Ok(Command::Help),
            "--cycle" => {
                cycle = next_arg(args, &mut idx, "--cycle")?;
            }
            "--cache-dir" => {
                cache_dir = PathBuf::from(next_arg(args, &mut idx, "--cache-dir")?);
            }
            "--out" => {
                out_path = PathBuf::from(next_arg(args, &mut idx, "--out")?);
            }
            "--nasr-zip" => {
                nasr_zip = Some(PathBuf::from(next_arg(args, &mut idx, "--nasr-zip")?));
            }
            "--ourairports-dir" => {
                ourairports_dir = Some(PathBuf::from(next_arg(
                    args,
                    &mut idx,
                    "--ourairports-dir",
                )?));
            }
            other => {
                return Err(CliError::Usage(format!(
                    "unknown build-airports argument '{other}'"
                )));
            }
        }
        idx = idx.wrapping_add(1);
    }
    Ok(Command::BuildAirports(BuildAirportsArgs {
        cycle,
        cache_dir,
        out_path,
        nasr_zip,
        ourairports_dir,
    }))
}

fn next_arg(args: &[String], idx: &mut usize, flag: &str) -> Result<String, CliError> {
    *idx = idx.wrapping_add(1);
    args.get(*idx)
        .cloned()
        .ok_or_else(|| CliError::Usage(format!("missing value for {flag}")))
}

pub(crate) fn run_build_airports(args: &BuildAirportsArgs) -> Result<(), CliError> {
    let now = now_utc();
    let spec = CycleSpec::parse(&args.cycle)?;
    let resolved = resolve_cycle(spec, now)?;
    let transport = UreqTransport::new();
    let nasr_fp = match &args.nasr_zip {
        Some(path) => fingerprint_local_zip(&resolved, path)?,
        None => fetch_nasr_zip(&transport, &resolved, &args.cache_dir)?,
    };
    eprintln!(
        "==> Parsing FAA NASR {} from {}",
        resolved.effective_date,
        nasr_fp.path.display()
    );
    let faa = parse_faa_nasr_zip(&nasr_fp.path)?;
    let oa_dir = match &args.ourairports_dir {
        Some(dir) => dir.clone(),
        None => args.cache_dir.join("ourairports"),
    };
    let airports_csv = load_ourairports_csv(&transport, &oa_dir, "airports.csv")?;
    let runways_csv = load_ourairports_csv(&transport, &oa_dir, "runways.csv")?;
    let freqs_csv = load_ourairports_csv(&transport, &oa_dir, "airport-frequencies.csv")?;
    let snapshot_ymd = parse_cycle_ymd(&resolved.effective_date);
    let intl = parse_our_airports(&OurAirportsCsv {
        airports: &airports_csv,
        runways: &runways_csv,
        frequencies: Some(&freqs_csv),
        snapshot_ymd,
    })?;
    let us_names = our_airports_us_names(&airports_csv)?;
    let db = compile_airports(faa, intl, &us_names);
    let bytes = db
        .to_pack_bytes()
        .map_err(|err| CliError::Sync(format!("encode SIMAPT01 pack failed: {err}")))?;
    if let Some(parent) = args.out_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|err| CliError::Sync(format!("create_dir_all failed: {err}")))?;
    }
    fs::write(&args.out_path, &bytes).map_err(|err| {
        CliError::Sync(format!("write {} failed: {err}", args.out_path.display()))
    })?;
    eprintln!(
        "==> Wrote {} ({} airports, {} runways, {} bytes)",
        args.out_path.display(),
        db.len(),
        db.runway_count(),
        bytes.len()
    );
    Ok(())
}

fn load_ourairports_csv(
    transport: &UreqTransport,
    dir: &PathBuf,
    filename: &str,
) -> Result<String, CliError> {
    let path = dir.join(filename);
    if path.exists() {
        return fs::read_to_string(&path)
            .map_err(|err| CliError::Sync(format!("read {} failed: {err}", path.display())));
    }
    fs::create_dir_all(dir)
        .map_err(|err| CliError::Sync(format!("create_dir_all {} failed: {err}", dir.display())))?;
    let url = format!("{OA_BASE_URL}/{filename}");
    eprintln!("==> Fetching {url}");
    let mut response = transport.get_blocking(&url, None)?;
    if response.status >= 400 {
        return Err(CliError::Sync(format!(
            "HTTP {} fetching {url}",
            response.status
        )));
    }
    let mut bytes = Vec::new();
    response
        .body
        .read_to_end(&mut bytes)
        .map_err(|err| CliError::Sync(format!("download {url} failed: {err}")))?;
    fs::write(&path, &bytes)
        .map_err(|err| CliError::Sync(format!("write {} failed: {err}", path.display())))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn parse_cycle_ymd(date: &str) -> [u16; 3] {
    let mut parts = date.split('-').filter_map(|p| p.parse::<u16>().ok());
    [
        parts.next().unwrap_or(2026),
        parts.next().unwrap_or(11),
        parts.next().unwrap_or(26),
    ]
}
