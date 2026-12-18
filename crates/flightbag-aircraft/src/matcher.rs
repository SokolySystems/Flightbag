//! Data-driven manufacturer and model matcher against FAA Order JO 7360.1.

mod normalize;
mod score;
mod variants;

use crate::model::{AircraftTypeDatabase, AircraftTypeMatch};

use normalize::{MfrSelection, collect_direct_brand, collect_mfr_candidates, mfr_match_kind};
use score::{CandidateRank, consider_entry};
use variants::build_query_variants;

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

    if let Some(selection) = collect_mfr_candidates(db, mfr_raw)
        && let Some(hit) = match_with_selection(db, &selection, mdl_raw)
    {
        return Some(hit);
    }

    // Some FAA Registry entries store a legacy designer's surname as Manufacturer
    // and embed the actual brand at the start of Model (e.g. SMITH / AEROSTAR 601P).
    if let Some((first_word, rest)) = split_embedded_brand(mdl_raw)
        && let Some(brand_sel) = collect_direct_brand(db, first_word)
    {
        return match_with_selection(db, &brand_sel, rest);
    }

    None
}

fn match_with_selection<'a>(
    db: &'a AircraftTypeDatabase,
    selection: &MfrSelection<'a>,
    mdl_raw: &str,
) -> Option<AircraftTypeMatch<'a>> {
    let variants = build_query_variants(&selection.cores, mdl_raw);
    if variants.is_empty() {
        return None;
    }

    let mut best: Option<(CandidateRank<'a>, AircraftTypeMatch<'a>)> = None;
    for rec in &db.records {
        for entry in &rec.models {
            let Some(is_direct) = mfr_match_kind(&selection.candidates, &entry.manufacturer_code)
            else {
                continue;
            };
            consider_entry(&mut best, rec, entry, is_direct, &variants);
        }
    }
    best.map(|(_, m)| m)
}

fn split_embedded_brand(mdl_raw: &str) -> Option<(&str, &str)> {
    let trimmed = mdl_raw.trim();
    let (first, rest) = trimmed.split_once(char::is_whitespace)?;
    let rest_trimmed = rest.trim();
    if first.len() >= 4
        && first.bytes().all(|b| b.is_ascii_alphabetic())
        && !rest_trimmed.is_empty()
    {
        Some((first, rest_trimmed))
    } else {
        None
    }
}
