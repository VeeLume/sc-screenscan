//! The mining HUD's CHARGE LEVEL arc: where it is, and how full.
//!
//! Left to right the HUD draws the window bar (the crack window and the
//! overcharge zone), a slim separator line (red over the overcharge, yellow
//! over the window, cream below), the charge track, and the laser power
//! bar. The HUD is projected into the scene, so its shape differs with the
//! head's position; within a session it only sways (a ±5 px hover bob, up
//! to ±10 px of shake while the laser fires: measured on the 2026-10-17
//! recordings), which a shift follows.
//!
//! So the arc is traced once, on a frame before the laser fires (the track
//! empty, the separator clean), as a curve x(y); each later frame is
//! registered by the shift that puts the most warm line pixels under the
//! curve's top part (always over the overcharge zone); the charge is the
//! highest lit point of the fill right of the separator, as a share of the
//! arc's length from its bottom end (the game's own measure: verified
//! against the model's window edges on 2026-10-17).
//!
//! Ported from the 2026-10-17 prototypes (tools/hud-ocr sep.py and bar.py),
//! whose series on two recordings are the reference.

use sc_screenscan_vision::{Frame, Rect};

use super::PanelSpot;

/// Where the separator's red top is searched, relative to the scan panel's
/// MASS label, in reference px (2560x1440): the row it starts on, and the
/// span searched along it. Both belong to the same HUD, so they move and
/// scale together.
const SEED_DY: f32 = 54.0;
const SEED_DX: (f32, f32) = (-380.0, -100.0);
/// The throttle readout ("NN%" over "LASER") against the arc's bottom end,
/// in px of an arc 557 px tall (2560x1440, 2026-10-17): it is part of the
/// same widget, so it moves and scales with the arc.
const READOUT: (f32, f32, f32, f32) = (125.0, -178.0, 234.0, -108.0);
const REF_HEIGHT: f32 = 557.0;
/// A dim fill's blue against its green: its pulse inside the window dims
/// it to a yellow-green like (153, 196, 64) (2026-11-25), which 0.3 left
/// out, so the charge dropped to the window's lower edge every few frames.
const DIM_BLUE: f32 = 0.42;
/// Rows the trace goes on through without the separator, and how many
/// while the path is under [`SHORT`] of the expected height.
const GAP: i32 = 20;
const LONG_GAP: i32 = 60;
const SHORT: f32 = 0.8;
/// How far a frame's shift is searched ([`Arc::register`]): the sway.
const SWAY: (i32, i32) = (14, 8);

/// A warm line pixel's weight (red, low blue: the HUD's orange and its
/// separator), else 0.
fn warm(p: &[u8]) -> i32 {
    let (r, g, b) = (p[0] as i32, p[1] as i32, p[2] as i32);
    if r > 150 && r - b > 60 { r + g } else { 0 }
}

/// The fill: yellow (g at least r), lit, or dimmer but saturated (inside
/// the window it pulses); never the separator's cream.
fn lit(p: &[u8]) -> bool {
    let (r, g, b) = (p[0] as i32, p[1] as i32, p[2] as i32);
    let yellow = g >= r - 8;
    let bright = r > 180 && g > 180 && b < 150;
    let dim = r > 140 && g > 140 && (b as f32) < DIM_BLUE * g as f32;
    yellow && (bright || dim)
}

fn px(f: &Frame, x: i32, y: i32) -> Option<&[u8]> {
    (x >= 0 && y >= 0 && (x as u32) < f.width() && (y as u32) < f.height())
        .then(|| &f.get_pixel(x as u32, y as u32).0[..])
}

fn warm_at(f: &Frame, x: i32, y: i32) -> i32 {
    px(f, x, y).map_or(0, warm)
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
}

/// One frame's reading of the arc.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Charge {
    /// Share of the arc's length from its bottom end, 0..1.
    pub share: f32,
    /// The fill's top in frame px; `None` when the track is empty.
    pub at: Option<(f32, f32)>,
    /// This frame's shift against the traced arc.
    pub shift: (i32, i32),
}

impl Arc {
    /// Trace the arc in `frame`, seeded from the scan panel's spot. `None`
    /// when no separator line is found there.
    ///
    /// The arc sits nearer the screen's centre than the panel, so its
    /// distance from the panel moves with the field of view (40 px further
    /// right on 2026-11-25 than on the 2026-10-17 captures): every warm spot
    /// along a wide span of the seed row starts a trace, and the one nearest
    /// the height the panel's scale gives wins.
    pub fn locate(frame: &Frame, panel: &PanelSpot) -> Option<Self> {
        let s = panel.scale;
        let y = (panel.y + SEED_DY * s).round() as i32;
        let x0 = (panel.x + SEED_DX.0 * s).round() as i32;
        let x1 = (panel.x + SEED_DX.1 * s).round() as i32;
        let height = REF_HEIGHT * s;
        // the warmest pixel of each warm run along the row
        let mut starts = Vec::new();
        let mut run: Option<(i32, i32)> = None;
        for x in x0..=x1 {
            let w = if x < x1 { warm_at(frame, x, y) } else { 0 };
            match (w > 0, run) {
                (true, Some((bx, bw))) if w <= bw => run = Some((bx, bw)),
                (true, _) => run = Some((x, w)),
                (false, Some((bx, _))) => {
                    starts.push(bx);
                    run = None;
                }
                (false, None) => {}
            }
        }
        starts
            .into_iter()
            .filter_map(|sx| Self::trace_expecting(frame, y, sx, sx + 1, Some(height)))
            .min_by(|a, b| {
                let off = |t: &Arc| (t.scale() / s - 1.0).abs();
                off(a).total_cmp(&off(b))
            })
    }

    /// Trace the separator row by row from row `y0`, starting at the
    /// warmest pixel in `x0..x1`: up to its top, then down to its bottom,
    /// each row's warmest pixel within 2 px of the last; then a smooth
    /// curve through the path.
    pub fn trace(frame: &Frame, y0: i32, x0: i32, x1: i32) -> Option<Self> {
        Self::trace_expecting(frame, y0, x0, x1, None)
    }

    /// [`Arc::trace`] knowing about how tall the arc is (`height`, px):
    /// while the path is well short of that, a longer gap is bridged. The
    /// OVERCHARGE / OPTIMAL markers' dark bars cross the separator, and on
    /// a rock whose window collapses there (an impossible one, 2026-11-25)
    /// they cut it for more than [`GAP`] rows; the trace stopped there, at
    /// 40 % of the arc. Near the arc's full length the short limit holds,
    /// so the bottom end doesn't run on into the CHARGE LEVEL label.
    pub fn trace_expecting(
        frame: &Frame,
        y0: i32,
        x0: i32,
        x1: i32,
        height: Option<f32>,
    ) -> Option<Self> {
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
        while y > y0 - 200 {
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
        for y in y0 + 1..y0 + 530 {
            match step(x, y) {
                Some(nx) => {
                    miss = 0;
                    x = nx;
                    path.push((x, y));
                }
                None => {
                    miss += 1;
                    let short = height.is_some_and(|h| ((y - top) as f32) < SHORT * h);
                    if miss > if short { LONG_GAP } else { GAP } {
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
        if bottom - top < 200 {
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
        Some(Self {
            top,
            bottom,
            ys,
            xs,
            along,
        })
    }

    fn total(&self) -> f32 {
        *self.along.last().unwrap_or(&1.0)
    }

    /// The frame's shift against the traced arc: the (dx, dy) that puts the
    /// most warm line pixels under the curve's top part (over the overcharge
    /// zone, never filled).
    pub fn register(&self, frame: &Frame) -> (i32, i32) {
        let top = self.top as f32;
        let part: Vec<(f32, f32)> = self
            .ys
            .iter()
            .zip(&self.xs)
            .filter(|(y, _)| **y >= top + 6.0 && **y <= top + 140.0)
            .map(|(y, x)| (*x, *y))
            .collect();
        let mut best = (-1i64, 0, 0);
        for dy in -SWAY.1..=SWAY.1 {
            for dx in -SWAY.0..=SWAY.0 {
                let v: i64 = part
                    .iter()
                    .map(|(x, y)| warm_at(frame, x.round() as i32 + dx, *y as i32 + dy) as i64)
                    .sum();
                if v > best.0 {
                    best = (v, dx, dy);
                }
            }
        }
        (best.1, best.2)
    }

    /// The charge in `frame`: climbing the track from the bottom end, the
    /// last row with at least 3 lit pixels 3..20 px right of the separator,
    /// bridging gaps up to 20 px of arc (where window edges cross the bar).
    pub fn charge(&self, frame: &Frame) -> Charge {
        let shift = self.register(frame);
        let (dx, dy) = shift;
        let mut last: Option<usize> = None;
        for i in 0..self.ys.len() {
            let x = (self.xs[i] + dx as f32).round() as i32;
            let y = (self.ys[i] + dy as f32) as i32;
            let n = (x + 3..x + 20)
                .filter(|&xx| px(frame, xx, y).is_some_and(lit))
                .count();
            if n >= 3 {
                match last {
                    None if self.along[i] > 25.0 => break,
                    Some(l) if self.along[i] - self.along[l] > 20.0 => break,
                    _ => last = Some(i),
                }
            }
        }
        match last {
            None => Charge {
                share: 0.0,
                at: None,
                shift,
            },
            Some(i) => Charge {
                share: self.along[i] / self.total(),
                at: Some((self.xs[i] + dx as f32, self.ys[i] + dy as f32)),
                shift,
            },
        }
    }

    /// The arc's size against the reference arc (557 px tall at 2560x1440):
    /// what the readout's text scales by.
    pub fn scale(&self) -> f32 {
        (self.bottom - self.top) as f32 / REF_HEIGHT
    }

    /// The throttle readout's box (left, top, right, bottom) in frame px,
    /// with a frame's shift: the instruction stacks above or below it.
    pub fn readout(&self, shift: (i32, i32)) -> (f32, f32, f32, f32) {
        let k = (self.bottom - self.top) as f32 / REF_HEIGHT;
        let (bx, by) = (self.xs[0] + shift.0 as f32, self.ys[0] + shift.1 as f32);
        let (l, t, r, b) = READOUT;
        (bx + l * k, by + t * k, bx + r * k, by + b * k)
    }

    /// Every pixel a frame's reading looks at (the arc and its fill, the
    /// throttle readout, under any shift the sway allows): all a live
    /// capture needs to copy.
    pub fn bounds(&self) -> Rect {
        let (l, t, r, b) = self.readout((0, 0));
        let (lo, hi) = self
            .xs
            .iter()
            .fold((f32::MAX, f32::MIN), |(lo, hi), &x| (lo.min(x), hi.max(x)));
        let x0 = (lo.min(l - 6.0).floor() as i32 - SWAY.0 - 2).max(0);
        let x1 = (hi + 20.0).max(r + 6.0).ceil() as i32 + SWAY.0 + 2;
        let y0 = (self.top.min(t.floor() as i32 - 4) - SWAY.1 - 2).max(0);
        let y1 = self.bottom.max(b.ceil() as i32 + 4) + SWAY.1 + 2;
        Rect {
            x: x0 as u32,
            y: y0 as u32,
            w: (x1 - x0) as u32,
            h: (y1 - y0) as u32,
        }
    }

    /// The same arc in a picture whose origin is at (`dx`, `dy`) of this
    /// one's: read a [`Arc::bounds`] capture with `translated(-x, -y)`.
    pub fn translated(&self, dx: i32, dy: i32) -> Arc {
        Arc {
            top: self.top + dy,
            bottom: self.bottom + dy,
            ys: self.ys.iter().map(|y| y + dy as f32).collect(),
            xs: self.xs.iter().map(|x| x + dx as f32).collect(),
            along: self.along.clone(),
        }
    }

    /// The arc's point at `share` of its length from the bottom end, with a
    /// frame's shift: where a mark for that charge goes.
    pub fn point(&self, share: f32, shift: (i32, i32)) -> (f32, f32) {
        let want = share.clamp(0.0, 1.0) * self.total();
        let i = self
            .along
            .partition_point(|&a| a < want)
            .min(self.ys.len() - 1);
        (self.xs[i] + shift.0 as f32, self.ys[i] + shift.1 as f32)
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
mod tests {
    use super::*;

    /// A frame with an arc like the Golem's: a warm (orange) separator x(y)
    /// from row 534 to 1094, and the yellow fill right of it up to `share`.
    fn drawn(share: f32, shift: (i32, i32)) -> (Frame, Vec<(f32, f32)>) {
        let mut img = image::RgbaImage::from_pixel(2560, 1440, image::Rgba([90, 95, 100, 255]));
        let sep = |y: f32| 1712.0 - 120.0 * ((y - 814.0) / 280.0).powi(2);
        let line: Vec<(f32, f32)> = (534..=1094).map(|y| (sep(y as f32), y as f32)).collect();
        let mut along = vec![0.0f32];
        for i in 1..line.len() {
            let (a, b) = (line[i - 1], line[i]);
            along.push(along[i - 1] + (b.0 - a.0).hypot(b.1 - a.1));
        }
        let total = *along.last().unwrap();
        for (i, &(x, y)) in line.iter().enumerate().rev() {
            let (xi, yi) = (x.round() as i32 + shift.0, y as i32 + shift.1);
            for dx in -1..=1 {
                img.put_pixel(
                    (xi + dx) as u32,
                    yi as u32,
                    image::Rgba([240, 150, 60, 255]),
                );
            }
            let from_bottom = total - along[i];
            if share > 0.0 && from_bottom / total <= share {
                for dx in 5..14 {
                    img.put_pixel(
                        (xi + dx) as u32,
                        yi as u32,
                        image::Rgba([230, 235, 60, 255]),
                    );
                }
            }
        }
        (Frame(img), line)
    }

    #[test]
    fn traces_registers_and_reads_the_charge() {
        let (clean, _) = drawn(0.0, (0, 0));
        let arc = Arc::trace(&clean, 600, 1560, 1700).expect("traced");
        assert!((arc.top - 534).abs() <= 1 && (arc.bottom - 1094).abs() <= 1);
        assert_eq!(arc.charge(&clean).at, None);
        for (share, shift) in [(0.3, (4, -3)), (0.62, (-9, 6)), (0.9, (0, 0))] {
            let (f, _) = drawn(share, shift);
            let c = arc.charge(&f);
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
    fn reads_the_same_from_its_bounds_alone() {
        let (clean, _) = drawn(0.0, (0, 0));
        let arc = Arc::trace(&clean, 600, 1560, 1700).expect("traced");
        let r = arc.bounds();
        let local = arc.translated(-(r.x as i32), -(r.y as i32));
        for (share, shift) in [(0.3, (4, -3)), (0.75, (-9, 6))] {
            let (f, _) = drawn(share, shift);
            let (whole, part) = (arc.charge(&f), local.charge(&f.crop(r)));
            assert_eq!(whole.share, part.share);
            assert_eq!(whole.shift, part.shift);
            let (a, b) = (arc.readout(whole.shift), local.readout(part.shift));
            assert!((a.0 - r.x as f32 - b.0).abs() < 1e-3 && (a.1 - r.y as f32 - b.1).abs() < 1e-3);
        }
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
        assert!((f(800.0) - 1700.0).abs() < 1.0);
        assert!((f(500.0) - 1590.0).abs() < 1.5);
    }
}
