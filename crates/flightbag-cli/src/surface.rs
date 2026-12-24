//! `flightbag probe-airport-surface`, `build-airport-surface`, and `check-airport-surface`
//! subcommands for deterministic pure-Rust `airport_surface.pmtiles` synthesis and verification.

use std::path::PathBuf;

use flightbag_nasr::cycles::{CycleSpec, now_utc, resolve_cycle};
use flightbag_nasr::fetch::{UreqTransport, probe_upstream_archive};
use flightbag_nasr::surface::{
    DEFAULT_OVERTURE_RELEASE, build_surface_dataset_for_cycle, probe_faa_ais,
    probe_overture_release,
};
use flightbag_tiles::{
    build_airport_surface_pmtiles, verify_airport_surface_pmtiles, write_airport_surface_manifest,
};

use crate::{CliError, Command};

const SURFACE_ARTIFACT_FORMAT: &str = "pmtiles-v3-8k-rust";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProbeSurfaceArgs {
    pub(crate) cycle: String,
    pub(crate) overture_release: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BuildSurfaceArgs {
    pub(crate) cycle: String,
    pub(crate) cache_dir: PathBuf,
    pub(crate) out_dir: PathBuf,
    pub(crate) overture_release: String,
    pub(crate) airports: Option<String>,
    pub(crate) refresh_faa: bool,
    pub(crate) refresh_overture: bool,
    pub(crate) skip_verify: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CheckSurfaceArgs {
    pub(crate) dist_dir: PathBuf,
}

pub(crate) fn parse_probe_surface(args: &[String]) -> Result<Command, CliError> {
    let mut cycle = "current".to_owned();
    let mut overture_release = DEFAULT_OVERTURE_RELEASE.to_owned();
    let mut idx = 1_usize;
    while let Some(arg) = args.get(idx).map(String::as_str) {
        match arg {
            "-h" | "--help" => return Ok(Command::Help),
            "--cycle" => cycle = next_arg(args, &mut idx, "--cycle")?,
            "--overture-release" => {
                overture_release = next_arg(args, &mut idx, "--overture-release")?;
            }
            "--format" => {
                let _ = next_arg(args, &mut idx, "--format")?;
            }
            other => {
                return Err(CliError::Usage(format!(
                    "unknown probe-airport-surface argument '{other}'"
                )));
            }
        }
    }
    Ok(Command::ProbeSurface(ProbeSurfaceArgs {
        cycle,
        overture_release,
    }))
}

pub(crate) fn parse_build_surface(args: &[String]) -> Result<Command, CliError> {
    let mut cycle = "current".to_owned();
    let mut cache_dir = PathBuf::from("data/cache");
    let mut out_dir: Option<PathBuf> = None;
    let mut overture_release = DEFAULT_OVERTURE_RELEASE.to_owned();
    let mut airports = None;
    let mut refresh_faa = false;
    let mut refresh_overture = false;
    let mut skip_verify = false;

    let mut idx = 1_usize;
    while let Some(arg) = args.get(idx).map(String::as_str) {
        match arg {
            "-h" | "--help" => return Ok(Command::Help),
            "--cycle" => cycle = next_arg(args, &mut idx, "--cycle")?,
            "--cache-dir" => cache_dir = PathBuf::from(next_arg(args, &mut idx, "--cache-dir")?),
            "--out-dir" => out_dir = Some(PathBuf::from(next_arg(args, &mut idx, "--out-dir")?)),
            "--overture-release" => {
                overture_release = next_arg(args, &mut idx, "--overture-release")?;
            }
            "--airports" => airports = Some(next_arg(args, &mut idx, "--airports")?),
            "--refresh-faa" => {
                refresh_faa = true;
                idx += 1;
            }
            "--refresh-overture" => {
                refresh_overture = true;
                idx += 1;
            }
            "--skip-verify" => {
                skip_verify = true;
                idx += 1;
            }
            other => {
                return Err(CliError::Usage(format!(
                    "unknown build-airport-surface argument '{other}'"
                )));
            }
        }
    }
    let out_dir = out_dir.ok_or_else(|| CliError::Usage("--out-dir <DIR> is required".into()))?;
    Ok(Command::BuildSurface(BuildSurfaceArgs {
        cycle,
        cache_dir,
        out_dir,
        overture_release,
        airports,
        refresh_faa,
        refresh_overture,
        skip_verify,
    }))
}

pub(crate) fn parse_check_surface(args: &[String]) -> Result<Command, CliError> {
    let mut dist_dir: Option<PathBuf> = None;
    let mut idx = 1_usize;
    while let Some(arg) = args.get(idx).map(String::as_str) {
        match arg {
            "-h" | "--help" => return Ok(Command::Help),
            "--dist-dir" => {
                dist_dir = Some(PathBuf::from(next_arg(args, &mut idx, "--dist-dir")?));
            }
            other => {
                return Err(CliError::Usage(format!(
                    "unknown check-airport-surface argument '{other}'"
                )));
            }
        }
    }
    let dist_dir =
        dist_dir.ok_or_else(|| CliError::Usage("--dist-dir <DIR> is required".into()))?;
    Ok(Command::CheckSurface(CheckSurfaceArgs { dist_dir }))
}

pub(crate) fn run_probe_surface(args: &ProbeSurfaceArgs) -> Result<(), CliError> {
    let spec = CycleSpec::parse(&args.cycle)?;
    let resolved = resolve_cycle(spec, now_utc())?;
    let transport = UreqTransport::new();
    let probe = probe_upstream_archive(&transport, &resolved.nasr_url)?;
    if probe.published {
        let _ = probe_faa_ais()?;
        let _ = probe_overture_release(&args.overture_release)?;
    }
    let report = serde_json::json!({
        "cycle": resolved.effective_date,
        "expires_date": resolved.expires_date,
        "airac_code": resolved.airac_code,
        "effective_from_utc": resolved.effective_from_utc,
        "effective_until_utc": resolved.effective_until_utc,
        "url": probe.url,
        "published": probe.published,
        "upstream": probe.validators,
        "artifact_format": SURFACE_ARTIFACT_FORMAT,
        "overture_release": args.overture_release,
    });
    let text = serde_json::to_string_pretty(&crate::with_correction("faa_airport_surface", report))
        .map_err(|e| CliError::Json(e.to_string()))?;
    println!("{text}");
    Ok(())
}

pub(crate) fn run_build_surface(args: &BuildSurfaceArgs) -> Result<(), CliError> {
    let spec = CycleSpec::parse(&args.cycle)?;
    let resolved = resolve_cycle(spec, now_utc())?;
    let filter_vec: Option<Vec<String>> = args.airports.as_ref().map(|raw| {
        raw.split(',')
            .map(|s| s.trim().to_ascii_uppercase())
            .filter(|s| !s.is_empty())
            .collect()
    });

    let (dataset, nasr_fp) = build_surface_dataset_for_cycle(
        &resolved,
        &args.cache_dir,
        &args.overture_release,
        args.refresh_faa,
        args.refresh_overture,
        filter_vec.as_deref(),
    )?;

    let pmtiles_path = args.out_dir.join("airport_surface.pmtiles");
    let manifest_path = args
        .out_dir
        .join("airport_surface_faa_airport_surface.json");
    let stats = build_airport_surface_pmtiles(&dataset, &resolved, &pmtiles_path)?;
    let published = write_airport_surface_manifest(
        &resolved,
        &nasr_fp.url,
        &nasr_fp.sha256_hex,
        &dataset.sources,
        &dataset.counts,
        &stats,
        &manifest_path,
    )?;

    if args.airports.is_none() && !args.skip_verify {
        let qa = verify_airport_surface_pmtiles(&pmtiles_path, &manifest_path)?;
        eprintln!(
            "==> Verified airport_surface QA: KEWR stands={} chevs={} twy_holds={} rwy_holds={} hs1_holds={}; KJFK 13R_holds={} md_holds={}; KDOV lines={}",
            qa.kewr_stands,
            qa.kewr_chevs,
            qa.kewr_twy_holds,
            qa.kewr_rwy_holds,
            qa.kewr_hs1_holds,
            qa.jfk_13r_holds,
            qa.jfk_md_holds,
            qa.kdov_lines,
        );
    }

    eprintln!(
        "==> Wrote {} ({} bytes, {} tiles, {} airports) and {}",
        pmtiles_path.display(),
        published.airport_surface_pmtiles.size_bytes,
        published.airport_surface_pmtiles.tile_count,
        published.counts.airports,
        manifest_path.display(),
    );
    let summary =
        serde_json::to_string_pretty(&published).map_err(|e| CliError::Json(e.to_string()))?;
    println!("{summary}");
    Ok(())
}

pub(crate) fn run_check_surface(args: &CheckSurfaceArgs) -> Result<(), CliError> {
    let pmtiles_path = args.dist_dir.join("airport_surface.pmtiles");
    let manifest_path = args
        .dist_dir
        .join("airport_surface_faa_airport_surface.json");
    let qa = verify_airport_surface_pmtiles(&pmtiles_path, &manifest_path)?;
    let report = serde_json::json!({
        "status": "ok",
        "kewr_stands": qa.kewr_stands,
        "kewr_chevs": qa.kewr_chevs,
        "kewr_twy_holds": qa.kewr_twy_holds,
        "kewr_rwy_holds": qa.kewr_rwy_holds,
        "kewr_hs1_holds": qa.kewr_hs1_holds,
        "jfk_13r_holds": qa.jfk_13r_holds,
        "jfk_md_holds": qa.jfk_md_holds,
        "kdov_lines": qa.kdov_lines,
    });
    let text = serde_json::to_string_pretty(&report).map_err(|e| CliError::Json(e.to_string()))?;
    println!("{text}");
    Ok(())
}

fn next_arg(args: &[String], idx: &mut usize, flag: &str) -> Result<String, CliError> {
    let val = args
        .get(*idx + 1)
        .ok_or_else(|| CliError::Usage(format!("missing value for {flag}")))?;
    *idx += 2;
    Ok(val.clone())
}
