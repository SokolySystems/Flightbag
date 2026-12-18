//! Query model variant expansion for FAA Registry and TCDS designations.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::normalize::{compact_alnum, strip_all_parens};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct QueryVariant {
    pub(crate) compact: String,
    pub(crate) head: String,
    pub(crate) series_prefix: Option<String>,
    pub(crate) penalty: u16,
}

pub(crate) fn build_query_variants(mfr_cores: &[String], mdl_raw: &str) -> Vec<QueryVariant> {
    let mut out = Vec::new();
    let q_compact = compact_alnum(mdl_raw);
    if q_compact.is_empty() {
        return out;
    }
    let q_head = compact_alnum(mdl_raw.split('/').next().unwrap_or(mdl_raw));
    push_variant(&mut out, q_compact, q_head, None, 0);

    let has_core = |name: &str| mfr_cores.iter().any(|c| c == name);
    if has_core("BOEING") {
        expand_boeing_variants(mdl_raw, &mut out);
    }
    if has_core("AIRBUS") || has_core("AIRBUSCANADA") {
        expand_airbus_variants(mdl_raw, &mut out);
    }
    if has_core("AIRBUS")
        || has_core("BOMBARDIER")
        || has_core("CANADAIR")
        || has_core("AIRBUSCANADA")
        || has_core("DEHAVILLAND")
        || has_core("DEHAVILLANDCANADA")
    {
        expand_bombardier_tcds(mdl_raw, &mut out);
    }
    if has_core("GULFSTREAMAEROSPACE") || has_core("GULFSTREAM") || has_core("GULFSTREAMAMERICAN") {
        expand_gulfstream_variants(mdl_raw, &mut out);
    }
    expand_parenthetical_tokens(mdl_raw, &mut out);
    expand_generic_subvariants(mdl_raw, &mut out);
    out
}

fn push_variant(
    out: &mut Vec<QueryVariant>,
    compact: String,
    head: String,
    series_prefix: Option<String>,
    penalty: u16,
) {
    if compact.is_empty() {
        return;
    }
    let eff_head = if head.is_empty() {
        compact.clone()
    } else {
        head
    };
    if out
        .iter()
        .any(|v| v.compact == compact && v.head == eff_head && v.series_prefix == series_prefix)
    {
        return;
    }
    out.push(QueryVariant {
        compact,
        head: eff_head,
        series_prefix,
        penalty,
    });
}

fn expand_boeing_variants(mdl_raw: &str, out: &mut Vec<QueryVariant>) {
    let upper = mdl_raw.trim().to_ascii_uppercase();
    let Some((family, rest)) = upper.split_once('-') else {
        return;
    };
    let fam_bytes = family.as_bytes();
    if fam_bytes.len() != 3
        || fam_bytes.first() != Some(&b'7')
        || !fam_bytes.get(1).is_some_and(|b| matches!(b, b'0'..=b'8'))
        || fam_bytes.get(2) != Some(&b'7')
    {
        return;
    }
    let rest_alnum = compact_alnum(rest);
    let rb = rest_alnum.as_bytes();
    if rb.len() == 3 && rb.first() == Some(&b'F') {
        let code = format!("{family}F");
        push_variant(out, code.clone(), code, None, 2);
        return;
    }
    let Some(series) = rb.first().copied().filter(|b| (b'1'..=b'9').contains(b)) else {
        return;
    };
    if rb.len() < 3 {
        return;
    }
    let series_ch = char::from(series);
    let tail = rest_alnum.get(3..).unwrap_or("");
    if tail.contains("ER") {
        let er = format!("{family}{series_ch}00ER");
        push_variant(out, er.clone(), er, None, 1);
    } else if tail.contains("LR") {
        let lr = format!("{family}{series_ch}00LR");
        push_variant(out, lr.clone(), lr, None, 1);
    }
    let base = format!("{family}{series_ch}00");
    push_variant(out, base.clone(), base, None, 2);
}

fn expand_airbus_variants(mdl_raw: &str, out: &mut Vec<QueryVariant>) {
    let upper = mdl_raw.trim().to_ascii_uppercase();
    let Some((family, rest)) = upper.split_once('-') else {
        return;
    };
    let rest_alnum = compact_alnum(rest);
    let rb = rest_alnum.as_bytes();
    match family {
        "A318" | "A319" | "A320" | "A321" => {
            if rb.len() >= 3
                && rb
                    .get(..3)
                    .is_some_and(|s| s.iter().all(u8::is_ascii_digit))
            {
                let tail = rest_alnum.get(3..).unwrap_or("");
                if tail.starts_with('N') {
                    let neo = format!("{family}NEO");
                    push_variant(out, neo.clone(), neo, None, 2);
                }
                push_variant(out, String::from(family), String::from(family), None, 2);
            }
        }
        "A330" | "A340" | "A350" | "A380" => {
            if rb.len() >= 4
                && rb.get(..2) == Some(b"10")
                && rb
                    .get(2..4)
                    .is_some_and(|s| s.iter().all(u8::is_ascii_digit))
            {
                let code = format!("{family}1000");
                push_variant(out, code.clone(), code, None, 2);
            } else if rb.len() >= 3
                && rb.first().is_some_and(|b| (b'1'..=b'9').contains(b))
                && rb
                    .get(1..3)
                    .is_some_and(|s| s.iter().all(u8::is_ascii_digit))
                && let Some(series) = rb.first().copied()
            {
                let code = format!("{family}{}00", char::from(series));
                push_variant(out, code.clone(), code, None, 2);
            }
        }
        _ => {}
    }
}

fn expand_bombardier_tcds(mdl_raw: &str, out: &mut Vec<QueryVariant>) {
    let key = compact_alnum(mdl_raw);
    let mapped: Option<&str> = match key.as_str() {
        "BD5001A10" => Some("A220100"),
        "BD5001A11" => Some("A220300"),
        "CL6002B19" => Some("CRJ200"),
        "CL6002C10" | "CL6002C11" => Some("CRJ700"),
        "CL6002D15" | "CL6002D24" => Some("CRJ900"),
        "CL6002E25" => Some("CRJ1000"),
        "CL6001A11" | "CL6002A12" | "CL6002B16" => Some("CL600"),
        "BD1001A10" => Some("CHALLENGER300"),
        "BD7001A10" => Some("GLOBAL6000"),
        "BD7001A11" => Some("GLOBAL5000"),
        "BD7002A12" => Some("GLOBAL7500"),
        _ => None,
    };
    if let Some(m) = mapped {
        let code = String::from(m);
        push_variant(out, code.clone(), code, None, 2);
        return;
    }
    if let Some(rest) = key.strip_prefix("DHC8")
        && rest.len() == 3
        && rest.as_bytes().iter().all(u8::is_ascii_digit)
        && let Some(series) = rest.as_bytes().first().copied()
        && (b'1'..=b'4').contains(&series)
    {
        let code = format!("DHC8{}00", char::from(series));
        push_variant(out, code.clone(), code, None, 2);
    }
}

fn expand_gulfstream_variants(mdl_raw: &str, out: &mut Vec<QueryVariant>) {
    let outer_raw = strip_all_parens(mdl_raw);
    let outer_compact = compact_alnum(&outer_raw);
    if let Some(series) = roman_gulfstream_series(&outer_compact) {
        push_variant(out, series.clone(), series.clone(), Some(series.clone()), 4);
        if let Some((_, mkt_raw)) = outer_raw.trim().rsplit_once('-') {
            let mkt = compact_alnum(mkt_raw);
            if mkt.starts_with('G') && mkt.as_bytes().get(1).is_some_and(u8::is_ascii_digit) {
                let outer_only = compact_alnum(
                    outer_raw
                        .trim()
                        .rsplit_once('-')
                        .map_or("", |(head, _)| head),
                );
                let sp = roman_gulfstream_series(&outer_only).or(Some(series.clone()));
                push_variant(out, mkt.clone(), mkt, sp, 3);
            }
        }
    }

    let outer_series = roman_gulfstream_series(&outer_compact);
    for inner in extract_parens(mdl_raw) {
        if inner.len() >= 3 {
            push_variant(out, inner.clone(), inner, outer_series.clone(), 3);
        }
    }
}

fn roman_gulfstream_series(compact: &str) -> Option<String> {
    const TABLE: [(&str, &str); 7] = [
        ("GVIII", "G8"),
        ("GVII", "G7"),
        ("GVI", "G6"),
        ("GIV", "G4"),
        ("GIII", "G3"),
        ("GII", "G2"),
        ("GV", "G5"),
    ];
    for (roman, arabic) in TABLE {
        if let Some(suffix) = compact.strip_prefix(roman) {
            if suffix.is_empty() {
                return Some(String::from(arabic));
            }
            if suffix == "SP" || suffix == "X" {
                return Some(format!("{arabic}{suffix}"));
            }
            if suffix.starts_with('G') && suffix.as_bytes().get(1).is_some_and(u8::is_ascii_digit) {
                return Some(String::from(arabic));
            }
        }
    }
    None
}

fn expand_parenthetical_tokens(mdl_raw: &str, out: &mut Vec<QueryVariant>) {
    let outer = compact_alnum(&strip_all_parens(mdl_raw));
    if !outer.is_empty() && outer != compact_alnum(mdl_raw) {
        push_variant(out, outer.clone(), outer, None, 5);
    }
    for inner in extract_parens(mdl_raw) {
        if inner.len() >= 3 {
            push_variant(out, inner.clone(), inner, None, 6);
        }
    }
}

fn extract_parens(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = raw;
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
                out.push(tok);
            }
        }
        rest = after_open.get(close.saturating_add(1)..).unwrap_or("");
    }
    out
}

fn expand_generic_subvariants(mdl_raw: &str, out: &mut Vec<QueryVariant>) {
    let clean = strip_all_parens(mdl_raw);
    let trimmed = clean.trim();

    if let Some((prefix, suffix)) = trimmed.rsplit_once('-')
        && prefix.contains('-')
        && !suffix.is_empty()
        && suffix.bytes().all(|b| b.is_ascii_digit())
    {
        let c = compact_alnum(prefix);
        if c.len() >= 3 {
            push_variant(out, c.clone(), c, None, 18);
        }
    }

    let words: Vec<&str> = trimmed.split_whitespace().collect();
    if words.len() >= 2
        && let Some(last) = words.last()
        && last.len() <= 4
        && let Some(head_slice) = words.get(..words.len().saturating_sub(1))
    {
        let joined = compact_alnum(&head_slice.concat());
        if joined.len() >= 4 {
            push_variant(out, joined.clone(), joined, None, 18);
        }
    }

    let base_compact = compact_alnum(trimmed);
    if base_compact.len() >= 6
        && let Some((head, tail)) =
            base_compact.split_at_checked(base_compact.len().saturating_sub(2))
        && let [letter, digit] = tail.as_bytes()
        && letter.is_ascii_uppercase()
        && digit.is_ascii_digit()
        && head.bytes().filter(u8::is_ascii_digit).count() >= 2
    {
        let h = String::from(head);
        push_variant(out, h.clone(), h, None, 18);
    }
}
