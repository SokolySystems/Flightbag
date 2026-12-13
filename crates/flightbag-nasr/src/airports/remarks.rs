//! Parser for FAA NASR `APT_RMK.csv` lighting remarks: Pilot-Controlled
//! Lighting (PCL) trigger frequencies, PCL-controlled vs. continuously
//! operating light groups, and VGSI horizontal usable-sector restrictions.

use std::collections::BTreeMap;
use std::io::Cursor;

use flightbag_core::{
    AirportLightingPolicy, CompactCode, DEFAULT_VGSI_AZIMUTH_DEG, FrequencyRole, LightGroupMask,
    LightingSchedule,
};

use super::AirportsCompileError;
use super::assemble::{ListedFrequency, khz_of_mhz};
use crate::waypoints::csv_table::CsvStream;

/// VHF communications band allowed for PCL trigger frequencies, kilohertz.
const PCL_VHF_MIN_KHZ: u32 = 118_000;
const PCL_VHF_MAX_KHZ: u32 = 136_975;

/// Parsed per-airport lighting remarks extracted from `APT_RMK.csv`.
#[derive(Debug, Clone, Default)]
pub(crate) struct SiteLightingRemarks {
    /// Explicit non-CTAF PCL trigger frequency parsed from remarks, kHz.
    pub(crate) explicit_pcl_khz: Option<u32>,
    /// Whether remarks request PCL activation on airport CTAF.
    pub(crate) pcl_uses_ctaf: bool,
    /// Light groups listed under `ACTIVATE ...` PCL clauses.
    pub(crate) pcl_groups: LightGroupMask,
    /// Light groups explicitly operating continuously (`OPR CONSLY`).
    pub(crate) continuous_groups: LightGroupMask,
    /// Per-runway-end VGSI horizontal azimuth half-sectors `[left_deg, right_deg]`.
    pub(crate) vgsi_sectors: BTreeMap<CompactCode, [u8; 2]>,
    /// Airport-wide VGSI sector restriction when no runway end is named.
    pub(crate) default_vgsi_sector: Option<[u8; 2]>,
}

impl SiteLightingRemarks {
    /// Resolves final [`AirportLightingPolicy`] combining `APT_BASE.LGT_SKED`,
    /// remark rules, and the airport's published CTAF / UNICOM frequencies.
    #[must_use]
    pub(crate) fn to_policy(
        &self,
        schedule: LightingSchedule,
        frequencies: &[ListedFrequency],
    ) -> AirportLightingPolicy {
        let ctaf_khz = primary_freq_khz(frequencies, FrequencyRole::Ctaf)
            .or_else(|| primary_freq_khz(frequencies, FrequencyRole::Unicom));
        let pcl_freq_khz = self
            .explicit_pcl_khz
            .or_else(|| self.pcl_uses_ctaf.then_some(ctaf_khz).flatten());
        let continuous_groups = if schedule == LightingSchedule::Continuous {
            self.continuous_groups.union(LightGroupMask::VGSI)
        } else {
            self.continuous_groups
        };
        // Groups explicitly marked `OPR CONSLY` are never gated solely by PCL.
        let pcl_groups = self.pcl_groups.difference(continuous_groups);
        AirportLightingPolicy {
            schedule,
            pcl_freq_khz,
            pcl_groups,
            continuous_groups,
        }
    }

    /// Returns the VGSI usable horizontal half-sector `[left_deg, right_deg]` for `designator`.
    #[must_use]
    pub(crate) fn vgsi_sector_for(&self, designator: CompactCode) -> [u8; 2] {
        self.vgsi_sectors
            .get(&designator)
            .copied()
            .or(self.default_vgsi_sector)
            .unwrap_or(DEFAULT_VGSI_AZIMUTH_DEG)
    }
}

fn primary_freq_khz(frequencies: &[ListedFrequency], role: FrequencyRole) -> Option<u32> {
    frequencies
        .iter()
        .filter(|f| f.role == role)
        .min_by_key(|f| f.secondary)
        .map(|f| f.khz)
}

/// Reads `APT_RMK.csv` and extracts per-`SITE_NO` lighting/PCL/VGSI remarks.
pub(crate) fn read_airport_remarks(
    text: &str,
) -> Result<BTreeMap<String, SiteLightingRemarks>, AirportsCompileError> {
    let mut reader = Cursor::new(text.as_bytes());
    let mut csv = CsvStream::new(&mut reader, "APT_RMK.csv")?;
    let [site, remark] = csv.require_cols(["SITE_NO", "REMARK"])?;
    let element_col = csv.opt_col("ELEMENT");
    let mut map: BTreeMap<String, SiteLightingRemarks> = BTreeMap::new();
    while csv.next_row(&mut reader)? {
        let raw = csv.col(remark).trim();
        if raw.is_empty() {
            continue;
        }
        let site_no = csv.col(site).trim();
        if site_no.is_empty() {
            continue;
        }
        let upper = raw.to_ascii_uppercase();
        if !is_lighting_relevant(&upper) {
            continue;
        }
        let elem_end = element_col
            .map(|idx| csv.col(idx).trim())
            .filter(|e| is_runway_designator(e))
            .and_then(CompactCode::parse);
        let entry = map.entry(site_no.to_owned()).or_default();
        parse_remark_text(&upper, elem_end, entry);
    }
    Ok(map)
}

fn is_lighting_relevant(upper: &str) -> bool {
    [
        "ACTIVATE",
        "ACTVT",
        "CONSLY",
        "CONTINUOUS",
        "UNUSABLE",
        "UNUSBL",
        "PAPI",
        "VASI",
        "VGSI",
        "HIRL",
        "MIRL",
        "LIRL",
        "REIL",
        "MALSR",
        "MALSF",
        "MALS",
        "ALSF",
        "ODALS",
        "SSAL",
        "SALS",
        "CTAF",
    ]
    .iter()
    .any(|kw| upper.contains(kw))
}

/// Parses one uppercased remark string into `out`.
pub(crate) fn parse_remark_text(
    upper: &str,
    elem_end: Option<CompactCode>,
    out: &mut SiteLightingRemarks,
) {
    for sentence in split_sentences(upper) {
        let s = sentence.trim();
        if s.is_empty() {
            continue;
        }
        if s.contains("ACTIVATE") || s.contains("ACTVT") {
            parse_activate_clause(s, out);
        }
        if s.contains("OPR CONSLY")
            || s.contains("OPERATES CONTINUOUSLY")
            || s.contains("OPR 24")
            || s.contains("ON CONSLY")
        {
            let groups = detect_light_groups(s);
            if !groups.is_empty() {
                out.continuous_groups = out.continuous_groups.union(groups);
            }
        }
        if (s.contains("UNUSABLE") || s.contains("UNUSBL")) && s.contains("DEG") {
            parse_vgsi_azimuth_clause(s, elem_end, out);
        }
    }
}

/// Splits remark text on sentence-ending periods (ignoring decimals like `118.325`).
fn split_sentences(text: &str) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut start = 0_usize;
    for (i, &b) in bytes.iter().enumerate() {
        if b != b'.' {
            continue;
        }
        let prev_digit = i
            .checked_sub(1)
            .and_then(|p| bytes.get(p))
            .is_some_and(u8::is_ascii_digit);
        let next_digit = bytes.get(i + 1).is_some_and(u8::is_ascii_digit);
        if prev_digit && next_digit {
            continue;
        }
        if let Some(slice) = text.get(start..i) {
            out.push(slice);
        }
        start = i.wrapping_add(1);
    }
    if let Some(tail) = text.get(start..)
        && !tail.trim().is_empty()
    {
        out.push(tail);
    }
    out
}

fn parse_activate_clause(clause: &str, out: &mut SiteLightingRemarks) {
    let groups = detect_light_groups(clause);
    if groups.is_empty() {
        return;
    }
    let freq = extract_pcl_trigger(clause);
    match freq {
        Some(PclTrigger::Ctaf) => {
            out.pcl_uses_ctaf = true;
            out.pcl_groups = out.pcl_groups.union(groups);
        }
        Some(PclTrigger::Khz(khz)) => {
            out.explicit_pcl_khz = Some(khz);
            out.pcl_groups = out.pcl_groups.union(groups);
        }
        None => {}
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PclTrigger {
    Ctaf,
    Khz(u32),
}

fn extract_pcl_trigger(clause: &str) -> Option<PclTrigger> {
    // Prefer the segment after the last `-` (FAA standard: `ACTIVATE ... - CTAF` or `- 118.325`).
    if let Some((_, rhs)) = clause.rsplit_once('-')
        && let Some(trigger) = parse_trigger_tokens(rhs)
    {
        return Some(trigger);
    }
    parse_trigger_tokens(clause)
}

fn parse_trigger_tokens(segment: &str) -> Option<PclTrigger> {
    let mut found_ctaf = false;
    for raw in segment.split(|c: char| !c.is_ascii_alphanumeric() && c != '.') {
        let tok = raw.trim_matches('.');
        if tok.is_empty() {
            continue;
        }
        if tok == "CTAF" || tok == "UNICOM" {
            found_ctaf = true;
            continue;
        }
        if tok.contains('.')
            && let Some(khz) = khz_of_mhz(tok)
            && (PCL_VHF_MIN_KHZ..=PCL_VHF_MAX_KHZ).contains(&khz)
        {
            return Some(PclTrigger::Khz(khz));
        }
    }
    found_ctaf.then_some(PclTrigger::Ctaf)
}

fn detect_light_groups(clause: &str) -> LightGroupMask {
    let mut mask = LightGroupMask::NONE;
    let tokens: Vec<&str> = clause
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
        .filter(|t| !t.is_empty())
        .collect();
    for tok in &tokens {
        match *tok {
            "HIRL" | "MIRL" | "LIRL" | "EDGE" => mask = mask.union(LightGroupMask::EDGE),
            "PAPI" | "APAPI" | "VASI" | "VGSI" | "TRCV" | "PVASI" => {
                mask = mask.union(LightGroupMask::VGSI);
            }
            "REIL" | "REILS" => mask = mask.union(LightGroupMask::REIL),
            "ALSF1" | "ALSF-1" | "ALSF2" | "ALSF-2" | "MALSR" | "MALSF" | "MALS" | "SSALR"
            | "SSALF" | "SSALS" | "ODALS" | "SALS" | "SALSF" | "RAIL" => {
                mask = mask.union(LightGroupMask::APPROACH);
            }
            "RCLL" | "CNTRLN" | "CENTERLINE" | "CL" => {
                mask = mask.union(LightGroupMask::CENTERLINE);
            }
            "TDZ" | "TDZL" => mask = mask.union(LightGroupMask::TDZ),
            _ => {}
        }
    }
    if clause.contains("RWY LGT") || clause.contains("RUNWAY LGT") || clause.contains("ALL LGT") {
        mask = mask.union(LightGroupMask::EDGE);
    }
    if clause.contains("APCH LGT") || clause.contains("APPROACH LGT") {
        mask = mask.union(LightGroupMask::APPROACH);
    }
    mask
}

fn parse_vgsi_azimuth_clause(
    clause: &str,
    elem_end: Option<CompactCode>,
    out: &mut SiteLightingRemarks,
) {
    if !(clause.contains("PAPI") || clause.contains("VASI") || clause.contains("VGSI")) {
        return;
    }
    let Some((left_deg, right_deg)) = extract_azimuth_limits(clause) else {
        return;
    };
    let mut ends = extract_runway_end_codes(clause);
    if ends.is_empty()
        && let Some(code) = elem_end
    {
        ends.push(code);
    }
    if ends.is_empty() {
        let cur = out.default_vgsi_sector.unwrap_or(DEFAULT_VGSI_AZIMUTH_DEG);
        out.default_vgsi_sector = Some([cur[0].min(left_deg), cur[1].min(right_deg)]);
    } else {
        for code in ends {
            let cur = out
                .vgsi_sectors
                .get(&code)
                .copied()
                .unwrap_or(DEFAULT_VGSI_AZIMUTH_DEG);
            out.vgsi_sectors
                .insert(code, [cur[0].min(left_deg), cur[1].min(right_deg)]);
        }
    }
}

fn extract_azimuth_limits(clause: &str) -> Option<(u8, u8)> {
    let tokens: Vec<&str> = clause
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| !t.is_empty())
        .collect();
    let mut left: Option<u8> = None;
    let mut right: Option<u8> = None;
    for (idx, &tok) in tokens.iter().enumerate() {
        if !(tok == "DEG" || tok == "DEGS" || tok == "DEGREES") {
            continue;
        }
        let Some(deg) = idx
            .checked_sub(1)
            .and_then(|p| tokens.get(p))
            .and_then(|s| s.parse::<u8>().ok())
            .filter(|&d| (1..=15).contains(&d))
        else {
            continue;
        };
        let window = tokens
            .get(idx + 1..tokens.len().min(idx + 5))
            .unwrap_or(&[]);
        let has_left = window.iter().any(|&w| w == "L" || w == "LEFT");
        let has_right = window.iter().any(|&w| w == "R" || w == "RIGHT");
        if has_left && !has_right {
            left = Some(left.map_or(deg, |c| c.min(deg)));
        } else if has_right && !has_left {
            right = Some(right.map_or(deg, |c| c.min(deg)));
        } else {
            left = Some(left.map_or(deg, |c| c.min(deg)));
            right = Some(right.map_or(deg, |c| c.min(deg)));
        }
    }
    if left.is_none() && right.is_none() {
        return None;
    }
    Some((
        left.unwrap_or(DEFAULT_VGSI_AZIMUTH_DEG[0]),
        right.unwrap_or(DEFAULT_VGSI_AZIMUTH_DEG[1]),
    ))
}

fn extract_runway_end_codes(clause: &str) -> Vec<CompactCode> {
    let tokens: Vec<&str> = clause
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '/')
        .filter(|t| !t.is_empty())
        .collect();
    let mut out = Vec::new();
    let mut i = 0_usize;
    while i < tokens.len() {
        if matches!(tokens.get(i).copied(), Some("RWY" | "RY" | "RUNWAY")) {
            let mut j = i.wrapping_add(1);
            while let Some(&tok) = tokens.get(j) {
                if tok == "AND" {
                    j = j.wrapping_add(1);
                    continue;
                }
                let mut matched_any = false;
                for part in tok.split('/') {
                    if is_runway_designator(part)
                        && let Some(code) = CompactCode::parse(part)
                    {
                        out.push(code);
                        matched_any = true;
                    }
                }
                if !matched_any {
                    break;
                }
                j = j.wrapping_add(1);
            }
            i = j;
        } else {
            i = i.wrapping_add(1);
        }
    }
    out
}

fn is_runway_designator(tok: &str) -> bool {
    let bytes = tok.as_bytes();
    let digits = match bytes.split_last() {
        Some((b'L' | b'R' | b'C', head)) => head,
        _ => bytes,
    };
    if !(1..=2).contains(&digits.len()) || !digits.iter().all(u8::is_ascii_digit) {
        return false;
    }
    core::str::from_utf8(digits)
        .ok()
        .and_then(|s| s.parse::<u8>().ok())
        .is_some_and(|n| (1..=36).contains(&n))
}
