//! Reads Star Citizen's screen, in three layers:
//!
//! 1. **Locate** ([`locate`]): where each HUD element is on screen, from the
//!    game's own data through sc-holotable (layouts, the HUD projector's
//!    placement, the view), not learned from captures.
//! 2. **Read**: the plain values an element shows (not yet).
//! 3. **Cross-check** ([`check`]): values against the game's maths, against
//!    each other over many frames, or against the caller's data.
//!
//! [`session`] joins read and cross-check into one pipeline, frame in,
//! settled rock out.
//!
//! sc-holotable's types stay inside: what this crate hands out is its own.

pub mod check;
pub mod locate;
pub mod read;
pub mod session;
pub mod spec;

pub use locate::{
    Body, Card, EYE_CORRECTIONS, Element, EyeFrom, Hud, Located, OnScreen, Place, Player,
    ScreenRect, Seat, SeatEye, SeatFov, View, eye_correction,
};
pub use spec::{
    Bound, Case, Color, ColorSwitch, Curve, CurveAxis, ElementId, HAlign, Mining, NumberFormat,
    Repeat, TextStyle, VAlign, Value,
};

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// Reading the install or its data failed.
    #[error("game data: {0}")]
    GameData(String),
    /// The ship isn't in this build, or has no HUD card.
    #[error("{0}")]
    NoHud(String),
}
