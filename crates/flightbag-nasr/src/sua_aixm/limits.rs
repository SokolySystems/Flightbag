//! AIXM vertical values, unit codes, references and boundary ownership.

use super::*;

#[derive(Default)]
struct Bound {
    value: String,
    unit: String,
    reference: String,
    exclusive: bool,
}

impl Bound {
    fn limit(&self, upper: bool) -> Option<VerticalLimit> {
        let value = self.value.trim().to_ascii_uppercase();
        let unit = self.unit.trim().to_ascii_uppercase();
        let reference = self.reference.trim().to_ascii_uppercase();
        let bound = match value.as_str() {
            "GND" | "SFC" if !upper => VerticalLimit::SURFACE,
            "UNL" | "UNLTD" | "UNLIMITED" if upper => VerticalLimit::unlimited(60_000),
            _ => {
                let feet = value.parse::<i32>().ok()?;
                match (unit.as_str(), reference.as_str()) {
                    // An explicit FL unit is unambiguous even when the reference is missing.
                    ("FL", _) => VerticalLimit::flight_level(u16::try_from(feet).ok()?),
                    ("FT", "STD") if feet % 100 == 0 => {
                        VerticalLimit::flight_level(u16::try_from(feet / 100).ok()?)
                    }
                    ("FT", "SFC" | "AGL") if feet >= 0 => VerticalLimit::agl_ft(feet),
                    ("FT", "MSL" | "AMSL" | "") => VerticalLimit::msl_ft(feet),
                    _ => return None,
                }
            }
        };
        Some(bound.with_exclusive(self.exclusive))
    }

    fn parse(
        &self,
        entry: &str,
        field: &str,
        upper: bool,
    ) -> Result<VerticalLimit, NasrCompileError> {
        self.limit(upper).ok_or_else(|| NasrCompileError::Xml {
            entry: entry.to_owned(),
            reason: format!(
                "invalid {field} {:?} with unit {:?} and reference {:?}",
                self.value, self.unit, self.reference
            ),
        })
    }
}

#[derive(Default)]
pub(super) struct VolumeLimits {
    lower: Bound,
    upper: Bound,
    minimum: Bound,
    maximum: Bound,
}

impl VolumeLimits {
    fn bound(&mut self, name: &str) -> Option<&mut Bound> {
        match name {
            "lowerLimit" => Some(&mut self.lower),
            "upperLimit" => Some(&mut self.upper),
            "minimumLimit" => Some(&mut self.minimum),
            "maximumLimit" => Some(&mut self.maximum),
            _ => None,
        }
    }

    pub(super) fn set_unit(&mut self, name: &str, unit: String) {
        if let Some(b) = self.bound(name) {
            b.unit = unit;
        }
    }

    pub(super) fn read(&mut self, name: &str, text: &str) {
        if let Some(base) = name.strip_suffix("Reference") {
            if let Some(b) = self.bound(base) {
                b.reference = text.to_owned();
            }
        } else if let Some(b) = self.bound(name) {
            b.value = text.to_owned();
        }
    }

    pub(super) fn note(&mut self, property: &str, text: &str) {
        if let Some(b) = self.bound(property) {
            match text {
                "EXCLUSIVE" => b.exclusive = true,
                "INCLUSIVE" => b.exclusive = false,
                _ => {}
            }
        }
    }

    pub(super) fn resolve(
        &self,
        entry: &str,
    ) -> Result<(VerticalLimit, VerticalLimit), NasrCompileError> {
        let mut lower = self.lower.parse(entry, "lowerLimit", false)?;
        let mut upper = self.upper.parse(entry, "upperLimit", true)?;
        for (plane, bound, name) in [
            (&mut lower, &self.minimum, "minimumLimit"),
            (&mut upper, &self.maximum, "maximumLimit"),
        ] {
            if bound.value.is_empty() {
                continue;
            }
            let other = bound.parse(entry, name, false)?;
            if other.datum != AltitudeDatum::Agl {
                return Err(NasrCompileError::Xml {
                    entry: entry.into(),
                    reason: format!("unsupported {name} reference {:?}", other.datum),
                });
            }
            let alternate_floor = name == "minimumLimit"
                && plane.datum == AltitudeDatum::Agl
                && other.value_ft < plane.value_ft;
            if plane.datum != AltitudeDatum::Msl && !alternate_floor {
                return Err(NasrCompileError::Xml {
                    entry: entry.into(),
                    reason: format!("unsupported {name} paired with {:?}", plane.datum),
                });
            }
            plane.minimum_agl_ft = Some(other.value_ft);
        }
        Ok((lower, upper))
    }
}
