//! Closed-vocabulary matching: a band that shows one of a known list of
//! strings (an ore's name, a difficulty label) is matched against each of
//! them rendered in the game's font, and the best is taken, with its score
//! and its margin over the runner-up.
//!
//! Two ways to score a candidate, because they fail differently
//! ([`Fit`]): against the window it covers (blind to what else is on the
//! band, so `ICE` fits `ICE (RAW)` perfectly), or against the whole band
//! (ink the candidate doesn't explain counts against it, so does clutter
//! from a neighbour or a world marker over the band).

use std::ops::Range;

use super::font::{Font, Look, Style};
use super::image::{Gray, Scorer, Stats, Template, row_dots};

/// What a candidate's score is taken over.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Fit {
    /// The candidate's own window, slid over the band: NCC there.
    Window,
    /// The whole band against the candidate drawn on an empty band, slid:
    /// tells a string from a longer one that starts with it.
    #[default]
    Band,
}

struct Word {
    text: String,
    /// One rendering per style and phase, the first style's whole-pixel
    /// one first: as the look shows it, with the look's margin.
    images: Vec<Gray>,
}

/// How many of the best words by their first rendering are scored with
/// every rendering.
const REFINED: usize = 4;

/// How far from its first rendering's best place a word's other renderings
/// are looked for, px (x, y): another phase or a few percent of size moves
/// a word by a pixel or two, and sliding each over the whole band again
/// was most of a panel's read time.
const NEAR: (i64, i64) = (4, 2);

/// The strings a band can show, rendered.
pub struct Vocabulary {
    words: Vec<Word>,
    /// How alike two words look, row-major: the NCC of their first
    /// renderings at the alignment that suits them best.
    alike: Vec<f32>,
    /// The empty px a rendering has around its ink (the look's margin).
    pad: usize,
}

/// How alike renderings `a` and `b` are: `b` drawn on an empty copy of
/// `a`'s canvas, set left, centred and right, a couple of px around each.
fn likeness(a: &Gray, b: &Gray) -> f32 {
    // room for either to overhang the other
    let (w, h) = (a.w.max(b.w) + 4, a.h.max(b.h) + 4);
    let mut canvas = Gray::new(w, h);
    for y in 0..a.h {
        canvas.v[(y + 2) * w + 2..(y + 2) * w + 2 + a.w].copy_from_slice(&a.v[y * a.w..(y + 1) * a.w]);
    }
    let scorer = Scorer::new(&canvas);
    let Some(whole) = Whole::new(&canvas, scorer.stats()) else {
        return 0.0;
    };
    let slack = (w - b.w) as i64;
    [2, slack / 2, slack - 2]
        .into_iter()
        .filter_map(|x| whole.best(&canvas, b, x - 2..x + 3, 0..i64::MAX))
        .map(|m| m.0)
        .fold(0.0, f32::max)
}

/// Where the layout hangs a word in a band: the share `share` of its
/// width is left of column `x` (0: set from the left, 1: from the right,
/// 0.5: centred), give or take `tol` px. A reader that knows this looks
/// for each word only there: fewer places to be wrong at, and a fraction
/// of the sliding.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hang {
    pub x: f32,
    pub share: f32,
    pub tol: f32,
}

/// A band's best candidate.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WordMatch {
    /// Index into the vocabulary's words, as given to
    /// [`Vocabulary::render`].
    pub index: usize,
    /// NCC, up to 1.
    pub score: f32,
    /// Where the candidate's rendering sits in the band (its top-left).
    pub x: usize,
    pub y: usize,
    /// The next best candidate and how much worse it scored; `None` for a
    /// vocabulary of one.
    pub runner_up: Option<(usize, f32)>,
    /// How clearly it is this word and none other: the least, over the
    /// others, of the score gap as a share of the most the two words'
    /// looks allow (1 minus their likeness). `LARANITE (RAW)` and
    /// `TARANITE (RAW)` can never be far apart in score and can still be
    /// told apart for certain; 1: the rendering itself, 0: a toss-up.
    pub margin: f32,
}

impl Vocabulary {
    /// `words` as each of `styles` sets them and `look` shows them, at
    /// `phases` sub-pixel phases per axis (2: at 0 and ½ px, in x and in
    /// y; small text matches badly half a pixel off). The first style is
    /// the expected one; further styles (neighbouring sizes) absorb an
    /// uncertain scale. Every word is scored with the first style's
    /// whole-pixel rendering, and the best few of them with all: a word
    /// scores its best. A word nothing of which the face can draw stays in
    /// the list and never matches.
    pub fn render<S: AsRef<str>>(
        font: &Font,
        styles: &[Style],
        look: &Look,
        phases: usize,
        words: impl IntoIterator<Item = S>,
    ) -> Self {
        let pad = look.margin();
        let n = phases.max(1);
        let words = words
            .into_iter()
            .map(|w| {
                let mut images = Vec::with_capacity(styles.len() * n * n);
                for st in styles {
                    for py in 0..n {
                        for px in 0..n {
                            let phase = (px as f32 / n as f32, py as f32 / n as f32);
                            let ink = font.render_at(w.as_ref(), st, phase);
                            images.push(look.apply(&ink.padded(pad)));
                        }
                    }
                }
                Word {
                    text: w.as_ref().to_string(),
                    images,
                }
            })
            .collect::<Vec<_>>();
        let n = words.len();
        let mut alike = vec![0.0; n * n];
        for i in 0..n {
            for j in i + 1..n {
                if let (Some(a), Some(b)) = (words[i].images.first(), words[j].images.first()) {
                    let l = likeness(a, b).max(likeness(b, a));
                    (alike[i * n + j], alike[j * n + i]) = (l, l);
                }
            }
        }
        Self { words, alike, pad }
    }

    pub fn len(&self) -> usize {
        self.words.len()
    }

    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }

    /// The word at `index`, as given.
    pub fn text(&self, index: usize) -> &str {
        &self.words[index].text
    }

    /// Every word's best score on `band` and where (score 0 at (0, 0) for
    /// a word that can't match), in the vocabulary's order.
    pub fn scores(&self, band: &Gray, fit: Fit) -> Vec<(f32, usize, usize)> {
        self.scores_of(band, fit, |_| true, None)
    }

    /// [`Vocabulary::scores`] for the words `keep` accepts; the others
    /// score 0 unlooked at.
    fn scores_of(
        &self,
        band: &Gray,
        fit: Fit,
        keep: impl Fn(usize) -> bool,
        hang: Option<&Hang>,
    ) -> Vec<(f32, usize, usize)> {
        let scorer = Scorer::new(band);
        let whole = Whole::new(band, scorer.stats());
        // around `at`, or everywhere
        let score = |img: &Gray, at: Option<(usize, usize)>| -> Option<(f32, usize, usize)> {
            // a rendering larger than the band is compared by the part
            // that fits
            let t = img.crop(0, 0, band.w, band.h);
            let (xs, ys) = match at {
                Some((x, y)) => (
                    x as i64 - NEAR.0..x as i64 + NEAR.0 + 1,
                    y as i64 - NEAR.1..y as i64 + NEAR.1 + 1,
                ),
                None => match hang {
                    Some(h) => {
                        // the ink hangs there; the rendering starts its
                        // margin before
                        let pad = self.pad as f32;
                        let left = h.x - h.share * (img.w as f32 - 2.0 * pad) - pad;
                        let xs = (left - h.tol).floor() as i64..(left + h.tol).ceil() as i64 + 1;
                        (xs, 0..i64::MAX)
                    }
                    None => (0..i64::MAX, 0..i64::MAX),
                },
            };
            match fit {
                Fit::Window => {
                    let t = Template::new(&t)?;
                    let m = scorer.best(&t, xs, ys, 0.0)?;
                    Some((m.score, m.x, m.y))
                }
                Fit::Band => whole.as_ref()?.best(band, &t, xs, ys),
            }
        };
        let better = |a: (f32, usize, usize), b: (f32, usize, usize)| if b.0 > a.0 { b } else { a };
        let mut out: Vec<(f32, usize, usize)> = self
            .words
            .iter()
            .enumerate()
            .map(|(i, w)| {
                let first = w.images.first().filter(|_| keep(i));
                first
                    .and_then(|img| score(img, None))
                    .map_or((0.0, 0, 0), |s| better((0.0, 0, 0), s))
            })
            .collect();
        let mut order: Vec<usize> = (0..out.len()).collect();
        order.sort_by(|&a, &b| out[b].0.total_cmp(&out[a].0));
        for &i in order.iter().take(REFINED).filter(|&&i| keep(i)) {
            let at = (out[i].1, out[i].2);
            for img in self.words[i].images.iter().skip(1) {
                if let Some(s) = score(img, Some(at)) {
                    out[i] = better(out[i], s);
                }
            }
        }
        out
    }

    /// The best word for `band` among those `keep` accepts; `None` when
    /// none is kept.
    pub fn best_of(&self, band: &Gray, fit: Fit, keep: impl Fn(usize) -> bool) -> Option<WordMatch> {
        self.ranked(band, fit, keep, None)
    }

    /// [`Vocabulary::best`] where the layout says how a word hangs in the
    /// band: each word is looked for only where `hang` puts it.
    pub fn best_hung(&self, band: &Gray, fit: Fit, hang: &Hang) -> Option<WordMatch> {
        self.ranked(band, fit, |_| true, Some(hang))
    }

    fn ranked(
        &self,
        band: &Gray,
        fit: Fit,
        keep: impl Fn(usize) -> bool,
        hang: Option<&Hang>,
    ) -> Option<WordMatch> {
        let mut ranked: Vec<(usize, (f32, usize, usize))> = self
            .scores_of(band, fit, &keep, hang)
            .into_iter()
            .enumerate()
            .filter(|(i, _)| keep(*i))
            .collect();
        ranked.sort_by(|a, b| b.1.0.total_cmp(&a.1.0));
        let (index, (score, x, y)) = *ranked.first()?;
        let n = self.words.len();
        let margin = ranked[1..]
            .iter()
            .map(|(i, s)| (score - s.0) / (1.0 - self.alike[index * n + i]).max(0.02))
            .fold(1.0, f32::min);
        Some(WordMatch {
            index,
            score,
            x,
            y,
            runner_up: ranked.get(1).map(|(i, s)| (*i, score - s.0)),
            margin,
        })
    }

    /// The best word for `band`.
    pub fn best(&self, band: &Gray, fit: Fit) -> Option<WordMatch> {
        self.best_of(band, fit, |_| true)
    }
}

/// A band's own mean and spread, for [`Fit::Band`].
struct Whole {
    mean: f64,
    spread: f64,
}

impl Whole {
    /// `None` for a flat band: nothing to match.
    fn new(band: &Gray, stats: &Stats) -> Option<Self> {
        if band.w == 0 || band.h == 0 {
            return None;
        }
        let spread = stats.var(0, 0, band.w, band.h);
        let mean = band.v.iter().map(|&v| v as f64).sum::<f64>() / band.v.len() as f64;
        (spread > 1e-6).then_some(Self { mean, spread })
    }

    /// The best NCC of the band with `t` drawn on an empty band, over
    /// the places in `xs` x `ys` where `t` fits. Only the product with the
    /// band depends on the place: the drawn band's own mean and spread
    /// don't.
    fn best(
        &self,
        band: &Gray,
        t: &Gray,
        xs: Range<i64>,
        ys: Range<i64>,
    ) -> Option<(f32, usize, usize)> {
        let n = band.v.len() as f64;
        let sum: f64 = t.v.iter().map(|&v| v as f64).sum();
        let spread = t.v.iter().map(|&v| (v as f64).powi(2)).sum::<f64>() - sum * sum / n;
        if spread <= 1e-6 || t.w > band.w || t.h > band.h {
            return None;
        }
        let k = (self.spread * spread).sqrt();
        let clip = |r: Range<i64>, max: usize| r.start.max(0) as usize..(r.end.max(0) as usize).min(max + 1);
        let (xs, ys) = (clip(xs, band.w - t.w), clip(ys, band.h - t.h));
        if xs.is_empty() {
            return None;
        }
        let mut dots = vec![0.0f32; xs.len()];
        let mut best: Option<(f32, usize, usize)> = None;
        for y in ys {
            row_dots(band, &t.v, t.w, t.h, xs.start, y, &mut dots);
            for (i, &d) in dots.iter().enumerate() {
                let v = ((d as f64 - self.mean * sum) / k) as f32;
                if best.is_none_or(|b| v > b.0) {
                    best = Some((v, xs.start + i, y));
                }
            }
        }
        best
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::read::font::toy;

    fn style() -> Style {
        Style::new(8.0)
    }

    /// `text` drawn by the toy face with its ink's top-left `at` (x, y) in
    /// a `w` x 13 band.
    fn band(text: &str, w: usize, at: (usize, usize)) -> Gray {
        let ink = toy::font().render(text, &style());
        let mut out = Gray::new(w, 13);
        for y in 0..ink.h {
            for x in 0..ink.w {
                out.v[(y + at.1) * w + x + at.0] = ink.get(x, y);
            }
        }
        out
    }

    fn vocabulary(words: &[&str]) -> Vocabulary {
        Vocabulary::render(&toy::font(), &[style()], &Look::blurred(0.0), 1, words)
    }

    #[test]
    fn the_shown_word_wins_with_a_margin() {
        let v = vocabulary(&["AB", "BA", "BB", "A1B"]);
        for fit in [Fit::Window, Fit::Band] {
            let m = v.best(&band("BA", 40, (9, 3)), fit).unwrap();
            assert_eq!(v.text(m.index), "BA");
            assert!(m.score > 0.99, "{fit:?} {}", m.score);
            // the rendering carries a pixel of margin around its ink
            assert_eq!((m.x, m.y), (8, 2));
            let (alt, margin) = m.runner_up.unwrap();
            assert_ne!(alt, m.index);
            assert!(margin > 0.05, "{fit:?} {margin}");
        }
    }

    #[test]
    fn the_whole_band_tells_a_word_from_a_longer_one() {
        let v = vocabulary(&["A1", "A1B"]);
        // the window fit can't: the short word fits the long one's start
        let long = band("A1B", 40, (5, 3));
        let window = v.scores(&long, Fit::Window);
        assert!(window[0].0 > 0.99 && window[1].0 > 0.99);
        let m = v.best(&long, Fit::Band).unwrap();
        assert_eq!(v.text(m.index), "A1B");
        assert!(m.runner_up.unwrap().1 > 0.1);
        // and the short one shown is the short one
        let m = v.best(&band("A1", 40, (5, 3)), Fit::Band).unwrap();
        assert_eq!(v.text(m.index), "A1");
        assert!(m.runner_up.unwrap().1 > 0.1);
    }

    #[test]
    fn neighbouring_sizes_absorb_a_scale_error() {
        // drawn 10 % larger than the first style says
        let ink = toy::font().render("B7A", &Style::new(17.6));
        let mut b = Gray::new(60, 24);
        for y in 0..ink.h {
            for x in 0..ink.w {
                b.v[(y + 3) * 60 + x + 4] = ink.get(x, y);
            }
        }
        let words = ["B7A", "A7B", "BB7"];
        let look = Look::blurred(0.5);
        let one = Vocabulary::render(&toy::font(), &[Style::new(16.0)], &look, 1, words);
        let three = Vocabulary::render(
            &toy::font(),
            &[Style::new(16.0), Style::new(17.0), Style::new(17.6)],
            &look,
            2,
            words,
        );
        let (a, b3) = (one.best(&b, Fit::Band).unwrap(), three.best(&b, Fit::Band).unwrap());
        assert_eq!(three.text(b3.index), "B7A");
        assert!(b3.score > a.score + 0.1, "{} {}", b3.score, a.score);
    }

    #[test]
    fn a_subset_and_an_empty_band() {
        let v = vocabulary(&["AB", "BA", "??"]);
        assert_eq!((v.len(), v.is_empty()), (3, false));
        let b = band("AB", 40, (5, 3));
        // only the words kept compete
        let m = v.best_of(&b, Fit::Band, |i| i != 0).unwrap();
        assert_eq!(v.text(m.index), "BA");
        assert!(v.best_of(&b, Fit::Band, |_| false).is_none());
        // a word the face can't draw scores 0
        assert_eq!(v.scores(&b, Fit::Window)[2].0, 0.0);
        assert_eq!(v.scores(&b, Fit::Band)[2].0, 0.0);
        // a flat band matches nothing
        let flat = v.best(&Gray::new(40, 13), Fit::Band).unwrap();
        assert_eq!(flat.score, 0.0);
    }

    #[test]
    fn near_twins_are_told_apart_with_a_clear_margin() {
        let v = vocabulary(&["BBBBA", "BBBBB", "1"]);
        let m = v.best(&band("BBBBA", 48, (6, 3)), Fit::Band).unwrap();
        assert_eq!(v.text(m.index), "BBBBA");
        // most of the two words is the same ink: the scores are close, and
        // still as far apart as the two can be
        let (alt, gap) = m.runner_up.unwrap();
        assert_eq!(v.text(alt), "BBBBB");
        assert!(gap < 0.5, "{gap}");
        assert!(m.margin > 0.9 && m.margin > gap, "{} {gap}", m.margin);
        // a band between the two is a toss-up by either measure
        let mut mid = band("BBBBA", 48, (6, 3));
        let other = band("BBBBB", 48, (6, 3));
        for (a, b) in mid.v.iter_mut().zip(&other.v) {
            *a = (*a + b) / 2.0;
        }
        assert!(v.best(&mid, Fit::Band).unwrap().margin < 0.5);
    }

    #[test]
    fn a_later_rendering_is_found_near_the_first_ones_place() {
        // two sizes of each word; the band shows the second, far from
        // the band's corner: it is only looked for around where the first
        // fits best, and that is where it is
        let sizes = [Style::new(16.0), Style::new(17.6)];
        let v = Vocabulary::render(&toy::font(), &sizes, &Look::blurred(0.0), 1, ["AB", "BA"]);
        let ink = toy::font().render("BA", &sizes[1]);
        let mut b = Gray::new(80, ink.h + 9);
        for y in 0..ink.h {
            for x in 0..ink.w {
                b.v[(y + 5) * 80 + x + 31] = ink.get(x, y);
            }
        }
        for fit in [Fit::Window, Fit::Band] {
            let m = v.best(&b, fit).unwrap();
            assert_eq!(v.text(m.index), "BA");
            assert!(m.score > 0.99, "{fit:?} {}", m.score);
            assert!((m.x as i64 - 30).abs() <= 1 && (m.y as i64 - 4).abs() <= 1, "{m:?}");
        }
    }
}
