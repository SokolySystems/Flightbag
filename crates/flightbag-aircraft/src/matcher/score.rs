//! Candidate ranking and token scoring for FAA JO 7360.1 aircraft model entries.

use alloc::string::String;
use alloc::vec::Vec;

use crate::model::{AircraftModelEntry, AircraftTypeMatch, AircraftTypeRecord};

use super::normalize::{compact_alnum, strip_all_parens};
use super::variants::QueryVariant;

const MIN_MATCH_SCORE: u16 = 60;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct CandidateRank<'a> {
    score: u16,
    token_len: usize,
    is_direct: bool,
    no_paren: bool,
    designator_contains_query: bool,
    is_icao: bool,
    designator: &'a str,
}

struct EntryTokens {
    full: String,
    lead: String,
    parens: Vec<String>,
    tail_num: Option<String>,
    tail_pair: Option<String>,
}

pub(crate) fn consider_entry<'a>(
    best: &mut Option<(CandidateRank<'a>, AircraftTypeMatch<'a>)>,
    rec: &'a AircraftTypeRecord,
    entry: &'a AircraftModelEntry,
    is_direct: bool,
    variants: &[QueryVariant],
) {
    let tokens = extract_entry_tokens(&entry.model);
    let mut top: Option<(u16, usize, bool)> = None;

    for variant in variants {
        let Some((raw_score, tok_len)) = score_variant(variant, &tokens) else {
            continue;
        };
        let final_score = raw_score.saturating_sub(variant.penalty);
        if final_score < MIN_MATCH_SCORE {
            continue;
        }
        let desig_echoes =
            variant.compact.len() >= 3 && rec.designator.contains(variant.compact.as_str());
        let replace = match top {
            None => true,
            Some((s, l, e)) => (final_score, tok_len, e) > (s, l, desig_echoes),
        };
        if replace {
            top = Some((final_score, tok_len, desig_echoes));
        }
    }

    let Some((score, token_len, designator_contains_query)) = top else {
        return;
    };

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

fn extract_entry_tokens(model: &str) -> EntryTokens {
    let full = compact_alnum(model);
    let lead = compact_alnum(model.split_whitespace().next().unwrap_or(""));
    let mut parens = Vec::new();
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
                parens.push(tok);
            }
        }
        rest = after_open.get(close.saturating_add(1)..).unwrap_or("");
    }
    let clean_tail = strip_all_parens(model);
    let words: Vec<&str> = clean_tail.split_whitespace().collect();
    let tail_compact = words.last().map(|w| compact_alnum(w)).unwrap_or_default();
    let tail_num = (!tail_compact.is_empty()
        && tail_compact != lead
        && tail_compact.bytes().filter(u8::is_ascii_digit).count() >= 2)
        .then_some(tail_compact);
    let tail_pair = if words.len() >= 2
        && let Some(pair) = words.get(words.len().saturating_sub(2)..)
    {
        let compacted = compact_alnum(&pair.concat());
        (compacted != full && compacted.bytes().filter(u8::is_ascii_digit).count() >= 2)
            .then_some(compacted)
    } else {
        None
    };

    EntryTokens {
        full,
        lead,
        parens,
        tail_num,
        tail_pair,
    }
}

fn score_variant(variant: &QueryVariant, tokens: &EntryTokens) -> Option<(u16, usize)> {
    let qc = variant.compact.as_str();
    let qh = variant.head.as_str();

    if qc == tokens.full || qc == tokens.lead || tokens.parens.iter().any(|p| p == qc) {
        return Some((100, qc.len()));
    }
    if let Some(hit) = score_tail_match(variant, tokens) {
        return Some(hit);
    }
    if !qh.is_empty()
        && qh != qc
        && (qh == tokens.full || qh == tokens.lead || tokens.parens.iter().any(|p| p == qh))
    {
        return Some((92, qh.len()));
    }
    if let Some(hit) = score_suffix_or_prefix(tokens, qc, qh) {
        return Some(hit);
    }
    score_reverse_single_letter(&tokens.lead, qc, qh)
}

fn score_tail_match(variant: &QueryVariant, tokens: &EntryTokens) -> Option<(u16, usize)> {
    let qc = variant.compact.as_str();
    let exact_tail =
        tokens.tail_num.as_deref() == Some(qc) || tokens.tail_pair.as_deref() == Some(qc);
    let suffix_tail = tokens
        .tail_num
        .as_deref()
        .is_some_and(|t| is_letter_suffix_match(qc, t));

    let base = if exact_tail {
        96u16
    } else if suffix_tail {
        86u16
    } else {
        return None;
    };

    let adjusted = match variant.series_prefix.as_deref() {
        Some(sp) if sp == tokens.lead => base.saturating_add(4).min(100),
        Some(_) => base.saturating_sub(8),
        None => base,
    };
    let len = tokens.tail_num.as_ref().map_or(qc.len(), String::len);
    Some((adjusted, len))
}

fn score_suffix_or_prefix(
    tokens: &EntryTokens,
    q_compact: &str,
    q_head: &str,
) -> Option<(u16, usize)> {
    for q in [q_compact, q_head] {
        if q.is_empty() {
            continue;
        }
        for tok in
            core::iter::once(tokens.lead.as_str()).chain(tokens.parens.iter().map(String::as_str))
        {
            if is_letter_suffix_match(q, tok) {
                return Some((86, tok.len()));
            }
        }
    }
    if let Some(hit) = score_faa_variant_prefix(&tokens.lead, &tokens.parens, q_compact, q_head) {
        return Some(hit);
    }
    if let Some(tail) = tokens.tail_num.as_deref()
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
