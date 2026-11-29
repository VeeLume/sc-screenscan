//! The laser throttle readout ("NN%" over "LASER", under the charge arc).
//!
//! Its digits are the game's Audimat Mono, read from the user's own
//! `fonts_en.gfx` (as the scan panel's names are), rendered for every value
//! "0%".."100%". A reading finds the "%" in the readout's box, then scores
//! every value lined up on that "%" (all templates padded to one size,
//! right- and bottom-aligned, so a missing or extra digit shows as
//! unmatched ink). Ported from the 2026-10-17 prototype (tools/hud-ocr
//! series2.py), whose throttle series are the reference.

use sc_screenscan_font::Font;
use sc_screenscan_vision::{Frame, Rect};
use sc_screenscan_vision::{Gray, Scorer, Template};

/// The readout's em size at the reference arc (557 px tall, 2560x1440),
/// the glow its text is drawn with and how much wider than the font it
/// reads: calibrated on the 2026-10-17 recordings (examples/throttle_calib:
/// the mean match 0.65 -> 0.84 against the font's own proportions).
pub const REF_PX: f32 = 31.0;
const BLUR: f32 = 0.7;
const STRETCH: f32 = 1.15;

/// The readout's face among the game's HUD fonts: of the two named
/// "Audimat Mono", the heavier (more ink in its digits), which is the one
/// the readout matches.
pub fn readout_font(movie: &[u8]) -> Option<Font> {
    let ink = |f: &Font| f.render("0123456789%", 32.0, 1.0).v.iter().sum::<f32>();
    sc_screenscan_font::parse_fonts(movie)
        .ok()?
        .into_iter()
        .filter(|f| f.name == "Audimat Mono")
        .max_by(|a, b| ink(a).total_cmp(&ink(b)))
}

/// One reading of the readout.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Throttle {
    /// Percent, 0..100.
    pub value: u8,
    /// The best value's match (NCC).
    pub score: f32,
    /// How far ahead of the runner-up it is.
    pub margin: f32,
}

/// The rendered values, ready to read readouts with.
pub struct ThrottleReader {
    pct: Template,
    pct_size: (usize, usize),
    /// Every value "0%".."100%", padded to one size.
    values: Vec<Template>,
    size: (usize, usize),
    px: f32,
}

/// How the readout's text is drawn: em size, glow blur, width stretch.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Look {
    pub px: f32,
    pub blur: f32,
    pub stretch: f32,
}

fn render(font: &Font, text: &str, look: Look) -> Gray {
    font.render(text, look.px, look.stretch)
        .blur(look.blur)
        .padded(2)
}

/// `t` padded on the left and top to `w` x `h` (right- and bottom-aligned).
fn pad_to(t: &Gray, w: usize, h: usize) -> Gray {
    let mut out = Gray::new(w, h);
    let (ox, oy) = (w - t.w, h - t.h);
    for y in 0..t.h {
        out.v[(oy + y) * w + ox..(oy + y) * w + ox + t.w]
            .copy_from_slice(&t.v[y * t.w..(y + 1) * t.w]);
    }
    out
}

/// The readout's ink: orange text (red well above blue, grey rock and snow
/// are neutral) and bright (warm sandy rock is much darker).
fn ink(frame: &Frame, r: Rect) -> Gray {
    let mut g = Gray::new(r.w as usize, r.h as usize);
    for y in 0..r.h {
        for x in 0..r.w {
            let (px, py) = (r.x + x, r.y + y);
            if px >= frame.width() || py >= frame.height() {
                continue;
            }
            let p = frame.get_pixel(px, py).0;
            let (red, blue) = (p[0] as f32, p[2] as f32);
            let v = ((red - blue - 40.0) / 80.0).clamp(0.0, 1.0)
                * ((red - 200.0) / 40.0).clamp(0.0, 1.0);
            g.v[(y * r.w + x) as usize] = v;
        }
    }
    g
}

impl ThrottleReader {
    /// Render the values in `font` (the game's Audimat Mono) at `px` em
    /// size: [`REF_PX`] scaled by the arc's size against the reference.
    pub fn new(font: &Font, px: f32) -> Option<Self> {
        Self::with_look(
            font,
            Look {
                px,
                blur: BLUR,
                stretch: STRETCH,
            },
        )
    }

    /// [`ThrottleReader::new`] with every rendering choice given.
    pub fn with_look(font: &Font, look: Look) -> Option<Self> {
        let pct_g = render(font, "%", look);
        let raw: Vec<Gray> = (0..=100)
            .map(|v| render(font, &format!("{v}%"), look))
            .collect();
        let w = raw.iter().map(|t| t.w).max()?;
        let h = raw.iter().map(|t| t.h).max()?;
        let values = raw
            .iter()
            .map(|t| Template::new(&pad_to(t, w, h)))
            .collect::<Option<Vec<_>>>()?;
        Some(Self {
            pct_size: (pct_g.w, pct_g.h),
            pct: Template::new(&pct_g)?,
            values,
            size: (w, h),
            px: look.px,
        })
    }

    /// The em size the values were rendered at.
    pub fn px(&self) -> f32 {
        self.px
    }

    /// Read the readout in `frame` within `bx` (left, top, right, bottom;
    /// [`super::Arc::readout`]). `None` when no "%" is there.
    pub fn read(&self, frame: &Frame, bx: (f32, f32, f32, f32)) -> Option<Throttle> {
        let (l, t, r, b) = bx;
        let x0 = (l - 6.0).max(0.0) as u32;
        let y0 = (t - 4.0).max(0.0) as u32;
        let area = Rect {
            x: x0,
            y: y0,
            w: (r + 6.0) as u32 - x0,
            h: (b + 4.0) as u32 - y0,
        };
        let img = ink(frame, area);
        let scorer = Scorer::new(&img);
        let (_, px, py) = scorer.best(&self.pct, 0..i64::MAX, 0..i64::MAX, 0.0)?;
        let right = (px + self.pct_size.0) as i64;
        let bottom = (py + self.pct_size.1) as i64;
        let (w, h) = (self.size.0 as i64, self.size.1 as i64);
        let (x, y) = (right - w, bottom - h);
        let mut scores: Vec<(f32, u8)> = self
            .values
            .iter()
            .enumerate()
            .map(|(v, t)| {
                let s = scorer
                    .best(t, x - 1..x + 2, y - 2..y + 3, 0.0)
                    .map_or(-1.0, |b| b.0);
                (s, v as u8)
            })
            .collect();
        scores.sort_by(|a, b| b.0.total_cmp(&a.0));
        let (score, value) = scores[0];
        Some(Throttle {
            value,
            score,
            margin: score - scores[1].0,
        })
    }
}
