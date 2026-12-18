//! Manufacturer normalization and Appendix D alias resolution for FAA JO 7360.1 matching.

use alloc::string::String;
use alloc::vec::Vec;

use crate::model::AircraftTypeDatabase;

pub(crate) struct MfrSelection<'a> {
    pub(crate) candidates: Vec<(&'a str, bool)>,
    pub(crate) cores: Vec<String>,
}

pub(crate) fn collect_mfr_candidates<'a>(
    db: &'a AircraftTypeDatabase,
    mfr_raw: &str,
) -> Option<MfrSelection<'a>> {
    let (q_words, q_compact) = normalize_mfr(mfr_raw);
    if q_compact.is_empty() {
        return None;
    }

    let mut candidates: Vec<(&'a str, bool)> = Vec::new();
    let mut cores: Vec<String> = Vec::new();

    for alias in &db.aliases {
        let (_, code_compact) = normalize_mfr_code(&alias.code);
        let direct = code_matches_query(&code_compact, &q_words, &q_compact)
            || alias.full_names.iter().any(|full| {
                let (fw, fc) = normalize_mfr(full);
                !fc.is_empty() && (fc == q_compact || (!fw.is_empty() && fw == q_words))
            });
        if direct {
            push_unique_core(&mut cores, code_compact);
            push_unique(&mut candidates, alias.code.as_str(), true);
        }
    }

    let direct_snapshot = cores.clone();
    for core in &direct_snapshot {
        expand_successor_group(db, core, &mut candidates, &mut cores);
    }
    if candidates.is_empty() {
        expand_successor_group(db, &q_compact, &mut candidates, &mut cores);
        for word in &q_words {
            expand_successor_group(db, word, &mut candidates, &mut cores);
        }
    }

    if candidates.is_empty() {
        None
    } else {
        Some(MfrSelection { candidates, cores })
    }
}

pub(crate) fn collect_direct_brand<'a>(
    db: &'a AircraftTypeDatabase,
    brand_word: &str,
) -> Option<MfrSelection<'a>> {
    let (q_words, q_compact) = normalize_mfr(brand_word);
    if q_compact.len() < 4 {
        return None;
    }
    let mut candidates: Vec<(&'a str, bool)> = Vec::new();
    let mut cores: Vec<String> = Vec::new();
    for alias in &db.aliases {
        let (_, code_compact) = normalize_mfr_code(&alias.code);
        if code_matches_query(&code_compact, &q_words, &q_compact) {
            push_unique_core(&mut cores, code_compact);
            push_unique(&mut candidates, alias.code.as_str(), true);
        }
    }
    if candidates.is_empty() {
        None
    } else {
        Some(MfrSelection { candidates, cores })
    }
}

fn expand_successor_group<'a>(
    db: &'a AircraftTypeDatabase,
    core: &str,
    candidates: &mut Vec<(&'a str, bool)>,
    cores: &mut Vec<String>,
) {
    let group: &[&str] = match core {
        "TEXTRON" => &[
            "TEXTRON",
            "CESSNA",
            "BEECH",
            "BEECHCRAFT",
            "HAWKERBEECHCRAFT",
        ],
        "BEECH" | "BEECHCRAFT" | "HAWKERBEECHCRAFT" | "RAYTHEON" => {
            &["BEECH", "BEECHCRAFT", "HAWKERBEECHCRAFT", "RAYTHEON"]
        }
        "DAHER" | "SOCATA" | "TBM" => &["DAHER", "SOCATA", "TBM"],
        "AIRBUSCANADA" => &["AIRBUS", "BOMBARDIER"],
        "AIRBUSHELICOPTERS" | "EUROCOPTER" | "AEROSPATIALE" => {
            &["AIRBUSHELICOPTERS", "EUROCOPTER", "AEROSPATIALE"]
        }
        "BOMBARDIER" | "CANADAIR" | "LEARJET" => &["BOMBARDIER", "CANADAIR", "LEARJET"],
        "MCDONNELLDOUGLAS" | "DOUGLAS" => &["MCDONNELLDOUGLAS", "DOUGLAS", "BOEING"],
        "GULFSTREAMAEROSPACE" | "GULFSTREAM" | "GULFSTREAMAMERICAN" => &[
            "GULFSTREAMAEROSPACE",
            "GULFSTREAM",
            "GULFSTREAMAMERICAN",
            "GRUMMAN",
        ],
        "ROBINSONHELICOPTER" => &["ROBINSON"],
        _ => return,
    };
    push_unique_core(cores, String::from(core));
    for alias in &db.aliases {
        let (_, alias_core) = normalize_mfr_code(&alias.code);
        if group.contains(&alias_core.as_str()) {
            push_unique_core(cores, alias_core);
            push_unique(candidates, alias.code.as_str(), false);
        }
    }
}

fn push_unique_core(cores: &mut Vec<String>, core: String) {
    if !core.is_empty() && !cores.iter().any(|c| c == &core) {
        cores.push(core);
    }
}

fn push_unique<'a>(out: &mut Vec<(&'a str, bool)>, code: &'a str, is_direct: bool) {
    for (existing, existing_direct) in out.iter_mut() {
        if *existing == code {
            if is_direct {
                *existing_direct = true;
            }
            return;
        }
    }
    out.push((code, is_direct));
}

pub(crate) fn mfr_match_kind(candidates: &[(&str, bool)], entry_code: &str) -> Option<bool> {
    if entry_code == "(any manufacturer)" {
        return None;
    }
    candidates
        .iter()
        .find(|(code, _)| *code == entry_code)
        .map(|(_, is_direct)| *is_direct)
}

fn code_matches_query(code_compact: &str, q_words: &[String], q_compact: &str) -> bool {
    !code_compact.is_empty()
        && (code_compact == q_compact || q_words.first().is_some_and(|w| w == code_compact))
}

fn normalize_mfr_code(code: &str) -> (Vec<String>, String) {
    normalize_mfr(strip_trailing_paren(code))
}

pub(crate) fn normalize_mfr(raw: &str) -> (Vec<String>, String) {
    let clean = strip_all_parens(raw);
    let mut words = Vec::new();
    let mut cur = String::new();
    for ch in clean.chars() {
        if ch == '\'' || ch == '.' {
            continue;
        }
        if ch.is_ascii_alphanumeric() {
            cur.push(ch.to_ascii_uppercase());
        } else if !cur.is_empty() {
            words.push(core::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        words.push(cur);
    }
    let filtered: Vec<String> = words
        .iter()
        .filter(|w| !is_noise_word(w.as_str()))
        .cloned()
        .collect();
    let chosen = if filtered.is_empty() { words } else { filtered };
    let compact = chosen.concat();
    (chosen, compact)
}

fn is_noise_word(word: &str) -> bool {
    matches!(
        word,
        "INC"
            | "INCORPORATED"
            | "CORP"
            | "CORPORATION"
            | "CO"
            | "COMPANY"
            | "LLC"
            | "LTD"
            | "LIMITED"
            | "GMBH"
            | "SA"
            | "SAS"
            | "LP"
            | "LLP"
            | "AG"
            | "NV"
            | "BV"
            | "AB"
            | "SL"
            | "SRL"
            | "SPA"
            | "AIRCRAFT"
            | "AVIATION"
            | "DESIGN"
            | "INDUSTRIES"
            | "INDUSTRIE"
            | "IND"
            | "DEUTSCHLAND"
            | "EXECUTIVE"
            | "THE"
            | "NEW"
            | "GROUP"
            | "HOLDINGS"
            | "MFG"
            | "MANUFACTURING"
    )
}

fn strip_trailing_paren(raw: &str) -> &str {
    let trimmed = raw.trim();
    if let Some(open) = trimmed.rfind('(')
        && trimmed.ends_with(')')
        && let Some(head) = trimmed.get(..open)
    {
        return head.trim();
    }
    trimmed
}

pub(crate) fn strip_all_parens(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut depth = 0u32;
    for ch in raw.chars() {
        match ch {
            '(' => depth = depth.saturating_add(1),
            ')' => depth = depth.saturating_sub(1),
            _ if depth == 0 => out.push(ch),
            _ => {}
        }
    }
    out
}

pub(crate) fn compact_alnum(raw: &str) -> String {
    raw.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_uppercase())
        .collect()
}
