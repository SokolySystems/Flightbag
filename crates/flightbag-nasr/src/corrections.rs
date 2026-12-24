//! Corrections of published editions.
//!
//! A published edition is addressed by its content and stays as it is while its upstream input
//! does. When what this compiler made of that input is wrong, the edition is replaced under a
//! correction: a number that rises within the cycle, so that every consumer can tell the
//! replacement from the original, and the reason, so that its user learns what was wrong (FAA
//! AC 20-153B, 10.1.4.4 and 10.2.6). [`CORRECTIONS`] is the only way to one.

use serde::{Deserialize, Serialize};

/// What sets a published artifact apart from the one its cycle was first published with.
///
/// Within one authority and cycle the artifact with the highest number is the valid one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Correction {
    /// Counts the corrections of one authority in one cycle, from 1.
    pub number: u32,
    /// What was wrong in the artifact it replaces, for the users of that artifact.
    pub reason: String,
}

/// One row of [`CORRECTIONS`].
#[derive(Clone, Copy, Debug)]
pub struct CorrectedEdition {
    /// Authority slug (`"faa_cifp"`).
    pub authority: &'static str,
    /// Effective date of the corrected cycle (`YYYY-MM-DD`).
    pub effective_date: &'static str,
    /// See [`Correction::number`].
    pub number: u32,
    /// See [`Correction::reason`].
    pub reason: &'static str,
}

/// Editions that had to be corrected after they were published. A further correction of the
/// same cycle raises the number of its row and adds to the reason.
pub const CORRECTIONS: &[CorrectedEdition] = &[CorrectedEdition {
    authority: "faa_cifp",
    effective_date: "2026-12-24",
    number: 1,
    reason: "KBRD: the missed approaches of ILS RWY 34 and LOC RWY 34 led to a beacon BR in Iowa, \
        370 NM away, instead of the airport's own beacon BR.",
}];

/// The correction the edition of `authority` effective on `effective_date` is built with.
pub fn correction_of(authority: &str, effective_date: &str) -> Option<Correction> {
    CORRECTIONS
        .iter()
        .find(|row| row.authority == authority && row.effective_date == effective_date)
        .map(|row| Correction {
            number: row.number,
            reason: row.reason.to_owned(),
        })
}

#[cfg(test)]
mod tests;
