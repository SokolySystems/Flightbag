//! Streaming reader of the quoted, Latin-1 CSV tables in the NASR `CSV_Data` archive.

use std::collections::BTreeMap;
use std::io::BufRead;

use super::WaypointsCompileError;

/// One CSV table read row by row, with columns looked up by header name.
pub(super) struct CsvStream {
    entry_name: String,
    headers: BTreeMap<String, usize>,
    row: Vec<String>,
    buf: Vec<u8>,
}

impl CsvStream {
    /// Reads the header row of `entry_name`.
    pub(super) fn new<R: BufRead>(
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
        let header_row = std::mem::take(&mut stream.row);
        for (idx, name) in header_row.into_iter().enumerate() {
            let clean = name.trim().trim_start_matches('\u{feff}').to_owned();
            stream.headers.insert(clean, idx);
        }
        Ok(stream)
    }

    /// Index of column `name`.
    pub(super) fn require_col(&self, name: &str) -> Result<usize, WaypointsCompileError> {
        self.headers
            .get(name)
            .copied()
            .ok_or_else(|| WaypointsCompileError::Csv {
                entry: self.entry_name.clone(),
                reason: format!("missing column '{name}'"),
            })
    }

    /// Field `idx` of the current row, empty when the row is short.
    pub(super) fn col(&self, idx: usize) -> &str {
        self.row.get(idx).map(String::as_str).unwrap_or("")
    }

    /// Reads the next row, joining lines while a quoted field is open; `false` at the end.
    pub(super) fn next_row<R: BufRead>(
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

/// Splits one record into fields, unquoting `"..."` and `""`.
pub(super) fn parse_csv_record_bytes(line: &[u8], fields: &mut Vec<String>) {
    fields.clear();
    let mut cur = String::new();
    let mut i = 0_usize;
    let mut in_quotes = false;
    let mut field_start = true;

    while let Some(&b) = line.get(i) {
        if in_quotes {
            if b == b'"' {
                if line.get(i + 1) == Some(&b'"') {
                    cur.push('"');
                    i += 2;
                } else {
                    in_quotes = false;
                    i += 1;
                }
            } else {
                cur.push(char::from(b));
                i += 1;
            }
        } else if field_start && b == b'"' {
            in_quotes = true;
            field_start = false;
            i += 1;
        } else if b == b',' {
            fields.push(std::mem::take(&mut cur));
            field_start = true;
            i += 1;
        } else {
            cur.push(char::from(b));
            field_start = false;
            i += 1;
        }
    }
    fields.push(cur);
}
