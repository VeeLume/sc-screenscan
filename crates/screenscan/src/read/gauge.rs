//! The mining HUD's readout beside the gauge ([`super::arc`]): a value
//! over a label, in the game's Audimat Mono.
//!
//! In fracture mode it is the laser throttle, "NN%" over "LASER"; in
//! extraction mode the same place shows a rate, "N.NN" over "SCU/S" (and
//! the gauge is the cargo hold's). The label names the mode and says where
//! the value is: a predicted place is only good to a few tens of px, the
//! value's place against its label to a few.
//!
//! A reading finds both labels around the predicted place and takes the
//! one that matches clearly and clearly better than the other; neither
//! (glare, a busy background, no HUD) is [`Mode::Unknown`], never a guess.
//! The throttle is then every value "0%".."100%" scored lined up on the
//! "%" (all templates padded to one size, right- and bottom-aligned, so a
//! missing or extra digit shows as unmatched ink); the rate is read digit
//! by digit on the face's fixed pitch.
//!
//! **What the locate layer gives, and what it cannot yet.** The data has
//! both text elements' boxes, face, size and letter spacing
//! (`Mining::LaserPercentage`, `LaserTitle`, `ExtractionPercentage`,
//! `ExtractionTitle`; the two modes share one place): [`Search`] takes the
//! boxes as the predicted place, [`ReadoutStyle::from_data`] the sizes,
//! [`Forms::from_data`] how each value is written (the throttle a whole
//! number and `%`, the rate two decimals). What no record says is the
//! values' range ([`THROTTLE_MAX`], [`RATE_WHOLE`]) and where a text sits
//! in its box, so the value's place against the label
//! ([`PCT_FROM_LABEL`], [`RATE_FROM_LABEL`]) is measured.
//!
//! Ported from Starlume's `mod-mining/src/hud/throttle.rs`.

use std::collections::HashMap;

use super::arc::Arc;
use super::font::{Case, Font, Fonts, Style};
use super::image::{Frame, Gray, Match, Scorer, Template, unit};
use crate::spec::{Bound, NumberFormat, TextStyle};

/// The glow the readout's text is drawn with, px at any size (fitted on
/// the 2026-10-17 recordings).
const BLUR: f32 = 0.7;

/// A label names the mode from this match up, this far ahead of the other.
/// The wrong label matches up to 0.57 by itself, the right one 0.62 or
/// more on a sharp frame (2026-12-09).
const LABEL_MIN: f32 = 0.6;
const LABEL_LEAD: f32 = 0.1;
/// The charge track right of the gauge's separator, in px of the reference
/// arc: nothing up to its start is text, and on it the fill isn't. The
/// label reaches into it (the readout hangs nearer the arc from some head
/// positions), so there only the fill's yellow is left out: red less than
/// [`YELLOW`] above green. The text's orange keeps them 59 or more apart
/// on a dark background, the fill 11 or less.
const TRACK: (f32, f32) = (5.0, 26.0);
const YELLOW: i32 = 30;
/// The label's text against its element's box as [`Arc::place`] carries
/// it to the frame, top-left to top-left, in em of the label: the medians
/// on the 2026-12-09 recording, where the head's position moved it from
/// 12 px left to 23 px right of that and from 29 px above to 36 px below.
/// Part text layout (where a top-aligned text starts in its box), part
/// the bend: neither is in the data.
pub const LABEL_IN_BOX: (f32, f32) = (0.18, 0.88);
/// The "%" against the label under it, top-left to top-left, in em of the
/// value (2.04..2.18 and -1.11..-0.97 on every frame of the 2026-12-09
/// recording), and how far around that it is looked for, px.
pub const PCT_FROM_LABEL: (f32, f32) = (2.101, -1.025);
const PCT_SLACK: i64 = 6;
/// The rate's line box against the label under it, top-left to top-left,
/// in em of the value (-0.25..-0.15 and -1.30..-1.19 on the same
/// recording), and how far around that it is looked for, px.
pub const RATE_FROM_LABEL: (f32, f32) = (-0.186, -1.237);
const RATE_SLACK: i64 = 5;
/// **Gap.** The highest throttle, percent: no record bounds it.
pub const THROTTLE_MAX: u32 = 100;
/// **Gap.** The rate's digits before the point: no record bounds it, and
/// the recordings never show more than one.
pub const RATE_WHOLE: usize = 1;
/// A window is scored for a shape only when it holds this share of the
/// shape's ink: on the usual dark background that leaves the text's own
/// rows.
const INKED: f32 = 0.4;

/// The readout's face among the game's HUD fonts: of the two named
/// "Audimat Mono", the heavier (more ink in its digits).
pub fn readout_font(fonts: &Fonts) -> Option<&Font> {
    let ink = |f: &Font| -> f32 { f.render("0123456789%", &Style::new(32.0)).v.iter().sum() };
    fonts
        .faces("Audimat Mono")
        .max_by(|a, b| ink(a).total_cmp(&ink(b)))
}

/// How the readout's text is drawn, in screen px.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReadoutStyle {
    /// The value's em size.
    pub value_px: f32,
    /// Extra px after each of the value's glyphs.
    pub value_spacing: f32,
    /// The label's em size and the extra px after each of its glyphs.
    pub label_px: f32,
    pub label_spacing: f32,
    /// How much wider than the face both read.
    pub stretch: f32,
    /// The glow, px (Gaussian sigma).
    pub blur: f32,
}

impl ReadoutStyle {
    /// The look the data gives: the two elements' sizes and letter
    /// spacings (card px) at `scale` screen px per card px, set as the
    /// face is. `None` when the data decides no size.
    ///
    /// The scale that reads best is the traced arc's own
    /// ([`Arc::card_scale`]), not the locate layer's: it follows the head.
    /// Set so, the texts match the 2026-12-09 recording better than the
    /// look Starlume had fitted to captures (a smaller, 15 % wider face
    /// without letter spacing): the throttle's median match 0.82 against
    /// 0.76, the labels' 0.79 against 0.73.
    pub fn from_data(value: &TextStyle, label: &TextStyle, scale: f32) -> Option<Self> {
        Some(Self {
            value_px: value.px? * scale,
            value_spacing: value.letter_spacing * scale,
            label_px: label.px? * scale,
            label_spacing: label.letter_spacing * scale,
            stretch: 1.0,
            blur: BLUR,
        })
    }

    fn value(&self) -> Style {
        Style {
            spacing: self.value_spacing,
            stretch: self.stretch,
            kerning: false,
            ..Style::new(self.value_px)
        }
    }

    fn label(&self) -> Style {
        Style {
            spacing: self.label_spacing,
            stretch: self.stretch,
            case: Case::Upper,
            kerning: false,
            ..Style::new(self.label_px)
        }
    }
}

/// The two labels, as the game's localisation has them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Labels<'a> {
    /// `@hud_mining_power_laserintensity`.
    pub fracture: &'a str,
    /// `@hud_mining_scu_per_second`.
    pub extraction: &'a str,
}

impl Default for Labels<'_> {
    /// The English ones.
    fn default() -> Self {
        Self {
            fracture: "LASER",
            extraction: "SCU/S",
        }
    }
}

/// How a readout's value is written: its decimals and the text after the
/// number (with the space before it, where the data puts one).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Form {
    pub places: usize,
    pub suffix: String,
}

impl Form {
    /// From an element's bound text ([`crate::Element::bound`]): its
    /// number's decimals and the text joined after it, as `texts` spells
    /// that key. `None` without a plain number, or for a suffix the texts
    /// lack.
    pub fn from_bound(bound: &Bound, texts: &HashMap<String, String>) -> Option<Self> {
        let places = match bound.number()? {
            NumberFormat::Decimal { places, .. } => *places as usize,
            NumberFormat::Integer { .. } => 0,
            _ => return None,
        };
        let suffix = match bound.suffix() {
            None => String::new(),
            Some(key) => {
                let text = texts
                    .get(key)
                    .or_else(|| texts.get(key.trim_start_matches('@')))?;
                let space = joined_with_space(bound).unwrap_or(false);
                format!("{}{text}", if space { " " } else { "" })
            }
        };
        Some(Self { places, suffix })
    }

    /// `v` written so.
    fn write(&self, v: f32) -> String {
        format!("{:.*}{}", self.places, v, self.suffix)
    }
}

/// Whether the join holding the first number puts spaces between its
/// parts.
fn joined_with_space(b: &Bound) -> Option<bool> {
    match b {
        Bound::Join { parts, space } => {
            match parts.iter().any(|p| matches!(p, Bound::Number { .. })) {
                true => Some(*space),
                false => parts.iter().find_map(joined_with_space),
            }
        }
        Bound::Choice { options, .. } => options.iter().find_map(joined_with_space),
        Bound::Case { input, .. } => joined_with_space(input),
        _ => None,
    }
}

/// How the throttle and the rate are written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Forms {
    pub throttle: Form,
    pub rate: Form,
}

impl Forms {
    /// From the bound texts of the two values (`Mining::LaserPercentage`,
    /// `Mining::ExtractionPercentage`) and the install's texts.
    pub fn from_data(
        throttle: &Bound,
        rate: &Bound,
        texts: &HashMap<String, String>,
    ) -> Option<Self> {
        Some(Self {
            throttle: Form::from_bound(throttle, texts)?,
            rate: Form::from_bound(rate, texts)?,
        })
    }
}

impl Default for Forms {
    /// As the 4.10 data writes them, in English: `57%` and `0.13`.
    fn default() -> Self {
        Self {
            throttle: Form {
                places: 0,
                suffix: "%".into(),
            },
            rate: Form {
                places: 2,
                suffix: String::new(),
            },
        }
    }
}

/// Which of its two gauges the mining HUD shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// The charge arc, the readout a throttle over the fracture label.
    Fracture,
    /// The cargo gauge in the same place, the readout a rate.
    Extraction,
    /// Neither label is legible (glare, a busy background, no HUD).
    Unknown,
}

/// The laser throttle as read.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Throttle {
    /// Percent, 0..100.
    pub value: u8,
    /// The best value's match (NCC).
    pub score: f32,
    /// How far ahead of the runner-up it is.
    pub margin: f32,
}

/// The extraction rate as read.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rate {
    /// SCU per second.
    pub value: f32,
    /// The weakest digit's match (NCC).
    pub score: f32,
    /// The least any digit is ahead of its runner-up.
    pub margin: f32,
}

/// One reading of the readout and its label.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Readout {
    /// The mode its label names.
    pub mode: Mode,
    /// The throttle; `None` in extraction mode and when no "%" is there.
    /// Without a legible label ([`Mode::Unknown`]) the best "%" around
    /// stands in: a value that reads without its label is still the
    /// throttle, at its own score.
    pub throttle: Option<Throttle>,
    /// The rate; only in extraction mode.
    pub rate: Option<Rate>,
    /// The labels' best matches (NCC): fracture and extraction.
    pub fracture: f32,
    pub extraction: f32,
    /// The named label's top-left in frame px: where the readout really
    /// is.
    pub label_at: Option<(f32, f32)>,
    /// The value's place in frame px: the top-left of the throttle's "%",
    /// or of the rate's line box.
    pub value_at: Option<(f32, f32)>,
}

/// Where to look for the readout: the predicted box of its label (the
/// locate layer's, carried to the frame by [`Arc::place`], or a
/// registration's), screen px, and how far off that may be. The value is
/// looked for from the label found.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Search {
    /// The label element's box, `[x, y, w, h]`: its text is expected
    /// [`LABEL_IN_BOX`] inside it.
    pub label: [f32; 4],
    /// Sideways and up or down, px.
    pub reach: [f32; 2],
}

/// A shape to look for: its template and how much ink it holds.
struct Shape {
    t: Template,
    ink: f32,
}

impl Shape {
    fn new(g: &Gray) -> Option<Self> {
        Some(Self {
            t: Template::new(g)?,
            ink: g.v.iter().sum(),
        })
    }
}

/// A template scored at single places: the readout's values are tried at
/// a few places each, where a scan along a row ([`Scorer::best`]) has
/// nothing to gain and a plain dot product per template row is several
/// times faster.
struct Unit {
    w: usize,
    h: usize,
    /// Centred and scaled to unit norm.
    v: Vec<f32>,
}

impl Unit {
    /// `None` for a flat image.
    fn new(g: &Gray) -> Option<Self> {
        Some(Self {
            w: g.w,
            h: g.h,
            v: unit(g)?,
        })
    }

    /// The NCC with the top-left at (x, y); `None` where it doesn't fit
    /// whole. A flat window scores 0.
    fn at(&self, scorer: &Scorer, x: i64, y: i64) -> Option<f32> {
        let img = scorer.image();
        if x < 0 || y < 0 || x as usize + self.w > img.w || y as usize + self.h > img.h {
            return None;
        }
        let (x, y) = (x as usize, y as usize);
        let var = scorer.stats().var(x, y, self.w, self.h);
        if var <= 1e-6 {
            return Some(0.0);
        }
        let mut d = 0.0f32;
        for (ty, row) in self.v.chunks_exact(self.w).enumerate() {
            let at = (y + ty) * img.w + x;
            d += dot(row, &img.v[at..at + self.w]);
        }
        Some((d / var.sqrt() as f32).clamp(-1.0, 1.0))
    }
}

/// Σ a·b, eight sums side by side so the loop vectorises.
fn dot(a: &[f32], b: &[f32]) -> f32 {
    let mut acc = [0.0f32; 8];
    let ((ca, ta), (cb, tb)) = (a.as_chunks::<8>(), b.as_chunks::<8>());
    for (x, y) in ca.iter().zip(cb) {
        for i in 0..8 {
            acc[i] += x[i] * y[i];
        }
    }
    let tail: f32 = ta.iter().zip(tb).map(|(x, y)| x * y).sum();
    acc.iter().sum::<f32>() + tail
}

/// An ink image's summed-area table: a window's ink in four lookups.
struct Sums {
    w: usize,
    v: Vec<f64>,
}

impl Sums {
    fn new(g: &Gray) -> Self {
        let w = g.w + 1;
        let mut v = vec![0.0f64; w * (g.h + 1)];
        for y in 0..g.h {
            let mut row = 0.0;
            for x in 0..g.w {
                row += g.v[y * g.w + x] as f64;
                v[(y + 1) * w + x + 1] = v[y * w + x + 1] + row;
            }
        }
        Self { w, v }
    }

    fn window(&self, x: usize, y: usize, w: usize, h: usize) -> f32 {
        let at = |x: usize, y: usize| self.v[y * self.w + x];
        (at(x + w, y + h) - at(x, y + h) - at(x + w, y) + at(x, y)) as f32
    }
}

/// The best match of `shape` in the scorer's image with its top-left in
/// `xs` x `ys` (first and last, clipped to where it fits), over the
/// windows that hold enough ink for it.
fn find(
    scorer: &Scorer,
    sums: &Sums,
    shape: &Shape,
    xs: (usize, usize),
    ys: (usize, usize),
) -> Option<Match> {
    let img = scorer.image();
    let (w, h) = shape.t.size();
    if w > img.w || h > img.h {
        return None;
    }
    let need = INKED * shape.ink;
    let inked = |x: usize, y: usize| sums.window(x, y, w, h) >= need;
    let mut best: Option<Match> = None;
    for y in ys.0..=ys.1.min(img.h - h) {
        let mut xs = xs.0..=xs.1.min(img.w - w);
        let (Some(lo), Some(hi)) = (xs.find(|&x| inked(x, y)), xs.rfind(|&x| inked(x, y))) else {
            continue;
        };
        let (y0, y1) = (y as i64, y as i64 + 1);
        if let Some(b) = scorer.best(&shape.t, lo as i64..hi as i64 + 1, y0..y1, 0.0)
            && best.is_none_or(|a| b.score > a.score)
        {
            best = Some(b);
        }
    }
    best
}

fn render(font: &Font, text: &str, style: &Style, blur: f32) -> Gray {
    font.render(text, style).blur(blur).padded(2)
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

/// The readout's ink in the frame's rect (x, y, w, h): orange text (red
/// well above blue; grey rock and snow are neutral) and bright (warm sandy
/// rock is much darker). The HUD's other inks are the general feature
/// maps' business ([`super::image::Features`]); this one is the readout's
/// colour.
fn ink(frame: &Frame, x0: usize, y0: usize, w: usize, h: usize) -> Gray {
    let mut g = Gray::new(w, h);
    for y in 0..h {
        for x in 0..w {
            let (px, py) = (x0 + x, y0 + y);
            if px >= frame.width() || py >= frame.height() {
                continue;
            }
            let p = frame.rgb(px, py);
            let (red, blue) = (p[0] as f32, p[2] as f32);
            g.v[y * w + x] = ((red - blue - 40.0) / 80.0).clamp(0.0, 1.0)
                * ((red - 200.0) / 40.0).clamp(0.0, 1.0);
        }
    }
    g
}

/// One digit's place in the rate: where its cell is in the line box, and
/// each digit's template there (`None` for a digit the face lacks).
struct Cell {
    x: i64,
    /// The decimal place: tenths of the value's unit to the power of this.
    weight: f32,
    digits: Vec<Option<Unit>>,
}

/// The rendered texts, ready to read readouts with.
pub struct ReadoutReader {
    pct: Shape,
    pct_size: (usize, usize),
    /// Every value "0%".."100%", padded to one size.
    values: Vec<Unit>,
    size: (usize, usize),
    px: f32,
    fracture: Shape,
    extraction: Shape,
    /// The label's em size, and the larger of the two labels' sizes.
    label_px: f32,
    label_size: (f32, f32),
    /// The rate's digit cells, the rows of the line box they span, and
    /// how far right of the line box's left edge they reach.
    cells: Vec<Cell>,
    cell_y: i64,
    rate_w: f32,
    rate_places: usize,
}

impl ReadoutReader {
    /// Render the texts in `font` (the game's Audimat Mono:
    /// [`readout_font`]). `None` when the face lacks them, and for a
    /// throttle with decimals or without a suffix to line it up on: each
    /// of its values is a template of its own.
    pub fn new(font: &Font, style: &ReadoutStyle, labels: &Labels, forms: &Forms) -> Option<Self> {
        let (value, label) = (style.value(), style.label());
        let throttle = &forms.throttle;
        let anchor = throttle.suffix.trim_start();
        if throttle.places > 0 || anchor.is_empty() {
            return None;
        }
        let pct_g = render(font, anchor, &value, style.blur);
        let raw: Vec<Gray> = (0..=THROTTLE_MAX)
            .map(|v| render(font, &throttle.write(v as f32), &value, style.blur))
            .collect();
        let w = raw.iter().map(|t| t.w).max()?;
        let h = raw.iter().map(|t| t.h).max()?;
        let values = raw
            .iter()
            .map(|t| Unit::new(&pad_to(t, w, h)))
            .collect::<Option<Vec<_>>>()?;
        let (cells, cell_y) = rate_cells(font, &value, style.blur, &forms.rate);
        let rate_w = cells
            .iter()
            .flat_map(|c| c.digits.iter().flatten().map(|t| c.x as f32 + t.w as f32))
            .fold(0.0, f32::max);
        let fracture = Shape::new(&render(font, labels.fracture, &label, style.blur))?;
        let extraction = Shape::new(&render(font, labels.extraction, &label, style.blur))?;
        let (a, b) = (fracture.t.size(), extraction.t.size());
        Some(Self {
            pct_size: (pct_g.w, pct_g.h),
            pct: Shape::new(&pct_g)?,
            values,
            size: (w, h),
            px: style.value_px,
            fracture,
            extraction,
            label_px: style.label_px,
            label_size: (a.0.max(b.0) as f32, a.1.max(b.1) as f32),
            cells,
            cell_y,
            rate_w,
            rate_places: forms.rate.places,
        })
    }

    /// The em size the values were rendered at.
    pub fn px(&self) -> f32 {
        self.px
    }

    /// The value in the scorer's image, given its "%": every value lined
    /// up on it.
    fn value(&self, scorer: &Scorer, pct: Match) -> Throttle {
        let right = (pct.x + self.pct_size.0) as i64;
        let bottom = (pct.y + self.pct_size.1) as i64;
        let (w, h) = (self.size.0 as i64, self.size.1 as i64);
        let (x, y) = (right - w, bottom - h);
        let mut scores: Vec<(f32, u8)> = self
            .values
            .iter()
            .enumerate()
            .map(|(v, t)| {
                let mut s = -1.0f32;
                for dy in -2..=2 {
                    for dx in -1..=1 {
                        s = s.max(t.at(scorer, x + dx, y + dy).unwrap_or(-1.0));
                    }
                }
                (s, v as u8)
            })
            .collect();
        scores.sort_by(|a, b| b.0.total_cmp(&a.0));
        let (score, value) = scores[0];
        Throttle {
            value,
            score,
            margin: score - scores[1].0,
        }
    }

    /// The rate in the scorer's image, its line box's top-left about
    /// (x, y): the place where the cells' best digits match best together,
    /// then each cell's digit there. With the rate, how far from (x, y).
    fn rate(&self, scorer: &Scorer, x: i64, y: i64) -> Option<(Rate, i64, i64)> {
        let at = |cell: &Cell, dx: i64, dy: i64| -> Vec<f32> {
            cell.digits
                .iter()
                .map(|t| {
                    t.as_ref()
                        .and_then(|t| t.at(scorer, x + cell.x + dx, y + self.cell_y + dy))
                        .unwrap_or(-1.0)
                })
                .collect()
        };
        let top = |s: &[f32]| s.iter().copied().fold(-1.0f32, f32::max);
        let mut best: Option<(f32, i64, i64)> = None;
        for dy in -RATE_SLACK..=RATE_SLACK {
            for dx in -RATE_SLACK..=RATE_SLACK {
                let total: f32 = self.cells.iter().map(|c| top(&at(c, dx, dy))).sum();
                if best.is_none_or(|b| total > b.0) {
                    best = Some((total, dx, dy));
                }
            }
        }
        let (_, dx, dy) = best?;
        let mut rate = Rate {
            value: 0.0,
            score: 1.0,
            margin: 1.0,
        };
        for cell in &self.cells {
            let mut s: Vec<(f32, usize)> = at(cell, dx, dy).into_iter().zip(0..).collect();
            s.sort_by(|a, b| b.0.total_cmp(&a.0));
            // a digit must be there: a cell off the image scores nothing
            if s[0].0 <= 0.0 {
                return None;
            }
            rate.value += s[0].1 as f32 * cell.weight;
            rate.score = rate.score.min(s[0].0);
            rate.margin = rate.margin.min(s[0].0 - s[1].0);
        }
        // the digits' sum, rounded to the form's last place
        let k = 10f32.powi(self.rate_places as i32);
        rate.value = (rate.value * k).round() / k;
        Some((rate, dx, dy))
    }

    /// Read the readout in `frame` around `search`. With the gauge's arc
    /// and the frame's shift ([`super::arc::Charge::shift`]) the gauge's
    /// own pixels are left out of the search: everything up to the track,
    /// and on it the fill.
    pub fn read(&self, frame: &Frame, search: &Search, gauge: Option<(&Arc, (i32, i32))>) -> Readout {
        let mut out = Readout {
            mode: Mode::Unknown,
            throttle: None,
            rate: None,
            fracture: 0.0,
            extraction: 0.0,
            label_at: None,
            value_at: None,
        };
        // where the label's top-left may be, in frame px
        let [mx, my] = search.reach;
        let lx = search.label[0] + LABEL_IN_BOX.0 * self.label_px;
        let ly = search.label[1] + LABEL_IN_BOX.1 * self.label_px;
        let (lx0, lx1) = ((lx - mx).floor(), (lx + mx).ceil());
        let (ly0, ly1) = ((ly - my).floor(), (ly + my).ceil());
        // and the pixels a label there and its value above it cover
        let (vw, vh) = (self.size.0 as f32, self.size.1 as f32);
        let (pw, ph) = (self.pct_size.0 as f32, self.pct_size.1 as f32);
        let pct = (PCT_FROM_LABEL.0 * self.px, PCT_FROM_LABEL.1 * self.px);
        let rate = (RATE_FROM_LABEL.0 * self.px, RATE_FROM_LABEL.1 * self.px);
        let slack = PCT_SLACK.max(RATE_SLACK) as f32 + 2.0;
        let left = (pct.0 + pw - vw).min(rate.0).min(0.0) - slack;
        let right = (pct.0 + pw).max(rate.0 + self.rate_w).max(self.label_size.0) + slack;
        let top = (pct.1 + ph - vh).min(rate.1) - slack;
        let clip = |v: f32, max: usize| (v.max(0.0) as usize).min(max);
        let (x0, x1) = (clip(lx0 + left, frame.width()), clip(lx1 + right, frame.width()));
        let (y0, y1) = (
            clip(ly0 + top, frame.height()),
            clip(ly1 + self.label_size.1 + 2.0, frame.height()),
        );
        if x1 <= x0 || y1 <= y0 || lx1 < x0 as f32 || ly1 < y0 as f32 {
            return out;
        }
        let (aw, ah) = (x1 - x0, y1 - y0);
        // the label's window in the area
        let xs = ((lx0 - x0 as f32).max(0.0) as usize, (lx1 - x0 as f32) as usize);
        let ys = ((ly0 - y0 as f32).max(0.0) as usize, (ly1 - y0 as f32) as usize);
        let mut img = ink(frame, x0, y0, aw, ah);
        if let Some((arc, shift)) = gauge {
            let k = arc.scale();
            for row in 0..ah {
                let Some(sep) = arc.x_at((y0 + row) as i32, shift) else {
                    continue;
                };
                let col =
                    |v: f32| ((sep + v * k).ceil() as i64 - x0 as i64).clamp(0, aw as i64) as usize;
                let at = row * aw;
                let (a, b) = (col(TRACK.0), col(TRACK.1));
                img.v[at..at + a].fill(0.0);
                for i in a..b {
                    let p = frame.rgb(x0 + i, y0 + row);
                    if (p[0] as i32 - p[1] as i32) < YELLOW {
                        img.v[at + i] = 0.0;
                    }
                }
            }
        }
        let scorer = Scorer::new(&img);
        let sums = Sums::new(&img);
        let fracture = find(&scorer, &sums, &self.fracture, xs, ys);
        let extraction = find(&scorer, &sums, &self.extraction, xs, ys);
        out.fracture = fracture.map_or(0.0, |m| m.score);
        out.extraction = extraction.map_or(0.0, |m| m.score);
        let named = |a: f32, b: f32| a >= LABEL_MIN && a - b >= LABEL_LEAD;
        let at = |m: Match| ((x0 + m.x) as f32, (y0 + m.y) as f32);
        let from = |m: Match, d: (f32, f32)| {
            (
                m.x as i64 + (d.0 * self.px).round() as i64,
                m.y as i64 + (d.1 * self.px).round() as i64,
            )
        };
        if let Some(m) = extraction.filter(|_| named(out.extraction, out.fracture)) {
            out.mode = Mode::Extraction;
            out.label_at = Some(at(m));
            let (rx, ry) = from(m, RATE_FROM_LABEL);
            if let Some((rate, dx, dy)) = self.rate(&scorer, rx, ry) {
                out.rate = Some(rate);
                out.value_at = Some(((x0 as i64 + rx + dx) as f32, (y0 as i64 + ry + dy) as f32));
            }
            return out;
        }
        let pct = match fracture.filter(|_| named(out.fracture, out.extraction)) {
            Some(m) => {
                out.mode = Mode::Fracture;
                out.label_at = Some(at(m));
                let (px, py) = from(m, PCT_FROM_LABEL);
                let around = |v: i64| v - PCT_SLACK..v + PCT_SLACK + 1;
                scorer.best(&self.pct.t, around(px), around(py), 0.0)
            }
            // no label to go from: the "%" wherever a label within reach
            // would put it. Not only where the ink is: a readout over
            // bright rock keeps too little of it (2026-10-17, copper).
            None => {
                let (dx, dy) = (pct.0.round() as i64, pct.1.round() as i64);
                let s = PCT_SLACK;
                scorer.best(
                    &self.pct.t,
                    xs.0 as i64 + dx - s..xs.1 as i64 + dx + s + 1,
                    ys.0 as i64 + dy - s..ys.1 as i64 + dy + s + 1,
                    0.0,
                )
                // an empty area matches nothing
                .filter(|m| m.score > 0.0)
            }
        };
        out.throttle = pct.map(|p| self.value(&scorer, p));
        out.value_at = pct.map(at);
        out
    }
}

/// The rate's digit cells in `style`: for every digit, the rate written
/// with that digit in each of its places ([`RATE_WHOLE`] before the point,
/// the form's decimals after it) on its line box, cut into the places'
/// cells. Returns the cells and the line box's first row they start on.
fn rate_cells(font: &Font, style: &Style, blur: f32, form: &Form) -> (Vec<Cell>, i64) {
    let number = match form.places {
        0 => "0".repeat(RATE_WHOLE),
        p => format!("{}.{}", "0".repeat(RATE_WHOLE), "0".repeat(p)),
    };
    let lines: Vec<_> = (0..10u8)
        .map(|d| {
            let mut text: String = number
                .chars()
                .map(|c| if c.is_ascii_digit() { (b'0' + d) as char } else { c })
                .collect();
            text.push_str(&form.suffix);
            let l = font.layout(&text, style, (0.0, 0.0));
            (l.image.blur(blur), l.pens, l.origin)
        })
        .collect();
    // a digit the face lacks is skipped by the layout: fewer pens
    let whole = number.chars().count() + form.suffix.chars().count();
    let Some((_, pens, origin)) = lines.iter().find(|l| l.1.len() == whole) else {
        return (Vec::new(), 0);
    };
    let advance = font.advance('0', style).unwrap_or(style.px * 0.6);
    // the rows any digit inks
    let (mut y0, mut y1) = (usize::MAX, 0);
    for (img, p, _) in &lines {
        if p.len() != whole {
            continue;
        }
        for y in 0..img.h {
            if (0..img.w).any(|x| img.get(x, y) > 0.05) {
                y0 = y0.min(y);
                y1 = y1.max(y + 1);
            }
        }
    }
    if y1 <= y0 {
        return (Vec::new(), 0);
    }
    // the number's digits only: a suffix's are not read
    let places: Vec<usize> = number
        .chars()
        .enumerate()
        .filter(|(_, c)| c.is_ascii_digit())
        .map(|(i, _)| i)
        .collect();
    let point = number.find('.').unwrap_or(number.len());
    let cells = places
        .iter()
        .map(|&i| {
            let x = (origin.0 + pens[i].1 - 1.0).floor().max(0.0) as usize;
            let w = advance.ceil() as usize + 2;
            // the place's power of ten: before the point up, after it down
            let power = if i < point {
                (point - 1 - i) as i32
            } else {
                -((i - point) as i32)
            };
            Cell {
                x: x as i64,
                weight: 10f32.powi(power),
                digits: lines
                    .iter()
                    .map(|(img, p, _)| {
                        (p.len() == whole)
                            .then(|| Unit::new(&img.crop(x, y0, w, y1 - y0)))
                            .flatten()
                    })
                    .collect(),
            }
        })
        .collect();
    (cells, y0 as i64)
}

#[cfg(test)]
mod tests {
    use super::super::arc::tests::{BACK, Canvas, drawn, sep, traced};
    use super::super::font::toy;
    use super::*;

    const ORANGE: [u8; 3] = [255, 170, 60];
    /// The toy face has two letters: labels of them that differ.
    const LABELS: Labels = Labels {
        fracture: "ABBA",
        extraction: "BAAB",
    };

    /// `g` painted in orange with its top-left at (x, y).
    fn paint(img: &mut Canvas, g: &Gray, x: i32, y: i32) {
        for gy in 0..g.h {
            for gx in 0..g.w {
                let v = g.get(gx, gy);
                let mix = |c: usize| (BACK[c] as f32 + v * (ORANGE[c] as f32 - BACK[c] as f32)) as u8;
                if v > 0.0 {
                    img.put(x + gx as i32, y + gy as i32, [mix(0), mix(1), mix(2)]);
                }
            }
        }
    }

    /// A readout's look beside an arc of `scale`.
    fn style(scale: f32) -> ReadoutStyle {
        ReadoutStyle {
            value_px: 31.0 * scale,
            value_spacing: 1.5 * scale,
            label_px: 22.0 * scale,
            label_spacing: 1.5 * scale,
            stretch: 1.0,
            blur: BLUR,
        }
    }

    /// The label's box the search is given.
    const BOX: [f32; 4] = [440.0, 400.0, 90.0, 58.0];

    /// Where a label in [`BOX`] is expected, `off` px off.
    fn label_at(style: &ReadoutStyle, off: (i32, i32)) -> (i32, i32) {
        (
            (BOX[0] + LABEL_IN_BOX.0 * style.label_px).round() as i32 + off.0,
            (BOX[1] + LABEL_IN_BOX.1 * style.label_px).round() as i32 + off.1,
        )
    }

    /// A picture with the arc (its track filled past the readout's height)
    /// and a readout `off` px from its place in [`BOX`]: the picture, the
    /// arc, the reader and where the label is.
    fn hud(value: &str, label: &str, off: (i32, i32)) -> (Canvas, Arc, ReadoutReader, (i32, i32)) {
        let arc = traced();
        let mut img = drawn(0.5, (0, 0));
        let font = toy::font();
        let style = style(arc.scale());
        let reader =
            ReadoutReader::new(&font, &style, &LABELS, &Forms::default()).expect("rendered");
        let at = label_at(&style, off);
        paint(&mut img, &render(&font, label, &style.label(), style.blur), at.0, at.1);
        let px = style.value_px;
        if value.ends_with('%') {
            // right-aligned on where the "%" goes
            let v = render(&font, value, &style.value(), style.blur);
            let pct = render(&font, "%", &style.value(), style.blur);
            let right = at.0 + (PCT_FROM_LABEL.0 * px).round() as i32 + pct.w as i32;
            let top = at.1 + (PCT_FROM_LABEL.1 * px).round() as i32;
            paint(&mut img, &v, right - v.w as i32, top);
        } else {
            let l = font.layout(value, &style.value(), (0.0, 0.0));
            let (x, y) = (
                at.0 + (RATE_FROM_LABEL.0 * px).round() as i32,
                at.1 + (RATE_FROM_LABEL.1 * px).round() as i32,
            );
            paint(&mut img, &l.image.blur(style.blur), x, y);
        }
        (img, arc, reader, at)
    }

    fn search() -> Search {
        Search {
            label: BOX,
            reach: [40.0, 36.0],
        }
    }

    #[test]
    fn the_label_names_the_mode_and_finds_the_value() {
        for off in [(0, 0), (30, 32), (-18, -24)] {
            let (img, arc, reader, at) = hud("57%", LABELS.fracture, off);
            let r = reader.read(&img.frame(), &search(), Some((&arc, (0, 0))));
            assert_eq!(r.mode, Mode::Fracture, "{off:?}: {r:?}");
            let t = r.throttle.expect("a value");
            assert_eq!(t.value, 57, "{off:?}: {r:?}");
            assert!(t.score > 0.8, "{off:?}: {r:?}");
            assert_eq!(r.rate, None);
            let (x, y) = r.label_at.expect("the label's place");
            assert!(
                (x - at.0 as f32).abs() <= 1.0 && (y - at.1 as f32).abs() <= 1.0,
                "{off:?}: label at {x}, {y}, drawn at {at:?}"
            );
        }
    }

    #[test]
    fn a_rate_over_the_other_label_is_extraction_mode() {
        for (value, off) in [("0.00", (0, 0)), ("0.13", (22, -15)), ("2.47", (-10, 20))] {
            let (img, arc, reader, _) = hud(value, LABELS.extraction, off);
            let r = reader.read(&img.frame(), &search(), Some((&arc, (0, 0))));
            assert_eq!(r.mode, Mode::Extraction, "{value}: {r:?}");
            assert_eq!(r.throttle, None);
            let rate = r.rate.expect("a rate");
            assert_eq!(format!("{:.2}", rate.value), value, "{r:?}");
            assert!(rate.score > 0.7 && rate.margin > 0.05, "{value}: {r:?}");
        }
    }

    #[test]
    fn a_hidden_label_is_unknown_not_the_other_mode() {
        // glare over the label: the value still reads, the mode doesn't
        let (mut img, arc, reader, at) = hud("20%", LABELS.fracture, (0, 0));
        for y in at.1 - 3..at.1 + 26 {
            for x in at.0 - 6..at.0 + 110 {
                img.put(x, y, [250, 250, 250]);
            }
        }
        let r = reader.read(&img.frame(), &search(), Some((&arc, (0, 0))));
        assert_eq!(r.mode, Mode::Unknown, "{r:?}");
        assert_eq!(r.throttle.map(|t| t.value), Some(20), "{r:?}");
        // no readout at all
        let img = drawn(0.5, (0, 0));
        let r = reader.read(&img.frame(), &search(), Some((&arc, (0, 0))));
        assert_eq!((r.mode, r.throttle, r.rate), (Mode::Unknown, None, None), "{r:?}");
        assert_eq!((r.label_at, r.value_at), (None, None));
        // and nothing to search
        for label in [[5000.0, 5000.0, 10.0, 10.0], [-900.0, -900.0, 10.0, 10.0]] {
            let off = Search {
                label,
                reach: [0.0, 0.0],
            };
            assert_eq!(reader.read(&img.frame(), &off, None).mode, Mode::Unknown);
        }
        // a label further off than the reach isn't looked at
        let (img, arc, reader, _) = hud("20%", LABELS.fracture, (0, 0));
        let short = Search {
            label: [BOX[0] + 60.0, BOX[1], BOX[2], BOX[3]],
            reach: [20.0, 20.0],
        };
        let r = reader.read(&img.frame(), &short, Some((&arc, (0, 0))));
        assert_eq!(r.mode, Mode::Unknown, "{r:?}");
    }

    #[test]
    fn the_fill_beside_the_label_is_left_out() {
        // the label drawn into the track, as from a head position that
        // hangs the readout nearer the arc: the yellow fill isn't ink
        let home = label_at(&style(traced().scale()), (0, 0));
        let x = sep(home.1 as f32 + 10.0) as i32 + 8 - home.0;
        let (img, arc, reader, _) = hud("31%", LABELS.fracture, (x, 0));
        let r = reader.read(&img.frame(), &search(), Some((&arc, (0, 0))));
        assert_eq!(r.mode, Mode::Fracture, "{r:?}");
        assert_eq!(r.throttle.map(|t| t.value), Some(31), "{r:?}");
    }

    #[test]
    fn a_style_comes_from_the_data() {
        let text = |px: f32| TextStyle {
            font: Some("Audimat Mono".into()),
            px: Some(px),
            case: crate::spec::Case::Upper,
            h_align: crate::spec::HAlign::Right,
            v_align: crate::spec::VAlign::Top,
            letter_spacing: 1.75,
            kerning: false,
            auto_size: [false, false],
            color: None,
        };
        let s = ReadoutStyle::from_data(&text(31.5), &text(22.75), 0.9).unwrap();
        assert!((s.value_px - 28.35).abs() < 1e-3 && (s.label_spacing - 1.575).abs() < 1e-3);
        let none = TextStyle {
            px: None,
            ..text(1.0)
        };
        assert!(ReadoutStyle::from_data(&none, &text(22.75), 0.9).is_none());
    }

    #[test]
    fn forms_come_from_the_bound_texts() {
        use crate::spec::Value;
        let number = |places| Bound::Number {
            format: NumberFormat::Decimal {
                places,
                min_digits: 0,
                trailing_zeros: true,
                separators: false,
            },
            variable: None,
            value: Value::Unknown,
        };
        let texts: HashMap<String, String> = [("@ea_ui_SymbolPercentage".into(), "%".into())].into();
        let throttle = Bound::Join {
            parts: vec![number(0), Bound::Key("@ea_ui_SymbolPercentage".into())],
            space: false,
        };
        let forms = Forms::from_data(&throttle, &number(2), &texts).expect("both forms");
        assert_eq!(forms, Forms::default());
        assert_eq!(forms.throttle.write(57.0), "57%");
        assert_eq!(forms.rate.write(0.13), "0.13");
        // spaced, and a suffix the install has no text for
        let spaced = Bound::Join {
            parts: vec![number(0), Bound::Key("@ea_ui_SymbolPercentage".into())],
            space: true,
        };
        assert_eq!(Form::from_bound(&spaced, &texts).unwrap().suffix, " %");
        assert_eq!(Form::from_bound(&throttle, &HashMap::new()), None);
        // a throttle written with decimals has no reader
        let font = toy::font();
        let decimals = Forms {
            throttle: Form {
                places: 1,
                suffix: "%".into(),
            },
            ..Forms::default()
        };
        assert!(ReadoutReader::new(&font, &style(1.0), &LABELS, &decimals).is_none());
    }

    #[test]
    fn a_unit_scores_as_the_scorer_does() {
        let img = super::super::image::tests::noise(60, 40, 5);
        let patch = img.crop(17, 9, 21, 13);
        let (u, t) = (Unit::new(&patch).unwrap(), Template::new(&patch).unwrap());
        let s = Scorer::new(&img);
        for (x, y) in [(17, 9), (0, 0), (39, 27), (5, 20)] {
            let (a, b) = (u.at(&s, x, y).unwrap(), s.at(&t, x, y).unwrap());
            assert!((a - b).abs() < 1e-4, "{x},{y}: {a} vs {b}");
        }
        assert!((u.at(&s, 17, 9).unwrap() - 1.0).abs() < 1e-4);
        assert_eq!(u.at(&s, 40, 0), None);
        assert_eq!(u.at(&s, -1, 0), None);
        assert!(Unit::new(&Gray::new(3, 3)).is_none());
    }

    #[test]
    fn window_sums_add_up() {
        let mut g = Gray::new(5, 4);
        for (i, v) in g.v.iter_mut().enumerate() {
            *v = i as f32;
        }
        let s = Sums::new(&g);
        assert_eq!(s.window(0, 0, 5, 4), (0..20).sum::<i32>() as f32);
        assert_eq!(s.window(1, 2, 2, 2), 11.0 + 12.0 + 16.0 + 17.0);
    }
}
