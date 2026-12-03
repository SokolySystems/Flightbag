//! `flightbag terrain-plan` and `flightbag terrain-build`: size the terrain packs of the current
//! upstream posting, and copy one pack out of it. Every upstream read is checked against the
//! posting's `ETag`, so a pack never mixes two postings.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use flightbag_nasr::fetch::{Transport, UreqTransport};
use flightbag_tiles::archive::{hash_file_sha256, write_sha256_sidecar};
use flightbag_tiles::terrain::{
    Archive, BuiltPack, FileRangeSource, GLOBAL_AUTHORITY, HEADER_BYTES, MAX_PACK_BYTES,
    PublishedTerrainPack, REGION_AUTHORITY, RangeSource, TerrainError, TerrainUpstream,
    pack_metadata, plan_packs, terrain_pack, write_pack,
};
use sha2::{Digest, Sha256};
use time::format_description::well_known::Rfc2822;

use crate::{CliError, Command};

mod seams;
pub use seams::{SeamArgs, parse_terrain_seams, run_terrain_seams};

/// Attempts at one range before the read is given up.
const RANGE_ATTEMPTS: u8 = 4;

/// Parsed `flightbag terrain-plan` / `terrain-build` arguments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerrainArgs {
    /// Upstream archive: an `http(s)://` URL or a local path.
    pub source: String,
    /// For `terrain-build`: what to build.
    pub build: Option<TerrainBuild>,
}

/// What `terrain-build` builds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerrainBuild {
    /// `ETag` of the posting the plan was made from.
    pub etag: String,
    /// Slug of the pack.
    pub pack: String,
    /// URL the pack file is published under, without the file name.
    pub url_base: String,
    /// Directory receiving the pack and its companions.
    pub out_dir: PathBuf,
    /// Largest acceptable pack.
    pub max_bytes: u64,
}

pub fn parse_terrain(args: &[String], build: bool) -> Result<Command, CliError> {
    let (mut source, mut etag, mut pack, mut url_base, mut out_dir) =
        (None, None, None, None, None);
    let mut max_bytes = MAX_PACK_BYTES;
    let mut rest = args.iter().skip(1);
    while let Some(flag) = rest.next() {
        if matches!(flag.as_str(), "-h" | "--help") {
            return Ok(Command::Help);
        }
        let value = rest
            .next()
            .ok_or_else(|| CliError::Usage(format!("missing value for {flag}")))?
            .clone();
        match (flag.as_str(), build) {
            ("--source", _) => source = Some(value),
            ("--etag", true) => etag = Some(value),
            ("--pack", true) => pack = Some(value),
            ("--url-base", true) => url_base = Some(value),
            ("--out-dir", true) => out_dir = Some(PathBuf::from(value)),
            ("--max-bytes", true) => {
                max_bytes = value
                    .parse()
                    .map_err(|_| CliError::Usage(format!("invalid --max-bytes '{value}'")))?;
            }
            _ => {
                return Err(CliError::Usage(format!(
                    "unknown terrain argument '{flag}'"
                )));
            }
        }
    }
    let required = |v: Option<String>, flag: &str| {
        v.ok_or_else(|| CliError::Usage(format!("terrain requires {flag}")))
    };
    let source = required(source, "--source")?;
    if !build {
        return Ok(Command::TerrainPlan(TerrainArgs {
            source,
            build: None,
        }));
    }
    Ok(Command::TerrainBuild(TerrainArgs {
        source,
        build: Some(TerrainBuild {
            etag: required(etag, "--etag")?,
            pack: required(pack, "--pack")?,
            url_base: required(url_base, "--url-base")?,
            out_dir: out_dir.ok_or_else(|| CliError::Usage("terrain requires --out-dir".into()))?,
            max_bytes,
        }),
    }))
}

/// One posting of the upstream archive.
struct Posting {
    url: String,
    etag: String,
    last_modified: String,
    size_bytes: u64,
    /// `YYYY-MM-DD` of `last_modified`.
    edition: String,
}

/// Ranges of a remote archive, each checked to come from the posting with `etag`.
struct HttpRangeSource {
    transport: UreqTransport,
    url: String,
    etag: Option<String>,
}

impl HttpRangeSource {
    fn get(
        &self,
        offset: u64,
        length: u64,
    ) -> Result<(Vec<u8>, flightbag_nasr::fetch::UpstreamValidators), TerrainError> {
        let range = format!("bytes={offset}-{}", offset + length.max(1) - 1);
        let mut failure = String::new();
        for _ in 0..RANGE_ATTEMPTS {
            let response = match self.transport.get_blocking(&self.url, Some(&range)) {
                Ok(response) => response,
                Err(e) => {
                    failure = e.to_string();
                    continue;
                }
            };
            if response.status != 206 {
                return Err(TerrainError::Source(format!(
                    "{} answered {} to {range}",
                    self.url, response.status
                )));
            }
            if let Some(etag) = &self.etag
                && response.validators.etag.as_ref() != Some(etag)
            {
                return Err(TerrainError::Source(format!(
                    "{} changed: ETag {:?}, the plan was made from {etag}",
                    self.url, response.validators.etag
                )));
            }
            let mut bytes = Vec::with_capacity(usize::try_from(length).unwrap_or(0));
            match response.body.take(length).read_to_end(&mut bytes) {
                Ok(_) if bytes.len() as u64 == length => return Ok((bytes, response.validators)),
                Ok(_) => failure = format!("{range} returned {} bytes", bytes.len()),
                Err(e) => failure = e.to_string(),
            }
        }
        Err(TerrainError::Source(format!("{}: {failure}", self.url)))
    }
}

impl RangeSource for HttpRangeSource {
    fn read_range_blocking(&self, offset: u64, length: u64) -> Result<Vec<u8>, TerrainError> {
        self.get(offset, length).map(|(bytes, _)| bytes)
    }
}

/// The source behind `source` and its current posting.
fn open_source(
    source: &str,
    etag: Option<&str>,
) -> Result<(Box<dyn RangeSource>, Posting), CliError> {
    if source.starts_with("http://") || source.starts_with("https://") {
        let probe = HttpRangeSource {
            transport: UreqTransport::new(),
            url: source.to_owned(),
            etag: etag.map(str::to_owned),
        };
        let (_, validators) = probe.get(0, HEADER_BYTES)?;
        let missing = |what: &str| CliError::Usage(format!("{source} sends no {what}"));
        let last_modified = validators
            .last_modified
            .ok_or_else(|| missing("Last-Modified"))?;
        let posting = Posting {
            url: source.to_owned(),
            etag: validators.etag.ok_or_else(|| missing("ETag"))?,
            size_bytes: validators
                .size_bytes
                .ok_or_else(|| missing("Content-Range"))?,
            edition: http_date(&last_modified)?,
            last_modified,
        };
        return Ok((Box::new(probe), posting));
    }
    // A local archive stands in for a posting in tests: its digest is its ETag and its
    // modification day its edition.
    let path = Path::new(source);
    let (size_bytes, sha) = hash_file_sha256(path)?;
    let modified = fs::metadata(path)
        .and_then(|m| m.modified())
        .map_err(|e| CliError::Usage(format!("{source}: {e}")))?;
    let modified = time::OffsetDateTime::from(modified);
    let posting = Posting {
        url: source.to_owned(),
        etag: format!("\"{sha}\""),
        last_modified: modified
            .format(&Rfc2822)
            .map_err(|e| CliError::Json(e.to_string()))?,
        size_bytes,
        edition: modified.date().to_string(),
    };
    if etag.is_some_and(|e| e != posting.etag) {
        return Err(TerrainError::Source(format!("{source} changed since the plan")).into());
    }
    Ok((Box::new(FileRangeSource::new(path)), posting))
}

fn http_date(value: &str) -> Result<String, CliError> {
    time::OffsetDateTime::parse(value, &Rfc2822)
        .map(|t| t.date().to_string())
        .map_err(|e| CliError::Usage(format!("Last-Modified '{value}': {e}")))
}

fn posting_sha(archive: &Archive<'_>) -> Result<String, CliError> {
    let bytes = archive.posting_bytes()?;
    Ok(flightbag_core::lower_hex(&Sha256::digest(&bytes)))
}

pub fn run_terrain_plan(args: &TerrainArgs) -> Result<(), CliError> {
    let (source, posting) = open_source(&args.source, None)?;
    let archive = Archive::open(source.as_ref())?;
    let plan = plan_packs(&archive)?;
    let packs: Vec<serde_json::Value> = plan
        .packs
        .iter()
        .filter_map(|p| terrain_pack(&p.slug).map(|pack| (p, pack)))
        .map(|(p, pack)| {
            serde_json::json!({
                "slug": pack.slug,
                "file": pack.file(),
                "authority": if pack.is_global() { GLOBAL_AUTHORITY } else { REGION_AUTHORITY },
                "title": pack.title,
                "min_zoom": pack.min_zoom,
                "max_zoom": pack.max_zoom,
                "bounds": pack.bounds(),
                "tiles": p.tiles,
                "tile_bytes": p.tile_bytes,
            })
        })
        .collect();
    crate::print_json(&serde_json::json!({
        "edition": posting.edition,
        "upstream": {
            "url": posting.url,
            "etag": posting.etag,
            "last_modified": posting.last_modified,
            "size_bytes": posting.size_bytes,
            "posting_sha256_hex": posting_sha(&archive)?,
        },
        "upstream_tiles": plan.upstream_tiles,
        "max_pack_bytes": MAX_PACK_BYTES,
        "packs": packs,
    }))
}

pub fn run_terrain_build(args: &TerrainArgs) -> Result<(), CliError> {
    let build = args
        .build
        .as_ref()
        .ok_or_else(|| CliError::Usage("terrain-build requires a pack".into()))?;
    let pack = terrain_pack(&build.pack)
        .ok_or_else(|| CliError::Usage(format!("no terrain pack '{}'", build.pack)))?;
    let (source, posting) = open_source(&args.source, Some(&build.etag))?;
    let archive = Archive::open(source.as_ref())?;
    fs::create_dir_all(&build.out_dir)
        .map_err(|e| CliError::Sync(format!("{}: {e}", build.out_dir.display())))?;
    let out = build.out_dir.join(pack.file());
    let written = write_pack(
        &archive,
        &pack,
        &pack_metadata(&pack),
        &out,
        build.max_bytes,
    )?;
    let (size_bytes, sha256_hex) = hash_file_sha256(&out)?;
    write_sha256_sidecar(&out, &sha256_hex)?;
    let cid = crate::ipfs::identify(&out)?;
    let mut companion = out.clone().into_os_string();
    companion.push(flightbag_tiles::CID_RECORD_SUFFIX);
    write_json(Path::new(&companion), &cid)?;
    let record = PublishedTerrainPack::new(
        &pack,
        BuiltPack {
            effective_date: &posting.edition,
            url: format!("{}/{}", build.url_base.trim_end_matches('/'), pack.file()),
            size_bytes,
            sha256_hex,
            ipfs_cid: cid.cid,
            tiles: written.tiles,
            upstream: TerrainUpstream {
                posting_sha256_hex: posting_sha(&archive)?,
                url: posting.url,
                etag: posting.etag,
                last_modified: posting.last_modified,
                size_bytes: posting.size_bytes,
            },
            elevation_check: written.elevation,
        },
    )?;
    write_json(&build.out_dir.join(record.record_file()), &record)?;
    crate::print_json(&serde_json::to_value(&record).map_err(|e| CliError::Json(e.to_string()))?)
}

fn write_json<T: serde::Serialize>(path: &Path, value: &T) -> Result<(), CliError> {
    let mut text =
        serde_json::to_string_pretty(value).map_err(|e| CliError::Json(e.to_string()))?;
    text.push('\n');
    fs::write(path, text).map_err(|e| CliError::Sync(format!("{}: {e}", path.display())))
}

#[cfg(test)]
mod tests;
