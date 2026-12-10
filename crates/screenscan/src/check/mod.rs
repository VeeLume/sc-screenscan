//! Layer 3: what a reading's values say about each other.
//!
//! The read layer hands out best-effort values; a single frame cannot tell
//! a 2800 from a 2000 on bright rock. Three things can, and they live here
//! because they need more than one element, more than one frame, or data
//! only the consumer has:
//!
//! 1. [`panel`]: one scan reading against the scan panel's own rules (the
//!    rows add up, the ranges, the inert row). A verdict per field, and a
//!    repair *proposed* where a rule pins one digit.
//! 2. [`consensus`]: the same rock read many times. Decides when the panel
//!    shows another rock, and votes each value digit by digit.
//! 3. [`model`]: a hook for the consumer's model of the rock (what
//!    resistance and instability its mass and composition give).
//!
//! Inputs are this module's own plain structs ([`Scan`], [`Row`],
//! [`Read`]): a reader converts into them, and nothing here knows a reader,
//! an image or an ore list. Fixed-point throughout, so sums are exact:
//! percents, instability and volume are in hundredths (3.37 % is 337).
//!
//! Nothing here changes a value. A check confirms, contradicts or leaves
//! untested; a repair is a [`Proposal`] the consumer may take.

pub mod consensus;
mod digits;
pub mod model;
pub mod panel;

pub use consensus::{Change, Config, Event, RockView, RowView, Settled, Step, Tracker, Value};
pub use model::{Agreement, Model, ModelRow, ModelVerdict, Prediction, Refusal, Span, check_model};
pub use panel::{Finding, PanelState, ScanVerdict, check_scan, panel_state, sum_window};

use serde::{Deserialize, Serialize};

/// One value as the read layer gave it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Read<T> {
    pub value: T,
    /// The weakest glyph's match score, 0..1. Carried for the consumer;
    /// the checks weigh by `margin`.
    pub score: f32,
    /// How clear the least clear glyph was of its look-alike, 0..1.
    pub margin: f32,
    /// The reader's own call that the value needs no second look.
    pub sure: bool,
}

impl<T> Read<T> {
    /// A value read with nothing in doubt.
    pub fn sure(value: T) -> Self {
        Self {
            value,
            score: 1.0,
            margin: 1.0,
            sure: true,
        }
    }

    /// A value the reader doubts, with the margin it had.
    pub fn unsure(value: T, margin: f32) -> Self {
        Self {
            value,
            score: margin,
            margin,
            sure: false,
        }
    }

    /// What one read counts for in a vote: its margin as a share of
    /// [`FULL_MARGIN`], halved when the reader itself doubts it. Never
    /// nothing: a doubted read still says more than no read.
    ///
    /// The score is not asked. On the labelled recording it tells right
    /// from wrong only where the digit count is wrong as well (28001 for
    /// 2800 at 0.54), which the vote keeps apart anyway; the misreads that
    /// matter (2000, 2808, 2900 for 2800) score 0.76 to 0.92, like right
    /// reads.
    pub fn weight(&self) -> f32 {
        let m = if self.margin.is_finite() {
            self.margin / FULL_MARGIN
        } else {
            0.0
        };
        m.clamp(0.1, 1.0) * if self.sure { 1.0 } else { 0.5 }
    }
}

/// The margin a read counts in full from. A reader's margin is a share of
/// the most two shapes allow and real text never reaches that: on the
/// 2026-12-09 recording the right reads of a number have a median margin
/// of 0.44 to 0.64 by field (their best tenth 0.57 to 0.70), the wrong
/// ones mostly under 0.25. So half is a clear read, and the thresholds of
/// [`consensus::Config`] count in clear reads.
pub const FULL_MARGIN: f32 = 0.5;

/// One composition row.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Row {
    /// The row's text as shown; this crate compares names, it knows none.
    pub name: Option<Read<String>>,
    /// Share of the rock, in hundredths of a percent (0..=10000).
    pub percent: Option<Read<u32>>,
    /// 0..=1000.
    pub quality: Option<Read<u32>>,
    /// The reader's call that this is the "INERT MATERIALS" row.
    pub inert: bool,
}

/// One reading of the scan panel. `None` is "not read".
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Scan {
    /// Tonnes.
    pub mass: Option<Read<u32>>,
    /// Whole percent, 0..=100.
    pub resistance: Option<Read<u32>>,
    /// Hundredths.
    pub instability: Option<Read<u32>>,
    /// The composition header's volume, hundredths of an SCU.
    pub volume: Option<Read<u32>>,
    /// The difficulty word; absent while a scan fills in.
    pub difficulty: Option<Read<String>>,
    pub rows: Vec<Row>,
}

/// A value on the panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Field {
    Mass,
    Resistance,
    Instability,
    Volume,
    RowName(usize),
    RowPercent(usize),
    RowQuality(usize),
}

/// What the rules say about a field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mark {
    /// A rule holds that would fail on a misread.
    Confirmed,
    /// A rule fails: this field, or one it is tied to, is wrong.
    Contradicted,
    /// No rule reaches it.
    Untested,
}

/// Which rule spoke.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Rule {
    /// The rows' percents add up to 100.00 less what truncation hides.
    RowSum,
    /// Resistance 0..=100, quality 0..=1000, a percent at most 100.00.
    Range,
    /// The inert row has quality 0.
    InertRow,
    /// The consumer's model.
    Model,
}

/// A repair a rule pins to one value. Offered, never applied here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Proposal {
    pub field: Field,
    pub from: u32,
    pub to: u32,
    pub rule: Rule,
}

/// A shown figure with two decimals as hundredths (4.68 is 468).
pub fn hundredths(v: f32) -> u32 {
    (v.max(0.0) * 100.0).round() as u32
}
