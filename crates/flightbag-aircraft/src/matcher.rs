//! Data-driven manufacturer and model matcher against FAA Order JO 7360.1.

use alloc::string::String;
use alloc::vec::Vec;

use crate::model::{
    AircraftModelEntry, AircraftTypeDatabase, AircraftTypeMatch, AircraftTypeRecord,
};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct CandidateRank<'a> {
    score: u16,
    token_len: usize,
    is_direct: bool,
    no_paren: bool,
    designator_contains_query: bool,
    is_icao: bool,
    designator: &'a str,
}

pub(crate) fn resolve<'a>(
    db: &'a AircraftTypeDatabase,
    manufacturer: Option<&str>,
    model: Option<&str>,
) -> Option<AircraftTypeMatch<'a>> {
    let mfr_raw = manufacturer.unwrap_or("").trim();
    let mdl_raw = model.unwrap_or("").trim();
    if mfr_raw.is_empty() || mdl_raw.is_empty() {
        return None;
    }

    let (mfr_words, mfr_compact) = normalize_mfr(mfr_raw);
    if mfr_compact.is_empty() {
        return None;
    }
    let q_compact = compact_alnum(mdl_raw);
    if q_compact.is_empty() {
        return None;
    }
    let q_head = compact_alnum(mdl_raw.split('/').next().unwrap_or(mdl_raw));

    let candidates = collect_mfr_candidates(db, &mfr_words, &mfr_compact);
    if candidates.is_empty() {
        return None;
    }

    let mut best: Option<(CandidateRank<'a>, AircraftTypeMatch<'a>)> = None;
    for rec in &db.records {
        for entry in &rec.models {
            let Some(is_direct) = mfr_match_kind(&candidates, &entry.manufacturer_code) else {
                continue;
            };
            let Some((score, token_len)) = score_model(&q_compact, &q_head, &entry.model) else {
                continue;
            };
            let desig_echoes = q_compact.len() >= 3 && rec.designator.contains(q_compact.as_str());
            consider_candidate(
                &mut best,
                rec,
                entry,
                score,
                token_len,
                is_direct,
                desig_echoes,
            );
        }
    }
    best.map(|(_, m)| m)
}

fn consider_candidate<'a>(
    best: &mut Option<(CandidateRank<'a>, AircraftTypeMatch<'a>)>,
    rec: &'a AircraftTypeRecord,
    entry: &'a AircraftModelEntry,
    score: u16,
    token_len: usize,
    is_direct: bool,
    designator_contains_query: bool,
) {
    let rank = CandidateRank {
        score,
        token_len,
        is_direct,
        no_paren: !entry.model.contains('('),
        designator_contains_query,
        is_icao: !rec.non_icao,
        designator: rec.designator.as_str(),
    };
    let replace = match best {
        None => true,
        Some((cur, _)) => cmp_rank(rank, *cur) == core::cmp::Ordering::Greater,
    };
    if replace {
        *best = Some((
            rank,
            AircraftTypeMatch {
                record: rec,
                matched_manufacturer: entry.manufacturer_code.as_str(),
                matched_model: entry.model.as_str(),
                score,
            },
        ));
    }
}

fn cmp_rank(a: CandidateRank<'_>, b: CandidateRank<'_>) -> core::cmp::Ordering {
    a.score
        .cmp(&b.score)
        .then(a.token_len.cmp(&b.token_len))
        .then(a.is_direct.cmp(&b.is_direct))
        .then(a.no_paren.cmp(&b.no_paren))
        .then(
            a.designator_contains_query
                .cmp(&b.designator_contains_query),
        )
        .then(a.is_icao.cmp(&b.is_icao))
        // Lower lexicographical designator wins ties.
        .then(b.designator.cmp(a.designator))
}

fn collect_mfr_candidates<'a>(
    db: &'a AircraftTypeDatabase,
    q_words: &[String],
    q_compact: &str,
) -> Vec<(&'a str, bool)> {
    let mut out: Vec<(&'a str, bool)> = Vec::new();
    let mut direct_cores: Vec<String> = Vec::new();

    for alias in &db.aliases {
        let (_, code_compact) = normalize_mfr_code(&alias.code);
        let direct = code_matches_query(&code_compact, q_words, q_compact)
            || alias.full_names.iter().any(|full| {
                let (fw, fc) = normalize_mfr(full);
                !fc.is_empty() && (fc == q_compact || (!fw.is_empty() && fw == q_words))
            });
        if direct {
            direct_cores.push(code_compact);
            push_unique(&mut out, alias.code.as_str(), true);
        }
    }

    for core in &direct_cores {
        expand_successor_group(db, core, &mut out);
    }
    if out.is_empty() {
        for word in q_words {
            expand_successor_group(db, word, &mut out);
        }
    }
    out
}

fn expand_successor_group<'a>(
    db: &'a AircraftTypeDatabase,
    core: &str,
    out: &mut Vec<(&'a str, bool)>,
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
        _ => return,
    };
    for alias in &db.aliases {
        let (_, alias_core) = normalize_mfr_code(&alias.code);
        if group.contains(&alias_core.as_str()) {
            push_unique(out, alias.code.as_str(), false);
        }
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

fn mfr_match_kind(candidates: &[(&str, bool)], entry_code: &str) -> Option<bool> {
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
    let stripped = strip_trailing_paren(code);
    normalize_mfr(stripped)
}

fn normalize_mfr(raw: &str) -> (Vec<String>, String) {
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
            | "AIRCRAFT"
            | "AVIATION"
            | "DESIGN"
            | "INDUSTRIES"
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

fn strip_all_parens(raw: &str) -> String {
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

fn compact_alnum(raw: &str) -> String {
    raw.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

fn extract_entry_tokens(model: &str) -> (String, String, Vec<String>, Option<String>) {
    let full_compact = compact_alnum(model);
    let lead_raw = model.split_whitespace().next().unwrap_or("");
    let lead_token = compact_alnum(lead_raw);
    let mut paren_tokens = Vec::new();
    let mut rest = model;
    while let Some(open) = rest.find('(') {
        let Some(after_open) = rest.get(open.saturating_add(1)..) else {
            break;
        };
        let Some(close) = after_open.find(')') else {
            break;
        };
        if let Some(inner) = after_open.get(..close) {
            let tok = compact_alnum(inner);
            if !tok.is_empty() {
                paren_tokens.push(tok);
            }
        }
        rest = after_open.get(close.saturating_add(1)..).unwrap_or("");
    }
    let clean_tail = strip_all_parens(model);
    let tail_raw = clean_tail.split_whitespace().last().unwrap_or("");
    let tail_compact = compact_alnum(tail_raw);
    let tail_num = (!tail_compact.is_empty()
        && tail_compact != lead_token
        && tail_compact.bytes().filter(u8::is_ascii_digit).count() >= 2)
        .then_some(tail_compact);
    (full_compact, lead_token, paren_tokens, tail_num)
}

fn score_model(q_compact: &str, q_head: &str, entry_model: &str) -> Option<(u16, usize)> {
    let (full, lead, parens, tail_num) = extract_entry_tokens(entry_model);
    if q_compact == full || q_compact == lead || parens.iter().any(|p| p == q_compact) {
        return Some((100, q_compact.len()));
    }
    if !q_head.is_empty()
        && q_head != q_compact
        && (q_head == full || q_head == lead || parens.iter().any(|p| p == q_head))
    {
        return Some((92, q_head.len()));
    }
    if let Some(hit) =
        score_suffix_or_prefix(&lead, &parens, tail_num.as_deref(), q_compact, q_head)
    {
        return Some(hit);
    }
    score_reverse_single_letter(&lead, q_compact, q_head)
}

fn score_suffix_or_prefix(
    lead: &str,
    parens: &[String],
    tail_num: Option<&str>,
    q_compact: &str,
    q_head: &str,
) -> Option<(u16, usize)> {
    for q in [q_compact, q_head] {
        if q.is_empty() {
            continue;
        }
        for tok in core::iter::once(lead).chain(parens.iter().map(String::as_str)) {
            if is_letter_suffix_match(q, tok) {
                return Some((86, tok.len()));
            }
        }
    }
    if let Some(hit) = score_faa_variant_prefix(lead, parens, q_compact, q_head) {
        return Some(hit);
    }
    if let Some(tail) = tail_num
        && let Some(first) = q_compact.as_bytes().first()
        && first.is_ascii_uppercase()
        && q_compact.get(1..) == Some(tail)
    {
        return Some((78, tail.len()));
    }
    None
}

fn is_letter_suffix_match(query: &str, tok: &str) -> bool {
    tok.len() >= 2
        && query.strip_prefix(tok).is_some_and(|suffix| {
            (1..=2).contains(&suffix.len()) && suffix.bytes().all(|b| b.is_ascii_uppercase())
        })
}

fn score_faa_variant_prefix(
    lead: &str,
    parens: &[String],
    q_compact: &str,
    q_head: &str,
) -> Option<(u16, usize)> {
    for q in [q_compact, q_head] {
        let Some(first) = q.as_bytes().first().copied() else {
            continue;
        };
        if !matches!(
            first,
            b'T' | b'U' | b'F' | b'V' | b'A' | b'B' | b'G' | b'P' | b'S' | b'R' | b'N' | b'K'
        ) {
            continue;
        }
        let Some(rest) = q.get(1..) else {
            continue;
        };
        if rest.len() < 2 {
            continue;
        }
        for tok in core::iter::once(lead).chain(parens.iter().map(String::as_str)) {
            if rest == tok || is_letter_suffix_match(rest, tok) {
                return Some((82, tok.len()));
            }
        }
    }
    None
}

fn score_reverse_single_letter(lead: &str, q_compact: &str, q_head: &str) -> Option<(u16, usize)> {
    for q in [q_compact, q_head] {
        if q.len() >= 3
            && let Some(suffix) = lead.strip_prefix(q)
            && suffix.len() == 1
            && suffix.bytes().all(|b| b.is_ascii_uppercase())
        {
            return Some((68, q.len()));
        }
    }
    None
}
