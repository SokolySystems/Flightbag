//! `flightbag terrain-seams`: checks where terrain packs meet (pack edges, the global pack's
//! zoom against the regions', and the Mercator edge) and prints the report. Packs are read
//! through byte ranges, so a published edition is checked by URL without downloading it.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;

use flightbag_nasr::fetch::UreqTransport;
use flightbag_tiles::terrain::{
    Archive, FileRangeSource, RangeSource, SeamPack, TerrainError, check_seams, terrain_pack,
};

use super::HttpRangeSource;
use crate::{CliError, Command};

/// Parsed `flightbag terrain-seams` arguments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SeamArgs {
    /// Pack files or URLs, each named `dem-<slug>.pmtiles`.
    pub packs: Vec<String>,
    /// Positions sampled along each pack edge per zoom.
    pub samples: u32,
    /// Fewest seams that must be compared, so a run that finds nothing to compare fails.
    pub min_compared: u64,
    /// Print the report and succeed even when seams fail.
    pub report_only: bool,
}

pub fn parse_terrain_seams(args: &[String]) -> Result<Command, CliError> {
    let mut parsed = SeamArgs {
        packs: Vec::new(),
        samples: 4,
        min_compared: 1,
        report_only: false,
    };
    let mut rest = args.iter().skip(1);
    while let Some(arg) = rest.next() {
        let mut value = |flag: &str| {
            rest.next()
                .ok_or_else(|| CliError::Usage(format!("missing value for {flag}")))
        };
        match arg.as_str() {
            "-h" | "--help" => return Ok(Command::Help),
            "--report-only" => parsed.report_only = true,
            "--samples" => {
                let v = value(arg)?;
                parsed.samples = v
                    .parse()
                    .ok()
                    .filter(|&n| n > 0)
                    .ok_or_else(|| CliError::Usage(format!("invalid --samples '{v}'")))?;
            }
            "--min-compared" => {
                let v = value(arg)?;
                parsed.min_compared = v
                    .parse()
                    .map_err(|_| CliError::Usage(format!("invalid --min-compared '{v}'")))?;
            }
            flag if flag.starts_with('-') => {
                return Err(CliError::Usage(format!(
                    "unknown terrain-seams argument '{flag}'"
                )));
            }
            pack => parsed.packs.push(pack.to_owned()),
        }
    }
    if parsed.packs.is_empty() {
        return Err(CliError::Usage(
            "terrain-seams requires at least one pack".into(),
        ));
    }
    Ok(Command::TerrainSeams(parsed))
}

/// Ranges read once each: every tile looked up walks the same directories.
struct Cached {
    inner: Box<dyn RangeSource>,
    ranges: RefCell<HashMap<(u64, u64), Vec<u8>>>,
}

impl RangeSource for Cached {
    fn read_range_blocking(&self, offset: u64, length: u64) -> Result<Vec<u8>, TerrainError> {
        if let Some(bytes) = self.ranges.borrow().get(&(offset, length)) {
            return Ok(bytes.clone());
        }
        let bytes = self.inner.read_range_blocking(offset, length)?;
        self.ranges
            .borrow_mut()
            .insert((offset, length), bytes.clone());
        Ok(bytes)
    }
}

/// The slug a pack file or URL is named after.
fn pack_slug(source: &str) -> Option<&str> {
    let file = source.rsplit('/').next()?;
    file.strip_prefix("dem-")?.strip_suffix(".pmtiles")
}

pub fn run_terrain_seams(args: &SeamArgs) -> Result<(), CliError> {
    let mut sources = Vec::with_capacity(args.packs.len());
    let mut table = Vec::with_capacity(args.packs.len());
    for source in &args.packs {
        let pack = pack_slug(source).and_then(terrain_pack).ok_or_else(|| {
            CliError::Usage(format!("{source} is not named after a terrain pack"))
        })?;
        let inner: Box<dyn RangeSource> =
            if source.starts_with("http://") || source.starts_with("https://") {
                Box::new(HttpRangeSource {
                    transport: UreqTransport::new(),
                    url: source.clone(),
                    etag: None,
                })
            } else {
                Box::new(FileRangeSource::new(Path::new(source)))
            };
        sources.push(Cached {
            inner,
            ranges: RefCell::new(HashMap::new()),
        });
        table.push(pack);
    }
    let packs = table
        .into_iter()
        .zip(&sources)
        .map(|(pack, source)| {
            Ok(SeamPack {
                pack,
                archive: Archive::open(source)?,
            })
        })
        .collect::<Result<Vec<_>, TerrainError>>()?;
    let report = check_seams(&packs, args.samples)?;
    crate::print_json(&serde_json::to_value(&report).map_err(|e| CliError::Json(e.to_string()))?)?;
    if report.compared < args.min_compared {
        return Err(CliError::QaFloor(format!(
            "terrain seams: compared {} seams, fewer than {}",
            report.compared, args.min_compared
        )));
    }
    if !report.failures.is_empty() && !args.report_only {
        return Err(CliError::QaFloor(format!(
            "terrain seams: {} of {} seams failed",
            report.failures.len(),
            report.compared
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
