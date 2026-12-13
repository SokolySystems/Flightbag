//! Streaming reader of quoted Latin-1 / UTF-8 CSV tables in NASR `CSV_Data` and OurAirports.

use std::collections::BTreeMap;
use std::io::BufRead;

use super::WaypointsCompileError;

/// One CSV table read row by row, with columns looked up by header name.
pub(crate) struct CsvStream {
    entry_name: String,
    headers: BTreeMap<String, usize>,
    row: Vec<String>,
    buf: Vec<u8>,
}

impl CsvStream {
    /// Reads the header row of `entry_name`.
    pub(crate) fn new<R: BufRead>(
        reader: &mut R,
        entry_name: &str,
    ) -> Result<Self, WaypointsCompileError> {
        let mut stream = Self {
            entry_name: entry_name.to_owned(),
            headers: BTreeMap::new(),
            row: Vec::new(),
            buf: Vec::with_capacity(4096),
        };
        if !stream.next_row(reader)? {
            return Err(WaypointsCompileError::Csv {
                entry: stream.entry_name,
                reason: "empty CSV header".to_owned(),
            });
        }
        let mut header_row = std::mem::take(&mut stream.row);
        if let Some(first_raw) = stream.buf.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
            let trimmed = first_raw.to_vec();
            parse_csv_record_bytes(&trimmed, &mut header_row);
        }
        for (idx, name) in header_row.into_iter().enumerate() {
            let clean = name.trim().trim_start_matches('\u{feff}').to_owned();
            stream.headers.insert(clean, idx);
        }
        Ok(stream)
    }

    /// Optional index of column `name`.
    pub(crate) fn opt_col(&self, name: &str) -> Option<usize> {
        self.headers.get(name).copied()
    }

    /// Index of column `name`.
    pub(crate) fn require_col(&self, name: &str) -> Result<usize, WaypointsCompileError> {
        self.headers
            .get(name)
            .copied()
            .ok_or_else(|| WaypointsCompileError::Csv {
                entry: self.entry_name.clone(),
                reason: format!("missing column '{name}'"),
            })
    }

    /// Indices of several required columns.
    pub(crate) fn require_cols<const N: usize>(
        &self,
        names: [&str; N],
    ) -> Result<[usize; N], WaypointsCompileError> {
        let mut indices = [0_usize; N];
        for (slot, name) in indices.iter_mut().zip(names) {
            *slot = self.require_col(name)?;
        }
        Ok(indices)
    }

    /// Field `idx` of the current row, empty when the row is short.
    pub(crate) fn col(&self, idx: usize) -> &str {
        self.row.get(idx).map(String::as_str).unwrap_or("")
    }

    /// Finite float parsed from field `idx`, or `None` when empty or malformed.
    pub(crate) fn number(&self, idx: usize) -> Option<f64> {
        self.col(idx)
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|value| value.is_finite())
    }

    /// Reads the next row, joining lines while a quoted field is open; `false` at the end.
    pub(crate) fn next_row<R: BufRead>(
        &mut self,
        reader: &mut R,
    ) -> Result<bool, WaypointsCompileError> {
        self.row.clear();
        self.buf.clear();
        let mut in_quotes = false;
        let mut started = false;

        loop {
            let start_pos = self.buf.len();
            let read = reader.read_until(b'\n', &mut self.buf).map_err(|err| {
                WaypointsCompileError::Csv {
                    entry: self.entry_name.clone(),
                    reason: err.to_string(),
                }
            })?;
            if read == 0 {
                if !started {
                    return Ok(false);
                }
                if in_quotes {
                    return Err(WaypointsCompileError::Csv {
                        entry: self.entry_name.clone(),
                        reason: "unclosed quote".to_owned(),
                    });
                }
                break;
            }
            started = true;
            if let Some(chunk) = self.buf.get(start_pos..) {
                for &b in chunk {
                    if b == b'"' {
                        in_quotes = !in_quotes;
                    }
                }
            }
            if !in_quotes {
                break;
            }
        }

        if self.buf.last() == Some(&b'\n') {
            self.buf.pop();
        }
        if self.buf.last() == Some(&b'\r') {
            self.buf.pop();
        }

        parse_csv_record_bytes(&self.buf, &mut self.row);
        Ok(true)
    }
}

fn push_raw_segment(dst: &mut String, segment: &[u8]) {
    if let Ok(text) = std::str::from_utf8(segment) {
        dst.push_str(text);
    } else {
        dst.extend(segment.iter().map(|&b| char::from(b)));
    }
}

/// Splits one record into fields, unquoting `"..."` and `""`, preserving valid
/// UTF-8 (for international datasets) and falling back to Latin-1 byte-for-byte.
pub(crate) fn parse_csv_record_bytes(line: &[u8], fields: &mut Vec<String>) {
    fields.clear();
    let mut cur = Vec::new();
    let mut out = String::new();
    let mut i = 0_usize;
    let mut in_quotes = false;
    let mut field_start = true;

    let flush_field = |raw: &mut Vec<u8>, acc: &mut String| {
        push_raw_segment(acc, raw);
        raw.clear();
        std::mem::take(acc)
    };

    while let Some(&b) = line.get(i) {
        if in_quotes {
            if b == b'"' {
                if line.get(i + 1) == Some(&b'"') {
                    cur.push(b'"');
                    i += 2;
                } else {
                    in_quotes = false;
                    i += 1;
                }
            } else {
                cur.push(b);
                i += 1;
            }
        } else if field_start && b == b'"' {
            in_quotes = true;
            field_start = false;
            i += 1;
        } else if b == b',' {
            let field = flush_field(&mut cur, &mut out);
            fields.push(field);
            field_start = true;
            i += 1;
        } else {
            cur.push(b);
            field_start = false;
            i += 1;
        }
    }
    let field = flush_field(&mut cur, &mut out);
    fields.push(field);
}
