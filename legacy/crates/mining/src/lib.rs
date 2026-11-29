//! Reads the ship mining HUD from a captured frame:
//!
//! - the SCAN RESULTS panel ([`read_scan`]): mass, resistance, instability,
//!   difficulty and the composition rows;
//! - the CHARGE LEVEL arc beside it ([`Arc`]): where it is and how full;
//! - the laser throttle under the arc ([`ThrottleReader`]).
//!
//! What a rock should show is the caller's knowledge ([`RockModel`]), and so
//! are the names the game can show ([`Vocabulary`]): this crate holds no game
//! data besides its learned templates (`data/scan.bin`).
//!
//! These are the single-frame readers. Following the HUD over time is
//! `sc-screenscan`'s session.

mod arc;
pub mod build;
mod check;
mod data;
mod digits;
mod locate;
mod model;
mod names;
mod scan;
mod throttle;

pub use arc::{Arc, Charge};
pub use build::{DIGIT_FONT, LOOK as DIGIT_LOOK, Look as DigitLook, scan_bin};
pub use check::Basis;
pub use data::{load as load_scan_data, loaded as scan_data_loaded};
pub use model::{Rock, RockEntry, RockModel, ScannerValues};
pub use names::{NAME_FONT, NameKind, NameSet, Ore, Vocabulary};
pub use scan::{
    PanelSpot, Phases, ScanReading, ScanRow, Search, locate_panel, panel_crop, probe_bands,
    probe_name_bands, read_scan, read_scan_in, read_scan_timed,
};
pub use throttle::{
    Look as ThrottleLook, REF_PX as THROTTLE_REF_PX, Throttle, ThrottleReader, readout_font,
};
