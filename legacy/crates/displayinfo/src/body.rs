//! What the reader needs to know about planets and moons.

use serde::{Deserialize, Serialize};

/// A position, metres.
pub type V3 = [f64; 3];

/// A planet or moon: the checksum snaps the printed radius to one, and the
/// location line names them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Body {
    /// The object container's short id (`stanton1a`), as the overlay prints it.
    pub id: String,
    /// Centre in the system frame, metres.
    pub center: V3,
    pub radius_m: f64,
}
