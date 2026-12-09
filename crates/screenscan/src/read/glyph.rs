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
}

impl Grammar {
    pub fn new(slots: Vec<Slot>) -> Self {
        Self { slots, pitch: None }
    }

    /// A number: `int.0..=int.1` digits, then a point and exactly
    /// `decimals` digits when that isn't 0, then `suffix` (`'%'`).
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
        Self::new(slots)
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
                Some(Tpl {
                    ch,
                    w: cell.w,
                    h: cell.h,
                    unit: unit(&cell)?,
                    spread: spread(&cell),
                    pen: pen - x0 as f32,
                    base: base - y0 as f32,
                    adv,
                })
            })
            .collect();
        let mut kerning = HashMap::new();
        for a in chars.chars() {
            for b in chars.chars() {
                let k = font.kerning(a, b, style);
                if k != 0.0 {
                    kerning.insert((a, b), k);
                }
            }
        }
        Self { glyphs, kerning }
    }

    /// Templates given as images: each char's cell, its pen at the cell's
    /// left edge and its baseline at the bottom, with its advance in px.
    /// For glyphs that don't come from a [`Font`].
    pub fn from_images(glyphs: impl IntoIterator<Item = (char, Gray, f32)>) -> Self {
        Self {
            glyphs: glyphs
                .into_iter()
                .filter_map(|(ch, t, adv)| {
                    Some(Tpl {
                        ch,
                        w: t.w,
                        h: t.h,
                        unit: unit(&t)?,
                        spread: spread(&t),
                        pen: 0.0,
                        base: t.h as f32,
                        adv,
                    })
                })
                .collect(),
            kerning: HashMap::new(),
        }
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
        }
    }
}

/// One read glyph.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlyphRead {
    pub ch: char,
    /// Its pen position in the band, px.
    pub x: f32,
    /// The slot of the grammar it fills.
    pub slot: usize,
    /// NCC of its template, up to 1.
    pub score: f32,
    /// The next best char its slot allows at the same spot, and how much
    /// worse it scored (0: a toss-up); `None` when nothing else fits.
    pub runner_up: Option<(char, f32)>,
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

    /// The smallest runner-up margin: how close the line came to reading
    /// as something else (1 when no glyph has a runner-up).
    pub fn margin(&self) -> f32 {
        self.glyphs
            .iter()
            .filter_map(|g| g.runner_up.map(|r| r.1))
            .fold(1.0, f32::min)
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
            .map(|(slot, h)| GlyphRead {
                ch: h.ch,
                x: h.pen,
                slot,
                score: h.score,
                runner_up: self.runner_up(&h, &grammar.slots[slot].chars),
            })
            .collect();
        Some(LineRead {
            text: glyphs.iter().map(|g| g.ch).collect(),
            glyphs,
        })
    }

    /// The best other char of `allowed` where `h` was placed, and how much
    /// worse than `h` it scores.
    fn runner_up(&self, h: &Hit, allowed: &str) -> Option<(char, f32)> {
        let mut best: Option<(char, f32)> = None;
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
            }
        }
        best.map(|(c, s)| (c, h.score - s))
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
                if optional(0..si) {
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
        for i in 0..hits.len() {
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
        assert!((read.margin() - r0.1.min(r1.1)).abs() < 1e-6);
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
}
