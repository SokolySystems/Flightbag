//! Structured runway lighting, Visual Glideslope Indicator (VGSI), approach
//! lighting system, and airport Pilot-Controlled Lighting (PCL) contracts.

/// Default symmetric VGSI usable horizontal half-sector, degrees (`±10°`).
pub const DEFAULT_VGSI_AZIMUTH_DEG: [u8; 2] = [10, 10];

/// Lateral mounting side of a Visual Glideslope Indicator relative to the
/// landing runway centerline (facing the approach direction).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(u8)]
pub enum VgsiSide {
    /// Mounted on the left side of the landing runway.
    #[default]
    Left = 0,
    /// Mounted on the right side of the landing runway.
    Right = 1,
    /// Mounted symmetrically on both sides of the runway (e.g. `V12`, `V16`).
    Both = 2,
}

impl VgsiSide {
    /// Decodes a wire discriminant (`0..=2`).
    #[must_use]
    pub const fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Left),
            1 => Some(Self::Right),
            2 => Some(Self::Both),
            _ => None,
        }
    }
}

/// Visual Glideslope Indicator (VGSI) hardware installed for a runway end,
/// parsed from FAA NASR `APT_RWY_END.VGSI_CODE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum VgsiSystem {
    /// No VGSI installed.
    #[default]
    None,
    /// 4-box Precision Approach Path Indicator (`P4L`, `P4R`).
    Papi4 {
        /// Side of the runway where the PAPI bar is mounted.
        side: VgsiSide,
    },
    /// 2-box Abbreviated PAPI / FAA 2-light PAPI (`P2L`, `P2R`).
    Apapi2 {
        /// Side of the runway where the APAPI bar is mounted.
        side: VgsiSide,
    },
    /// Visual Approach Slope Indicator (`V2L`/`V2R`/`V4L`/`V4R`/`V6L`/`V6R`/
    /// `V12`/`V16`/`S2L`/`S2R`) with `2` or `3` longitudinal bars.
    Vasi {
        /// Number of longitudinal bars (`2` or `3`).
        bars: u8,
        /// Side(s) of the runway where the VASI bars are mounted.
        side: VgsiSide,
    },
    /// Tri-color visual approach slope indicator (`TRIL`, `TRIR`).
    TriColor {
        /// Side of the runway where the unit is mounted.
        side: VgsiSide,
    },
    /// Pulsating visual approach slope indicator (`PSIL`, `PSIR`).
    Pulsating {
        /// Side of the runway where the unit is mounted.
        side: VgsiSide,
    },
}

impl VgsiSystem {
    /// Whether any VGSI unit is installed.
    #[must_use]
    pub const fn is_present(self) -> bool {
        !matches!(self, Self::None)
    }

    /// Parses an FAA NASR `APT_RWY_END.VGSI_CODE` token.
    #[must_use]
    pub fn from_nasr_code(code: &str) -> Self {
        let trimmed = code.trim();
        if trimmed.is_empty() {
            return Self::None;
        }
        let mut buf = [0_u8; 8];
        let mut len = 0_usize;
        for b in trimmed.bytes() {
            if b.is_ascii_alphanumeric() {
                if let Some(dst) = buf.get_mut(len) {
                    *dst = b.to_ascii_uppercase();
                    len = len.wrapping_add(1);
                } else {
                    break;
                }
            }
        }
        let norm = buf
            .get(..len)
            .and_then(|s| core::str::from_utf8(s).ok())
            .unwrap_or("");
        match norm {
            "P4L" => Self::Papi4 {
                side: VgsiSide::Left,
            },
            "P4R" => Self::Papi4 {
                side: VgsiSide::Right,
            },
            "P2L" => Self::Apapi2 {
                side: VgsiSide::Left,
            },
            "P2R" => Self::Apapi2 {
                side: VgsiSide::Right,
            },
            "V2L" | "V4L" | "S2L" => Self::Vasi {
                bars: 2,
                side: VgsiSide::Left,
            },
            "V2R" | "V4R" | "S2R" => Self::Vasi {
                bars: 2,
                side: VgsiSide::Right,
            },
            "V12" => Self::Vasi {
                bars: 2,
                side: VgsiSide::Both,
            },
            "V6L" => Self::Vasi {
                bars: 3,
                side: VgsiSide::Left,
            },
            "V6R" => Self::Vasi {
                bars: 3,
                side: VgsiSide::Right,
            },
            "V16" => Self::Vasi {
                bars: 3,
                side: VgsiSide::Both,
            },
            "TRIL" => Self::TriColor {
                side: VgsiSide::Left,
            },
            "TRIR" => Self::TriColor {
                side: VgsiSide::Right,
            },
            "PSIL" => Self::Pulsating {
                side: VgsiSide::Left,
            },
            "PSIR" => Self::Pulsating {
                side: VgsiSide::Right,
            },
            _ => Self::None,
        }
    }

    /// Encodes the VGSI variant into a single compact wire byte.
    #[must_use]
    pub const fn to_u8(self) -> u8 {
        match self {
            Self::None => 0,
            Self::Papi4 { side } => 1 + side as u8,
            Self::Apapi2 { side } => 4 + side as u8,
            Self::Vasi { bars: 3, side } => 10 + side as u8,
            Self::Vasi { side, .. } => 7 + side as u8,
            Self::TriColor { side } => 13 + side as u8,
            Self::Pulsating { side } => 16 + side as u8,
        }
    }

    /// Decodes a compact wire byte produced by [`Self::to_u8`].
    #[must_use]
    pub const fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::None),
            1..=3 => match VgsiSide::from_u8(value - 1) {
                Some(side) => Some(Self::Papi4 { side }),
                None => None,
            },
            4..=6 => match VgsiSide::from_u8(value - 4) {
                Some(side) => Some(Self::Apapi2 { side }),
                None => None,
            },
            7..=9 => match VgsiSide::from_u8(value - 7) {
                Some(side) => Some(Self::Vasi { bars: 2, side }),
                None => None,
            },
            10..=12 => match VgsiSide::from_u8(value - 10) {
                Some(side) => Some(Self::Vasi { bars: 3, side }),
                None => None,
            },
            13..=15 => match VgsiSide::from_u8(value - 13) {
                Some(side) => Some(Self::TriColor { side }),
                None => None,
            },
            16..=18 => match VgsiSide::from_u8(value - 16) {
                Some(side) => Some(Self::Pulsating { side }),
                None => None,
            },
            _ => None,
        }
    }
}

/// Approach Lighting System (ALS) installed for a runway end,
/// parsed from FAA NASR `APT_RWY_END.APCH_LGT_SYSTEM_CODE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(u8)]
pub enum ApproachLightSystem {
    /// No approach lighting system installed.
    #[default]
    None = 0,
    /// High-intensity 2,400 ft CAT II/III approach lighting with sequenced flashers & red side bars.
    Alsf2 = 1,
    /// High-intensity 2,400 ft CAT I approach lighting with sequenced flashers & red terminating bar.
    Alsf1 = 2,
    /// Medium-intensity 1,400 ft approach lighting + 1,000 ft RAIL sequenced flashers.
    Malsr = 3,
    /// Medium-intensity 1,400 ft approach lighting with sequenced flashers.
    Malsf = 4,
    /// Medium-intensity 1,400 ft approach lighting without flashers.
    Mals = 5,
    /// Simplified short approach lighting (1,400 ft) + 1,000 ft RAIL sequenced flashers.
    Ssalr = 6,
    /// Simplified short approach lighting with sequenced flashers.
    Ssalf = 7,
    /// Simplified short approach lighting without flashers.
    Ssals = 8,
    /// Omnidirectional Approach Lighting System (5 centerline + 2 threshold strobes).
    Odals = 9,
    /// Short Approach Lighting System (1,500 ft steady).
    Sals = 10,
    /// Short Approach Lighting System with sequenced flashers.
    Salsf = 11,
    /// Other published non-empty approach lighting system (e.g. `AFOVRN`, `ALSAF`, `LDIN`).
    Other = 12,
}

impl ApproachLightSystem {
    const ALL: [Self; 13] = [
        Self::None,
        Self::Alsf2,
        Self::Alsf1,
        Self::Malsr,
        Self::Malsf,
        Self::Mals,
        Self::Ssalr,
        Self::Ssalf,
        Self::Ssals,
        Self::Odals,
        Self::Sals,
        Self::Salsf,
        Self::Other,
    ];

    /// Whether an approach lighting system is installed.
    #[must_use]
    pub const fn is_present(self) -> bool {
        !matches!(self, Self::None)
    }

    /// Whether this approach lighting system includes sequenced flashing strobes ("rabbit" / RAIL / ODALS).
    #[must_use]
    pub const fn has_sequenced_flashers(self) -> bool {
        matches!(
            self,
            Self::Alsf2
                | Self::Alsf1
                | Self::Malsr
                | Self::Malsf
                | Self::Ssalr
                | Self::Ssalf
                | Self::Odals
                | Self::Salsf
        )
    }

    /// Parses an FAA NASR `APT_RWY_END.APCH_LGT_SYSTEM_CODE` token.
    #[must_use]
    pub fn from_nasr_code(code: &str) -> Self {
        let trimmed = code.trim();
        if trimmed.is_empty() {
            return Self::None;
        }
        let mut buf = [0_u8; 16];
        let mut len = 0_usize;
        for b in trimmed.bytes() {
            if b.is_ascii_alphanumeric() {
                if let Some(dst) = buf.get_mut(len) {
                    *dst = b.to_ascii_uppercase();
                    len = len.wrapping_add(1);
                } else {
                    break;
                }
            }
        }
        let norm = buf
            .get(..len)
            .and_then(|s| core::str::from_utf8(s).ok())
            .unwrap_or("");
        match norm {
            "" | "N" | "NONE" | "NSTD" => Self::None,
            "ALSF2" => Self::Alsf2,
            "ALSF1" => Self::Alsf1,
            "MALSR" => Self::Malsr,
            "MALSF" => Self::Malsf,
            "MALS" => Self::Mals,
            "SSALR" => Self::Ssalr,
            "SSALF" => Self::Ssalf,
            "SSALS" => Self::Ssals,
            "ODALS" => Self::Odals,
            "SALS" => Self::Sals,
            "SALSF" => Self::Salsf,
            _ => Self::Other,
        }
    }

    /// Decodes a wire discriminant (`0..=12`).
    #[must_use]
    pub fn from_u8(value: u8) -> Option<Self> {
        Self::ALL.into_iter().find(|als| *als as u8 == value)
    }
}

/// Runway edge lighting intensity rating, parsed from FAA NASR `APT_RWY.RWY_LGT_CODE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(u8)]
pub enum RunwayEdgeLightIntensity {
    /// Unlighted runway.
    #[default]
    None = 0,
    /// Low-Intensity Runway Lights (`LIRL` / `"LOW"`).
    Low = 1,
    /// Medium-Intensity Runway Lights (`MIRL` / `"MED"`).
    Medium = 2,
    /// High-Intensity Runway Lights (`HIRL` / `"HIGH"`).
    High = 3,
    /// Non-standard runway edge lighting (`"NSTD"`).
    NonStandard = 4,
}

impl RunwayEdgeLightIntensity {
    const ALL: [Self; 5] = [
        Self::None,
        Self::Low,
        Self::Medium,
        Self::High,
        Self::NonStandard,
    ];

    /// Whether edge lighting is installed on this runway.
    #[must_use]
    pub const fn is_lighted(self) -> bool {
        !matches!(self, Self::None)
    }

    /// Parses an FAA NASR `APT_RWY.RWY_LGT_CODE` token.
    #[must_use]
    pub fn from_nasr_code(code: &str) -> Self {
        let trimmed = code.trim();
        if trimmed.is_empty() {
            return Self::None;
        }
        let mut buf = [0_u8; 12];
        let mut len = 0_usize;
        for b in trimmed.bytes() {
            if b.is_ascii_alphanumeric() {
                if let Some(dst) = buf.get_mut(len) {
                    *dst = b.to_ascii_uppercase();
                    len = len.wrapping_add(1);
                } else {
                    break;
                }
            }
        }
        let norm = buf
            .get(..len)
            .and_then(|s| core::str::from_utf8(s).ok())
            .unwrap_or("");
        match norm {
            "HIGH" | "HIRL" => Self::High,
            "MED" | "MEDIUM" | "MIRL" => Self::Medium,
            "LOW" | "LIRL" => Self::Low,
            "NSTD" | "NONSTD" => Self::NonStandard,
            _ => Self::None,
        }
    }

    /// Decodes a wire discriminant (`0..=4`).
    #[must_use]
    pub fn from_u8(value: u8) -> Option<Self> {
        Self::ALL.into_iter().find(|k| *k as u8 == value)
    }
}

/// Published airport lighting operating schedule (`APT_BASE.LGT_SKED`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(u8)]
pub enum LightingSchedule {
    /// No schedule published (e.g. non-NASR baseline).
    #[default]
    Unknown = 0,
    /// Sunset to sunrise (`DUSK-DAWN`, `SS-SR`).
    DuskToDawn = 1,
    /// Continuous 24-hour operation (`CONT`).
    Continuous = 2,
    /// Scheduled or pilot-controlled per remarks (`SEE RMK`).
    SeeRemarks = 3,
    /// Explicitly unlighted (`NONE`).
    None = 4,
}

impl LightingSchedule {
    const ALL: [Self; 5] = [
        Self::Unknown,
        Self::DuskToDawn,
        Self::Continuous,
        Self::SeeRemarks,
        Self::None,
    ];

    /// Parses an FAA NASR `APT_BASE.LGT_SKED` value.
    #[must_use]
    pub fn from_nasr_code(code: &str) -> Self {
        let trimmed = code.trim();
        if trimmed.is_empty() {
            return Self::Unknown;
        }
        let mut buf = [0_u8; 24];
        let mut len = 0_usize;
        for b in trimmed.bytes() {
            if let Some(dst) = buf.get_mut(len) {
                *dst = b.to_ascii_uppercase();
                len = len.wrapping_add(1);
            } else {
                break;
            }
        }
        let upper = buf
            .get(..len)
            .and_then(|s| core::str::from_utf8(s).ok())
            .unwrap_or("");
        if upper.contains("RMK") || upper.contains("PCL") {
            Self::SeeRemarks
        } else if upper.contains("DUSK") || upper.contains("SS-SR") || upper.contains("SR-SS") {
            Self::DuskToDawn
        } else if upper.contains("CONT") || upper.contains("24") {
            Self::Continuous
        } else if upper == "NONE" || upper == "N" {
            Self::None
        } else {
            Self::Unknown
        }
    }

    /// Decodes a wire discriminant (`0..=4`).
    #[must_use]
    pub fn from_u8(value: u8) -> Option<Self> {
        Self::ALL.into_iter().find(|s| *s as u8 == value)
    }
}

/// Bitmask identifying independently controllable airfield lighting groups.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct LightGroupMask(pub u8);

impl LightGroupMask {
    /// Empty mask (no light groups).
    pub const NONE: Self = Self(0);
    /// Runway edge, threshold, and runway end lights (`HIRL`/`MIRL`/`LIRL`).
    pub const EDGE: Self = Self(1 << 0);
    /// Approach lighting system (`ALSF`/`MALSR`/`MALS`/`ODALS`/etc.).
    pub const APPROACH: Self = Self(1 << 1);
    /// Runway End Identifier Lights (`REIL`).
    pub const REIL: Self = Self(1 << 2);
    /// Visual Glideslope Indicator (`PAPI`/`APAPI`/`VASI`/etc.).
    pub const VGSI: Self = Self(1 << 3);
    /// Runway Centerline Lights (`RCLL`).
    pub const CENTERLINE: Self = Self(1 << 4);
    /// Touchdown Zone Lights (`TDZL`).
    pub const TDZ: Self = Self(1 << 5);
    /// All six lighting groups.
    pub const ALL: Self = Self(0b0011_1111);

    /// Returns `true` when every bit in `other` is set in `self`.
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    /// Returns `true` when no lighting group bit is set.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Bitwise union of two masks.
    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Removes bits in `other` from `self`.
    #[must_use]
    pub const fn difference(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }
}

/// Airport-wide lighting schedule and Pilot-Controlled Lighting (PCL) rules,
/// compiled from `APT_BASE.LGT_SKED` and `APT_RMK.csv`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct AirportLightingPolicy {
    /// Base lighting schedule from `APT_BASE.LGT_SKED`.
    pub schedule: LightingSchedule,
    /// VHF frequency in kilohertz that triggers PCL (e.g. `122_700`, `118_325`),
    /// or `None` when the airport has no published PCL.
    pub pcl_freq_khz: Option<u32>,
    /// Lighting groups controlled by PCL mic clicks (FAA AIM 2-1-8).
    pub pcl_groups: LightGroupMask,
    /// Lighting groups explicitly operating continuously (`OPR CONSLY`).
    pub continuous_groups: LightGroupMask,
}
