//! The Star Citizen window as frames (Windows Graphics Capture): one frame on
//! demand ([`capture_game`]), or a [`Session`] kept open that hands out the
//! newest frame or a rectangle of it. No reading here.

pub mod window;

pub use window::{CaptureError, Region, Session, capture_game};
