//! Registration: where the HUD really is in a frame.
//!
//! The locate layer predicts every element for a seated, still view. The
//! game draws the HUD in the world: it bobs, shakes, drifts, shrinks and
//! grows with g-forces and tilts with the head, and the frame's FOV is
//! often a guess. A [`Registration`] is the map from the predicted screen
//! (*nominal* px, what [`OnScreen`] holds) to the frame at hand, found by
//! matching the HUD's fixed texts ([`Labels`]: `SCAN RESULTS`, `MASS:`,
//! `LASER RANGE`, ...), rendered from the game's own font, against the
//! frame.
//!
//! **Evidence is pooled over the whole card.** One label over a bright
//! planet matches badly, but the sun washes out one corner of the HUD, not
//! all of it: the labels elsewhere still match, and the HUD is one rigid
//! card. So every label votes for one map, outliers (texts not shown,
//! covered, washed out) are voted down, and a component's place follows
//! from the card's even when none of its own labels was found.
//!
//! **The map is a plane's.** A seated, still view moves the card as a
//! similarity (shift, one scale, a tilt). A moved head sees it from
//! elsewhere: one side shrinks, lines converge. So the labels are first
//! gathered by a similarity, loosely where it is far from the labels it
//! was made of, and then refitted with the richest map they can hold: an
//! affine one from five well spread labels, a homography from seven
//! ([`Registration::model`] says which).
//!
//! **Not every label is where the data has it.** A top-aligned text in a
//! box much taller than its line has been seen drawn at the box's middle
//! (the rows `LOCK TARG AUTO` and `GEAR CPLD ESP`). Such labels never make
//! the map; they join it where they agree, and a component whose labels
//! sit off the map together gets its own offset.
//!
//! **Two modes.** [`register`] with a hint looks for each label a few px
//! around where the previous frame's registration puts it (cheap: the
//! per-frame path). Without one it searches the whole frame over a range of
//! sizes and tilts: the labels' constellation, correlated at a sixth of the
//! resolution, proposes poses, and the per-label search verifies them.
//! Where that finds nothing clear, every label's own match around its
//! predicted place is summed into a map of the HUD's offset, which finds a
//! washed-out HUD near where it is expected.
//!
//! **Text.** The data gives a label's localisation key; what the game
//! draws for it depends on the install ([`texts_from`]).

use std::collections::HashMap;
use std::path::Path;

use sc_holotable::asset::{AssetSource, LocaleMap};

use super::font::{Case, Font, Fonts, Look, Style};
use super::image::{Frame, Gray, Pose, Scorer, Template};
use crate::Error;
use crate::locate::{OnScreen, Place};
use crate::spec::{self, HAlign, VAlign};

/// The texts of `keys` (localisation keys, with or without the `@`) as the
/// install of the `Data.p4k` at `p4k` shows them: the archive's English
/// `global.ini`, overlaid with the loose
/// `data/Localization/english/global.ini` beside the archive when there is
/// one (a language pack or sc-langpatch's output: it changes labels,
/// `Resistance:` to `Resist.:`). Keys without a text are left out.
pub fn texts_from<'k>(
    p4k: &Path,
    keys: impl IntoIterator<Item = &'k str>,
) -> Result<HashMap<String, String>, Error> {
    let game = |what: &str, e: &dyn std::fmt::Display| Error::GameData(format!("{what}: {e}"));
    let assets = AssetSource::open(p4k).map_err(|e| game("opening Data.p4k", &e))?;
    let (_, bytes) = assets
        .find_and_read(|name| name.to_ascii_lowercase().ends_with("english\\global.ini"))
        .map_err(|e| game("global.ini", &e))?
        .ok_or_else(|| Error::GameData("no english global.ini in Data.p4k".into()))?;
    let base = LocaleMap::parse(&bytes).map_err(|e| game("global.ini", &e))?;
    let loose = p4k
        .parent()
        .map(|d| {
            d.join("data")
                .join("Localization")
                .join("english")
                .join("global.ini")
        })
        .and_then(|f| std::fs::read(f).ok())
        .and_then(|b| LocaleMap::parse_utf8_bom(&b).ok());
    Ok(texts_in(&base, loose.as_ref(), keys))
}

/// [`texts_from`] for a caller that has the texts parsed already: `base`
/// is the archive's English `global.ini`, `loose` the loose one beside the
/// archive when the install has one (it wins, as in the game). Reads no
/// file.
pub fn texts_in<'k>(
    base: &LocaleMap,
    loose: Option<&LocaleMap>,
    keys: impl IntoIterator<Item = &'k str>,
) -> HashMap<String, String> {
    keys.into_iter()
        .filter_map(|k| {
            let text = loose
                .and_then(|l| l.resolve_name(k))
                .or_else(|| base.resolve_name(k))?;
            Some((k.to_string(), text.to_string()))
        })
        .collect()
}

// ── Labels ──────────────────────────────────────────────────────────────────

/// How a rendered label is made to look like the frame's ink.
const LOOK: Look = Look {
    blur: 0.8,
    ramp: None,
};

/// Labels shorter than this many glyphs say too little to match alone.
const MIN_GLYPHS: usize = 3;

/// A label's renderings at one resolution.
#[derive(Debug, Clone)]
struct Templates {
    ink: Template,
    /// The dark rim the game draws around bright text, for the shadow map.
    rim: Template,
}

/// A fixed text, rendered as the predicted view shows it.
#[derive(Debug, Clone)]
struct Label {
    key: String,
    /// Index into [`Labels::canvases`].
    canvas: usize,
    /// The rendering's top-left, nominal px.
    at: [f32; 2],
    /// Whether the data says for sure where the line sits. Only such
    /// labels make a map; the others agree with one or don't.
    pinned: bool,
    /// Blurred coverage, cut to its ink and a margin.
    image: Gray,
    full: Templates,
    /// At half the resolution; `None` for a label too small for it.
    half: Option<Templates>,
}

impl Label {
    fn size(&self) -> [f32; 2] {
        [self.image.w as f32, self.image.h as f32]
    }

    fn centre(&self) -> [f32; 2] {
        let [w, h] = self.size();
        [self.at[0] + w / 2.0, self.at[1] + h / 2.0]
    }
}

/// The fixed texts of a located HUD, rendered once: what [`register`]
/// looks for. Good for every frame of the view they were located with.
#[derive(Debug, Clone)]
pub struct Labels {
    labels: Vec<Label>,
    /// The component canvases the labels belong to.
    canvases: Vec<String>,
}

impl Labels {
    /// The elements of `located` with a fixed text (a localisation key
    /// that `texts` knows, a face of `fonts` and a font size), rendered at
    /// the size locate predicts. Pass every element of the card: the more
    /// of the HUD the labels span, the better the fit; texts the frame
    /// doesn't show are voted down.
    pub fn prepare(located: &[OnScreen], fonts: &Fonts, texts: &HashMap<String, String>) -> Self {
        let mut out = Self {
            labels: Vec::new(),
            canvases: Vec::new(),
        };
        for on in located {
            let e = on.element;
            let (Some(key), Some(style)) = (&e.key, &e.text) else {
                continue;
            };
            let (Some(text), Some(face), Some(px)) = (texts.get(key), &style.font, style.px) else {
                continue;
            };
            // of two faces of a name the regular one draws the HUD's labels
            let Some(font) = fonts
                .faces(face)
                .find(|f| !f.bold())
                .or_else(|| fonts.face(face))
            else {
                continue;
            };
            if !e.active || on.scale[1] <= 0.0 {
                continue;
            }
            let st = Style {
                px: px * on.scale[1],
                spacing: style.letter_spacing * on.scale[0],
                stretch: on.scale[0] / on.scale[1],
                case: match style.case {
                    spec::Case::Upper => Case::Upper,
                    spec::Case::Lower => Case::Lower,
                    _ => Case::AsIs,
                },
                kerning: style.kerning,
            };
            out.push(font, text, &st, key, &e.canvas, |advance, line| {
                // the line box in the element's rect
                let mut r = on.rect;
                if let Place::Anchored { pivot, size, .. } = e.place {
                    if size[0].is_none() {
                        r.w = advance;
                        r.x -= pivot[0] * advance;
                    }
                    if size[1].is_none() {
                        r.h = line;
                        r.y -= pivot[1] * line;
                    }
                }
                let x = match style.h_align {
                    HAlign::Left | HAlign::Justify => r.x,
                    HAlign::Center => r.x + (r.w - advance) / 2.0,
                    HAlign::Right => r.x + r.w - advance,
                };
                let y = match style.v_align {
                    VAlign::Top => r.y,
                    VAlign::Center => r.y + (r.h - line) / 2.0,
                    VAlign::Bottom => r.y + r.h - line,
                };
                // Top of a box much taller than the line: such rows have
                // been seen drawn at the box's middle instead.
                let pinned = style.v_align != VAlign::Top || r.h <= 1.3 * line;
                ([x, y], pinned)
            });
        }
        out
    }

    /// Renders `text` and adds it; `place` gives the line box's top-left
    /// from its advance and line height, and whether the data pins it
    /// there ([`Label::pinned`]).
    fn push(
        &mut self,
        font: &Font,
        text: &str,
        st: &Style,
        key: &str,
        canvas: &str,
        place: impl FnOnce(f32, f32) -> ([f32; 2], bool),
    ) {
        let layout = font.layout(text, st, (0.0, 0.0));
        if layout.pens.len() < MIN_GLYPHS {
            return;
        }
        let (asc, desc) = font.line(st);
        let ([x, y], pinned) = place(layout.advance, asc + desc);
        // the layout's line box starts at its first pen, an ascent above
        // the baseline
        let (bx, by) = (layout.origin.0, layout.origin.1 - asc);
        let Some((cut, cx, cy)) = cut_to_ink(&layout.image, 3) else {
            return;
        };
        let image = LOOK.apply(&cut);
        let spread = cut.max_filter(5).blur(0.8);
        let rim = Gray {
            w: image.w,
            h: image.h,
            v: spread
                .v
                .iter()
                .zip(&image.v)
                .map(|(r, c)| (r - c).max(0.0))
                .collect(),
        };
        let templates = |ink: &Gray, rim: &Gray| {
            Some(Templates {
                ink: Template::new(ink)?,
                rim: Template::new(rim)?,
            })
        };
        let Some(full) = templates(&image, &rim) else {
            return;
        };
        let half = (image.w >= 8 && image.h >= 6)
            .then(|| templates(&pool2(&image), &pool2(&rim)))
            .flatten();
        let canvas = match self.canvases.iter().position(|c| c == canvas) {
            Some(i) => i,
            None => {
                self.canvases.push(canvas.to_string());
                self.canvases.len() - 1
            }
        };
        self.labels.push(Label {
            key: key.to_string(),
            canvas,
            at: [x - bx + cx, y - by + cy],
            pinned,
            image,
            full,
            half,
        });
    }

    pub fn len(&self) -> usize {
        self.labels.len()
    }

    pub fn is_empty(&self) -> bool {
        self.labels.is_empty()
    }

    /// Label `i`'s localisation key.
    pub fn key(&self, i: usize) -> &str {
        &self.labels[i].key
    }
}

/// `img` cut to its ink plus `margin` empty px, and the cut's top-left in
/// `img` (negative where the margin reaches past it); `None` when nothing
/// is drawn.
fn cut_to_ink(img: &Gray, margin: usize) -> Option<(Gray, f32, f32)> {
    let (mut x0, mut y0, mut x1, mut y1) = (img.w, img.h, 0, 0);
    for y in 0..img.h {
        for x in 0..img.w {
            if img.get(x, y) > 0.02 {
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x + 1);
                y1 = y1.max(y + 1);
            }
        }
    }
    if x1 <= x0 {
        return None;
    }
    // the padded image's (x0, y0) is the original's (x0 - margin, y0 - margin)
    let cut = img
        .padded(margin)
        .crop(x0, y0, x1 - x0 + 2 * margin, y1 - y0 + 2 * margin);
    Some((cut, x0 as f32 - margin as f32, y0 as f32 - margin as f32))
}

/// The means of `g`'s 2x2 blocks (an odd last row or column is dropped).
fn pool2(g: &Gray) -> Gray {
    let (w, h) = (g.w / 2, g.h / 2);
    let mut out = Gray::new(w, h);
    for y in 0..h {
        for x in 0..w {
            let i = 2 * y * g.w + 2 * x;
            out.v[y * w + x] = (g.v[i] + g.v[i + 1] + g.v[i + g.w] + g.v[i + g.w + 1]) / 4.0;
        }
    }
    out
}

// ── Feature maps ────────────────────────────────────────────────────────────

/// The grey opening over k x k: the background bright text sits on.
fn opened(g: &Gray, k: usize) -> Gray {
    g.min_filter(k).max_filter(k)
}

/// How far above its background (toward saturation) a pixel must be to
/// count as ink: none at the first, full at the second.
const INK_RAMP: (f32, f32) = (0.3, 1.0);
/// Brightness drop that counts as full shadow.
const SHADOW_GAIN: f32 = 40.0;

/// The ink and shadow maps of a patch of the brightest channel: ink
/// against an opening over `open` px (wider than a glyph, so a label over
/// snow counts like one over space), shadow as dark lines thinner than
/// `close` px.
fn features(value: &Gray, open: usize, close: usize) -> (Gray, Gray) {
    let bg = opened(value, open);
    let mut ink = value.clone();
    for (v, b) in ink.v.iter_mut().zip(&bg.v) {
        // little room above a near-saturated background: no ink
        let rel = (*v - b) / (255.0 - b).max(48.0);
        *v = ((rel - INK_RAMP.0) / (INK_RAMP.1 - INK_RAMP.0)).clamp(0.0, 1.0);
    }
    (ink, value.blackhat(close, SHADOW_GAIN))
}

// ── The map ─────────────────────────────────────────────────────────────────

/// What kind of map a registration fitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Model {
    /// Shift, one scale, a tilt.
    Similarity,
    /// Shift and any linear part.
    Affine,
    /// A plane seen from elsewhere.
    Homography,
}

/// Nominal px to frame px: a 3x3 projective matrix (row-major).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Map([[f64; 3]; 3]);

impl Map {
    fn similarity(scale: f64, angle_deg: f64, t: [f64; 2]) -> Self {
        let (s, c) = angle_deg.to_radians().sin_cos();
        Self([
            [scale * c, -scale * s, t[0]],
            [scale * s, scale * c, t[1]],
            [0.0, 0.0, 1.0],
        ])
    }

    /// This map, then `next`.
    fn then(&self, next: &Map) -> Map {
        let mut o = [[0.0; 3]; 3];
        for (i, row) in o.iter_mut().enumerate() {
            for (j, v) in row.iter_mut().enumerate() {
                *v = (0..3).map(|k| next.0[i][k] * self.0[k][j]).sum();
            }
        }
        Map(o)
    }

    fn apply(&self, p: [f32; 2]) -> [f32; 2] {
        let m = &self.0;
        let (x, y) = (p[0] as f64, p[1] as f64);
        let w = m[2][0] * x + m[2][1] * y + m[2][2];
        [
            ((m[0][0] * x + m[0][1] * y + m[0][2]) / w) as f32,
            ((m[1][0] * x + m[1][1] * y + m[1][2]) / w) as f32,
        ]
    }

    /// The map's scale and tilt (degrees, clockwise on screen) around `p`.
    fn local(&self, p: [f32; 2]) -> (f32, f32) {
        const D: f32 = 8.0;
        let (l, r) = (self.apply([p[0] - D, p[1]]), self.apply([p[0] + D, p[1]]));
        let (u, d) = (self.apply([p[0], p[1] - D]), self.apply([p[0], p[1] + D]));
        let (j00, j10) = ((r[0] - l[0]) / (2.0 * D), (r[1] - l[1]) / (2.0 * D));
        let (j01, j11) = ((d[0] - u[0]) / (2.0 * D), (d[1] - u[1]) / (2.0 * D));
        let scale = (j00 * j11 - j01 * j10).abs().sqrt();
        (scale, (j10 - j01).atan2(j00 + j11).to_degrees())
    }

    /// The pose of the nominal grid around `p`, with local (0, 0) at the
    /// nominal point `origin`.
    fn pose(&self, p: [f32; 2], origin: [f32; 2]) -> Pose {
        let (scale, angle) = self.local(p);
        let c = self.apply(p);
        let turned = Pose {
            x: 0.0,
            y: 0.0,
            scale,
            angle,
        };
        let (dx, dy) = turned.to_screen(origin[0] - p[0], origin[1] - p[1]);
        Pose {
            x: c[0] + dx,
            y: c[1] + dy,
            scale,
            angle,
        }
    }
}

/// A point pair with a weight: nominal, frame.
type Pair = ([f32; 2], [f32; 2], f32);

fn fit_similarity(pairs: &[Pair]) -> Option<Map> {
    let w: f64 = pairs.iter().map(|p| p.2 as f64).sum();
    if pairs.len() < 2 || w <= 0.0 {
        return None;
    }
    let mean = |k: usize, i: usize| {
        pairs
            .iter()
            .map(|p| p.2 as f64 * if k == 0 { p.0[i] } else { p.1[i] } as f64)
            .sum::<f64>()
            / w
    };
    let (nx, ny, fx, fy) = (mean(0, 0), mean(0, 1), mean(1, 0), mean(1, 1));
    let (mut a, mut b, mut d) = (0.0, 0.0, 0.0);
    for p in pairs {
        let (w, x, y) = (p.2 as f64, p.0[0] as f64 - nx, p.0[1] as f64 - ny);
        let (u, v) = (p.1[0] as f64 - fx, p.1[1] as f64 - fy);
        a += w * (x * u + y * v);
        b += w * (x * v - y * u);
        d += w * (x * x + y * y);
    }
    if d < 1e-6 {
        return None;
    }
    let (a, b) = (a / d, b / d);
    Some(Map([
        [a, -b, fx - (a * nx - b * ny)],
        [b, a, fy - (b * nx + a * ny)],
        [0.0, 0.0, 1.0],
    ]))
}

/// Solves `a x = b` (Gauss, partial pivoting); `None` when singular.
fn solve<const N: usize>(mut a: [[f64; N]; N], mut b: [f64; N]) -> Option<[f64; N]> {
    for c in 0..N {
        let p = (c..N).max_by(|&i, &j| a[i][c].abs().total_cmp(&a[j][c].abs()))?;
        if a[p][c].abs() < 1e-12 {
            return None;
        }
        a.swap(c, p);
        b.swap(c, p);
        for r in c + 1..N {
            let f = a[r][c] / a[c][c];
            for k in c..N {
                a[r][k] -= f * a[c][k];
            }
            b[r] -= f * b[c];
        }
    }
    let mut x = [0.0; N];
    for c in (0..N).rev() {
        let s: f64 = (c + 1..N).map(|k| a[c][k] * x[k]).sum();
        x[c] = (b[c] - s) / a[c][c];
    }
    Some(x)
}

/// Centroid and mean distance from it of the pairs' nominal and frame
/// points, to condition the fits.
fn norms(pairs: &[Pair]) -> ([f64; 3], [f64; 3]) {
    let n = pairs.len() as f64;
    let of = |k: usize| {
        let pt = |p: &Pair| if k == 0 { p.0 } else { p.1 };
        let cx = pairs.iter().map(|p| pt(p)[0] as f64).sum::<f64>() / n;
        let cy = pairs.iter().map(|p| pt(p)[1] as f64).sum::<f64>() / n;
        let d = pairs
            .iter()
            .map(|p| (pt(p)[0] as f64 - cx).hypot(pt(p)[1] as f64 - cy))
            .sum::<f64>()
            / n;
        [cx, cy, d.max(1e-6)]
    };
    (of(0), of(1))
}

fn fit_affine(pairs: &[Pair]) -> Option<Map> {
    if pairs.len() < 3 {
        return None;
    }
    let (cn, cf) = norms(pairs);
    let mut ata = [[0.0; 3]; 3];
    let (mut bx, mut by) = ([0.0; 3], [0.0; 3]);
    for p in pairs {
        let r = [
            (p.0[0] as f64 - cn[0]) / cn[2],
            (p.0[1] as f64 - cn[1]) / cn[2],
            1.0,
        ];
        let (u, v) = (
            (p.1[0] as f64 - cf[0]) / cf[2],
            (p.1[1] as f64 - cf[1]) / cf[2],
        );
        for i in 0..3 {
            for j in 0..3 {
                ata[i][j] += p.2 as f64 * r[i] * r[j];
            }
            bx[i] += p.2 as f64 * r[i] * u;
            by[i] += p.2 as f64 * r[i] * v;
        }
    }
    let (x, y) = (solve(ata, bx)?, solve(ata, by)?);
    Some(denormalise(
        [[x[0], x[1], x[2]], [y[0], y[1], y[2]], [0.0, 0.0, 1.0]],
        cn,
        cf,
    ))
}

fn fit_homography(pairs: &[Pair]) -> Option<Map> {
    if pairs.len() < 4 {
        return None;
    }
    let (cn, cf) = norms(pairs);
    let mut ata = [[0.0; 8]; 8];
    let mut atb = [0.0; 8];
    for p in pairs {
        let (x, y) = (
            (p.0[0] as f64 - cn[0]) / cn[2],
            (p.0[1] as f64 - cn[1]) / cn[2],
        );
        let (u, v) = (
            (p.1[0] as f64 - cf[0]) / cf[2],
            (p.1[1] as f64 - cf[1]) / cf[2],
        );
        let rows = [
            ([x, y, 1.0, 0.0, 0.0, 0.0, -u * x, -u * y], u),
            ([0.0, 0.0, 0.0, x, y, 1.0, -v * x, -v * y], v),
        ];
        for (r, t) in rows {
            for i in 0..8 {
                for j in 0..8 {
                    ata[i][j] += p.2 as f64 * r[i] * r[j];
                }
                atb[i] += p.2 as f64 * r[i] * t;
            }
        }
    }
    let h = solve(ata, atb)?;
    Some(denormalise(
        [[h[0], h[1], h[2]], [h[3], h[4], h[5]], [h[6], h[7], 1.0]],
        cn,
        cf,
    ))
}

/// `m` between normalised points, as a map between the points themselves.
fn denormalise(m: [[f64; 3]; 3], cn: [f64; 3], cf: [f64; 3]) -> Map {
    // frame = Tf⁻¹ · m · Tn, with T: shift to the centroid, then scale
    let tn = [
        [1.0 / cn[2], 0.0, -cn[0] / cn[2]],
        [0.0, 1.0 / cn[2], -cn[1] / cn[2]],
        [0.0, 0.0, 1.0],
    ];
    let tf = [[cf[2], 0.0, cf[0]], [0.0, cf[2], cf[1]], [0.0, 0.0, 1.0]];
    let mul = |a: [[f64; 3]; 3], b: [[f64; 3]; 3]| {
        let mut o = [[0.0; 3]; 3];
        for i in 0..3 {
            for j in 0..3 {
                o[i][j] = (0..3).map(|k| a[i][k] * b[k][j]).sum();
            }
        }
        o
    };
    let mut o = mul(tf, mul(m, tn));
    let k = o[2][2];
    for v in o.iter_mut().flatten() {
        *v /= k;
    }
    Map(o)
}

fn fit(model: Model, pairs: &[Pair]) -> Option<Map> {
    match model {
        Model::Similarity => fit_similarity(pairs),
        Model::Affine => fit_affine(pairs),
        Model::Homography => fit_homography(pairs),
    }
}

// ── Measuring labels ────────────────────────────────────────────────────────

/// Where a label was looked for and what was found.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LabelFit {
    /// Index into the [`Labels`] ([`Labels::key`]).
    pub label: usize,
    /// The rendering's centre as located, nominal px.
    pub nominal: [f32; 2],
    /// Its best match's centre in the frame.
    pub found: [f32; 2],
    /// The match on the ink map and on the shadow map there (NCC).
    pub ink: f32,
    pub shadow: f32,
    /// How far `found` is from where the registration puts the label, px.
    pub residual: f32,
    /// Whether the registration counts it as found.
    pub inlier: bool,
}

impl LabelFit {
    /// The better of the two maps' matches.
    pub fn score(&self) -> f32 {
        self.ink.max(self.shadow)
    }
}

/// Sub-pixel peak offset from three samples around a maximum.
fn vertex(l: f32, c: f32, r: f32) -> f32 {
    let d = l - 2.0 * c + r;
    if d < -1e-6 {
        (0.5 * (l - r) / d).clamp(-0.5, 0.5)
    } else {
        0.0
    }
}

/// The resolution labels are matched at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Level {
    /// Every other pixel: a sixteenth of the work, for finding.
    Half,
    Full,
}

/// Looks for each of `which` within `margin` nominal px of where `map`
/// puts it, moved by `shift` (frame px, for its component's own offset).
fn measure(
    frame: &Frame,
    labels: &Labels,
    which: impl Iterator<Item = usize>,
    map: &Map,
    shift: impl Fn(usize) -> [f32; 2],
    margin: usize,
    level: Level,
) -> Vec<LabelFit> {
    measure_each(frame, labels, which, map, shift, |_| margin, level)
}

/// [`measure`] with a margin per label.
fn measure_each(
    frame: &Frame,
    labels: &Labels,
    which: impl Iterator<Item = usize>,
    map: &Map,
    shift: impl Fn(usize) -> [f32; 2],
    margin: impl Fn(usize) -> usize,
    level: Level,
) -> Vec<LabelFit> {
    let mut out = Vec::new();
    for i in which {
        let margin = margin(i);
        let l = &labels.labels[i];
        let [w, h] = l.size();
        let centre = l.centre();
        let mut pose = map.pose(centre, l.at);
        let s = shift(i);
        pose.x += s[0];
        pose.y += s[1];
        // the patch's grid, its templates and nominal px per sample
        let (grid, t, step, open, close) = match (level, &l.half) {
            (Level::Half, Some(half)) => {
                // a sample at each 2x2 block's middle is the block's mean
                let grid = Pose {
                    scale: pose.scale * 2.0,
                    ..pose.moved(0.5, 0.5)
                };
                (grid, half, 2.0, 11, 3)
            }
            _ => (pose, &l.full, 1.0, 21, 5),
        };
        let m = (margin as f32 / step).ceil();
        let (tw, th) = t.ink.size();
        let rect = [-m, -m, tw as f32 + 2.0 * m, th as f32 + 2.0 * m];
        let (ink, shadow) = features(&frame.patch(&grid, rect), open, close);
        let im = Scorer::new(&ink).map(&t.ink, 0.02 * t.ink.spread());
        let sm = Scorer::new(&shadow).map(&t.rim, 0.02 * t.rim.spread());
        // both maps vote for the place: the better one, helped by the other
        let vote = |x: usize, y: usize| {
            let (a, b) = (im.get(x, y), sm.get(x, y));
            a.max(b) + 0.5 * a.min(b).max(0.0)
        };
        let mut best = (f32::MIN, 0, 0);
        for y in 0..im.h {
            for x in 0..im.w {
                let v = vote(x, y);
                if v > best.0 {
                    best = (v, x, y);
                }
            }
        }
        let (_, x, y) = best;
        let dx = if x > 0 && x + 1 < im.w {
            vertex(vote(x - 1, y), vote(x, y), vote(x + 1, y))
        } else {
            0.0
        };
        let dy = if y > 0 && y + 1 < im.h {
            vertex(vote(x, y - 1), vote(x, y), vote(x, y + 1))
        } else {
            0.0
        };
        // the offset in nominal px, from the label's place under the map
        let (ox, oy) = ((x as f32 + dx - m) * step, (y as f32 + dy - m) * step);
        let (fx, fy) = pose.to_screen(w / 2.0 + ox, h / 2.0 + oy);
        out.push(LabelFit {
            label: i,
            nominal: centre,
            found: [fx, fy],
            ink: im.get(x, y),
            shadow: sm.get(x, y),
            residual: f32::NAN,
            inlier: false,
        });
    }
    out
}

// ── Solving ─────────────────────────────────────────────────────────────────

/// A label match below this says nothing.
const MIN_SCORE: f32 = 0.45;
/// How far a label may sit from the fitted map and still count, px.
const TOLERANCE: f32 = 3.0;
/// Refitting rounds: the extra px a label may sit off per px of distance
/// from the labels the map is known by, while a richer map is to follow.
const GATHER: [f32; 5] = [0.02, 0.01, 0.003, 0.0, 0.0];
/// Fewer agreeing labels than this is not a registration.
const MIN_INLIERS: usize = 4;
/// So many of them must be pinned and on the card's map.
const MIN_PINNED: usize = 3;
/// Their scores must add up to this.
const MIN_CONFIDENCE: f32 = 2.8;
/// A component's labels may sit this far off the card's map together, px
/// (its layout as the game runs it against the data's, parallax).
const COMPONENT_SHIFT: f32 = 16.0;

/// Where the HUD is in a frame.
#[derive(Debug, Clone)]
pub struct Registration {
    map: Map,
    /// The fitted kind of map.
    pub model: Model,
    /// Per component canvas: how far its labels sit from the card's map,
    /// frame px.
    shifts: Vec<(String, [f32; 2])>,
    /// Every label looked for in this frame.
    pub fits: Vec<LabelFit>,
    /// The agreeing labels' scores, summed: about the number of labels
    /// found.
    pub confidence: f32,
    /// Each label's score when it was last looked for: tracking follows
    /// the ones the frame shows and only now and then asks for the rest.
    seen: Vec<f32>,
    /// Counts tracked frames, to take turns at the labels not shown.
    turn: usize,
}

impl Registration {
    /// Where the nominal point `p` is in the frame, by the card's map.
    pub fn point(&self, p: [f32; 2]) -> [f32; 2] {
        self.map.apply(p)
    }

    /// The pose of `on`'s nominal pixel grid in the frame: local (0, 0) is
    /// its rect's top-left, one local px one px of the predicted screen,
    /// so `frame.patch(&pose, [0.0, 0.0, on.rect.w, on.rect.h])` is the
    /// element upright at the size locate predicts. A component whose own
    /// labels were found sits where they say; the others follow the card.
    pub fn place(&self, on: &OnScreen) -> Pose {
        let r = on.rect;
        let centre = [r.x + r.w / 2.0, r.y + r.h / 2.0];
        let mut pose = self.map.pose(centre, [r.x, r.y]);
        if let Some((_, s)) = self.shifts.iter().find(|(c, _)| *c == on.element.canvas) {
            pose.x += s[0];
            pose.y += s[1];
        }
        pose
    }

    /// The map's scale (frame px per nominal px) and tilt (degrees,
    /// clockwise) around the nominal point `p`.
    pub fn local(&self, p: [f32; 2]) -> (f32, f32) {
        self.map.local(p)
    }

    /// Label `i`'s component's offset from the card's map, frame px.
    fn shift(&self, labels: &Labels, i: usize) -> [f32; 2] {
        let canvas = &labels.canvases[labels.labels[i].canvas];
        self.shifts
            .iter()
            .find(|(c, _)| c == canvas)
            .map_or([0.0; 2], |(_, s)| *s)
    }

    /// How many labels agree.
    pub fn inliers(&self) -> usize {
        self.fits.iter().filter(|f| f.inlier).count()
    }

    /// The agreeing labels' root-mean-square distance from the map, px.
    pub fn rms(&self) -> f32 {
        let (s, n) = self
            .fits
            .iter()
            .filter(|f| f.inlier)
            .fold((0.0, 0), |(s, n), f| (s + f.residual * f.residual, n + 1));
        (s / n.max(1) as f32).sqrt()
    }
}

fn dist(a: [f32; 2], b: [f32; 2]) -> f32 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

/// How spread out the pairs' nominal points are: the standard deviation
/// along the direction they vary least in, px.
fn spread(pairs: &[Pair]) -> f32 {
    let n = pairs.len().max(1) as f32;
    let mean = [0, 1].map(|k| pairs.iter().map(|p| p.0[k]).sum::<f32>() / n);
    let (mut xx, mut xy, mut yy) = (0.0, 0.0, 0.0);
    for p in pairs {
        let (x, y) = (p.0[0] - mean[0], p.0[1] - mean[1]);
        xx += x * x / n;
        xy += x * y / n;
        yy += y * y / n;
    }
    // the covariance's smaller eigenvalue
    let half = (xx + yy) / 2.0;
    (half - ((xx - yy) / 2.0).hypot(xy)).max(0.0).sqrt()
}

/// The map most labels agree on, and the registration it makes of `fits`.
/// `prior`: a map the frame's is known to be close to (the one the labels
/// were looked for around), which the search for agreement starts from.
fn solve_fits(
    labels: &Labels,
    mut fits: Vec<LabelFit>,
    model: Model,
    prior: Option<&Map>,
) -> Option<Registration> {
    let pinned = |f: &LabelFit| labels.labels[f.label].pinned;
    let cand: Vec<usize> = (0..fits.len())
        .filter(|&i| fits[i].score() >= MIN_SCORE)
        .collect();
    let from = |f: &LabelFit| prior.map_or(f.nominal, |m| m.apply(f.nominal));
    // A similarity only roughly fits a view from a moved head, the worse
    // the further from the labels it was made of. So far-off labels are
    // gathered with a tolerance that grows with the distance, and the
    // richer fits then take over.
    let rich = model != Model::Similarity;
    let within = |m: &Map, f: &LabelFit, mid: [f32; 2], slack: f32| {
        let far = if rich {
            slack * dist(f.nominal, mid)
        } else {
            0.0
        };
        dist(m.apply(from(f)), f.found) < TOLERANCE + far
    };
    // every pair of pinned matches proposes one; the best supported wins
    let mut best: Option<(f32, Map, [f32; 2])> = None;
    for (a, &i) in cand.iter().enumerate() {
        for &j in &cand[a + 1..] {
            let (p, q) = (&fits[i], &fits[j]);
            if dist(p.nominal, q.nominal) < 40.0 || !pinned(p) || !pinned(q) {
                continue;
            }
            let pairs = [(from(p), p.found, 1.0), (from(q), q.found, 1.0)];
            let Some(map) = fit_similarity(&pairs) else {
                continue;
            };
            let (s, _) = map.local(from(p));
            if !(0.5..2.0).contains(&s) {
                continue;
            }
            let mid = [0, 1].map(|k| (p.nominal[k] + q.nominal[k]) / 2.0);
            let support: f32 = cand
                .iter()
                .map(|&k| &fits[k])
                .filter(|f| pinned(f) && within(&map, f, mid, GATHER[0]))
                .map(|f| f.score())
                .sum();
            if best.is_none_or(|b| support > b.0) {
                best = Some((support, map, mid));
            }
        }
    }
    let (_, first, mut mid) = best?;
    let mut map = first;
    let mut used = Model::Similarity;
    // Refit on the agreeing labels, ever closer, with the richest map
    // they can hold: first the pinned ones, at the end all.
    for (round, slack) in GATHER.into_iter().enumerate() {
        let of: Vec<&LabelFit> = cand
            .iter()
            .map(|&k| &fits[k])
            .filter(|f| (round >= 3 || pinned(f)) && within(&map, f, mid, slack))
            .collect();
        if of.is_empty() {
            break;
        }
        let pairs: Vec<Pair> = of.iter().map(|f| (from(f), f.found, f.score())).collect();
        // where the map is known best
        let n = of.len() as f32;
        mid = [0, 1].map(|k| of.iter().map(|f| f.nominal[k]).sum::<f32>() / n);
        let tolerance = TOLERANCE + if rich { slack * 1000.0 } else { 0.0 };
        let wide = spread(&pairs);
        let want = match model {
            Model::Homography if pairs.len() >= 7 && wide >= 120.0 && round >= 2 => {
                Model::Homography
            }
            Model::Affine | Model::Homography if pairs.len() >= 5 && wide >= 80.0 && round >= 1 => {
                Model::Affine
            }
            _ => Model::Similarity,
        };
        // a fit that throws out what it was made of is no fit
        let holds = |m: &Map| {
            pairs
                .iter()
                .all(|p| dist(m.apply(p.0), p.1) < 2.0 * tolerance)
        };
        let next = [want, Model::Similarity]
            .into_iter()
            .find_map(|kind| Some((kind, fit(kind, &pairs).filter(holds)?)));
        if let Some((kind, next)) = next {
            map = next;
            used = kind;
        }
    }
    // the fits were of the prior's points
    let map = prior.map_or(map, |m| m.then(&map));
    let mut confidence = 0.0;
    let mut on_card = 0;
    for f in fits.iter_mut() {
        f.residual = dist(map.apply(f.nominal), f.found);
        f.inlier = f.score() >= MIN_SCORE && f.residual < TOLERANCE;
        if f.inlier {
            confidence += f.score();
            on_card += labels.labels[f.label].pinned as usize;
        }
    }
    // the card's map needs pinned labels of its own
    if on_card < MIN_PINNED {
        return None;
    }
    // each component's own shift: its agreeing labels' mean offset, or,
    // when its labels sit off the card together, that offset
    let mut shifts = Vec::new();
    for (c, name) in labels.canvases.iter().enumerate() {
        let of: Vec<usize> = (0..fits.len())
            .filter(|&i| labels.labels[fits[i].label].canvas == c && fits[i].score() >= MIN_SCORE)
            .collect();
        let offset = |f: &LabelFit| {
            let p = map.apply(f.nominal);
            [f.found[0] - p[0], f.found[1] - p[1]]
        };
        let mean = |which: &[usize]| {
            let w: f32 = which.iter().map(|&i| fits[i].score()).sum();
            [0, 1].map(|k| {
                which
                    .iter()
                    .map(|&i| fits[i].score() * offset(&fits[i])[k])
                    .sum::<f32>()
                    / w
            })
        };
        let agreeing: Vec<usize> = of.iter().copied().filter(|&i| fits[i].inlier).collect();
        if !agreeing.is_empty() {
            shifts.push((name.clone(), mean(&agreeing)));
            continue;
        }
        // none on the card: the offset most of its labels share
        let near = |i: usize, s: [f32; 2]| {
            let o = offset(&fits[i]);
            (o[0] - s[0]).hypot(o[1] - s[1])
        };
        let group = |i: usize| -> Vec<usize> {
            let s = offset(&fits[i]);
            of.iter()
                .copied()
                .filter(|&j| near(j, s) < TOLERANCE)
                .collect()
        };
        let weight = |g: &[usize]| g.iter().map(|&i| fits[i].score()).sum::<f32>();
        let Some(together) = of
            .iter()
            .map(|&i| group(i))
            .max_by(|a, b| weight(a).total_cmp(&weight(b)))
            .filter(|g| g.len() >= 2)
        else {
            continue;
        };
        let s = mean(&together);
        if s[0].hypot(s[1]) < COMPONENT_SHIFT {
            // found, a little off where the card's map has them
            let left: Vec<(usize, f32)> = together.iter().map(|&i| (i, near(i, s))).collect();
            for (i, residual) in left {
                fits[i].residual = residual;
                fits[i].inlier = true;
                confidence += fits[i].score();
            }
            shifts.push((name.clone(), s));
        }
    }
    let inliers = fits.iter().filter(|f| f.inlier).count();
    if inliers < MIN_INLIERS || confidence < MIN_CONFIDENCE {
        return None;
    }
    let mut seen = vec![0.0; labels.labels.len()];
    for f in &fits {
        seen[f.label] = f.score();
    }
    Some(Registration {
        map,
        model: used,
        shifts,
        fits,
        confidence,
        seen,
        turn: 0,
    })
}

/// `coarse` (found at half resolution) measured again at full resolution
/// close to where its map puts the labels that may be there, and solved
/// again; `coarse` itself when that loses the registration.
fn refined(
    frame: &Frame,
    labels: &Labels,
    coarse: Registration,
    model: Model,
    margin: usize,
) -> Registration {
    let likely = |f: &LabelFit| f.score() >= MIN_SCORE - 0.15;
    let which = coarse.fits.iter().filter(|f| likely(f)).map(|f| f.label);
    let mut fits = measure(
        frame,
        labels,
        which,
        &coarse.map,
        |i| coarse.shift(labels, i),
        margin,
        Level::Full,
    );
    fits.extend(coarse.fits.iter().filter(|f| !likely(f)).copied());
    fits.sort_by_key(|f| f.label);
    solve_fits(labels, fits, model, Some(&coarse.map)).unwrap_or(coarse)
}

/// How far a label is looked for around a map, nominal px per px it is
/// from the labels the map was made of: what a few tenths of a percent of
/// scale or a degree of tilt leaves the far side of the HUD off by.
const GROW_SLACK: f32 = 0.05;
/// The most a label is looked for that far out, nominal px.
const GROW_MAX: f32 = 72.0;
/// Rounds of looking again.
const GROW_ROUNDS: usize = 3;
/// So many agreeing labels end the wide search: a pose most of the HUD's
/// shown labels agree on. Fewer, and a pose another tilt proposes may be
/// the HUD's: a tilted HUD agrees with an upright guess in six labels
/// near its middle, and stopping there made which pose a shot registered
/// at turn on sub-pixel details of the view.
const CLEAR: usize = 9;

/// `reg` with every label looked for again around it, the farther from
/// the labels it agrees with the wider, and solved again; until that finds
/// no more.
///
/// A proposal's size and tilt are a few percent off, so its first map is
/// made of the labels near where it was centred, and it is only good
/// there: on the far side of the HUD it may be off by tens of px, where a
/// label is then missed, or a weak look-alike a little aside is taken for
/// it. Which labels made the first map turns on where the coarse search's
/// proposal fell, so without this the map a frame registers to depends on
/// sub-pixel details of the view: two views of the HUD a fifth of a pixel
/// apart registered one shot 1 px apart at the scan panel and 30 px apart
/// at the far labels. Looking again from the map until it is a fixed point
/// takes most starts to the same map. Not all: a map is only taken over by
/// one more labels agree on, and an affine fit of a cluster of labels on
/// one side can put the far side 60 px off, out of reach.
fn grown(frame: &Frame, labels: &Labels, mut reg: Registration, model: Model) -> Registration {
    for _ in 0..GROW_ROUNDS {
        let inliers: Vec<[f32; 2]> = reg
            .fits
            .iter()
            .filter(|f| f.inlier)
            .map(|f| f.nominal)
            .collect();
        let n = inliers.len().max(1) as f32;
        // from the middle of the agreeing labels, not the nearest of
        // them: a weak look-alike taken for a far label agrees too
        let mid = [0, 1].map(|k| inliers.iter().map(|p| p[k]).sum::<f32>() / n);
        let margin = |i: usize| {
            let far = GROW_SLACK * dist(labels.labels[i].centre(), mid);
            (far.min(GROW_MAX).ceil() as usize).max(VERIFY_MARGIN / 2)
        };
        let fits = measure_each(
            frame,
            labels,
            0..labels.labels.len(),
            &reg.map,
            |i| reg.shift(labels, i),
            margin,
            Level::Half,
        );
        match solve_fits(labels, fits, model, Some(&reg.map)) {
            Some(next) if next.confidence > reg.confidence + 0.05 => reg = next,
            _ => break,
        }
    }
    reg
}

// ── The wide search ─────────────────────────────────────────────────────────

/// The frame is searched at a `HALF * POOL`th of its resolution.
const HALF: usize = 2;
const POOL: usize = 3;
const COARSE: usize = HALF * POOL;

/// A radix-2 FFT of one size.
struct Fft {
    n: usize,
    rev: Vec<usize>,
    /// Per stage (2, 4, ... n): the first half of its roots of unity.
    stages: Vec<(Vec<f32>, Vec<f32>)>,
}

impl Fft {
    fn new(n: usize) -> Self {
        debug_assert!(n.is_power_of_two() && n >= 2);
        let bits = n.trailing_zeros();
        let mut stages = Vec::new();
        let mut len = 2;
        while len <= n {
            let root = |k: usize| 2.0 * std::f64::consts::PI * k as f64 / len as f64;
            stages.push((
                (0..len / 2).map(|k| root(k).cos() as f32).collect(),
                (0..len / 2).map(|k| root(k).sin() as f32).collect(),
            ));
            len *= 2;
        }
        Self {
            n,
            rev: (0..n)
                .map(|i| i.reverse_bits() >> (usize::BITS - bits))
                .collect(),
            stages,
        }
    }

    /// One line in place; the inverse is not scaled.
    fn line(&self, re: &mut [f32], im: &mut [f32], inverse: bool) {
        for (i, &j) in self.rev.iter().enumerate() {
            if j > i {
                re.swap(i, j);
                im.swap(i, j);
            }
        }
        let sign = if inverse { 1.0 } else { -1.0 };
        for (cos, sin) in &self.stages {
            let half = cos.len();
            for (re, im) in re
                .chunks_exact_mut(2 * half)
                .zip(im.chunks_exact_mut(2 * half))
            {
                let ((ra, rb), (ia, ib)) = (re.split_at_mut(half), im.split_at_mut(half));
                for k in 0..half {
                    let (c, s) = (cos[k], sign * sin[k]);
                    let (tr, ti) = (rb[k] * c - ib[k] * s, rb[k] * s + ib[k] * c);
                    rb[k] = ra[k] - tr;
                    ib[k] = ia[k] - ti;
                    ra[k] += tr;
                    ia[k] += ti;
                }
            }
        }
    }

    /// Every column of a `w`-wide image in place: the same butterflies
    /// between whole rows.
    fn columns(&self, re: &mut [f32], im: &mut [f32], w: usize, inverse: bool) {
        let swap_rows = |v: &mut [f32], i: usize, j: usize| {
            let (a, b) = v.split_at_mut(j * w);
            a[i * w..(i + 1) * w].swap_with_slice(&mut b[..w]);
        };
        for (i, &j) in self.rev.iter().enumerate() {
            if j > i {
                swap_rows(re, i, j);
                swap_rows(im, i, j);
            }
        }
        let sign = if inverse { 1.0 } else { -1.0 };
        for (cos, sin) in &self.stages {
            let half = cos.len();
            for start in (0..self.n).step_by(2 * half) {
                for k in 0..half {
                    let (c, s) = (cos[k], sign * sin[k]);
                    let (a, b) = ((start + k) * w, (start + k + half) * w);
                    let ((ra, rb), (ia, ib)) = (re.split_at_mut(b), im.split_at_mut(b));
                    let (ra, ia) = (&mut ra[a..a + w], &mut ia[a..a + w]);
                    for x in 0..w {
                        let (tr, ti) = (rb[x] * c - ib[x] * s, rb[x] * s + ib[x] * c);
                        rb[x] = ra[x] - tr;
                        ib[x] = ia[x] - ti;
                        ra[x] += tr;
                        ia[x] += ti;
                    }
                }
            }
        }
    }
}

/// A 2-D FFT over `w` x `h` (powers of two), row-major.
struct Fft2 {
    w: usize,
    rows: Fft,
    cols: Fft,
}

impl Fft2 {
    fn new(w: usize, h: usize) -> Self {
        Self {
            w,
            rows: Fft::new(w),
            cols: Fft::new(h),
        }
    }

    fn run(&self, re: &mut [f32], im: &mut [f32], inverse: bool) {
        for (re, im) in re.chunks_exact_mut(self.w).zip(im.chunks_exact_mut(self.w)) {
            self.rows.line(re, im, inverse);
        }
        self.cols.columns(re, im, self.w, inverse);
    }
}

/// The frame's brightest channel at half its resolution.
fn half_value(frame: &Frame) -> Gray {
    let (hw, hh) = (frame.width() / HALF, frame.height() / HALF);
    let mut half = Gray::new(hw, hh);
    for y in 0..hh {
        for x in 0..hw {
            let mut s = 0u32;
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let [r, g, b] = frame.rgb(x * HALF + dx, y * HALF + dy);
                s += r.max(g).max(b) as u32;
            }
            half.v[y * hw + x] = s as f32 / 4.0;
        }
    }
    half
}

/// The frame's ink at a `COARSE`th of its resolution: bright things
/// narrower than a line of text against their surroundings, and of those
/// the ones that stand alone, as a HUD's labels do and snow, rock and a
/// page of chat don't.
fn coarse_ink(half: &Gray) -> Gray {
    let (hw, hh) = (half.w, half.h);
    let bg = opened(half, 13);
    let (w, h) = (hw / POOL, hh / POOL);
    let mut ink = Gray::new(w, h);
    for y in 0..h {
        for x in 0..w {
            let mut s = 0.0;
            for dy in 0..POOL {
                for dx in 0..POOL {
                    let i = (y * POOL + dy) * hw + x * POOL + dx;
                    let b = bg.v[i];
                    let rel = (half.v[i] - b) / (255.0 - b).max(48.0);
                    s += ((rel - 0.2) / 0.5).clamp(0.0, 1.0);
                }
            }
            ink.v[y * w + x] = s / (POOL * POOL) as f32;
        }
    }
    // less the ink around: a summed-area table gives the 15x15 means
    const R: usize = 7;
    let w1 = w + 1;
    let mut sat = vec![0.0f64; w1 * (h + 1)];
    for y in 0..h {
        let mut row = 0.0;
        for x in 0..w {
            row += ink.v[y * w + x] as f64;
            sat[(y + 1) * w1 + x + 1] = sat[y * w1 + x + 1] + row;
        }
    }
    let mut out = Gray::new(w, h);
    for y in 0..h {
        let (y0, y1) = (y.saturating_sub(R), (y + R + 1).min(h));
        for x in 0..w {
            let (x0, x1) = (x.saturating_sub(R), (x + R + 1).min(w));
            let sum = sat[y1 * w1 + x1] - sat[y0 * w1 + x1] - sat[y1 * w1 + x0] + sat[y0 * w1 + x0];
            let around = (sum / ((x1 - x0) * (y1 - y0)) as f64) as f32;
            out.v[y * w + x] = (ink.v[y * w + x] - 1.5 * around).max(0.0);
        }
    }
    out
}

/// A pose the constellation of labels proposes.
#[derive(Debug, Clone, Copy)]
struct Proposal {
    score: f32,
    scale: f32,
    angle: f32,
    /// Where the labels' centroid is, frame px.
    at: [f32; 2],
}

/// The sizes (frame px per nominal px) the wide search tries, in pairs: an
/// unknown FOV and the g-force zoom together.
const SCALES: [[f32; 2]; 6] = [
    [1.00, 0.96],
    [1.04, 0.92],
    [1.08, 0.88],
    [1.12, 0.84],
    [1.16, 0.80],
    [1.20, 1.24],
];
/// Its tilts, degrees: upright first.
const TILTS: [f32; 7] = [0.0, -5.0, 5.0, -10.0, 10.0, -15.0, 15.0];
/// Proposals verified per tilt.
const VERIFIED: usize = 8;
/// How far a label is looked for around a proposal, nominal px: the
/// coarse grid's cell and what half a step of size or tilt moves a label
/// near the proposal's centre.
const VERIFY_MARGIN: usize = 14;
/// Then, at full resolution, around the map the proposal led to.
const REFINE_MARGIN: usize = 3;

/// `labels` as the pose (`scale`, `tilt` about their `centroid`) shows
/// them at the coarse resolution, the centroid at (0, 0) and wrapped:
/// added to `out` (`fw` x `fh`). Returns the kernel's energy.
fn splat(
    labels: &Labels,
    centroid: [f32; 2],
    scale: f32,
    tilt: f32,
    out: &mut [f32],
    fw: usize,
    fh: usize,
) -> f32 {
    out.fill(0.0);
    let pose = Pose {
        x: 0.0,
        y: 0.0,
        scale: scale / COARSE as f32,
        angle: tilt,
    };
    for l in &labels.labels {
        // a short label counts like a long one
        let mass: f32 = l.image.v.iter().sum();
        let k = 1.0 / mass.max(1.0).sqrt();
        for y in (0..l.image.h).step_by(2) {
            for x in (0..l.image.w).step_by(2) {
                let v = l.image.get(x, y);
                if v < 0.15 {
                    continue;
                }
                let (u, w) = pose.to_screen(
                    l.at[0] + x as f32 - centroid[0],
                    l.at[1] + y as f32 - centroid[1],
                );
                let (u, w) = (
                    (u.round() as i64).rem_euclid(fw as i64) as usize,
                    (w.round() as i64).rem_euclid(fh as i64) as usize,
                );
                out[w * fw + u] += k * v;
            }
        }
    }
    let mean = out.iter().sum::<f32>() / out.len() as f32;
    let mut energy = 0.0;
    for v in out.iter_mut() {
        *v -= mean;
        energy += *v * *v;
    }
    energy
}

/// The best `n` places of `map` (`w` x `h` of a `stride`-wide buffer), no
/// two within `apart` of each other.
fn peaks(
    map: &[f32],
    stride: usize,
    w: usize,
    h: usize,
    n: usize,
    apart: usize,
) -> Vec<(f32, usize, usize)> {
    let mut out: Vec<(f32, usize, usize)> = Vec::new();
    for y in 0..h {
        for x in 0..w {
            let v = map[y * stride + x];
            if out.len() == n && v <= out[n - 1].0 {
                continue;
            }
            let near =
                |p: &(f32, usize, usize)| p.1.abs_diff(x) <= apart && p.2.abs_diff(y) <= apart;
            match out.iter().position(near) {
                Some(i) if v > out[i].0 => out[i] = (v, x, y),
                Some(_) => continue,
                None => out.push((v, x, y)),
            }
            out.sort_by(|a, b| b.0.total_cmp(&a.0));
            out.truncate(n);
        }
    }
    out
}

/// `img` at `k` (below 1) of its size: each pixel the mean of what it
/// covers.
fn resized(img: &Gray, k: f32) -> Gray {
    let size = |n: usize| ((n as f32 * k).round() as usize).max(1);
    let (w, h) = (size(img.w), size(img.h));
    let span = |i: usize, n: usize| {
        let lo = ((i as f32 / k) as usize).min(n - 1);
        let hi = (((i + 1) as f32 / k) as usize).clamp(lo + 1, n);
        lo..hi
    };
    let mut out = Gray::new(w, h);
    for y in 0..h {
        for x in 0..w {
            let (xs, ys) = (span(x, img.w), span(y, img.h));
            let n = (xs.len() * ys.len()) as f32;
            let sum: f32 = ys
                .flat_map(|v| xs.clone().map(move |u| (u, v)))
                .map(|(u, v)| img.get(u, v))
                .sum();
            out.v[y * w + x] = sum / n;
        }
    }
    out
}

/// The near search works at this fraction of the frame's resolution.
const QUARTER: usize = 4;
/// How far from the predicted place it looks, in its px, across and down.
const NEAR: [usize; 2] = [34, 36];
/// The sizes it tries. Neighbours overlap: a label moves little with 2 %.
const NEAR_SCALES: [f32; 7] = [1.0, 0.96, 1.04, 0.92, 1.08, 0.88, 1.12];
/// Proposals it has verified.
const NEAR_VERIFIED: usize = 4;

/// Poses near the predicted one, upright, from every label's match around
/// its own predicted place. A washed-out label's match is weak but it is
/// there, and every label's map of matches is a map of the same thing,
/// the HUD's offset: summed, each label counting at most once, the
/// offset the HUD has stands out where no single label does.
fn near(half: &Gray, labels: &Labels, centroid: [f32; 2]) -> Vec<Proposal> {
    let q = pool2(half);
    let bg = opened(&q, 7);
    let mut ink = q;
    for (v, b) in ink.v.iter_mut().zip(&bg.v) {
        let rel = (*v - b) / (255.0 - b).max(48.0);
        *v = ((rel - 0.15) / 0.5).clamp(0.0, 1.0);
    }
    let [rx, ry] = NEAR;
    let (mw, mh) = (2 * rx + 1, 2 * ry + 1);
    let mut out = Vec::new();
    for scale in NEAR_SCALES {
        let mut votes = Gray::new(mw, mh);
        for l in &labels.labels {
            let small = resized(&l.image, scale / QUARTER as f32).padded(1);
            let Some(t) = Template::new(&small) else {
                continue;
            };
            // the template's top-left where this size puts it
            let at = [0, 1].map(|k| {
                let p = centroid[k] + scale * (l.at[k] - centroid[k]);
                (p / QUARTER as f32).round() as i64 - 1
            });
            let mut patch = Gray::new(small.w + 2 * rx, small.h + 2 * ry);
            for y in 0..patch.h {
                let v = at[1] - ry as i64 + y as i64;
                if v < 0 || v >= ink.h as i64 {
                    continue;
                }
                for x in 0..patch.w {
                    let u = at[0] - rx as i64 + x as i64;
                    if u >= 0 && u < ink.w as i64 {
                        patch.v[y * patch.w + x] = ink.v[v as usize * ink.w + u as usize];
                    }
                }
            }
            let ncc = Scorer::new(&patch).map(&t, 0.02 * t.spread());
            // a neighbouring size or a degree of tilt moves a label a few
            // px: its best match around counts
            let ncc = ncc.max_filter(5);
            for (a, v) in votes.v.iter_mut().zip(&ncc.v) {
                *a += v.max(0.0).powi(2);
            }
        }
        out.extend(
            peaks(&votes.v, mw, mw, mh, 2, 4)
                .into_iter()
                .map(|(v, x, y)| Proposal {
                    score: v,
                    scale,
                    angle: 0.0,
                    at: [
                        centroid[0] + ((x as f32) - rx as f32) * QUARTER as f32,
                        centroid[1] + ((y as f32) - ry as f32) * QUARTER as f32,
                    ],
                }),
        );
    }
    out.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut apart: Vec<Proposal> = Vec::new();
    for p in out {
        if apart.iter().all(|q| dist(p.at, q.at) > 12.0) {
            apart.push(p);
        }
    }
    apart
}

fn wide(frame: &Frame, labels: &Labels, model: Model) -> Option<Registration> {
    if labels.is_empty() || frame.width() < 8 * COARSE || frame.height() < 8 * COARSE {
        return None;
    }
    let half = half_value(frame);
    let ink = coarse_ink(&half);
    let (fw, fh) = (ink.w.next_power_of_two(), ink.h.next_power_of_two());
    let fft = Fft2::new(fw, fh);
    let size = fw * fh;
    let (mut ire, mut iim) = (vec![0.0f32; size], vec![0.0f32; size]);
    for y in 0..ink.h {
        ire[y * fw..y * fw + ink.w].copy_from_slice(&ink.v[y * ink.w..(y + 1) * ink.w]);
    }
    fft.run(&mut ire, &mut iim, false);
    let n = labels.labels.len() as f32;
    let centroid = [0, 1].map(|k| labels.labels.iter().map(|l| l.centre()[k]).sum::<f32>() / n);
    let (mut kre, mut kim) = (vec![0.0f32; size], vec![0.0f32; size]);
    let (mut cre, mut cim) = (vec![0.0f32; size], vec![0.0f32; size]);
    let mid = (COARSE as f32 - 1.0) / 2.0;
    let mut found: Option<Registration> = None;
    let verify = |p: &Proposal| -> Option<Registration> {
        let (s, c) = p.angle.to_radians().sin_cos();
        let (sc, sn) = ((p.scale * c) as f64, (p.scale * s) as f64);
        let (cx, cy) = (centroid[0] as f64, centroid[1] as f64);
        let t = [
            p.at[0] as f64 - (sc * cx - sn * cy),
            p.at[1] as f64 - (sn * cx + sc * cy),
        ];
        let map = Map::similarity(p.scale as f64, p.angle as f64, t);
        let all = 0..labels.labels.len();
        let fits = measure(
            frame,
            labels,
            all,
            &map,
            |_| [0.0; 2],
            VERIFY_MARGIN,
            Level::Half,
        );
        let first = solve_fits(labels, fits, model, None)?;
        // again from the fitted map: the labels the proposal's size and
        // tilt left out of reach come in
        let all = 0..labels.labels.len();
        let fits = measure(
            frame,
            labels,
            all,
            &first.map,
            |_| [0.0; 2],
            VERIFY_MARGIN / 2,
            Level::Half,
        );
        let second = solve_fits(labels, fits, model, Some(&first.map)).unwrap_or(first);
        let grown = grown(frame, labels, second, model);
        Some(refined(frame, labels, grown, model, REFINE_MARGIN))
    };
    for tilt in TILTS {
        let mut proposals: Vec<Proposal> = Vec::new();
        for pair in SCALES {
            // two real kernels ride one transform, as its real and
            // imaginary parts; so do their two correlations back
            let ea = splat(labels, centroid, pair[0], tilt, &mut kre, fw, fh);
            let eb = splat(labels, centroid, pair[1], tilt, &mut kim, fw, fh);
            if ea <= 0.0 || eb <= 0.0 {
                continue;
            }
            fft.run(&mut kre, &mut kim, false);
            for y in 0..fh {
                for x in 0..fw {
                    let (i, j) = (y * fw + x, ((fh - y) % fh) * fw + (fw - x) % fw);
                    // the kernels' own spectra, from the pair's symmetry
                    let (ar, ai) = ((kre[i] + kre[j]) / 2.0, (kim[i] - kim[j]) / 2.0);
                    let (br, bi) = ((kim[i] + kim[j]) / 2.0, (kre[j] - kre[i]) / 2.0);
                    // image · conj(kernel): each correlation's spectrum
                    let (sar, sai) = (ire[i] * ar + iim[i] * ai, iim[i] * ar - ire[i] * ai);
                    let (sbr, sbi) = (ire[i] * br + iim[i] * bi, iim[i] * br - ire[i] * bi);
                    cre[i] = sar - sbi;
                    cim[i] = sai + sbr;
                }
            }
            fft.run(&mut cre, &mut cim, true);
            for (map, energy, scale) in [(&cre, ea, pair[0]), (&cim, eb, pair[1])] {
                let k = 1.0 / (energy.sqrt() * size as f32);
                proposals.extend(peaks(map, fw, ink.w, ink.h, 3, 5).into_iter().map(
                    |(v, x, y)| Proposal {
                        score: v * k,
                        scale,
                        angle: tilt,
                        at: [(x * COARSE) as f32 + mid, (y * COARSE) as f32 + mid],
                    },
                ));
            }
        }
        proposals.sort_by(|a, b| b.score.total_cmp(&a.score));
        // one per place: the neighbouring sizes propose it too
        let mut apart: Vec<Proposal> = Vec::new();
        for p in proposals {
            if apart.iter().all(|q| dist(p.at, q.at) > 30.0) {
                apart.push(p);
            }
        }
        for p in apart.iter().take(VERIFIED) {
            if let Some(reg) = verify(p)
                && found.as_ref().is_none_or(|f| reg.confidence > f.confidence)
            {
                found = Some(reg);
            }
        }
        // Upright and nothing clear: before the tilts, the slower look
        // near the predicted place, which a washed-out frame needs.
        if tilt == 0.0 && found.as_ref().is_none_or(|f| f.inliers() < CLEAR) {
            for p in near(&half, labels, centroid).iter().take(NEAR_VERIFIED) {
                if let Some(reg) = verify(p)
                    && found.as_ref().is_none_or(|f| reg.confidence > f.confidence)
                {
                    found = Some(reg);
                }
            }
        }
        // a pose most labels agree on needs no further tilts
        if found.as_ref().is_some_and(|f| f.inliers() >= CLEAR) {
            break;
        }
    }
    found
}

// ── Tracking ────────────────────────────────────────────────────────────────

/// How far a label is looked for from where the hint puts it, nominal px.
const TRACK_MARGIN: usize = 12;
/// Then, at full resolution, around the tracked map.
const TRACK_REFINE: usize = 2;
/// A label that scored this when last looked for is followed.
const SHOWN: f32 = 0.35;
/// The others are looked for every this many frames, in turns.
const TURNS: usize = 8;

fn track(
    frame: &Frame,
    labels: &Labels,
    hint: &Registration,
    model: Model,
) -> Option<Registration> {
    if hint.seen.len() != labels.labels.len() {
        return None;
    }
    let which = (0..labels.labels.len())
        .filter(|&i| hint.seen[i] >= SHOWN || (i + hint.turn).is_multiple_of(TURNS));
    let fits = measure(
        frame,
        labels,
        which,
        &hint.map,
        |i| hint.shift(labels, i),
        TRACK_MARGIN,
        Level::Half,
    );
    let coarse = solve_fits(labels, fits, model, Some(&hint.map))?;
    let mut reg = refined(frame, labels, coarse, model, TRACK_REFINE);
    // what wasn't looked for keeps its last score
    let mut seen = hint.seen.clone();
    for f in &reg.fits {
        seen[f.label] = f.score();
    }
    reg.seen = seen;
    reg.turn = hint.turn + 1;
    Some(reg)
}

/// Where the HUD of `labels` is in `frame`.
///
/// With `hint`, the registration of the frame before (of the same
/// labels): each label the HUD shows is looked for close to where it was,
/// a few ms. Without: the whole frame is searched over sizes and tilts,
/// for the first frame or after a track was lost. `None`: too few labels
/// agree on a place; the HUD is not shown, covered, or (tracking) moved
/// too far.
pub fn register(
    frame: &Frame,
    labels: &Labels,
    hint: Option<&Registration>,
) -> Option<Registration> {
    register_as(frame, labels, hint, Model::Homography)
}

/// [`register`] fitting another kind of map, for comparing them.
#[doc(hidden)]
pub fn register_as(
    frame: &Frame,
    labels: &Labels,
    hint: Option<&Registration>,
    model: Model,
) -> Option<Registration> {
    match hint {
        Some(h) => track(frame, labels, h, model),
        None => wide(frame, labels, model),
    }
}

#[cfg(test)]
mod tests {
    use super::super::font::toy;
    use super::*;

    fn close(a: [f32; 2], b: [f32; 2], within: f32) -> bool {
        dist(a, b) < within
    }

    const CORNERS: [[f32; 2]; 6] = [
        [100.0, 80.0],
        [900.0, 120.0],
        [150.0, 600.0],
        [1000.0, 590.0],
        [520.0, 300.0],
        [700.0, 520.0],
    ];

    #[test]
    fn fits_recover_their_maps() {
        let sim = Map::similarity(1.07, -6.0, [31.0, -12.0]);
        let aff = Map([[1.05, 0.03, 12.0], [-0.02, 0.97, 40.0], [0.0, 0.0, 1.0]]);
        let hom = Map([[1.02, 0.01, 8.0], [0.015, 0.99, -20.0], [2e-5, -3e-5, 1.0]]);
        for (kind, truth) in [
            (Model::Similarity, sim),
            (Model::Affine, aff),
            (Model::Homography, hom),
        ] {
            let pairs: Vec<Pair> = CORNERS.iter().map(|&p| (p, truth.apply(p), 1.0)).collect();
            let got = fit(kind, &pairs).unwrap();
            for p in [[0.0, 0.0], [640.0, 360.0], [1280.0, 720.0]] {
                assert!(
                    close(got.apply(p), truth.apply(p), 0.05),
                    "{kind:?} at {p:?}"
                );
            }
        }
        // too few points, or all in one place
        assert!(fit_similarity(&[([1.0, 1.0], [2.0, 2.0], 1.0)]).is_none());
        assert!(
            fit_similarity(&[([1.0, 1.0], [2.0, 2.0], 1.0), ([1.0, 1.0], [3.0, 2.0], 1.0)])
                .is_none()
        );
    }

    #[test]
    fn a_map_says_its_scale_and_tilt_and_chains() {
        let m = Map::similarity(0.9, 12.0, [5.0, 7.0]);
        let (s, a) = m.local([300.0, 200.0]);
        assert!((s - 0.9).abs() < 1e-3 && (a - 12.0).abs() < 1e-2, "{s} {a}");
        let n = Map::similarity(1.1, -12.0, [-3.0, 2.0]);
        let p = [123.0, 45.0];
        assert!(close(m.then(&n).apply(p), n.apply(m.apply(p)), 1e-3));
        // a pose puts its origin where the map does, and steps like it
        let pose = m.pose([320.0, 210.0], [300.0, 200.0]);
        assert!(close([pose.x, pose.y], m.apply([300.0, 200.0]), 1e-2));
        let (x, y) = pose.to_screen(10.0, 4.0);
        assert!(close([x, y], m.apply([310.0, 204.0]), 1e-2));
    }

    #[test]
    fn the_transform_comes_back() {
        let (w, h) = (16, 8);
        let src: Vec<f32> = (0..w * h).map(|i| ((i * 37 % 11) as f32) - 5.0).collect();
        let (mut re, mut im) = (src.clone(), vec![0.0; w * h]);
        let fft = Fft2::new(w, h);
        fft.run(&mut re, &mut im, false);
        // the mean is the first coefficient
        assert!((re[0] - src.iter().sum::<f32>()).abs() < 1e-3);
        fft.run(&mut re, &mut im, true);
        for (a, b) in re.iter().zip(&src) {
            assert!((a / (w * h) as f32 - b).abs() < 1e-4);
        }
    }

    /// Six toy labels over a 1280x720 view.
    fn labels() -> Labels {
        let font = toy::font();
        let mut out = Labels {
            labels: Vec::new(),
            canvases: Vec::new(),
        };
        let texts = ["A0B1", "25.8%", "B4A7", "1038", "80A5", "7B31"];
        for (i, (text, at)) in texts.iter().zip(CORNERS).enumerate() {
            let canvas = if i < 3 { "left" } else { "right" };
            out.push(&font, text, &Style::new(24.0), text, canvas, |_, _| {
                (at, true)
            });
        }
        assert_eq!(out.len(), 6);
        out
    }

    /// The labels as `map` (no tilt) shows them, white on black, RGBA.
    fn drawn(labels: &Labels, map: &Map, w: usize, h: usize) -> Vec<u8> {
        let mut px = vec![0u8; w * h * 4];
        let (s, _) = map.local([0.0, 0.0]);
        let t = map.apply([0.0, 0.0]);
        for y in 0..h {
            for x in 0..w {
                let n = [(x as f32 - t[0]) / s, (y as f32 - t[1]) / s];
                let v: f32 = labels
                    .labels
                    .iter()
                    .filter(|l| {
                        let [lw, lh] = l.size();
                        n[0] >= l.at[0]
                            && n[1] >= l.at[1]
                            && n[0] < l.at[0] + lw - 1.0
                            && n[1] < l.at[1] + lh - 1.0
                    })
                    .map(|l| l.image.at(n[0] - l.at[0], n[1] - l.at[1]))
                    .fold(0.0, f32::max);
                let i = (y * w + x) * 4;
                px[i..i + 3].fill((v * 230.0) as u8);
                px[i + 3] = 255;
            }
        }
        px
    }

    #[test]
    fn a_moved_hud_is_found_and_followed() {
        let labels = labels();
        let (w, h) = (1280, 720);
        let truth = Map::similarity(1.05, 0.0, [-37.0, 22.0]);
        let px = drawn(&labels, &truth, w, h);
        let frame = Frame::rgba(&px, w, h).unwrap();
        let reg = register(&frame, &labels, None).expect("found");
        assert_eq!(reg.inliers(), 6, "{:?}", reg.fits);
        for p in CORNERS {
            assert!(
                close(reg.point(p), truth.apply(p), 1.0),
                "{p:?}: {:?}",
                reg.point(p)
            );
        }
        let (s, a) = reg.local([640.0, 360.0]);
        assert!((s - 1.05).abs() < 0.005 && a.abs() < 0.2, "{s} {a}");
        // the next frame: a little further, a little larger
        let next = Map::similarity(1.06, 0.0, [-43.0, 27.0]);
        let px = drawn(&labels, &next, w, h);
        let frame = Frame::rgba(&px, w, h).unwrap();
        let reg = register(&frame, &labels, Some(&reg)).expect("followed");
        assert_eq!(reg.inliers(), 6, "{:?}", reg.fits);
        for p in CORNERS {
            assert!(
                close(reg.point(p), next.apply(p), 1.0),
                "{p:?}: {:?}",
                reg.point(p)
            );
        }
        // gone: neither followed nor found
        let px = vec![0u8; w * h * 4];
        let frame = Frame::rgba(&px, w, h).unwrap();
        assert!(register(&frame, &labels, Some(&reg)).is_none());
        assert!(register(&frame, &labels, None).is_none());
    }

    #[test]
    fn a_map_made_on_one_side_takes_in_the_far_labels() {
        let labels = labels();
        let (w, h) = (1280, 720);
        let truth = Map::similarity(1.02, 0.0, [-20.0, 10.0]);
        let px = drawn(&labels, &truth, w, h);
        let frame = Frame::rgba(&px, w, h).unwrap();
        // a start 2 % small, right between the two upper-left labels: they
        // are 5 px off and found, the far side is 9 to 16 px off
        let at = [310.0, 190.0];
        let p = truth.apply(at);
        let start = Map::similarity(1.0, 0.0, [0, 1].map(|k| f64::from(p[k] - at[k])));
        let fits = measure_each(
            &frame,
            &labels,
            0..labels.len(),
            &start,
            |_| [0.0; 2],
            |_| VERIFY_MARGIN / 2,
            Level::Half,
        );
        let first = solve_fits(&labels, fits, Model::Homography, Some(&start)).expect("a map");
        assert!(first.inliers() < 6, "{:?}", first.fits);
        let reg = grown(&frame, &labels, first, Model::Homography);
        assert_eq!(reg.inliers(), 6, "{:?}", reg.fits);
        for p in CORNERS {
            assert!(
                close(reg.point(p), truth.apply(p), 1.0),
                "{p:?}: {:?}",
                reg.point(p)
            );
        }
    }

    #[test]
    fn a_component_off_the_card_is_placed_by_its_own_labels() {
        // two labels the data has 9 px too high, as a row of the HUD is
        let font = toy::font();
        let mut labels = labels();
        for (text, x) in [("5A5B", 300.0), ("3B3A", 420.0)] {
            labels.push(&font, text, &Style::new(24.0), text, "row", |_, _| {
                ([x, 400.0], false)
            });
        }
        let mut shown = labels.clone();
        for l in shown.labels.iter_mut().filter(|l| !l.pinned) {
            l.at[1] += 9.0;
        }
        let (w, h) = (1280, 720);
        let px = drawn(&shown, &Map::similarity(1.0, 0.0, [12.0, -8.0]), w, h);
        let frame = Frame::rgba(&px, w, h).unwrap();
        let reg = register(&frame, &labels, None).expect("found");
        assert_eq!(reg.inliers(), 8, "{:?}", reg.fits);
        let (_, s) = reg
            .shifts
            .iter()
            .find(|(c, _)| c == "row")
            .expect("the row's shift");
        assert!(close(*s, [0.0, 9.0], 1.0), "{s:?}");
        // the card is where the pinned labels say
        assert!(close(reg.point([640.0, 360.0]), [652.0, 352.0], 1.0));
    }

    /// Against the user's install: `SCREENSCAN_P4K` names its `Data.p4k`.
    #[test]
    #[ignore = "needs the game install: set SCREENSCAN_P4K"]
    fn the_install_names_the_scan_labels() {
        let p4k = std::env::var_os("SCREENSCAN_P4K").expect("set SCREENSCAN_P4K");
        let keys = [
            "@hud_mining_scanning_scanresults",
            "hud_mining_scanning_depositmass",
            "@no_such_key_at_all",
        ];
        let texts = texts_from(Path::new(&p4k), keys).unwrap();
        assert_eq!(texts.len(), 2, "{texts:?}");
        assert!(texts["@hud_mining_scanning_scanresults"].eq_ignore_ascii_case("scan results"));
    }
}
