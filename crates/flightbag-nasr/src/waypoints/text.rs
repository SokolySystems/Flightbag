//! Field normalisation with the semantics of the Python reference builder: its `str.strip`,
//! `str.upper`, `str.title`, `float` and half-to-even `round`, so both produce the same bytes.

/// `str.strip()`: Unicode whitespace plus the ASCII separators `\x1c..=\x1f`.
pub(super) fn py_strip(raw: &str) -> &str {
    raw.trim_matches(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
}

/// `raw.strip().upper()`.
pub(super) fn upper_stripped(raw: &str) -> String {
    py_strip(raw).to_uppercase()
}

/// `float(raw)`, which ignores surrounding whitespace.
pub(super) fn py_float(raw: &str) -> Option<f64> {
    py_strip(raw).parse::<f64>().ok()
}

/// `int(round(value))`; `None` where Python raises (NaN, infinity).
pub(super) fn round_to_int(value: f64) -> Option<i64> {
    if value.is_finite() {
        Some(value.round_ties_even() as i64)
    } else {
        None
    }
}

/// `str.isalnum()` of a non-empty string.
pub(super) fn is_alnum(value: &str) -> bool {
    !value.is_empty() && value.chars().all(char::is_alphanumeric)
}

/// Strips, replaces every character outside printable ASCII with a space, and keeps the first
/// `max_len` characters.
pub(super) fn ascii_clean(raw: &str, max_len: usize) -> Vec<u8> {
    py_strip(raw)
        .chars()
        .take(max_len)
        .map(|ch| {
            u8::try_from(u32::from(ch))
                .ok()
                .filter(|b| (32..=126).contains(b))
                .unwrap_or(b' ')
        })
        .collect()
}

/// `raw.strip().title()`: a cased character following another cased one is lowercased, any
/// other is titlecased.
pub(super) fn title_case(raw: &str) -> String {
    let stripped = py_strip(raw);
    let mut out = String::with_capacity(stripped.len());
    let mut prev_cased = false;
    for ch in stripped.chars() {
        if prev_cased {
            out.extend(ch.to_lowercase());
        } else if ch == 'ß' {
            out.push_str("Ss");
        } else {
            out.extend(ch.to_uppercase());
        }
        prev_cased = ch.is_lowercase() || ch.is_uppercase();
    }
    out
}

/// NUL-padded identifier of 1 to 7 alphanumeric characters; `None` for anything the reference
/// skips or cannot encode as ASCII.
pub(super) fn encode_ident(upper: &str) -> Option<[u8; 8]> {
    if !is_alnum(upper) || upper.chars().count() > 7 || !upper.is_ascii() {
        return None;
    }
    let mut out = [0_u8; 8];
    for (dst, src) in out.iter_mut().zip(upper.bytes()) {
        *dst = src;
    }
    Some(out)
}

/// NUL-padded two-character state code.
pub(super) fn encode_state(raw: &str) -> [u8; 2] {
    let clean = ascii_clean(&raw.to_uppercase(), 2);
    let mut out = [0_u8; 2];
    for (dst, src) in out.iter_mut().zip(clean) {
        *dst = src;
    }
    out
}

/// Degrees and micro-degrees of a position inside the WGS-84 range.
pub(super) fn parse_lat_lon(lat_raw: &str, lon_raw: &str) -> Option<(f64, f64, i32, i32)> {
    let lat = py_float(lat_raw)?;
    let lon = py_float(lon_raw)?;
    if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
        return None;
    }
    let lat_e6 = i32::try_from(round_to_int(lat * 1_000_000.0)?).ok()?;
    let lon_e6 = i32::try_from(round_to_int(lon * 1_000_000.0)?).ok()?;
    Some((lat, lon, lat_e6, lon_e6))
}
