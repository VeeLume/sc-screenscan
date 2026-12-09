//! Layer 2: the plain values an element shows, read from a frame.
//!
//! The foundations every reader sits on, with no knowledge of what is read
//! (mining, navigation) or of who asks:
//!
//! - [`image`]: a view over a captured frame, patches resampled upright at
//!   an element's own scale, the ink and shadow feature maps, NCC.
//! - [`font`]: the game's HUD faces from the user's install, rendered.
//! - [`glyph`]: a line of text read from a band by a grammar, glyph
//!   templates rendered from the font and placed by dynamic programming.
//! - [`words`]: a band matched against a closed list of strings.
//!
//! An element's rect comes from the locate layer; its font, size, spacing
//! and number format are plain arguments here.

pub mod font;
pub mod glyph;
pub mod image;
pub mod words;
