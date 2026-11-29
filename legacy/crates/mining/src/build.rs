//! The fallback for the reader's data, `scan.bin`: the panel's digits
//! rendered in the game's HUD font (Blender Pro Bold, from the install's
//! `fonts_en.gfx`) instead of learned from labelled captures. The learned
//! data ships (decision 01a21229); this is for when CIG changes the HUD
//! before new captures are labelled. Measured 2026-11-25: rendered mean
//! templates (kind 2) read as well as learned ones, rendered exemplars
//! (kind 3) cost row % 92 -> 78 (the HUD's bloom closes the holes of
//! 0/6/8/9), and the labels (anchors) aren't rendered yet.
//!
//! The digits' look (em size, width stretch, glow blur, the ink ramp) was
//! fitted to the glyphs learned on the 2026-10-17 captures
//! (`examples/scanbin_fit`). The cells they sit in are the HUD's layout at
//! the reference scale (2560x1440), measured the same way: a digit centred
//! in 12x15 with its foot on the bottom row, '%' in 15x15, '.' in 4x15.

use sc_screenscan_font::Font;
use sc_screenscan_vision::Gray;

use super::data::MAGIC;

/// The panel's digits' face among the game's HUD fonts.
pub const DIGIT_FONT: &str = "Blender Pro Bold";

/// How the panel draws its digits.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Look {
    /// Em size, reference px.
    pub px: f32,
    pub stretch: f32,
    /// The glow, px.
    pub blur: f32,
    /// The reader's ink is a ramp over the brightest channel: rendered
    /// coverage ramped over (lo, hi) stands in for it; `None` keeps the
    /// coverage as it is.
    pub ink: Option<(f32, f32)>,
}

pub const LOOK: Look = Look {
    px: 19.0,
    stretch: 1.1,
    blur: 0.7,
    ink: None,
};

/// The cell each char sits in: (width, height).
fn cell(ch: char) -> (usize, usize) {
    match ch {
        '%' => (15, 15),
        '.' => (4, 15),
        _ => (12, 15),
    }
}

/// `g` placed in `ch`'s cell, centred with its foot on the bottom row,
/// moved by (`dx`, `dy`) px (subpixel: bilinear). `g` carries `pad` px of
/// padding on every side.
fn in_cell(g: &Gray, pad: usize, ch: char, dx: f32, dy: f32) -> Gray {
    let (w, h) = cell(ch);
    let ox = (w as f32 - g.w as f32) / 2.0 + dx;
    let oy = (h as f32 - g.h as f32) + pad as f32 + dy;
    let mut out = Gray::new(w, h);
    for y in 0..h {
        for x in 0..w {
            out.v[y * w + x] = g.at(x as f32 - ox, y as f32 - oy);
        }
    }
    out
}

const PAD: usize = 3;

/// `ch` as the panel draws it, in its cell.
pub fn glyph(font: &Font, ch: char, look: Look, dx: f32, dy: f32) -> Gray {
    let mut g = font
        .render(&ch.to_string(), look.px, look.stretch)
        .padded(PAD);
    if look.blur > 0.0 {
        g = g.blur(look.blur);
    }
    let mut c = in_cell(&g, PAD, ch, dx, dy);
    if let Some((lo, hi)) = look.ink {
        c = c.ramp(lo, hi);
    }
    c
}

/// `text` rendered in `font` with `track` reference px between letters
/// (the HUD letter-spaces its labels).
pub fn tracked(font: &Font, text: &str, px: f32, stretch: f32, track: f32) -> Gray {
    let mut f = font.clone();
    let units = track / px * 20480.0 / stretch;
    for g in f.glyphs.values_mut() {
        g.advance += units;
    }
    f.render(text, px, stretch)
}

/// One scan.bin record.
pub(crate) fn record(kind: u8, key: u8, feature: u8, g: &Gray) -> Vec<u8> {
    let mut r = vec![kind, key, feature];
    r.extend((g.w as u16).to_le_bytes());
    r.extend((g.h as u16).to_le_bytes());
    r.extend(
        g.v.iter()
            .map(|&v| (v.clamp(0.0, 1.0) * 255.0).round() as u8),
    );
    r
}

/// The mean templates: one per char, at the look.
pub fn templates(font: &Font, look: Look) -> Vec<(char, Gray)> {
    "%.0123456789"
        .chars()
        .map(|ch| (ch, glyph(font, ch, look, 0.0, 0.0)))
        .collect()
}

/// The digit examples: each digit at a few sizes and subpixel offsets, as
/// the HUD draws it at slightly different positions and scales.
pub fn exemplars(font: &Font, look: Look) -> Vec<(char, Gray)> {
    let mut out = Vec::new();
    for ch in "0123456789".chars() {
        for (dp, ds) in [(0.0, 0.0), (-0.5, -0.05), (0.5, 0.05)] {
            let l = Look {
                px: look.px + dp,
                stretch: look.stretch + ds,
                ..look
            };
            for dx in [-0.5, -0.25, 0.0, 0.25, 0.5] {
                for dy in [-0.5, 0.0, 0.5] {
                    out.push((ch, glyph(font, ch, l, dx, dy)));
                }
            }
        }
    }
    out
}

/// A whole scan.bin: the digits rendered from `font` at `look`, the
/// anchors as given (records of kind 1).
pub fn scan_bin(font: &Font, look: Look, anchors: &[u8]) -> Vec<u8> {
    let mut bin = MAGIC.to_vec();
    bin.extend_from_slice(anchors);
    for (ch, g) in templates(font, look) {
        bin.extend(record(2, ch as u8, 0, &g));
    }
    for (ch, g) in exemplars(font, look) {
        bin.extend(record(3, ch as u8, 0, &g));
    }
    bin
}
