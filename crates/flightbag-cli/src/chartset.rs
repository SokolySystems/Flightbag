//! `flightbag chart-set`: lays out a sheet-by-sheet chart series (one `chartpack` per sheet,
//! built by `chartpack-build --split-dir`) as artifacts of one chart cycle directory.

use std::path::PathBuf;

use flightbag_nasr::charts::resolve_chart_cycle;
use flightbag_nasr::cycles::{CycleSpec, now_utc};
use flightbag_tiles::{ChartSetSource, write_chart_set};

use crate::{CliError, Command};

/// Parsed `flightbag chart-set` arguments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChartSetArgs {
    /// `catalogue.json` with the sheet packs beside it.
    pub catalogue: PathBuf,
    /// Chart cycle (`YYYY-MM-DD`, `current` or `upcoming`).
    pub cycle: String,
    /// Manifest authority slug of the set.
    pub authority: String,
    /// Prefix of the sheet files in the cycle directory.
    pub file_prefix: String,
    /// Upstream bundle URL.
    pub upstream_url: String,
    /// SHA-256 of the upstream bundle.
    pub upstream_sha256: String,
    /// Cycle directory to fill (`<cycles>/<effective date>`).
    pub out_dir: PathBuf,
}

pub fn parse_chart_set(args: &[String]) -> Result<Command, CliError> {
    let mut values: [Option<String>; 7] = Default::default();
    const FLAGS: [&str; 7] = [
        "--catalogue",
        "--cycle",
        "--authority",
        "--file-prefix",
        "--upstream-url",
        "--upstream-sha256",
        "--out-dir",
    ];
    let mut rest = args.iter().skip(1);
    while let Some(flag) = rest.next() {
        if matches!(flag.as_str(), "-h" | "--help") {
            return Ok(Command::Help);
        }
        let slot = FLAGS
            .iter()
            .position(|f| f == flag)
            .and_then(|i| values.get_mut(i))
            .ok_or_else(|| CliError::Usage(format!("unknown chart-set argument '{flag}'")))?;
        let value = rest
            .next()
            .ok_or_else(|| CliError::Usage(format!("missing value for {flag}")))?;
        *slot = Some(value.clone());
    }
    let mut taken = FLAGS.iter().zip(values).map(|(flag, value)| {
        value.ok_or_else(|| CliError::Usage(format!("chart-set requires {flag}")))
    });
    let mut next = || {
        taken
            .next()
            .unwrap_or_else(|| Err(CliError::Usage("chart-set arguments".into())))
    };
    let catalogue = PathBuf::from(next()?);
    let cycle = next()?;
    let authority = next()?;
    let file_prefix = next()?;
    let upstream_url = next()?;
    let upstream_sha256 = next()?;
    let out_dir = PathBuf::from(next()?);
    if upstream_sha256.len() != 64 || !upstream_sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(CliError::Usage(
            "--upstream-sha256 must be 64 hexadecimal digits".into(),
        ));
    }
    Ok(Command::ChartSet(ChartSetArgs {
        catalogue,
        cycle,
        authority,
        file_prefix,
        upstream_url,
        upstream_sha256: upstream_sha256.to_ascii_lowercase(),
        out_dir,
    }))
}

pub fn run_chart_set(args: &ChartSetArgs) -> Result<(), CliError> {
    let cycle = resolve_chart_cycle(CycleSpec::parse(&args.cycle)?, now_utc())?;
    let source = ChartSetSource {
        catalogue: &args.catalogue,
        authority: &args.authority,
        file_prefix: &args.file_prefix,
        upstream_url: &args.upstream_url,
        upstream_sha256_hex: &args.upstream_sha256,
    };
    let written = write_chart_set(&source, &cycle, &args.out_dir)?;
    let report = serde_json::json!({
        "authority": args.authority,
        "effective_date": cycle.effective_date,
        "sheets": written.len(),
        "bytes": written.iter().map(|m| m.chart_pmtiles.size_bytes).sum::<u64>(),
    });
    println!(
        "{}",
        serde_json::to_string_pretty(&report).map_err(|e| CliError::Usage(e.to_string()))?
    );
    Ok(())
}
