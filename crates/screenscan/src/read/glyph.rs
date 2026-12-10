//! Reading a line of text from a band (a feature map of a known region,
//! upright, at the element's own scale), given what the line can say.
//!
//! Templates are rendered from the game's font ([`GlyphSet::render`]), not
//! learned from captures: a glyph in its advance cell, blurred like the
//! game's bloom, at a few sub-pixel phases. Each slides over the band; its
//! score peaks are *hits*. A dynamic program then picks the best string
//! the [`Grammar`] allows, chaining hits by the font's own metrics: a
//! glyph's pen must be where the previous glyph's advance (and the pair's
//! kerning) puts it, within [`Params::step_tol`], on the same baseline.
//! For a mono face that is a fixed pitch without saying so; a layout that
//! puts glyphs in fixed slots overrides the step with [`Grammar::pitch`].
//!
//! The result keeps, per glyph, its score and the runner-up (the next best
//! char the slot allows at the same spot) with its margin: the cross-check
//! layer swaps weak glyphs for their runner-up and tests the value against
//! what it knows.
//!
//! **Second look.** The first read is made where text of any colour shows
//! (the ink of the brightest channel), and there the bloom has all but
//! closed the glyphs' holes: 0, 6, 8 and 9 differ by a pixel or two.
//! [`second_look`] keeps the glyphs where the first read put them and
//! decides each again on another view of the same band (one in which the
//! holes are open, [`super::image::clear_view`]), with finer sub-pixel
//! phases and the look that explains the whole line best. Only what each
//! glyph is changes: how many there are and where is the first read's.
//!
//! **Several views.** Which of two look-alikes leads on one view turns on
//! how the band was sampled, so no single view's lead is a verdict:
//! [`decide`] scores every glyph on each view of the band, takes the
//! char that scores best over all of them, and says whether the views
//! read the line alike. Only then is a reading sure.
//!
//! **Margins.** Two chars' scores at one spot differ by at most 1 minus
//! the likeness of their shapes: an 8 and a 0 that are 0.9 alike can never
//! be more than 0.1 apart, a 1 and an 8 easily 0.5. A glyph's
//! [`GlyphRead::margin`] is its score gap to another char as a share of
//! that most, so one threshold says "clearly this one" for every pair.

use std::collections::HashMap;

use super::font::{Font, Look, Style};
use super::image::{Gray, Stats, row_dots, unit};

/// One run of glyphs in a line: which chars, how many.
#[derive(Clone, Debug, PartialEq)]
pub struct Slot {
    pub chars: String,
    pub min: usize,
    pub max: usize,
}

impl Slot {
    pub fn new(chars: &str, min: usize, max: usize) -> Self {
        Self {
            chars: chars.into(),
            min,
            max,
        }
    }
}

/// The shape of a line: its slots left to right. A slot with `min` 0 may
/// be left out.
#[derive(Clone, Debug, PartialEq)]
pub struct Grammar {
    pub slots: Vec<Slot>,
    /// Fixed distance between consecutive pens, px: for layouts that put
    /// every glyph in a slot of one width whatever its advance. `None`:
    /// the font's advances and kerning.
    pub pitch: Option<f32>,
    /// Whether the first slot may start with `0` when it holds more than
    /// one glyph. A number doesn't: `0046` is clutter and `46`.
    pub leading_zero: bool,
    /// Where the layout pins the line in the band, px (from, to): the
    /// first glyph's pen for text set from the left, the end of the last
    /// glyph's advance for text set from the right. `None`: anywhere.
    /// Without it a line that lost its first digit to glare reads as a
    /// shorter number, and reads well.
    pub starts: Option<(f32, f32)>,
    pub ends: Option<(f32, f32)>,
}

impl Grammar {
    pub fn new(slots: Vec<Slot>) -> Self {
        Self {
            slots,
            pitch: None,
            leading_zero: true,
            starts: None,
            ends: None,
        }
    }

    /// The same line with its first pen within `tol` px of `x`.
    pub fn starting(mut self, x: f32, tol: f32) -> Self {
        self.starts = Some((x - tol, x + tol));
        self
    }

    /// The same line with its last advance ending within `tol` px of `x`.
    pub fn ending(mut self, x: f32, tol: f32) -> Self {
        self.ends = Some((x - tol, x + tol));
        self
    }

    /// Exactly `text`: for the one value of a longer shape a field can
    /// show (`100%` beside one or two digits and `%`).
    pub fn literal(text: &str) -> Self {
        Self::new(text.chars().map(|c| Slot::new(&c.to_string(), 1, 1)).collect())
    }

    /// Whether every slot is one fixed glyph: a [`literal`](Self::literal).
    pub fn is_literal(&self) -> bool {
        self.slots
            .iter()
            .all(|s| s.min == 1 && s.max == 1 && s.chars.chars().count() == 1)
    }

    /// The same line with every slot that fixes a digit open to every
    /// digit: what a literal's glyphs are told apart from. Within its own
    /// grammar a literal's glyph has no rival, so its margin is 1 however
    /// poorly it matches.
    pub fn freed(&self) -> Self {
        let slots = self
            .slots
            .iter()
            .map(|s| match s.chars.chars().all(|c| c.is_ascii_digit()) {
                true => Slot::new("0123456789", s.min, s.max),
                false => s.clone(),
            })
            .collect();
        Self {
            slots,
            ..self.clone()
        }
    }

    /// Whether `ch` may be the glyph at `index` of the `count` in `slot`.
    fn allows(&self, slot: usize, index: usize, count: usize, ch: char) -> bool {
        let lead = slot == 0 && index == 0 && count > 1 && ch == '0';
        self.slots[slot].chars.contains(ch) && (self.leading_zero || !lead)
    }

    /// A number: `int.0..=int.1` digits without a leading zero, then a
    /// point and exactly `decimals` digits when that isn't 0, then `suffix`
    /// (`'%'`).
    pub fn number(int: (usize, usize), decimals: usize, suffix: Option<char>) -> Self {
        const DIGITS: &str = "0123456789";
        let mut slots = vec![Slot::new(DIGITS, int.0, int.1)];
        if decimals > 0 {
            slots.push(Slot::new(".", 1, 1));
            slots.push(Slot::new(DIGITS, decimals, decimals));
        }
        if let Some(s) = suffix {
            slots.push(Slot::new(&s.to_string(), 1, 1));
        }
        Self {
            leading_zero: false,
            ..Self::new(slots)
        }
    }

    /// Every char some slot allows, each once.
    pub fn chars(&self) -> String {
        let mut out = String::new();
        for c in self.slots.iter().flat_map(|s| s.chars.chars()) {
            if !out.contains(c) {
                out.push(c);
            }
        }
        out
    }
}

/// One template: a glyph in its cell.
#[derive(Clone, Debug)]
struct Tpl {
    ch: char,
    w: usize,
    h: usize,
    /// Centred, unit norm.
    unit: Vec<f32>,
    /// Σ(t − mean)² before that: the glyph's own contrast.
    spread: f32,
    /// The value of an empty pixel in `unit`.
    empty: f32,
    /// Where the pen and the baseline are in the cell.
    pen: f32,
    base: f32,
    /// Pen advance, px.
    adv: f32,
}

/// The templates a line is read against.
#[derive(Clone, Debug, Default)]
pub struct GlyphSet {
    glyphs: Vec<Tpl>,
    /// Pair kerning, px.
    kerning: HashMap<(char, char), f32>,
    /// How alike two chars' templates are set at one pen: their NCC.
    alike: HashMap<(char, char), f32>,
}

/// NCC of two templates with their pens and baselines together, over the
/// box that holds both (each is empty outside its cell).
fn likeness(a: &Tpl, b: &Tpl) -> f32 {
    // b's top-left in a's cell
    let (dx, dy) = ((a.pen - b.pen).round() as i64, (a.base - b.base).round() as i64);
    let (x0, y0) = (dx.min(0), dy.min(0));
    let (x1, y1) = ((a.w as i64).max(dx + b.w as i64), (a.h as i64).max(dy + b.h as i64));
    // a template's ink at a place of the box, as the feature map has it
    let ink = |t: &Tpl, x: i64, y: i64| {
        let inside = x >= 0 && y >= 0 && (x as usize) < t.w && (y as usize) < t.h;
        let v = if inside { t.unit[y as usize * t.w + x as usize] } else { t.empty };
        (v - t.empty) * t.spread.sqrt()
    };
    let n = ((x1 - x0) * (y1 - y0)) as f32;
    let (mut sa, mut sb, mut saa, mut sbb, mut sab) = (0.0f32, 0.0, 0.0, 0.0, 0.0);
    for y in y0..y1 {
        for x in x0..x1 {
            let (p, q) = (ink(a, x, y), ink(b, x - dx, y - dy));
            sa += p;
            sb += q;
            saa += p * p;
            sbb += q * q;
            sab += p * q;
        }
    }
    let (va, vb) = (saa - sa * sa / n, sbb - sb * sb / n);
    if va <= 1e-6 || vb <= 1e-6 {
        return 0.0;
    }
    (sab - sa * sb / n) / (va * vb).sqrt()
}

/// Per pair of chars, the likeness of their first templates.
fn alike(glyphs: &[Tpl]) -> HashMap<(char, char), f32> {
    let mut firsts: Vec<&Tpl> = Vec::new();
    for g in glyphs {
        if firsts.iter().all(|f| f.ch != g.ch) {
            firsts.push(g);
        }
    }
    let mut out = HashMap::new();
    for a in &firsts {
        for b in &firsts {
            if a.ch != b.ch {
                out.insert((a.ch, b.ch), likeness(a, b));
            }
        }
    }
    out
}

/// A unit template's value where the image is empty (its least: coverage
/// is never below 0).
fn empty(unit: &[f32]) -> f32 {
    unit.iter().copied().fold(f32::INFINITY, f32::min)
}

impl GlyphSet {
    /// `chars` of `font` as `style` sets them and `look` shows them, each
    /// at `phases` sub-pixel phases per axis (2: at 0 and ½ px, in x and
    /// in y). Chars the face lacks are left out.
    pub fn render(font: &Font, chars: &str, style: &Style, look: &Look, phases: usize) -> Self {
        let n = phases.max(1);
        let pad = look.margin();
        // (char, blurred layout image, pen x, baseline y, advance)
        let mut drawn: Vec<(char, Gray, f32, f32, f32)> = Vec::new();
        for ch in chars.chars() {
            let Some(adv) = font.advance(ch, style) else {
                continue;
            };
            for py in 0..n {
                for px in 0..n {
                    let phase = (px as f32 / n as f32, py as f32 / n as f32);
                    let l = font.layout(&ch.to_string(), style, phase);
                    let img = look.apply(&l.image.padded(pad));
                    drawn.push((ch, img, l.origin.0 + pad as f32, l.origin.1 + pad as f32, adv));
                }
            }
        }
        // One row range for the whole set, so every template sees the same
        // rows above and below its glyph: the set's ink, a pixel around.
        let inked = |img: &Gray, y: usize| (0..img.w).any(|x| img.get(x, y) > 0.1);
        let mut rows: Option<(i64, i64)> = None;
        for (_, img, _, base, _) in &drawn {
            let b = base.floor() as i64;
            for y in (0..img.h).filter(|&y| inked(img, y)) {
                let r = y as i64 - b;
                rows = Some(rows.map_or((r, r), |(lo, hi)| (lo.min(r), hi.max(r))));
            }
        }
        let Some((top, bottom)) = rows else {
            return Self::default();
        };
        let (top, bottom) = (top - 1, bottom + 1);
        let glyphs = drawn
            .into_iter()
            .filter_map(|(ch, img, pen, base, adv)| {
                // The cell: the glyph's advance, widened to its ink where
                // that overhangs. No margin beyond: the next column is the
                // neighbour's.
                let mut cols = (0..img.w).filter(|&x| (0..img.h).any(|y| img.get(x, y) > 0.1));
                let (il, ir) = (cols.clone().next()?, cols.next_back()?);
                let x0 = il.min(pen.floor() as usize);
                let x1 = (ir + 1).max((pen + adv).ceil() as usize).min(img.w);
                let y0 = (base.floor() as i64 + top).max(0) as usize;
                let y1 = ((base.floor() as i64 + bottom + 1).max(0) as usize).min(img.h);
                let cell = img.crop(x0, y0, x1 - x0, y1.saturating_sub(y0));
                let unit = unit(&cell)?;
                Some(Tpl {
                    ch,
                    w: cell.w,
                    h: cell.h,
                    empty: empty(&unit),
                    unit,
                    spread: spread(&cell),
                    pen: pen - x0 as f32,
                    base: base - y0 as f32,
                    adv,
                })
            })
            .collect::<Vec<_>>();
        let mut kerning = HashMap::new();
        for a in chars.chars() {
            for b in chars.chars() {
                let k = font.kerning(a, b, style);
                if k != 0.0 {
                    kerning.insert((a, b), k);
                }
            }
        }
        Self {
            alike: alike(&glyphs),
            glyphs,
            kerning,
        }
    }

    /// Templates given as images: each char's cell, its pen at the cell's
    /// left edge and its baseline at the bottom, with its advance in px.
    /// For glyphs that don't come from a [`Font`].
    pub fn from_images(glyphs: impl IntoIterator<Item = (char, Gray, f32)>) -> Self {
        let glyphs: Vec<Tpl> = glyphs
            .into_iter()
            .filter_map(|(ch, t, adv)| {
                let unit = unit(&t)?;
                Some(Tpl {
                    ch,
                    w: t.w,
                    h: t.h,
                    empty: empty(&unit),
                    unit,
                    spread: spread(&t),
                    pen: 0.0,
                    base: t.h as f32,
                    adv,
                })
            })
            .collect();
        Self {
            alike: alike(&glyphs),
            glyphs,
            kerning: HashMap::new(),
        }
    }

    /// How clearly a glyph of `ch` that scored `score` is not `other`,
    /// which scored `other_score` at the same spot: the gap as a share of
    /// the most the two shapes allow. 1: the template itself against
    /// `other`'s; 0: a toss-up.
    fn clear_of(&self, ch: char, score: f32, other: char, other_score: f32) -> f32 {
        let alike = self.alike.get(&(ch, other)).copied().unwrap_or(0.0);
        (score - other_score) / (1.0 - alike).max(0.02)
    }

    /// Whether the set has a template of `ch`.
    pub fn has(&self, ch: char) -> bool {
        self.glyphs.iter().any(|g| g.ch == ch)
    }

    pub fn is_empty(&self) -> bool {
        self.glyphs.is_empty()
    }
}

/// Σ(v − mean)² of an image.
fn spread(g: &Gray) -> f32 {
    let n = g.v.len().max(1) as f32;
    let mean = g.v.iter().sum::<f32>() / n;
    g.v.iter().map(|v| (v - mean).powi(2)).sum()
}

/// The matcher's tolerances.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Params {
    /// The lowest template score that counts as a hit.
    pub min_score: f32,
    /// A window counts only when its contrast is at least this share of
    /// its template's own (as amplitudes): NCC ignores contrast, so the
    /// faint texture behind the HUD can take a glyph's shape by chance.
    /// The band and the templates must be on one scale (ink 0..1 against
    /// coverage 0..1); 0 turns the floor off.
    pub min_contrast: f32,
    /// A hit must be the best within this many px left and right.
    pub peak_radius: usize,
    /// Subtracted per placed glyph: keeps the program from padding a
    /// string with weak hits.
    pub bias: f32,
    /// How far a glyph's pen may be from where the previous glyph's
    /// advance puts it, px.
    pub step_tol: f32,
    /// How far two neighbours' baselines may differ, px.
    pub base_tol: f32,
    /// The runner-up is looked for within this many px of a placed glyph.
    pub same_spot: f32,
    /// How far a second look may move a glyph from where the first read
    /// put it, px: the first read's pens are good to half a pixel, and a
    /// glyph free to wander finds another char's shape in its neighbour.
    pub reach: f32,
    /// A glyph at a line's free end that scores this much under the
    /// weakest of the others is no part of the line
    /// ([`LineRead::trimmed`]).
    pub stranger: f32,
}

impl Default for Params {
    fn default() -> Self {
        Self {
            min_score: 0.25,
            min_contrast: 0.3,
            peak_radius: 2,
            bias: 0.45,
            step_tol: 1.5,
            base_tol: 1.0,
            same_spot: 1.0,
            reach: 0.75,
            stranger: 0.2,
        }
    }
}

/// One read glyph.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlyphRead {
    pub ch: char,
    /// Its pen position in the band, px.
    pub x: f32,
    /// Its baseline in the band, px.
    pub y: f32,
    /// Its advance, px: the pen moves this far for the next glyph.
    pub advance: f32,
    /// The slot of the grammar it fills.
    pub slot: usize,
    /// NCC of its template, up to 1.
    pub score: f32,
    /// The next best char its slot allows at the same spot, and how much
    /// worse it scored (0: a toss-up); `None` when nothing else fits.
    pub runner_up: Option<(char, f32)>,
    /// How clearly it is this char and none other its slot allows: the
    /// least, over the others, of the score gap as a share of the most the
    /// two shapes allow (1: the template itself; 0: a toss-up; 1 when
    /// nothing else fits). The char it is least clear of need not be the
    /// runner-up: a small gap to a very different shape says more than
    /// the same gap to a twin.
    pub margin: f32,
}

/// A read line.
#[derive(Clone, Debug, PartialEq)]
pub struct LineRead {
    pub text: String,
    pub glyphs: Vec<GlyphRead>,
}

impl LineRead {
    /// The weakest glyph's score.
    pub fn score(&self) -> f32 {
        self.glyphs.iter().map(|g| g.score).fold(1.0, f32::min)
    }

    /// The least clear glyph's [`GlyphRead::margin`]: how close the line
    /// came to reading as something else.
    pub fn margin(&self) -> f32 {
        self.glyphs.iter().map(|g| g.margin).fold(1.0, f32::min)
    }

    /// The columns of the band the line's pens span: from the first
    /// glyph's pen to where the last one's advance ends.
    pub fn span(&self) -> (f32, f32) {
        match (self.glyphs.first(), self.glyphs.last()) {
            (Some(a), Some(b)) => (a.x, b.x + b.advance),
            _ => (0.0, 0.0),
        }
    }

    /// What the dynamic program maximised: Σ(score − `bias`). Compares
    /// reads of one band as different grammars: more of the band explained
    /// well is more.
    pub fn evidence(&self, bias: f32) -> f32 {
        self.glyphs.iter().map(|g| g.score - bias).sum()
    }

    /// The line without the glyphs at its free end that match far worse
    /// than the rest, and how many those were.
    ///
    /// What stands beside a value (a world marker's edge, a rock's rim)
    /// takes a digit's shape well enough to pass the matcher's floor, and
    /// a number that may have one digit more reads it as that digit:
    /// `2423` as `24236`. The line's own glyphs are drawn alike and score
    /// alike; the stranger scores well under them. So from the end the
    /// layout does not pin (`grammar.ends` for the last glyph,
    /// `grammar.starts` for the first), a glyph more than `gap` under the
    /// weakest of the others goes, while its slot keeps its least count
    /// and a number its first digit is no zero.
    pub fn trimmed(&self, grammar: &Grammar, gap: f32) -> (LineRead, usize) {
        let mut glyphs = self.glyphs.clone();
        let count = |g: &[GlyphRead], slot: usize| g.iter().filter(|o| o.slot == slot).count();
        loop {
            let n = glyphs.len();
            if n < 2 {
                break;
            }
            let weakest = |skip: usize| {
                let others = glyphs.iter().enumerate().filter(|(i, _)| *i != skip);
                others.map(|(_, g)| g.score).fold(1.0, f32::min)
            };
            let spare = |g: &GlyphRead| count(&glyphs, g.slot) > grammar.slots[g.slot].min.max(1);
            let (first, last) = (glyphs[0], glyphs[n - 1]);
            // without the first glyph the next one leads its slot
            let leads = |g: &GlyphRead| {
                grammar.allows(g.slot, 0, count(&glyphs, g.slot) - 1, g.ch)
            };
            if grammar.ends.is_none() && spare(&last) && last.score < weakest(n - 1) - gap {
                glyphs.pop();
            } else if grammar.starts.is_none()
                && spare(&first)
                && glyphs[1].slot == first.slot
                && leads(&glyphs[1])
                && first.score < weakest(0) - gap
            {
                glyphs.remove(0);
            } else {
                break;
            }
        }
        let dropped = self.glyphs.len() - glyphs.len();
        let text = glyphs.iter().map(|g| g.ch).collect();
        (LineRead { text, glyphs }, dropped)
    }
}

/// A template's score peak.
#[derive(Clone, Copy, Debug)]
struct Hit {
    ch: char,
    pen: f32,
    base: f32,
    adv: f32,
    score: f32,
}

/// A band with every template's scores worked out once, to read as several
/// grammars (an exact shape first, a looser one if that fails).
pub struct Line<'a> {
    set: &'a GlyphSet,
    p: Params,
    /// Per template: its best score over the rows at each x (empty when it
    /// doesn't fit the band).
    scores: Vec<Vec<f32>>,
    hits: Vec<Hit>,
}

impl<'a> Line<'a> {
    /// Slide `set`'s templates of `chars` over `band`. Reading a grammar
    /// whose chars aren't all in `chars` reads without them.
    pub fn new(band: &Gray, set: &'a GlyphSet, chars: &str, p: &Params) -> Self {
        let stats = Stats::new(band);
        // per template size: each window's √Σ(v − mean)² (NaN: flat)
        let mut sds: HashMap<(usize, usize), Vec<f32>> = HashMap::new();
        let mut scores = Vec::with_capacity(set.glyphs.len());
        let mut hits = Vec::new();
        let mut dots = Vec::new();
        for g in &set.glyphs {
            if !chars.contains(g.ch) || g.w > band.w || g.h > band.h {
                scores.push(Vec::new());
                continue;
            }
            let (nx, ny) = (band.w - g.w + 1, band.h - g.h + 1);
            let sd = sds.entry((g.w, g.h)).or_insert_with(|| {
                let mut sd = Vec::with_capacity(nx * ny);
                for y in 0..ny {
                    sd.extend((0..nx).map(|x| {
                        let var = stats.var(x, y, g.w, g.h);
                        if var > 1e-6 { var.sqrt() as f32 } else { f32::NAN }
                    }));
                }
                sd
            });
            let mut best = vec![0.0f32; nx];
            let mut row = vec![0usize; nx];
            dots.resize(nx, 0.0f32);
            // √ of the least Σ(v − mean)² a window must have
            let floor = p.min_contrast * g.spread.sqrt();
            for (y, sd) in sd.chunks_exact(nx).enumerate() {
                row_dots(band, &g.unit, g.w, g.h, 0, y, &mut dots);
                for x in 0..nx {
                    let v = dots[x] / sd[x];
                    if v > best[x] && sd[x] >= floor {
                        best[x] = v;
                        row[x] = y;
                    }
                }
            }
            for x in 0..nx {
                let v = best[x];
                let lo = x.saturating_sub(p.peak_radius);
                let hi = (x + p.peak_radius + 1).min(nx);
                if v >= p.min_score && best[lo..hi].iter().all(|&o| o <= v) {
                    hits.push(Hit {
                        ch: g.ch,
                        pen: x as f32 + g.pen,
                        base: row[x] as f32 + g.base,
                        adv: g.adv,
                        score: v,
                    });
                }
            }
            scores.push(best);
        }
        hits.sort_by(|a, b| a.pen.total_cmp(&b.pen));
        Self {
            set,
            p: *p,
            scores,
            hits,
        }
    }

    /// The best string of `grammar` on the band; `None` when none fits.
    pub fn read(&self, grammar: &Grammar) -> Option<LineRead> {
        let placed = self.place(grammar)?;
        let glyphs: Vec<GlyphRead> = placed
            .into_iter()
            .map(|(slot, h)| {
                let (runner_up, margin) = self.others(&h, &grammar.slots[slot].chars);
                GlyphRead {
                    ch: h.ch,
                    x: h.pen,
                    y: h.base,
                    advance: h.adv,
                    slot,
                    score: h.score,
                    runner_up,
                    margin,
                }
            })
            .collect();
        Some(LineRead {
            text: glyphs.iter().map(|g| g.ch).collect(),
            glyphs,
        })
    }

    /// The read with the most [`LineRead::evidence`] among `grammars`, and
    /// which of them it is: for a field whose values have several shapes.
    pub fn read_any(&self, grammars: &[Grammar]) -> Option<(usize, LineRead)> {
        grammars
            .iter()
            .enumerate()
            .filter_map(|(i, g)| self.read(g).map(|r| (i, r)))
            .max_by(|a, b| a.1.evidence(self.p.bias).total_cmp(&b.1.evidence(self.p.bias)))
    }

    /// The best other char of `allowed` where `h` was placed with how much
    /// worse than `h` it scores, and `h`'s margin over all of them.
    fn others(&self, h: &Hit, allowed: &str) -> (Option<(char, f32)>, f32) {
        let mut best: Option<(char, f32)> = None;
        let mut margin = 1.0f32;
        for (g, scores) in self.set.glyphs.iter().zip(&self.scores) {
            if g.ch == h.ch || !allowed.contains(g.ch) || scores.is_empty() {
                continue;
            }
            // this template's lefts that put its pen at the hit's
            let left = h.pen - g.pen;
            let lo = (left - self.p.same_spot).ceil().max(0.0) as usize;
            let hi = ((left + self.p.same_spot).floor().max(-1.0) + 1.0) as usize;
            for &s in scores.get(lo..hi.min(scores.len())).unwrap_or(&[]) {
                if best.is_none_or(|b| s > b.1) {
                    best = Some((g.ch, s));
                }
                margin = margin.min(self.set.clear_of(h.ch, h.score, g.ch, s));
            }
        }
        (best.map(|(c, s)| (c, h.score - s)), margin)
    }

    /// (slot, hit) per glyph of the best string.
    fn place(&self, grammar: &Grammar) -> Option<Vec<(usize, Hit)>> {
        let slots = &grammar.slots;
        let hits: Vec<Hit> = self
            .hits
            .iter()
            .filter(|h| slots.iter().any(|s| s.max > 0 && s.chars.contains(h.ch)))
            .copied()
            .collect();
        if slots.is_empty() || hits.is_empty() {
            return None;
        }
        // State (hit i, slot si, count cnt in the slot) at i * stride +
        // at[si] + cnt - 1: the best total ending there (NaN: none) and
        // where it came from.
        let mut at = Vec::with_capacity(slots.len());
        let mut stride = 0;
        for s in slots {
            at.push(stride);
            stride += s.max;
        }
        if stride == 0 {
            return None;
        }
        let key = |i: usize, si: usize, cnt: usize| i * stride + at[si] + cnt - 1;
        const NONE: usize = usize::MAX;
        let mut val = vec![f32::NAN; hits.len() * stride];
        let mut back = vec![NONE; hits.len() * stride];
        let better = |v: f32, than: f32| !v.is_nan() && (than.is_nan() || v > than);
        // slots a string may start in, end in, and step between: the ones
        // in between can all be left out
        let optional = |r: std::ops::Range<usize>| slots[r].iter().all(|s| s.min == 0);
        let ns = slots.len();
        let within = |pin: Option<(f32, f32)>, x: f32| pin.is_none_or(|(lo, hi)| x >= lo && x <= hi);
        // per (hit, slot): the best state that may leave the slot there
        let mut ends = vec![NONE; hits.len() * ns];
        let p = &self.p;
        let mut adjacent: Vec<usize> = Vec::new();
        for (i, c) in hits.iter().enumerate() {
            adjacent.clear();
            adjacent.extend((0..i).filter(|&j| {
                let q = &hits[j];
                let step = grammar.pitch.unwrap_or_else(|| {
                    q.adv + self.set.kerning.get(&(q.ch, c.ch)).copied().unwrap_or(0.0)
                });
                (c.pen - q.pen - step).abs() <= p.step_tol && (c.base - q.base).abs() <= p.base_tol
            }));
            let gain = c.score - p.bias;
            for (si, slot) in slots.iter().enumerate() {
                if slot.max == 0 || !slot.chars.contains(c.ch) {
                    continue;
                }
                // count 1: the string starts here, or an earlier slot ends
                // at a neighbour
                let (mut v1, mut from) = (f32::NAN, NONE);
                if optional(0..si) && within(grammar.starts, c.pen) {
                    v1 = gain;
                }
                for &j in &adjacent {
                    for sj in (0..si).rev() {
                        let e = ends[j * ns + sj];
                        if e != NONE && better(val[e] + gain, v1) {
                            (v1, from) = (val[e] + gain, e);
                        }
                        if slots[sj].min > 0 {
                            break;
                        }
                    }
                }
                val[key(i, si, 1)] = v1;
                back[key(i, si, 1)] = from;
                // count n: the same slot's count n - 1 at a neighbour
                for cnt in 2..=slot.max {
                    let (mut v, mut from) = (f32::NAN, NONE);
                    for &j in &adjacent {
                        // no second digit after a leading zero
                        if cnt == 2 && !grammar.allows(si, 0, 2, hits[j].ch) {
                            continue;
                        }
                        let k = key(j, si, cnt - 1);
                        if better(val[k] + gain, v) {
                            (v, from) = (val[k] + gain, k);
                        }
                    }
                    val[key(i, si, cnt)] = v;
                    back[key(i, si, cnt)] = from;
                }
                let mut pick = NONE;
                for cnt in slot.min.max(1)..=slot.max {
                    let k = key(i, si, cnt);
                    if better(val[k], if pick == NONE { f32::NAN } else { val[pick] }) {
                        pick = k;
                    }
                }
                ends[i * ns + si] = pick;
            }
        }
        // the best end: a slot after which every slot can be left out
        let mut end = NONE;
        for (i, c) in hits.iter().enumerate() {
            if !within(grammar.ends, c.pen + c.adv) {
                continue;
            }
            for si in (0..ns).filter(|&si| optional(si + 1..ns)) {
                let e = ends[i * ns + si];
                if e != NONE && better(val[e], if end == NONE { f32::NAN } else { val[end] }) {
                    end = e;
                }
            }
        }
        if end == NONE {
            return None;
        }
        let mut out = Vec::new();
        let mut k = end;
        loop {
            let (i, r) = (k / stride, k % stride);
            let si = (0..ns)
                .rev()
                .find(|&si| slots[si].max > 0 && at[si] <= r)
                .unwrap_or(0);
            out.push((si, hits[i]));
            match back[k] {
                NONE => break,
                prev => k = prev,
            }
        }
        out.reverse();
        Some(out)
    }
}

/// Read `band` as `grammar` with `set`: [`Line::new`] and [`Line::read`]
/// in one.
pub fn read_line(band: &Gray, set: &GlyphSet, grammar: &Grammar, p: &Params) -> Option<LineRead> {
    Line::new(band, set, &grammar.chars(), p).read(grammar)
}

/// NCC of the unit template `g` with its top-left at (x, y) of `band`;
/// `None` where it doesn't fit or the window is flat.
fn score_at(band: &Gray, g: &Tpl, x: i64, y: i64) -> Option<f32> {
    if x < 0 || y < 0 || x as usize + g.w > band.w || y as usize + g.h > band.h {
        return None;
    }
    let (mut dot, mut sum, mut sq) = (0.0f32, 0.0f32, 0.0f32);
    for (ty, u) in g.unit.chunks_exact(g.w).enumerate() {
        let at = (y as usize + ty) * band.w + x as usize;
        for (u, v) in u.iter().zip(&band.v[at..at + g.w]) {
            dot += u * v;
            sum += v;
            sq += v * v;
        }
    }
    let var = sq - sum * sum / (g.w * g.h) as f32;
    (var > 1e-6).then(|| dot / var.sqrt())
}

/// One char a glyph may be on one view: its best score within reach of
/// the glyph's place, and where.
#[derive(Clone, Copy, Debug)]
struct Cand {
    ch: char,
    score: f32,
    x: f32,
    y: f32,
    advance: f32,
}

/// Per glyph of `first`, every char its slot allows as `set` scores it on
/// `band`, best first. `None` when a glyph has no char that fits the band.
fn candidates(
    band: &Gray,
    first: &LineRead,
    grammar: &Grammar,
    set: &GlyphSet,
    p: &Params,
    shift: (f32, f32),
) -> Option<Vec<Vec<Cand>>> {
    // the integer offsets that put a template's `at` within reach of `want`
    let near = |want: f32, at: f32| {
        let d = want - at;
        ((d - p.reach).ceil() as i64)..=((d + p.reach).floor() as i64)
    };
    let mut out = Vec::with_capacity(first.glyphs.len());
    for (i, g) in first.glyphs.iter().enumerate() {
        // its index in its slot and the slot's count
        let index = first.glyphs[..i].iter().filter(|o| o.slot == g.slot).count();
        let count = first.glyphs.iter().filter(|o| o.slot == g.slot).count();
        let mut chars: Vec<Cand> = Vec::new();
        for t in &set.glyphs {
            if !grammar.allows(g.slot, index, count, t.ch) {
                continue;
            }
            for y in near(g.y - shift.1, t.base) {
                for x in near(g.x - shift.0, t.pen) {
                    let Some(score) = score_at(band, t, x, y) else { continue };
                    let at = Cand {
                        ch: t.ch,
                        score,
                        x: x as f32 + t.pen + shift.0,
                        y: y as f32 + t.base + shift.1,
                        advance: t.adv,
                    };
                    match chars.iter_mut().find(|c| c.ch == t.ch) {
                        Some(c) if c.score >= score => {}
                        Some(c) => *c = at,
                        None => chars.push(at),
                    }
                }
            }
        }
        if chars.is_empty() {
            return None;
        }
        chars.sort_by(|a, b| b.score.total_cmp(&a.score));
        out.push(chars);
    }
    Some(out)
}

/// The set of `sets` that explains the whole line best on `band` (a line
/// has one look), and what it says of each glyph.
fn opinion<'s>(
    band: &Gray,
    first: &LineRead,
    grammar: &Grammar,
    sets: &'s [GlyphSet],
    p: &Params,
    shift: (f32, f32),
) -> Option<(&'s GlyphSet, Vec<Vec<Cand>>)> {
    let mut best: Option<(f32, &GlyphSet, Vec<Vec<Cand>>)> = None;
    for set in sets {
        let Some(chars) = candidates(band, first, grammar, set, p, shift) else { continue };
        let total: f32 = chars.iter().map(|c| c[0].score).sum();
        if best.as_ref().is_none_or(|b| total > b.0) {
            best = Some((total, set, chars));
        }
    }
    best.map(|(_, set, chars)| (set, chars))
}

/// `first` decided again, glyph by glyph, on `band`: another view of the
/// band `first` was read on (the same pixels' geometry). Each glyph stays
/// within [`Params::reach`] of where it is and in its slot of `grammar`;
/// what it is, is whatever `sets` scores best there. Of several `sets`
/// (the looks or sizes the line may have, rendered at finer phases than a
/// first read can afford) the one that explains the whole line best decides
/// all of it: a line has one look. `None` when no set fits every glyph.
pub fn second_look(
    band: &Gray,
    first: &LineRead,
    grammar: &Grammar,
    sets: &[GlyphSet],
    p: &Params,
) -> Option<LineRead> {
    let (set, chars) = opinion(band, first, grammar, sets, p, (0.0, 0.0))?;
    let glyphs: Vec<GlyphRead> = chars
        .iter()
        .zip(&first.glyphs)
        .map(|(c, g)| GlyphRead {
            ch: c[0].ch,
            x: c[0].x,
            y: c[0].y,
            advance: c[0].advance,
            slot: g.slot,
            score: c[0].score,
            runner_up: c.get(1).map(|o| (o.ch, c[0].score - o.score)),
            margin: c[1..]
                .iter()
                .map(|o| set.clear_of(c[0].ch, c[0].score, o.ch, o.score))
                .fold(1.0, f32::min),
        })
        .collect();
    Some(LineRead {
        text: glyphs.iter().map(|g| g.ch).collect(),
        glyphs,
    })
}

/// One view of a line's band and the templates that view is read with.
#[derive(Clone, Copy, Debug)]
pub struct Witness<'a> {
    pub band: &'a Gray,
    pub sets: &'a [GlyphSet],
    /// Where this view's samples lie in the band the line was read on,
    /// px (x, y): (0.5, 0.5) for a view sampled half a pixel right and
    /// down, in which every glyph stands half a pixel left and up.
    pub shift: (f32, f32),
}

/// What several views of one line make of it together.
#[derive(Clone, Debug, PartialEq)]
pub struct Verdict {
    /// Each glyph as the views score it together: its score the mean of
    /// theirs, its margin the mean of its margins on each.
    pub line: LineRead,
    /// Per view given, whether it was heard: a view whose best reading
    /// of a digit scores under the floor does not show the line.
    pub heard: Vec<bool>,
    /// Whether every view heard reads every glyph as the line has it.
    pub unanimous: bool,
}

/// `first` decided by several views of its band together.
///
/// Two digits that differ by a hole or a gap a pixel wide (0, 6, 8, 9; 3
/// and 9; 5 and 6) are told apart by a hundredth of a score, and which of
/// them leads on one view turns on how the band happened to be sampled:
/// the same frame read half a pixel aside reads another digit. One view's
/// lead is therefore no verdict. Each view scores every char a glyph may
/// be ([`second_look`]'s way: the glyphs stay where `first` put them);
/// the char with the best mean score over the views is the glyph, and a
/// line the views do not all read alike is marked: a wrong digit seldom
/// leads on every view, a right one mostly does.
///
/// A view takes part when its weakest glyph that could be something else
/// scores `floor`: a point or a unit the grammar fixes says nothing about
/// whether the view shows the digits. `None` when no view does.
pub fn decide(
    first: &LineRead,
    grammar: &Grammar,
    witnesses: &[Witness],
    p: &Params,
    floor: f32,
) -> Option<Verdict> {
    /// A view heard: the set that explains the line best on it, and what
    /// that says of each glyph.
    struct Said<'a> {
        set: &'a GlyphSet,
        chars: Vec<Vec<Cand>>,
    }
    let mut heard = vec![false; witnesses.len()];
    let mut said: Vec<Said> = Vec::new();
    for (w, h) in witnesses.iter().zip(&mut heard) {
        let Some((set, chars)) =
            opinion(w.band, first, grammar, w.sets, p, w.shift)
        else {
            continue;
        };
        let weakest = chars
            .iter()
            .filter(|c| c.len() > 1)
            .map(|c| c[0].score)
            .fold(1.0, f32::min);
        if weakest >= floor {
            *h = true;
            said.push(Said { set, chars });
        }
    }
    if said.is_empty() {
        return None;
    }
    let n = said.len() as f32;
    let mut unanimous = true;
    let mut glyphs = Vec::with_capacity(first.glyphs.len());
    for (i, g) in first.glyphs.iter().enumerate() {
        // a char's score on a view: 0 where the view has none for it
        let on = |chars: &[Cand], ch: char| chars.iter().find(|c| c.ch == ch).map_or(0.0, |c| c.score);
        let mean = |ch: char| said.iter().map(|v| on(&v.chars[i], ch)).sum::<f32>() / n;
        let mut ranked: Vec<(char, f32)> =
            said[0].chars[i].iter().map(|c| (c.ch, mean(c.ch))).collect();
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
        let (ch, score) = ranked[0];
        unanimous &= said.iter().all(|v| v.chars[i][0].ch == ch);
        let margin = ranked[1..]
            .iter()
            .map(|&(other, _)| {
                said.iter()
                    .map(|v| v.set.clear_of(ch, on(&v.chars[i], ch), other, on(&v.chars[i], other)))
                    .sum::<f32>()
                    / n
            })
            .fold(1.0, f32::min);
        // where the first view heard puts it
        let at = &said[0].chars[i];
        let at = at.iter().find(|c| c.ch == ch).unwrap_or(&at[0]);
        glyphs.push(GlyphRead {
            ch,
            x: at.x,
            y: at.y,
            advance: at.advance,
            slot: g.slot,
            score,
            runner_up: ranked.get(1).map(|o| (o.0, score - o.1)),
            margin,
        });
    }
    Some(Verdict {
        line: LineRead {
            text: glyphs.iter().map(|g| g.ch).collect(),
            glyphs,
        },
        heard,
        unanimous,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::read::font::toy;

    /// The toy face at a cell per pixel, unblurred, one phase.
    fn style() -> Style {
        Style::new(8.0)
    }

    fn set(chars: &str) -> GlyphSet {
        GlyphSet::render(&toy::font(), chars, &style(), &Look::blurred(0.0), 1)
    }

    /// `text` drawn by the toy face `at` (x, y) px into a `w` x 13 band.
    fn band(text: &str, w: usize, at: (f32, f32)) -> Gray {
        let l = toy::font().layout(text, &style(), (at.0.fract(), at.1.fract()));
        let mut out = Gray::new(w, 13);
        let (dx, dy) = (at.0 as usize, at.1 as usize);
        for y in 0..l.image.h.min(13 - dy) {
            for x in 0..l.image.w.min(w - dx) {
                out.v[(y + dy) * w + x + dx] = l.image.get(x, y);
            }
        }
        out
    }

    const ALL: &str = "0123578.%";

    /// The toy face is drawn on the pixel grid, 6 px a glyph: pens are
    /// exact, and the default tolerance would be a quarter of the pitch.
    fn params() -> Params {
        Params {
            step_tol: 0.6,
            ..Params::default()
        }
    }

    #[test]
    fn reads_a_line_of_its_grammar() {
        let g = Grammar::number((1, 3), 2, Some('%'));
        let read = read_line(&band("10.75%", 48, (3.0, 1.0)), &set(ALL), &g, &params())
            .unwrap();
        assert_eq!(read.text, "10.75%");
        assert_eq!(
            read.glyphs.iter().map(|g| g.slot).collect::<Vec<_>>(),
            vec![0, 0, 1, 2, 2, 3]
        );
        assert!(read.score() > 0.99, "{}", read.score());
        // pens step by the face's advances: 6 px, 4 after the point
        let pens: Vec<f32> = read.glyphs.iter().map(|g| g.x - read.glyphs[0].x).collect();
        assert_eq!(pens, vec![0.0, 6.0, 12.0, 16.0, 22.0, 28.0]);
    }

    #[test]
    fn a_literal_freed_has_rivals_for_its_digits() {
        let literal = Grammar::literal("10%");
        assert!(literal.is_literal());
        let freed = literal.freed();
        assert!(!freed.is_literal());
        assert_eq!(freed.slots[2], Slot::new("%", 1, 1));
        let b = band("10%", 30, (2.0, 1.0));
        // alone the literal's 0 has no rival; freed, the 8 is one
        let alone = read_line(&b, &set(ALL), &literal, &params()).unwrap();
        assert_eq!(alone.margin(), 1.0);
        let told = read_line(&b, &set(ALL), &freed, &params()).unwrap();
        assert_eq!(told.text, "10%");
        assert!(told.margin() < 1.0, "{}", told.margin());
    }

    #[test]
    fn a_line_outside_the_grammar_reads_nothing() {
        // three digits wanted, two on the band
        let g = Grammar::new(vec![Slot::new("0178", 3, 3)]);
        assert_eq!(
            read_line(&band("17", 30, (2.0, 1.0)), &set(ALL), &g, &params()),
            None
        );
        // nothing on the band
        assert_eq!(
            read_line(&Gray::new(30, 13), &set(ALL), &g, &params()),
            None
        );
    }

    #[test]
    fn close_glyphs_keep_a_runner_up_and_its_margin() {
        // 0 and 8 differ by the middle bar: each is the other's runner-up
        let g = Grammar::new(vec![Slot::new("0178", 1, 2)]);
        let read = read_line(&band("80", 30, (2.0, 1.0)), &set(ALL), &g, &params())
            .unwrap();
        assert_eq!(read.text, "80");
        let (r0, r1) = (read.glyphs[0].runner_up.unwrap(), read.glyphs[1].runner_up.unwrap());
        assert_eq!((r0.0, r1.0), ('0', '8'));
        assert!(r0.1 > 0.02 && r0.1 < 0.5, "{r0:?}");
        // the band is the templates themselves: each glyph is as clear of
        // its twin as the two shapes allow, small as the score gap is
        assert!(read.margin() > 0.7, "{}", read.margin());
        // a slot of one char has no runner-up
        let only = Grammar::new(vec![Slot::new("8", 1, 1), Slot::new("0", 1, 1)]);
        let read = read_line(&band("80", 30, (2.0, 1.0)), &set(ALL), &only, &params())
            .unwrap();
        assert!(read.glyphs.iter().all(|g| g.runner_up.is_none()));
        assert_eq!(read.margin(), 1.0);
    }

    #[test]
    fn an_optional_slot_may_be_left_out() {
        let g = Grammar::new(vec![
            Slot::new("0123578", 1, 3),
            Slot::new(".", 0, 1),
            Slot::new("0123578", 0, 2),
            Slot::new("%", 1, 1),
        ]);
        let s = set(ALL);
        let p = params();
        for text in ["7%", "35%", "1.5%", "20.75%"] {
            let read = read_line(&band(text, 48, (3.0, 2.0)), &s, &g, &p).unwrap();
            assert_eq!(read.text, text);
        }
    }

    #[test]
    fn glyphs_chain_by_the_fonts_advance() {
        let g = Grammar::new(vec![Slot::new("0123578", 1, 4)]);
        let s = set(ALL);
        let p = params();
        // two digits where the face puts them, and two a gap apart: the
        // gap breaks the chain, the longer run on its left is the line
        let mut b = band("12", 48, (2.0, 1.0));
        let far = band("7", 48, (22.0, 1.0));
        for (o, v) in b.v.iter_mut().zip(&far.v) {
            *o = o.max(*v);
        }
        assert_eq!(read_line(&b, &s, &g, &p).unwrap().text, "12");
        // a fixed pitch overrides the advances: the same band read at the
        // pitch that joins them reads through the gap
        let wide = Grammar {
            pitch: Some(10.0),
            ..g.clone()
        };
        let spaced = {
            let mut b = Gray::new(48, 13);
            for (i, ch) in ["5", "3", "8"].iter().enumerate() {
                let one = band(ch, 48, (2.0 + 10.0 * i as f32, 1.0));
                for (o, v) in b.v.iter_mut().zip(&one.v) {
                    *o = o.max(*v);
                }
            }
            b
        };
        assert_eq!(read_line(&spaced, &s, &wide, &p).unwrap().text, "538");
        assert_eq!(read_line(&spaced, &s, &g, &p).unwrap().text.len(), 1);
    }

    #[test]
    fn half_a_pixel_off_the_grid_still_reads() {
        // the band drawn at a half-pixel phase, the set with both phases
        let look = Look::blurred(0.5);
        let s = GlyphSet::render(&toy::font(), ALL, &style(), &look, 2);
        let g = Grammar::number((1, 3), 2, None);
        let b = band("28.15", 48, (3.5, 1.5)).blur(0.5);
        let read = read_line(&b, &s, &g, &params()).unwrap();
        assert_eq!(read.text, "28.15");
        // short of 1 only by the neighbours' blur reaching into a cell
        assert!(read.score() > 0.8, "{}", read.score());
        // with the whole-pixel phase alone the thin strokes match worse
        let whole = GlyphSet::render(&toy::font(), ALL, &style(), &look, 1);
        let coarse = read_line(&b, &whole, &g, &params()).map_or(0.0, |r| r.score());
        assert!(coarse < read.score() - 0.1, "{coarse}");
    }

    #[test]
    fn faint_texture_is_not_a_glyph() {
        let g = Grammar::new(vec![Slot::new("0123578", 1, 4)]);
        let s = set(ALL);
        // the line at a tenth of the templates' contrast: the same shapes,
        // and NCC alone would read them
        let faint = band("3175", 40, (4.0, 2.0)).map(|v| v * 0.1);
        assert_eq!(read_line(&faint, &s, &g, &params()), None);
        let any = Params {
            min_contrast: 0.0,
            ..params()
        };
        assert_eq!(read_line(&faint, &s, &g, &any).unwrap().text, "3175");
        // a faint digit beside a full one doesn't join it
        let mut both = band("31", 40, (4.0, 2.0));
        let dim = band("7", 40, (16.0, 2.0));
        for (o, v) in both.v.iter_mut().zip(&dim.v) {
            *o = o.max(v * 0.1);
        }
        assert_eq!(read_line(&both, &s, &g, &params()).unwrap().text, "31");
        assert_eq!(read_line(&both, &s, &g, &any).unwrap().text, "317");
    }

    #[test]
    fn a_line_reads_as_several_grammars() {
        let s = set(ALL);
        let b = band("7.25", 40, (2.0, 1.0));
        let line = Line::new(&b, &s, ALL, &params());
        assert_eq!(line.read(&Grammar::number((1, 3), 2, None)).unwrap().text, "7.25");
        assert_eq!(line.read(&Grammar::number((1, 1), 0, None)).unwrap().text.len(), 1);
        assert_eq!(line.read(&Grammar::number((1, 3), 2, Some('%'))), None);
    }

    #[test]
    fn templates_from_images_read_too() {
        // the toy digits cut to 6 px cells by hand
        let cell = |ch: char| {
            let l = toy::font().layout(&ch.to_string(), &style(), (0.0, 0.0));
            (ch, l.image.crop(l.origin.0 as usize, 1, 6, 9), 6.0)
        };
        let s = GlyphSet::from_images("0123578".chars().map(cell));
        assert!(s.has('7') && !s.has('%') && !s.is_empty());
        let g = Grammar::new(vec![Slot::new("0123578", 1, 4)]);
        let read = read_line(&band("3175", 40, (4.0, 2.0)), &s, &g, &params()).unwrap();
        assert_eq!(read.text, "3175");
    }

    #[test]
    fn a_number_has_no_leading_zero_and_a_lone_zero_is_one() {
        let n = Grammar::number((1, 3), 0, None);
        let read = |text: &str, g: &Grammar| {
            read_line(&band(text, 40, (3.0, 1.0)), &set(ALL), g, &params()).map(|r| r.text)
        };
        // a 0 before the 7 is a glyph to a plain run and never a number's
        // first digit
        assert!(read("07", &n).is_some_and(|t| !t.starts_with('0')));
        let run = Grammar::new(vec![Slot::new("0123578", 1, 3)]);
        assert_eq!(read("07", &run).as_deref(), Some("07"));
        assert_eq!(read("0", &n).as_deref(), Some("0"));
        assert_eq!(read("70", &n).as_deref(), Some("70"));
    }

    #[test]
    fn a_literal_reads_only_itself_and_the_grammars_share_a_line() {
        let g = [Grammar::number((1, 2), 0, Some('%')), Grammar::literal("100%")];
        let (s, p) = (set(ALL), params());
        let any = |text: &str| {
            let b = band(text, 48, (3.0, 1.0));
            Line::new(&b, &s, ALL, &p).read_any(&g).map(|(i, r)| (i, r.text))
        };
        assert_eq!(any("100%"), Some((1, "100%".to_string())));
        assert_eq!(any("57%"), Some((0, "57%".to_string())));
        // the literal alone doesn't read another number of its length
        let b = band("107%", 48, (3.0, 1.0));
        let other = read_line(&b, &s, &g[1], &p);
        assert!(other.as_ref().is_none_or(|r| r.score() < 0.9), "{other:?}");
    }

    #[test]
    fn a_pinned_line_is_not_read_elsewhere() {
        let n = Grammar::number((1, 3), 0, None);
        let (s, p) = (set(ALL), params());
        let at = |x: f32, g: &Grammar| read_line(&band("17", 48, (x, 1.0)), &s, g, &p).map(|r| r.text);
        let free = read_line(&band("17", 48, (3.0, 1.0)), &s, &n, &p).unwrap();
        let (x0, x1) = free.span();
        let (left, right) = (n.clone().starting(x0, 1.0), n.clone().ending(x1, 1.0));
        for g in [&left, &right] {
            assert_eq!(at(3.0, g).as_deref(), Some("17"));
            // half a glyph on, no glyph starts or ends where the line
            // must: it doesn't read as one of its halves either
            let off = read_line(&band("17", 48, (6.0, 1.0)), &s, g, &p);
            assert!(off.as_ref().is_none_or(|r| r.score() < 0.8), "{off:?}");
        }
        assert_eq!(at(6.0, &n).as_deref(), Some("17"));
        // a glyph on, the 1 ends where the line must: the pin can't know
        // that a digit is missing, only where the line is
        assert_eq!(at(9.0, &right).as_deref(), Some("1"));
    }

    #[test]
    fn a_second_look_decides_what_the_glyphs_are_on_another_view() {
        let n = Grammar::number((1, 3), 0, None);
        let (s, p) = (set(ALL), params());
        // the ink shows a filled 0 as an 8; the clear view shows the 0
        let first = read_line(&band("788", 48, (3.0, 1.0)), &s, &n, &p).unwrap();
        assert_eq!(first.text, "788");
        let view = band("708", 48, (3.0, 1.0));
        let again = second_look(&view, &first, &n, std::slice::from_ref(&s), &p).unwrap();
        assert_eq!(again.text, "708");
        assert!(again.score() > 0.99, "{}", again.score());
        // where and how many are the first read's
        for (a, b) in again.glyphs.iter().zip(&first.glyphs) {
            assert_eq!((a.x, a.slot), (b.x, b.slot));
        }
        // out of reach of the first read's places nothing is looked at
        let off = band("708", 48, (6.0, 1.0));
        let moved = second_look(&off, &first, &n, std::slice::from_ref(&s), &p);
        assert!(moved.as_ref().is_none_or(|r| r.score() < 0.9), "{moved:?}");
        // a number's first digit of several stays no 0
        let zero = band("088", 48, (3.0, 1.0));
        let kept = second_look(&zero, &first, &n, std::slice::from_ref(&s), &p).unwrap();
        assert!(!kept.text.starts_with('0'), "{}", kept.text);
        // of two sets, the one that fits the line reads all of it
        let other = GlyphSet::render(&toy::font(), ALL, &style(), &Look::blurred(1.2), 1);
        let both = second_look(&view, &first, &n, &[other, s.clone()], &p).unwrap();
        assert_eq!(both.text, "708");
        assert!(both.score() > 0.99, "{}", both.score());
    }

    #[test]
    fn views_decide_together_and_say_when_they_differ() {
        let n = Grammar::number((1, 3), 0, None);
        let (s, p) = (set(ALL), params());
        let sets = std::slice::from_ref(&s);
        let first = read_line(&band("788", 48, (3.0, 1.0)), &s, &n, &p).unwrap();
        let (ink, view) = (band("788", 48, (3.0, 1.0)), band("708", 48, (3.0, 1.0)));
        let on = |band| Witness { band, sets, shift: (0.0, 0.0) };
        // two views that show the same line: it, and unanimous
        let same = decide(&first, &n, &[on(&ink), on(&ink)], &p, 0.6).unwrap();
        assert_eq!((same.line.text.as_str(), same.unanimous), ("788", true));
        assert_eq!(same.heard, vec![true, true]);
        assert!(same.line.margin() > 0.7, "{}", same.line.margin());
        // one shows an 8, one a 0: a toss-up between the two, and marked
        let split = decide(&first, &n, &[on(&ink), on(&view)], &p, 0.6).unwrap();
        assert!(!split.unanimous);
        assert!(split.line.glyphs[1].margin.abs() < 0.05, "{:?}", split.line.glyphs[1]);
        assert!(split.line.glyphs[0].margin > 0.7 && split.line.glyphs[2].margin > 0.7);
        // two against one: the two decide, and the line stays marked
        let two = decide(&first, &n, &[on(&ink), on(&view), on(&view)], &p, 0.6).unwrap();
        assert_eq!((two.line.text.as_str(), two.unanimous), ("708", false));
        // a view that does not show the line is not heard, and nothing
        // heard is no verdict
        let blank = Gray::new(48, 13);
        let alone = decide(&first, &n, &[on(&ink), on(&blank)], &p, 0.6).unwrap();
        assert_eq!((alone.line.text.as_str(), alone.heard.clone()), ("788", vec![true, false]));
        assert_eq!(decide(&first, &n, &[on(&blank)], &p, 0.6), None);
    }

    #[test]
    fn a_view_is_judged_by_its_digits_not_by_what_the_grammar_fixes() {
        let n = Grammar::number((1, 2), 1, None);
        let (s, p) = (set(ALL), params());
        let sets = std::slice::from_ref(&s);
        let first = read_line(&band("7.8", 48, (3.0, 1.0)), &s, &n, &p).unwrap();
        assert_eq!(first.text, "7.8");
        // on the view a bar stands where the point was: its digits still
        // show the line
        let mut view = band("7.8", 48, (3.0, 1.0));
        let point = first.glyphs[1];
        for y in 0..view.h {
            for x in point.x as usize..(point.x + point.advance) as usize {
                view.v[y * view.w + x] = if y == 2 { 1.0 } else { 0.0 };
            }
        }
        let v = decide(&first, &n, &[Witness { band: &view, sets, shift: (0.0, 0.0) }], &p, 0.6);
        let v = v.unwrap();
        assert_eq!((v.line.text.as_str(), v.heard.clone()), ("7.8", vec![true]));
        assert!(v.line.glyphs[1].score < 0.6, "{:?}", v.line.glyphs[1]);
    }

    #[test]
    fn a_view_sampled_aside_is_read_where_its_glyphs_stand() {
        let n = Grammar::number((1, 3), 0, None);
        let (s, p) = (set(ALL), params());
        let sets = std::slice::from_ref(&s);
        let first = read_line(&band("708", 48, (3.0, 1.0)), &s, &n, &p).unwrap();
        // the same line sampled a pixel right and down stands a pixel
        // left and up in its view
        let aside = band("708", 48, (2.0, 0.0));
        let told = Witness { band: &aside, sets, shift: (1.0, 1.0) };
        let v = decide(&first, &n, &[told], &p, 0.6).unwrap();
        assert_eq!(v.line.text, "708");
        assert!(v.line.score() > 0.99, "{}", v.line.score());
        // and is given back where the line was read
        assert_eq!(v.line.glyphs[0].x, first.glyphs[0].x);
        // untold, the glyphs are out of reach
        let untold = Witness { band: &aside, sets, shift: (0.0, 0.0) };
        let off = decide(&first, &n, &[untold], &p, 0.6);
        assert!(off.as_ref().is_none_or(|v| v.line.score() < 0.9), "{off:?}");
    }

    #[test]
    fn a_stranger_at_a_lines_free_end_is_cut_off() {
        // a line of glyphs with these scores, all in the grammar's slot 0
        let line = |scores: &[f32], chars: &str| {
            let glyphs: Vec<GlyphRead> = scores
                .iter()
                .zip(chars.chars())
                .enumerate()
                .map(|(i, (&score, ch))| GlyphRead {
                    ch,
                    x: 6.0 * i as f32,
                    y: 10.0,
                    advance: 6.0,
                    slot: 0,
                    score,
                    runner_up: None,
                    margin: 1.0,
                })
                .collect();
            LineRead { text: chars.into(), glyphs }
        };
        let n = Grammar::number((1, 6), 0, None);
        let cut = |l: &LineRead, g: &Grammar| {
            let (t, dropped) = l.trimmed(g, 0.2);
            (t.text, dropped)
        };
        // clutter after the last digit scores far under the digits
        let l = line(&[0.9, 0.88, 0.91, 0.9, 0.5], "24236");
        assert_eq!(cut(&l, &n), ("2423".into(), 1));
        // a line that is weak all over keeps its end
        let weak = line(&[0.6, 0.55, 0.6, 0.5], "2423");
        assert_eq!(cut(&weak, &n), ("2423".into(), 0));
        // an end the layout pins is the line's
        assert_eq!(cut(&l, &n.clone().ending(30.0, 2.0)), ("24236".into(), 0));
        // from the left, when that end is free; never down to a leading 0
        let lead = line(&[0.5, 0.9, 0.9], "753");
        assert_eq!(cut(&lead, &n), ("53".into(), 1));
        assert_eq!(cut(&lead, &n.clone().starting(0.0, 2.0)), ("753".into(), 0));
        assert_eq!(cut(&line(&[0.5, 0.9, 0.9], "703"), &n), ("703".into(), 0));
        // a slot keeps its least count
        let two = Grammar::new(vec![Slot::new("0123456789", 2, 2)]);
        assert_eq!(cut(&line(&[0.9, 0.5], "24"), &two), ("24".into(), 0));
    }

    #[test]
    fn a_margin_is_the_gap_as_a_share_of_what_two_shapes_allow() {
        let s = set(ALL);
        // twins are more alike than strangers, and nothing is its own other
        let (twins, strangers) = (s.alike[&('8', '0')], s.alike[&('8', '1')]);
        assert!(twins > strangers, "{twins} {strangers}");
        assert!(!s.alike.contains_key(&('8', '8')));
        assert!((s.alike[&('0', '8')] - twins).abs() < 1e-4);
        // the template itself against its twin: all the gap there can be
        assert!((s.clear_of('8', 1.0, '0', twins) - 1.0).abs() < 1e-4);
        assert_eq!(s.clear_of('8', 0.7, '0', 0.7), 0.0);
        // the same gap says less against a stranger
        assert!(s.clear_of('8', 0.8, '1', 0.75) < s.clear_of('8', 0.8, '0', 0.75));
    }
}
