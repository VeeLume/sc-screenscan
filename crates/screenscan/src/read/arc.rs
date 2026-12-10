//! The mining HUD's curved gauge: where it is, how full, and its sections.
//!
//! In fracture mode it is the CHARGE LEVEL arc. Left to right the HUD draws
//! the section bar (dim red over the overcharge zone, yellow-green over the
//! optimal window), a slim separator line, the charge track with its yellow
//! fill, and the laser power bar. In extraction mode the same place shows
//! the CARGO gauge: one line and the same fill. The HUD is projected into
//! the scene, so the arc's shape differs with the head's position; within a
//! session it sways (±5 px of hover bob, up to ±10 px of shake while the
//! laser fires) and drifts a few tens of px.
//!
//! So the arc is traced once, on a frame with the track empty (the fill is
//! warmer than the separator and would pull the trace off it), as a curve
//! x(y); each later frame is registered by the shift that puts the most
//! warm line pixels under the curve's top part (never filled), and the
//! share of that part with the line under it says whether the arc is there
//! at all ([`Charge::fit`]). The charge is the highest lit point of the
//! fill right of the separator, as a share of the arc's length from its
//! bottom end: the game's own measure.
//!
//! **What the locate layer gives, and what it cannot yet.** The data has
//! the gauge's track as a flat rect (`Mining::ChargeArc`) that the game
//! bends at draw time, and how much ([`Element::curve`](crate::Element):
//! through 0.26 of a full circle), but not which way it bends or about which
//! point. [`Arc::find`] therefore takes that rect only as a seed (which
//! rows, about which columns, about how tall) and traces the curve from
//! pixels; [`BEND`] is the measured place of the curve against the flat
//! rect, [`TRACED`] its measured height. When the data says where the
//! bend sits, the trace can go and the curve be projected.
//!
//! **The bend as a ring: the size fits, the place does not (2026-12-10).**
//! Read as a ring, the data's bend is the track's length (621.25 card px)
//! through 0.26 of a circle: radius R = 380.3 card px. The separator
//! (`Linework`) is centred 7 px inside the track. Taking the circle's
//! centre level with the flat track's middle, R to the bend's inside
//! (card x 951.6, y 748.2), and projecting the line d px inside it like
//! every other element, the 528 traces of the 2026-12-09 recording
//! (`gauge_probe recording --traces`, at the 65° view) measure:
//! - **Shape and size: confirmed.** Each trace is a circle to 0.30 px RMS,
//!   of radius 382.4 screen px (p10–p90 381.8–383.4); the ring projects to
//!   383.0 at d = 7, and laid on the traces it fits to 0.38 px RMS (the
//!   best d; 0.48 at 5.5, 1.13 at 0). Its height over the flat rect's is
//!   0.8795 at d = 5.5 against the traces' 0.8793, so [`TRACED`] is the
//!   ring's chord, 0.892 × (R − d)/R, with the traced ends about 1.5 px
//!   short of the line's (d from 5.5 by height, 7 by shape).
//! - **Place: not reproduced.** The ring has to move 61 px right and 20 px
//!   down to lie on the traces: its top falls 0.060 of the flat height
//!   below the rect's against [`BEND`]'s 0.092, its seed row 0.081 left
//!   of the rect against 0.015 right. Not explained by d (it would take
//!   d ≈ −55). Inferred, not tested: on the same recording the whole scan
//!   panel registers (+5, +23) px from where locate puts it, which would
//!   account for the 20 px down and 5 of the 61 right; the other ~56 are
//!   close to half the bend's sagitta (59 card px), as if the game centred
//!   the bent arc's sideways extent on the flat column, not its middle.
//!
//! So the ring cannot replace [`BEND`] and [`TRACED`] as stated: the
//! fitted constants stay, with the size half of them now explained.
//!
//! Ported from Starlume's `mod-mining/src/hud/arc.rs`.

use super::image::Frame;

/// The arc's height at 2560x1440 with the head at rest, px: the size the
/// pixel distances below were measured at. They scale with the traced
/// arc's height over this ([`Arc::scale`]).
pub const REF_HEIGHT: f32 = 557.0;

/// Where the curve is against the flat rect the data has for the track,
/// in fractions of the rect's height: the separator at [`SEED_ROW`] sits
/// this far right of the rect's left edge, and the curve's top this far
/// below the rect's. The medians of 528 traces on the 2026-12-09 recording
/// (Golem, 1440p, a view of 65 degrees), around which the head's position
/// moved the arc 45 px sideways and 80 px down; a stand-in for the bend
/// the data lacks. A ring about the flat track's middle does not give it
/// (see the module's notes: 61 px left, 20 px up).
pub const BEND: [f32; 2] = [0.015, 0.092];
/// The traced separator's height over the flat rect's (the median of the
/// same traces): bent, the track is shorter on screen than flat. The
/// track's own chord is 0.892 ([`Curve::chord`](crate::Curve::chord) of
/// 0.26), and texts sized by 0.892 read worse (the mode named on 780 of
/// 836 fracture frames against 813): the separator is 7 card px inside the
/// track, a smaller circle through the same angle, whose chord is
/// 0.892 × (R − d)/R = 0.880 at the d = 5.5 the traces' height fits (the
/// module's notes).
pub const TRACED: f32 = 0.88;
/// The row a trace starts on, in fractions of the rect's height below the
/// curve's top: inside the overcharge zone, where no marker crosses the
/// separator.
pub const SEED_ROW: f32 = 0.14;

/// A dim fill's blue against its green: its pulse inside the window dims
/// it to a yellow-green like (153, 196, 64), which 0.3 left out.
const DIM_BLUE: f32 = 0.42;
/// Rows the trace goes on through without the separator, and how many
/// while the path is under [`SHORT`] of the expected height.
const GAP: f32 = 20.0;
const LONG_GAP: f32 = 60.0;
const SHORT: f32 = 0.8;
/// How far a trace runs up and down from its first row, and the shortest
/// path that is an arc, in fractions of the expected height.
const UP: f32 = 0.36;
const DOWN: f32 = 0.95;
const LEAST: f32 = 0.36;
/// How far a frame's shift is searched first: the sway.
const SWAY: (f32, f32) = (14.0, 8.0);
/// How far it is searched when the line isn't inside the sway: between two
/// traces the HUD drifts further than it sways (up to 49 px sideways and
/// 29 px up or down on the 2026-12-09 recording).
const REACH: (f32, f32) = (40.0, 30.0);
/// The share of the curve's top part with the line under it, below which a
/// shift inside the sway isn't taken for the arc.
const FIT: f32 = 0.5;
/// How far left of a line pixel nothing warm may be for it to count as
/// the line, in the search beyond the sway.
const THIN: f32 = 6.0;
/// The fill, right of the separator: from, to (px), and how many lit
/// pixels make a lit row.
const FILL: (f32, f32) = (3.0, 20.0);
const FILL_LIT: usize = 3;
/// The section bar, left of the separator: from, to (px).
const BAR: (f32, f32) = (9.0, 28.0);
/// A section is a run of its colour this long, bridging gaps this long
/// (markers cross the bar, and a line of a world marker's text is 14 px
/// tall), px of arc.
const SECTION_LEAST: f32 = 12.0;
const SECTION_GAP: f32 = 16.0;
/// The share of a row's bar pixels in a section's colour that makes the
/// row that section's.
const SECTION_ROW: f32 = 0.6;

/// A warm line pixel's weight (red, low blue: the HUD's orange and its
/// separator), else 0.
fn warm(p: [u8; 3]) -> i32 {
    let (r, g, b) = (p[0] as i32, p[1] as i32, p[2] as i32);
    if r > 150 && r - b > 60 { r + g } else { 0 }
}

/// The fill: yellow (g at least r), lit, or dimmer but saturated (inside
/// the window it pulses); never the separator's cream.
fn lit(p: [u8; 3]) -> bool {
    let (r, g, b) = (p[0] as i32, p[1] as i32, p[2] as i32);
    let yellow = g >= r - 8;
    let bright = r > 180 && g > 180 && b < 150;
    let dim = r > 140 && g > 140 && (b as f32) < DIM_BLUE * g as f32;
    yellow && (bright || dim)
}

/// The overcharge zone's red: dim and translucent, so it only has to
/// stand clear of green and blue.
fn red(p: [u8; 3]) -> bool {
    let (r, g, b) = (p[0] as f32, p[1] as f32, p[2] as f32);
    r >= 40.0 && g < 0.6 * r && b < 0.6 * r
}

/// The optimal window's colour: yellow to green, dim or bright, no blue.
fn window(p: [u8; 3]) -> bool {
    let (r, g, b) = (p[0] as f32, p[1] as f32, p[2] as f32);
    g >= 30.0 && b < 0.45 * g && r < 1.3 * g
}

fn px(f: &Frame, x: i32, y: i32) -> Option<[u8; 3]> {
    (x >= 0 && y >= 0 && (x as usize) < f.width() && (y as usize) < f.height())
        .then(|| f.rgb(x as usize, y as usize))
}

fn warm_at(f: &Frame, x: i32, y: i32) -> i32 {
    px(f, x, y).map_or(0, warm)
}

/// Where to look for the arc: the rect the locate layer (or a
/// registration) predicts for the gauge's flat track, screen px, and how
/// far off that may be.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Seed {
    /// `[x, y, w, h]`.
    pub rect: [f32; 4],
    /// Sideways and up or down, px.
    pub reach: [f32; 2],
}

/// The traced arc: x for every row from its bottom end up to its top.
#[derive(Debug, Clone)]
pub struct Arc {
    pub top: i32,
    pub bottom: i32,
    /// Bottom up, one per row.
    ys: Vec<f32>,
    xs: Vec<f32>,
    /// Arc length from the bottom end at each row.
    along: Vec<f32>,
    /// How far a frame's shift is searched.
    reach: (i32, i32),
}

/// One frame's reading of the gauge's fill.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Charge {
    /// Share of the arc's length from its bottom end, 0..1.
    pub share: f32,
    /// The fill's top in frame px; `None` when the track is empty.
    pub at: Option<(f32, f32)>,
    /// This frame's shift against the traced arc.
    pub shift: (i32, i32),
    /// How much of the curve's top part has the line under it at that
    /// shift, 0..1: near 0 the arc isn't there (the HUD is off, or further
    /// away than the shift is searched) and the reading means nothing.
    pub fit: f32,
}

/// A stretch of the arc, in shares of its length from the bottom end.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Span {
    pub from: f32,
    pub to: f32,
    /// The share of the stretch's rows that show its colour, 0..1.
    pub score: f32,
}

/// The gauge's sections as the bar left of the separator shows them.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Sections {
    /// The optimal window. `None`: no such stretch (extraction mode, glare,
    /// a rock whose window is closed).
    pub optimal: Option<Span>,
    /// The overcharge zone, above the window.
    pub overcharge: Option<Span>,
}

impl Arc {
    /// Trace the arc around `seed`. Every warm spot along the seed row
    /// starts a trace (other lines cross the row: the section bar's edge,
    /// the power bar), and the one nearest the rect's height wins. `None`
    /// when no line of about that height is there.
    ///
    /// The frame must show the track empty: see the module's notes.
    pub fn find(frame: &Frame, seed: &Seed) -> Option<Self> {
        let [x, y, w, h] = seed.rect;
        let x0 = (x + BEND[0] * h - seed.reach[0]).floor() as i32;
        let x1 = (x + w + BEND[0] * h + seed.reach[0]).ceil() as i32;
        let tall = TRACED * h;
        let off = |t: &Arc| (t.height() / tall - 1.0).abs();
        let mut best: Option<Arc> = None;
        // a second row, for a top that is further off than the first allows
        for row in [SEED_ROW, 2.0 * SEED_ROW] {
            let y0 = (y + (BEND[1] + row) * h).round() as i32;
            // the warmest pixel of each warm run along the row
            let mut run: Option<(i32, i32)> = None;
            for x in x0..=x1 {
                let v = if x < x1 { warm_at(frame, x, y0) } else { 0 };
                match (v > 0, run) {
                    (true, Some((_, bv))) if v <= bv => {}
                    (true, _) => run = Some((x, v)),
                    (false, Some((bx, _))) => {
                        run = None;
                        let t = Self::trace(frame, y0, bx, bx + 1, Some(tall));
                        if let Some(t) = t.filter(|t| best.as_ref().is_none_or(|b| off(t) < off(b)))
                        {
                            best = Some(t);
                        }
                    }
                    (false, None) => {}
                }
            }
            if best.as_ref().is_some_and(|b| off(b) < 0.25) {
                break;
            }
        }
        best.filter(|b| off(b) < 0.25)
            .filter(|b| (b.top as f32 - (y + BEND[1] * h)).abs() <= seed.reach[1] + 0.05 * h)
    }

    /// Trace the separator row by row from row `y0`, starting at the
    /// warmest pixel in `x0..x1`: up to its top, then down to its bottom,
    /// each row's warmest pixel within 2 px of the last; then a smooth
    /// curve through the path.
    ///
    /// `height` is about how tall the arc is, px: while the path is well
    /// short of it a longer gap is bridged (the OVERCHARGE / OPTIMAL
    /// markers' dark bars cross the separator, and on a rock whose window
    /// collapses there they cut it for more rows than a short gap), and
    /// near the full length the short limit holds, so the bottom end
    /// doesn't run on into the title under it. Without it the arc is taken
    /// to be [`REF_HEIGHT`] tall and only short gaps are bridged.
    pub fn trace(frame: &Frame, y0: i32, x0: i32, x1: i32, height: Option<f32>) -> Option<Self> {
        let tall = height.unwrap_or(REF_HEIGHT);
        let k = tall / REF_HEIGHT;
        let start = (x0..x1).max_by_key(|&x| warm_at(frame, x, y0))?;
        if warm_at(frame, start, y0) == 0 {
            return None;
        }
        let step = |x: i32, y: i32| -> Option<i32> {
            let best =
                (x - 2..=x + 2).max_by_key(|&xx| (warm_at(frame, xx, y), -(xx - x).abs()))?;
            (warm_at(frame, best, y) > 0).then_some(best)
        };
        let any = |x: i32, y: i32| (x - 3..=x + 3).any(|xx| warm_at(frame, xx, y) > 0);
        // up
        let mut up: Vec<(i32, i32)> = Vec::new();
        let mut x = start;
        let mut y = y0;
        while y > y0 - (UP * tall) as i32 {
            match step(x, y) {
                Some(nx) => {
                    x = nx;
                    up.push((x, y));
                }
                None if !any(x, y - 1) && !any(x, y - 2) => break,
                None => {}
            }
            y -= 1;
        }
        let top = up.last()?.1;
        up.reverse();
        // down
        let mut path = up;
        let mut x = path.last()?.0;
        let mut miss = 0;
        for y in y0 + 1..y0 + (DOWN * tall) as i32 {
            match step(x, y) {
                Some(nx) => {
                    miss = 0;
                    x = nx;
                    path.push((x, y));
                }
                None => {
                    miss += 1;
                    let short = height.is_some_and(|h| ((y - top) as f32) < SHORT * h);
                    if miss as f32 > k * if short { LONG_GAP } else { GAP } {
                        break;
                    }
                    // On along the line's slope over its last 30 rows (a
                    // pixel per two rows ran 15 px off over a 30-row gap
                    // where the line had moved 3).
                    if path.len() > 10 {
                        let (xa, ya) = path[path.len() - 1];
                        let (xb, yb) = path[path.len().saturating_sub(30)];
                        let slope = (xa - xb) as f32 / (ya - yb).max(1) as f32;
                        x = xa + (slope * (y - ya) as f32).round() as i32;
                    }
                }
            }
        }
        let bottom = path.last()?.1;
        if ((bottom - top) as f32) < LEAST * tall {
            return None;
        }
        let fit = polyfit(&path, 5)?;
        let ys: Vec<f32> = (top..=bottom).rev().map(|y| y as f32).collect();
        let xs: Vec<f32> = ys.iter().map(|&y| fit(y)).collect();
        let mut along = vec![0.0f32];
        for i in 1..ys.len() {
            let d = (xs[i] - xs[i - 1]).hypot(ys[i] - ys[i - 1]);
            along.push(along[i - 1] + d);
        }
        let k = (bottom - top) as f32 / REF_HEIGHT;
        Some(Self {
            top,
            bottom,
            ys,
            xs,
            along,
            reach: ((REACH.0 * k).round() as i32, (REACH.1 * k).round() as i32),
        })
    }

    /// The same arc, a frame's shift searched up to `reach` px sideways
    /// and up or down (by default 40 x 30 at the reference size).
    pub fn reaching(mut self, reach: (i32, i32)) -> Self {
        self.reach = (reach.0.max(0), reach.1.max(0));
        self
    }

    fn total(&self) -> f32 {
        *self.along.last().unwrap_or(&1.0)
    }

    /// Top to bottom, px.
    pub fn height(&self) -> f32 {
        (self.bottom - self.top) as f32
    }

    /// The arc's size against the reference arc ([`REF_HEIGHT`]): what
    /// everything drawn with it scales by.
    pub fn scale(&self) -> f32 {
        self.height() / REF_HEIGHT
    }

    /// Screen px per card px on this arc, given the height the data has
    /// for the gauge's flat track in card px: what the texts beside it
    /// scale by. Measured on the trace, so it follows the head where the
    /// locate layer's own scale cannot.
    pub fn card_scale(&self, flat_card_height: f32) -> f32 {
        self.height() / (TRACED * flat_card_height).max(1.0)
    }

    /// A reference distance in this arc's px, at least 1.
    fn px(&self, d: f32) -> i32 {
        ((d * self.scale()).round() as i32).max(1)
    }

    /// The curve's top part (over the overcharge zone, never filled): what
    /// a frame is registered on.
    fn top_part(&self) -> Vec<(i32, i32)> {
        let top = self.top as f32;
        let (a, b) = (6.0 * self.scale(), 140.0 * self.scale());
        self.ys
            .iter()
            .zip(&self.xs)
            .filter(|(y, _)| **y >= top + a && **y <= top + b)
            .map(|(y, x)| (x.round() as i32, *y as i32))
            .collect()
    }

    /// The frame's shift against the traced arc (the (dx, dy) that puts
    /// the most warm line pixels under the curve's top part), and how much
    /// of that part has the line under it there (0..1). The sway is
    /// searched first; a best shift on its edge (the line is further out)
    /// or without the line under it sends the search out to the reach,
    /// every other pixel and then around the best.
    pub fn register(&self, frame: &Frame) -> ((i32, i32), f32) {
        let part = self.top_part();
        let sum = |dx: i32, dy: i32| -> i64 {
            part.iter()
                .map(|&(x, y)| warm_at(frame, x + dx, y + dy) as i64)
                .sum()
        };
        let fit = |(dx, dy): (i32, i32)| {
            let under = part
                .iter()
                .filter(|&&(x, y)| warm_at(frame, x + dx, y + dy) > 0)
                .count();
            under as f32 / part.len().max(1) as f32
        };
        // the first best in row order
        let best = |xs: (i32, i32), ys: (i32, i32), step: usize| {
            let mut best = (-1i64, 0, 0);
            for dy in (ys.0..=ys.1).step_by(step) {
                for dx in (xs.0..=xs.1).step_by(step) {
                    let v = sum(dx, dy);
                    if v > best.0 {
                        best = (v, dx, dy);
                    }
                }
            }
            (best.1, best.2)
        };
        let reach = self.reach;
        let sway = (self.px(SWAY.0).min(reach.0), self.px(SWAY.1).min(reach.1));
        let near = best((-sway.0, sway.0), (-sway.1, sway.1), 1);
        let inside = near.0.abs() < sway.0 && near.1.abs() < sway.1;
        let near_fit = fit(near);
        if (inside && near_fit >= FIT) || sway == reach {
            return (near, near_fit);
        }
        // Further out there are warm things wider than the line (the
        // window's bright band, the fill), and a curve laid into one of
        // them outweighs the slim red line it is looked for: there only a
        // warm pixel with none a few px left of it counts.
        let side = self.px(THIN);
        let thin = |dx: i32, dy: i32| -> i64 {
            part.iter()
                .map(|&(x, y)| {
                    let w = warm_at(frame, x + dx, y + dy);
                    if w > 0 && warm_at(frame, x + dx - side, y + dy) == 0 {
                        w as i64
                    } else {
                        0
                    }
                })
                .sum()
        };
        let best_thin = |xs: (i32, i32), ys: (i32, i32), step: usize| {
            let mut best = (-1i64, 0, 0);
            for dy in (ys.0..=ys.1).step_by(step) {
                for dx in (xs.0..=xs.1).step_by(step) {
                    let v = thin(dx, dy);
                    if v > best.0 {
                        best = (v, dx, dy);
                    }
                }
            }
            (best.1, best.2)
        };
        let (cx, cy) = best_thin((-reach.0, reach.0), (-reach.1, reach.1), 2);
        let far = best_thin(
            ((cx - 1).max(-reach.0), (cx + 1).min(reach.0)),
            ((cy - 1).max(-reach.1), (cy + 1).min(reach.1)),
            1,
        );
        // the sway's own best stands unless the line is clearer further out
        if thin(far.0, far.1) > thin(near.0, near.1) {
            (far, fit(far))
        } else {
            (near, near_fit)
        }
    }

    /// The fill in `frame`: climbing the track from the bottom end, the
    /// last row with lit pixels right of the separator, bridging gaps up
    /// to 20 px of arc (where window edges cross the bar). In fracture
    /// mode this is the charge, in extraction mode the cargo hold's fill.
    pub fn charge(&self, frame: &Frame) -> Charge {
        let (shift, fit) = self.register(frame);
        self.charge_at(frame, shift, fit)
    }

    /// [`Arc::charge`] under a shift already known ([`Arc::register`]).
    pub fn charge_at(&self, frame: &Frame, shift: (i32, i32), fit: f32) -> Charge {
        let (dx, dy) = shift;
        let (from, to) = (self.px(FILL.0), self.px(FILL.1));
        let (start, gap) = (25.0 * self.scale(), 20.0 * self.scale());
        let mut last: Option<usize> = None;
        for i in 0..self.ys.len() {
            let x = (self.xs[i] + dx as f32).round() as i32;
            let y = (self.ys[i] + dy as f32) as i32;
            let n = (x + from..x + to)
                .filter(|&xx| px(frame, xx, y).is_some_and(lit))
                .count();
            if n >= FILL_LIT {
                match last {
                    None if self.along[i] > start => break,
                    Some(l) if self.along[i] - self.along[l] > gap => break,
                    _ => last = Some(i),
                }
            }
        }
        match last {
            None => Charge {
                share: 0.0,
                at: None,
                shift,
                fit,
            },
            Some(i) => Charge {
                share: self.along[i] / self.total(),
                at: Some((self.xs[i] + dx as f32, self.ys[i] + dy as f32)),
                shift,
                fit,
            },
        }
    }

    /// The optimal window and the overcharge zone in a frame with `shift`,
    /// from the bar left of the separator: per row the bar's colour, then
    /// the longest run of each. The zones are translucent, so a bright
    /// background (a planet, a rock in the sun) hides them: a missing or
    /// low-scored span says so.
    pub fn sections(&self, frame: &Frame, shift: (i32, i32)) -> Sections {
        #[derive(Clone, Copy, PartialEq)]
        enum Row {
            Window,
            Over,
            Other,
        }
        let (from, to) = (self.px(BAR.0), self.px(BAR.1));
        let rows: Vec<Row> = (0..self.ys.len())
            .map(|i| {
                let x = (self.xs[i] + shift.0 as f32).round() as i32;
                let y = (self.ys[i] + shift.1 as f32) as i32;
                let (mut n, mut win, mut over) = (0, 0, 0);
                for xx in x - to..=x - from {
                    if let Some(p) = px(frame, xx, y) {
                        n += 1;
                        win += usize::from(window(p));
                        over += usize::from(red(p));
                    }
                }
                let need = SECTION_ROW * n as f32;
                if n == 0 {
                    Row::Other
                } else if win as f32 >= need {
                    Row::Window
                } else if over as f32 >= need {
                    Row::Over
                } else {
                    Row::Other
                }
            })
            .collect();
        let (least, gap) = (
            SECTION_LEAST * self.scale(),
            SECTION_GAP * self.scale(),
        );
        // the longest run of `kind` from row `from` up
        let longest = |kind: Row, from: usize| -> Option<(usize, usize, f32)> {
            let mut best: Option<(usize, usize, usize)> = None;
            let mut run: Option<(usize, usize, usize)> = None;
            let len = |r: (usize, usize, usize)| self.along[r.1] - self.along[r.0];
            for i in from..rows.len() {
                if rows[i] == kind {
                    run = match run {
                        Some((a, b, n)) if self.along[i] - self.along[b] <= gap => {
                            Some((a, i, n + 1))
                        }
                        _ => Some((i, i, 1)),
                    };
                    if let Some(r) = run
                        && best.is_none_or(|b| len(r) > len(b))
                    {
                        best = Some(r);
                    }
                }
            }
            best.filter(|&r| len(r) >= least)
                .map(|(a, b, n)| (a, b, n as f32 / (b - a + 1) as f32))
        };
        let span = |(a, b, score): (usize, usize, f32)| Span {
            from: self.along[a] / self.total(),
            to: self.along[b] / self.total(),
            score,
        };
        let optimal = longest(Row::Window, 0);
        let overcharge = longest(Row::Over, optimal.map_or(0, |o| o.1));
        Sections {
            optimal: optimal.map(span),
            overcharge: overcharge.map(span),
        }
    }

    /// The separator's x on row `y` of a frame with `shift`; `None` above
    /// the arc's top or below its bottom end.
    pub fn x_at(&self, y: i32, shift: (i32, i32)) -> Option<f32> {
        let i = usize::try_from(self.bottom + shift.1 - y).ok()?;
        self.xs.get(i).map(|x| x + shift.0 as f32)
    }

    /// The curve's leftmost and rightmost x.
    pub fn span_x(&self) -> (f32, f32) {
        self.xs
            .iter()
            .fold((f32::MAX, f32::MIN), |(lo, hi), &x| (lo.min(x), hi.max(x)))
    }

    /// Every pixel a reading of the fill looks at under any shift the
    /// search allows, `[x, y, w, h]` (clipped at 0): what a live capture
    /// needs to copy for the gauge.
    pub fn bounds(&self) -> [i32; 4] {
        let (lo, hi) = self.span_x();
        let x0 = (lo.floor() as i32 - self.px(BAR.1) - self.reach.0 - 2).max(0);
        let x1 = hi.ceil() as i32 + self.px(FILL.1) + self.reach.0 + 2;
        let y0 = (self.top - self.reach.1 - 2).max(0);
        let y1 = self.bottom + self.reach.1 + 2;
        [x0, y0, x1 - x0, y1 - y0]
    }

    /// The same arc in a picture whose origin is at (`dx`, `dy`) of this
    /// one's: read a crop at (x, y) with `translated(-x, -y)`.
    pub fn translated(&self, dx: i32, dy: i32) -> Arc {
        Arc {
            top: self.top + dy,
            bottom: self.bottom + dy,
            ys: self.ys.iter().map(|y| y + dy as f32).collect(),
            xs: self.xs.iter().map(|x| x + dx as f32).collect(),
            along: self.along.clone(),
            reach: self.reach,
        }
    }

    /// The arc's point at `share` of its length from the bottom end, with
    /// a frame's shift: where a mark for that charge goes.
    pub fn point(&self, share: f32, shift: (i32, i32)) -> (f32, f32) {
        let want = share.clamp(0.0, 1.0) * self.total();
        let i = self
            .along
            .partition_point(|&a| a < want)
            .min(self.ys.len() - 1);
        (self.xs[i] + shift.0 as f32, self.ys[i] + shift.1 as f32)
    }

    /// Where another element of the gauge's card is in a frame with
    /// `shift`, given the rects the locate layer has for the gauge's flat
    /// track (`flat`) and for that element (`other`), both `[x, y, w, h]`
    /// in the same px: `other` carried over by the traced arc's height
    /// over the flat rect's, hung on the arc's top row and, sideways, on
    /// the curve where [`BEND`] has the flat rect. Good to a few tens of
    /// px (the card is seen at an angle and the bend is not in the data):
    /// a seed, to be searched around.
    pub fn place(&self, shift: (i32, i32), flat: [f32; 4], other: [f32; 4]) -> [f32; 4] {
        let s = self.height() / (TRACED * flat[3]).max(1.0);
        // the flat rect's height in this arc's px
        let tall = self.height() / TRACED;
        let seed_y = self.top + (SEED_ROW * tall) as i32;
        let x_seed = self
            .x_at(seed_y + shift.1, shift)
            .unwrap_or(self.xs[self.xs.len() - 1] + shift.0 as f32);
        let x_flat = x_seed - BEND[0] * tall;
        let y_flat = (self.top + shift.1) as f32 - BEND[1] * tall;
        [
            x_flat + (other[0] - flat[0]) * s,
            y_flat + (other[1] - flat[1]) * s,
            other[2] * s,
            other[3] * s,
        ]
    }
}

/// Least squares x = p(y) of the given degree, y normalised to -1..1 for a
/// well-conditioned system. Returns the curve as a closure.
fn polyfit(path: &[(i32, i32)], deg: usize) -> Option<impl Fn(f32) -> f32> {
    let (ymin, ymax) = path
        .iter()
        .fold((i32::MAX, i32::MIN), |(a, b), &(_, y)| (a.min(y), b.max(y)));
    let mid = (ymin + ymax) as f64 / 2.0;
    let half = ((ymax - ymin) as f64 / 2.0).max(1.0);
    let n = deg + 1;
    let mut a = vec![vec![0.0f64; n + 1]; n];
    for &(x, y) in path {
        let t = (y as f64 - mid) / half;
        let pw: Vec<f64> = (0..n).map(|k| t.powi(k as i32)).collect();
        for r in 0..n {
            for c in 0..n {
                a[r][c] += pw[r] * pw[c];
            }
            a[r][n] += pw[r] * x as f64;
        }
    }
    // Gauss-Jordan with partial pivoting
    for col in 0..n {
        let piv = (col..n).max_by(|&i, &j| a[i][col].abs().total_cmp(&a[j][col].abs()))?;
        if a[piv][col].abs() < 1e-12 {
            return None;
        }
        a.swap(col, piv);
        let pivot = a[col].clone();
        for (r, row) in a.iter_mut().enumerate() {
            if r != col {
                let f = row[col] / pivot[col];
                for (v, p) in row[col..].iter_mut().zip(&pivot[col..]) {
                    *v -= f * p;
                }
            }
        }
    }
    let coef: Vec<f64> = (0..n).map(|k| a[k][n] / a[k][k]).collect();
    Some(move |y: f32| {
        let t = (y as f64 - mid) / half;
        coef.iter().rev().fold(0.0, |acc, c| acc * t + c) as f32
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) const W: usize = 640;
    pub(crate) const H: usize = 700;
    pub(crate) const BACK: [u8; 3] = [18, 20, 24];

    /// An RGBA picture to draw a HUD on.
    pub(crate) struct Canvas(pub Vec<u8>);

    impl Canvas {
        pub(crate) fn new() -> Self {
            let mut b = Vec::with_capacity(W * H * 4);
            for _ in 0..W * H {
                b.extend([BACK[0], BACK[1], BACK[2], 255]);
            }
            Self(b)
        }

        pub(crate) fn put(&mut self, x: i32, y: i32, c: [u8; 3]) {
            if x >= 0 && y >= 0 && (x as usize) < W && (y as usize) < H {
                let i = (y as usize * W + x as usize) * 4;
                self.0[i..i + 3].copy_from_slice(&c);
            }
        }

        pub(crate) fn frame(&self) -> Frame<'_> {
            Frame::rgba(&self.0, W, H).unwrap()
        }
    }

    /// The separator of an arc like the Golem's: x(y) from row 60 to 620.
    pub(crate) fn sep(y: f32) -> f32 {
        420.0 - 120.0 * ((y - 340.0) / 280.0).powi(2)
    }

    /// The shares (from the bottom end) of the drawn window and of the
    /// overcharge zone's lower edge.
    const WINDOW: (f32, f32) = (0.55, 0.72);
    const OVER: f32 = 0.74;

    /// A picture with the arc shifted by `shift`: a warm separator, the
    /// section bar left of it, and the yellow fill right of it up to
    /// `share`.
    pub(crate) fn drawn(share: f32, shift: (i32, i32)) -> Canvas {
        let mut img = Canvas::new();
        let line: Vec<(f32, f32)> = (60..=620).map(|y| (sep(y as f32), y as f32)).collect();
        let mut along = vec![0.0f32];
        for i in 1..line.len() {
            let (a, b) = (line[i - 1], line[i]);
            along.push(along[i - 1] + (b.0 - a.0).hypot(b.1 - a.1));
        }
        let total = *along.last().unwrap();
        for (i, &(x, y)) in line.iter().enumerate() {
            let (xi, yi) = (x.round() as i32 + shift.0, y as i32 + shift.1);
            for dx in -1..=1 {
                img.put(xi + dx, yi, [240, 150, 60]);
            }
            let from_bottom = (total - along[i]) / total;
            if share > 0.0 && from_bottom <= share {
                for dx in 5..14 {
                    img.put(xi + dx, yi, [230, 235, 60]);
                }
            }
            let bar = if from_bottom >= OVER {
                Some([62, 13, 2])
            } else if from_bottom >= WINDOW.0 && from_bottom <= WINDOW.1 {
                Some([44, 48, 2])
            } else {
                None
            };
            if let Some(c) = bar {
                for dx in 8..60 {
                    img.put(xi - dx, yi, c);
                }
            }
        }
        img
    }

    pub(crate) fn traced() -> Arc {
        let clean = drawn(0.0, (0, 0));
        Arc::trace(&clean.frame(), 120, 300, 420, None).expect("traced")
    }

    #[test]
    fn traces_registers_and_reads_the_charge() {
        let arc = traced();
        assert!((arc.top - 60).abs() <= 1 && (arc.bottom - 620).abs() <= 1);
        assert_eq!(arc.charge(&drawn(0.0, (0, 0)).frame()).at, None);
        for (share, shift) in [(0.3, (4, -3)), (0.62, (-9, 6)), (0.9, (0, 0))] {
            let img = drawn(share, shift);
            let c = arc.charge(&img.frame());
            // A uniform line scores the same slid along itself, so only
            // the reading is checked here (the recordings check the shift).
            assert!(
                (c.share - share).abs() < 0.015,
                "{} vs {share} at {shift:?}",
                c.share
            );
        }
    }

    #[test]
    fn finds_the_arc_from_a_flat_rect_nearby() {
        // the flat track as a locate layer would have it: about the
        // curve's place, off by a few tens of px and a little too tall
        let tall = 560.0 / TRACED;
        let rect = [
            sep(60.0 + SEED_ROW * tall) - BEND[0] * tall + 25.0,
            60.0 - BEND[1] * tall - 18.0,
            7.0,
            tall * 1.04,
        ];
        let img = drawn(0.0, (0, 0));
        let seed = Seed {
            rect,
            reach: [60.0, 40.0],
        };
        let arc = Arc::find(&img.frame(), &seed).expect("found");
        assert!((arc.top - 60).abs() <= 1 && (arc.bottom - 620).abs() <= 1);
        // nothing there, or out of reach
        assert!(Arc::find(&Canvas::new().frame(), &seed).is_none());
        let far = Seed {
            rect: [rect[0] + 150.0, rect[1], rect[2], rect[3]],
            reach: [60.0, 40.0],
        };
        assert!(Arc::find(&img.frame(), &far).is_none());
        // and another element is placed by its offset on the card
        let other = [rect[0] + 59.0, rect[1] + 295.0, 80.0, 50.0];
        let at = arc.place((0, 0), rect, other);
        let s = 560.0 / (TRACED * rect[3]);
        assert!((at[1] - (60.0 - BEND[1] * tall + 295.0 * s)).abs() < 1.5, "{at:?}");
        assert!((at[2] - 80.0 * s).abs() < 0.1);
    }

    #[test]
    fn reads_the_same_from_its_bounds_alone() {
        let arc = traced();
        let [bx, by, bw, bh] = arc.bounds();
        let local = arc.translated(-bx, -by);
        for (share, shift) in [(0.3, (4, -3)), (0.75, (-9, 6)), (0.62, (27, -19))] {
            let img = drawn(share, shift);
            let mut crop = Vec::new();
            for y in by..by + bh {
                for x in bx..bx + bw {
                    let p = px(&img.frame(), x, y).unwrap_or(BACK);
                    crop.extend([p[0], p[1], p[2], 255]);
                }
            }
            let part = Frame::rgba(&crop, bw as usize, bh as usize).unwrap();
            let (whole, part) = (arc.charge(&img.frame()), local.charge(&part));
            assert_eq!(whole.share, part.share);
            assert_eq!(whole.shift, part.shift);
        }
    }

    #[test]
    fn follows_the_arc_beyond_the_sway() {
        let arc = traced();
        for (share, shift) in [(0.62, (27, -19)), (0.3, (-36, 22))] {
            let img = drawn(share, shift);
            let c = arc.charge(&img.frame());
            assert!(
                (c.share - share).abs() < 0.015,
                "{} vs {share} at {shift:?}, read at {:?}",
                c.share,
                c.shift
            );
            assert!(c.fit > 0.9, "fit {} at {shift:?}", c.fit);
        }
        // a shorter reach doesn't follow that far
        let near = arc.clone().reaching((14, 8));
        let c = near.charge(&drawn(0.3, (-36, 22)).frame());
        assert!(c.fit < 0.5, "{c:?}");
    }

    #[test]
    fn no_arc_fits_nothing() {
        let arc = traced();
        let c = arc.charge(&Canvas::new().frame());
        assert_eq!((c.fit, c.at), (0.0, None));
        assert_eq!(arc.sections(&Canvas::new().frame(), (0, 0)), Sections::default());
    }

    #[test]
    fn glare_beside_the_arc_does_not_empty_it() {
        // a white flare over the section bar and the readout's side, clear
        // of the track: the line is still under the curve and the fill read
        let arc = traced();
        let mut img = drawn(0.62, (3, 2));
        for y in 250..420 {
            for x in 150..(sep(y as f32) as i32 - 6) {
                img.put(x, y, [250, 250, 250]);
            }
        }
        let c = arc.charge(&img.frame());
        assert!((c.share - 0.62).abs() < 0.015 && c.fit > 0.9, "{c:?}");
    }

    #[test]
    fn the_bar_gives_the_window_and_the_overcharge_zone() {
        let arc = traced();
        for shift in [(0, 0), (6, -4)] {
            let img = drawn(0.4, shift);
            let (s, _) = arc.register(&img.frame());
            let sec = arc.sections(&img.frame(), s);
            let w = sec.optimal.expect("a window");
            assert!(
                (w.from - WINDOW.0).abs() < 0.015 && (w.to - WINDOW.1).abs() < 0.015,
                "{w:?}"
            );
            assert!(w.score > 0.95);
            let o = sec.overcharge.expect("an overcharge zone");
            assert!((o.from - OVER).abs() < 0.015 && o.to > 0.97, "{o:?}");
        }
        // extraction mode's gauge has no bar
        let mut bare = Canvas::new();
        for y in 60..=620 {
            let x = sep(y as f32).round() as i32;
            for dx in -1..=1 {
                bare.put(x + dx, y, [240, 150, 60]);
            }
        }
        assert_eq!(arc.sections(&bare.frame(), (0, 0)), Sections::default());
    }

    #[test]
    fn polyfit_recovers_a_curve() {
        let path: Vec<(i32, i32)> = (500..1100)
            .map(|y| {
                let t = (y as f64 - 800.0) / 300.0;
                ((1700.0 - 110.0 * t * t).round() as i32, y)
            })
            .collect();
        let f = polyfit(&path, 5).unwrap();
        assert!((f(800.0) - 1700.0).abs() < 1.5);
        assert!((f(500.0) - 1590.0).abs() < 1.5);
    }
}
