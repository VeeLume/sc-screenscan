//! What the caller knows about rocks: the numbers the panel should show for
//! a composition, so a misread digit or an ambiguous ore name is caught.

/// A rock as the panel lists it, inert material left out.
#[derive(Debug, Clone, PartialEq)]
pub struct Rock {
    /// The scanner's "MASS".
    pub mass: f32,
    pub entries: Vec<RockEntry>,
}

/// One ore row.
#[derive(Debug, Clone, PartialEq)]
pub struct RockEntry {
    /// The ore's id, as [`Ore::id`](crate::Ore::id) gave it.
    pub element: String,
    /// 0..100.
    pub percent: f32,
    pub quality: Option<u16>,
}

/// What the scanner shows for a rock: resistance in whole percent, floored,
/// and instability. Bare, and under the caller's beam when it has one.
#[derive(Debug, Clone, PartialEq)]
pub struct ScannerValues {
    pub bare_resistance_pct: f32,
    pub bare_instability: f32,
    pub beam_resistance_pct: Option<f32>,
    pub beam_instability: Option<f32>,
}

/// The game's rock maths, supplied by the caller (`sc-screenscan-data` has
/// one on sc-holotable's `mining`).
pub trait RockModel: Send + Sync {
    /// `None` when the rock can't be computed (an unknown ore, more than
    /// 100 %).
    fn scanner_values(&self, rock: &Rock) -> Option<ScannerValues>;
}
