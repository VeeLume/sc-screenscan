//! `lab synth`: the scan panel of every mining ship, drawn as the game
//! would at screen sizes and FOVs no capture has, read and scored.
//!
//! Every frame is made in memory: the HUD's fixed texts and the panel's
//! values set in the game's own font ([`Font::layout`]) where
//! [`Hud::locate`] puts them, in the colours the data gives, over a real
//! or a plain background, then moved and scaled as a HUD drifts, blurred
//! and noised. The reader reads it like a capture and is scored against
//! the values drawn. `--dump` keeps the frames for a look, nowhere else.
//!
//! `--validate` first measures how far such a frame is from a real one:
//! each labelled Golem frame (1440p) is drawn again with its labelled
//! values at the pose the reader registers it at, over the same frame
//! with its panel covered, and both are read.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result, anyhow, bail};
use image::RgbaImage;
use sc_screenscan::read::font::{Case, Font, Style};
use sc_screenscan::read::image::{Gray, Pose};
use sc_screenscan::read::register::{Labels, Registration};
use sc_screenscan::read::scan::{PanelState, ScanRead, ScanReader, Trace};
use sc_screenscan::spec::{self, Color, Mining};
use sc_screenscan::{Body, Card, EyeFrom, Hud, OnScreen, Place, View};
use serde_json::{Value, json};

use crate::read::{Shots, images, scored};
use crate::session::{INERT, Session, Source, ViewArgs, frame};

/// The scan panel's component canvas.
const SCAN: &str = "HUD_Base_MiningScanResultsComponent";

/// Texts that share a spot with another and show in another state than a
/// finished fracture scan: not drawn.
const OTHER_STATE: [Mining; 4] = [
    Mining::ScanningTitle,
    Mining::ExtractionTitle,
    Mining::ExtractionArcTitle,
    Mining::LaserPanelExtraction,
];

// ── Cooking and layouts ─────────────────────────────────────────────────────

/// Cooks `ships` (one DataCore parse for all that are not cached) and
/// prints how their scan panels differ at 2560x1440 and the 65° stand-in.
pub fn layouts(cache: &Path, ships: &[String]) -> Result<Vec<Hud>> {
    let names: Vec<&str> = ships.iter().map(String::as_str).collect();
    let mut out = Vec::new();
    for (ship, hud) in ships.iter().zip(Hud::cook_each(&names, cache)?) {
        match hud {
            Ok(hud) => {
                describe(&hud);
                out.push(hud);
            }
            Err(e) => println!("{ship}: does not cook: {e}"),
        }
    }
    Ok(out)
}

fn stand_in(viewport: [f32; 2], fov: f32) -> View {
    View {
        eye: EyeFrom::Body(Body::Female),
        seat: None,
        vertical_fov: fov,
        viewport,
        eye_correction: 0.0,
    }
}

/// The card the seat looks at the scan panel on: of the cards that place
/// the mass, the one nearest the middle of the screen. A ship with a HUD
/// card per seat (the MOLE) places every seat's copy.
fn seen_card<'h>(located: &[OnScreen<'h>], viewport: [f32; 2]) -> Option<&'h Card> {
    let id = Mining::Mass.id();
    located
        .iter()
        .filter(|p| p.element.id() == id)
        .min_by(|a, b| {
            let off = |p: &OnScreen| {
                let (x, y) = (p.rect.x - viewport[0] / 2.0, p.rect.y - viewport[1] / 2.0);
                x.hypot(y)
            };
            off(a).total_cmp(&off(b))
        })
        .map(|p| p.card)
}

fn describe(hud: &Hud) {
    let view = stand_in([2560.0, 1440.0], 65.0);
    let located = hud.locate(&view);
    let missing: Vec<String> = Mining::ALL
        .iter()
        .filter(|m| hud.element(**m).is_none())
        .map(|m| format!("{m:?}"))
        .collect();
    let seat = hud.seat(None);
    println!(
        "{} ({}): {} cards [{}], seats [{}], pilot seat {} with {} eyes, FOV limits {:?}, seat FOV {:?}",
        hud.ship,
        hud.build,
        hud.cards.len(),
        hud.cards
            .iter()
            .map(|c| format!("{} {} elements", c.canvas, c.elements.len()))
            .collect::<Vec<_>>()
            .join(", "),
        hud.seats
            .iter()
            .map(|s| s.port.as_str())
            .collect::<Vec<_>>()
            .join(", "),
        seat.map_or("-", |s| s.port.as_str()),
        seat.map_or(0, |s| s.eyes.len()),
        hud.fov_limits,
        seat.and_then(|s| s.fov),
    );
    if !missing.is_empty() {
        println!("  not in the data: {}", missing.join(", "));
    }
    let role = |r: &str| hud.palette.iter().find(|(n, _)| n == r).map(|(_, c)| *c);
    println!(
        "  palette Base {:?} Bright {:?} Critical {:?}",
        role("Base"),
        role("Bright"),
        role("Critical")
    );
    let Some(card) = seen_card(&located, view.viewport) else {
        println!("  no scan panel on screen");
        return;
    };
    let on_card = |p: &&OnScreen| std::ptr::eq(p.card, card);
    let copies = located
        .iter()
        .filter(|p| p.element.id() == Mining::Mass.id())
        .count();
    let Some(mass) = located.rows(Mining::Mass).find(on_card) else {
        return;
    };
    // the panel's extent: its texts
    let mut b = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
    for p in located
        .iter()
        .filter(on_card)
        .filter(|p| p.element.canvas == SCAN && p.element.text.is_some())
    {
        let r = p.line(6.0).unwrap_or(p.rect);
        b = [
            b[0].min(r.x),
            b[1].min(r.y),
            b[2].max(r.x + r.w),
            b[3].max(r.y + r.h),
        ];
    }
    let eye = hud.eye(&view).unwrap_or([f32::NAN; 3]);
    let r = mass.element.place.rect();
    let at = [0, 1, 2].map(|k| card.origin[k] + card.x_axis[k] * r[0] + card.y_axis[k] * r[1]);
    let dist = (0..3).map(|k| (at[k] - eye[k]).powi(2)).sum::<f32>().sqrt();
    let px = |m: Mining| {
        located
            .rows(m)
            .find(on_card)
            .and_then(|p| Some(p.element.text.as_ref()?.px? * p.scale[1]))
            .map_or("-".into(), |v| format!("{v:.1}"))
    };
    let rows = hud
        .element(Mining::CompositionAmount)
        .and_then(|e| e.repeat)
        .map_or(0, |r| r.rows);
    let labels = located
        .iter()
        .filter(|p| p.element.key.is_some() && p.element.active)
        .count();
    println!(
        "  {copies} cards place the mass; the seat's: {} at {dist:.3} m from the eye; panel ({:.0}, {:.0}) to ({:.0}, {:.0}), {:.0}x{:.0} px; screen px per card px {:.3}x{:.3}; {labels} fixed texts placed",
        card.canvas,
        b[0],
        b[1],
        b[2],
        b[3],
        b[2] - b[0],
        b[3] - b[1],
        mass.scale[0],
        mass.scale[1]
    );
    println!(
        "  text px: title {}, label {}, mass {}, rock {}, difficulty {}, row share {}, row name {}, quality {}; {rows} rows placed",
        px(Mining::ScanTitle),
        px(Mining::MassLabel),
        px(Mining::Mass),
        px(Mining::RockName),
        px(Mining::Difficulty),
        px(Mining::CompositionAmount),
        px(Mining::CompositionName),
        px(Mining::CompositionQuality),
    );
}

// ── Randomness ──────────────────────────────────────────────────────────────

/// splitmix64: a fixed seed gives the same frames on every run.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// Uniform in [0, 1).
    fn f(&mut self) -> f32 {
        (self.next() >> 40) as f32 / (1u64 << 24) as f32
    }

    fn range(&mut self, a: f32, b: f32) -> f32 {
        a + (b - a) * self.f()
    }

    fn int(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }

    fn normal(&mut self) -> f32 {
        let (u, v) = (self.f().max(1e-7), self.f());
        (-2.0 * u.ln()).sqrt() * (std::f32::consts::TAU * v).cos()
    }
}

// ── What the panel shows ────────────────────────────────────────────────────

/// One scan's values, as the panel prints them.
#[derive(Debug, Clone)]
struct Panel {
    rock: String,
    mass: String,
    resistance: String,
    instability: String,
    difficulty: String,
    volume: String,
    /// Share, name, quality.
    rows: Vec<(String, String, String)>,
    /// The resistance's and instability's colour switch: -1 green, 0
    /// bright, 1 critical.
    tones: [i64; 2],
    /// How much of the difficulty bar is filled.
    fill: f32,
}

impl Panel {
    /// Game-legal values: the shares as the panel truncates them, so they
    /// sum to 100.00 less at most a hundredth per row but one.
    fn random(rng: &mut Rng, names: &[String], difficulties: &[String], rows: usize) -> Self {
        let pick = |rng: &mut Rng| names[rng.int(names.len())].clone();
        let mass = if rng.f() < 0.05 {
            format!("{:.2}", rng.range(0.01, 0.99))
        } else {
            // log-uniform 100..60000
            format!("{:.0}", (rng.range(100f32.ln(), 60000f32.ln())).exp())
        };
        let instability = if rng.f() < 0.7 {
            rng.range(0.0, 100.0)
        } else {
            rng.range(100.0, 1000.0)
        };
        let n = 1 + rng.int(rows.clamp(1, 6));
        let inert = n >= 2 && rng.f() < 0.8;
        let w: Vec<f64> = (0..n).map(|_| -(rng.f().max(1e-4) as f64).ln()).collect();
        let sum: f64 = w.iter().sum();
        let rows = w
            .iter()
            .enumerate()
            .map(|(i, wi)| {
                let share = (wi / sum * 10000.0).floor() / 100.0;
                let last = inert && i + 1 == n;
                (
                    format!("{share:.2}%"),
                    if last { INERT.to_string() } else { pick(rng) },
                    if last {
                        "0".to_string()
                    } else {
                        rng.int(1001).to_string()
                    },
                )
            })
            .collect();
        let tone = |rng: &mut Rng| match rng.f() {
            x if x < 0.65 => 0,
            x if x < 0.9 => 1,
            _ => -1,
        };
        Self {
            rock: pick(rng),
            mass,
            resistance: format!("{}%", rng.int(101)),
            instability: format!("{instability:.2}"),
            difficulty: difficulties[rng.int(difficulties.len())].clone(),
            volume: format!("{:.2} SCU", rng.range(1.0, 120.0)),
            rows,
            tones: [tone(rng), tone(rng)],
            fill: rng.range(0.3, 1.0),
        }
    }

    /// As `lab read`'s truth entries are.
    fn truth(&self) -> Value {
        json!({
            "mode": "mining",
            "state": "scanned",
            "rock": self.rock,
            "mass": self.mass,
            "resist": self.resistance,
            "instab": self.instability,
            "difficulty": self.difficulty.to_uppercase(),
            "rows": self.rows.iter().map(|(p, n, q)| json!({"pct": p, "element": n, "quality": q})).collect::<Vec<_>>(),
        })
    }

    /// From a truth entry (`lab read`'s), for a real frame drawn again.
    fn from_truth(t: &Value) -> Option<Self> {
        let s = |k: &str| t[k].as_str().map(str::to_string);
        let rows = t["rows"]
            .as_array()?
            .iter()
            .map(|r| {
                Some((
                    r["pct"].as_str()?.to_string(),
                    r["element"].as_str()?.to_string(),
                    r["quality"].as_str()?.to_string(),
                ))
            })
            .collect::<Option<Vec<_>>>()?;
        let tone = |k: &str| match t[k].as_str() {
            Some("red") => 1,
            Some("green") => -1,
            _ => 0,
        };
        Some(Self {
            rock: s("rock")?,
            mass: s("mass")?,
            resistance: s("resist")?,
            instability: s("instab")?,
            difficulty: s("difficulty")?,
            volume: format!(
                "{} SCU",
                s("composition_scu").unwrap_or_else(|| "10.00".into())
            ),
            rows,
            tones: [tone("resist_color"), tone("instab_color")],
            fill: 0.8,
        })
    }
}

/// The difficulty bar's colour. **Gap**: the data gives the bar no
/// colour; these are read off captures (`EASY` a dark green, `IMPOSSIBLE`
/// red), the others guessed between.
fn bar(difficulty: &str) -> [f32; 3] {
    match difficulty.to_ascii_uppercase().as_str() {
        "EASY" => [0.0, 115.0, 0.0],
        "FAIR" => [150.0, 160.0, 0.0],
        "CHALLENGING" => [210.0, 120.0, 0.0],
        "EXTREME" => [220.0, 60.0, 20.0],
        _ => [230.0, 45.0, 45.0],
    }
}

// ── How the frame is finished ───────────────────────────────────────────────

/// How the drawn HUD is made to look like a capture. Lengths are px at
/// 1440p, scaled with the frame's height.
#[derive(Debug, Clone)]
pub struct Finish {
    /// The tone curve of the text's core, `255 (c / 255)^gamma`: the game
    /// lifts orange `[255, 158, 57]` to about `[255, 200, 90]` over dark
    /// space on captures, and red towards white.
    gamma: f32,
    /// How much of the background the text's core hides: little, so text
    /// over snow clips to white as on captures.
    occlude: f32,
    /// The dark rim around bright text: how much of the background it
    /// takes (over snow captures show `[104, 75, 52]` beside a label), and
    /// how far it reaches.
    rim: f32,
    rim_px: f32,
    /// The glow around text: its strength over the core, its sigma, and
    /// how much of the background it hides (over snow a red value's glow
    /// shows `[217, 139, 125]`).
    bloom: f32,
    bloom_px: f32,
    glow_occlude: f32,
    /// The frame's blur (sigma, px) and noise (sigma, levels): each
    /// frame draws from the range.
    blur: [f32; 2],
    noise: [f32; 2],
    /// The HUD's scale about the screen's middle, its shift (px, each
    /// axis) and its tilt (degrees): each frame draws from the range.
    scale: [f32; 2],
    shift: f32,
    tilt: f32,
    /// The difficulty bar's opacity.
    bar_alpha: f32,
    /// Extra Gaussian sigma (px) on the panel's text alone, for what the
    /// game's rasteriser and the card's bend soften.
    soften: f32,
    /// How far each glyph may sit off its pen (px, uniform; half of it
    /// vertically): the game's rasteriser places glyphs on its own grid.
    jitter: f32,
}

impl Default for Finish {
    fn default() -> Self {
        Self {
            gamma: 0.75,
            occlude: 0.4,
            rim: 0.15,
            rim_px: 2.0,
            bloom: 0.6,
            bloom_px: 2.5,
            glow_occlude: 1.2,
            blur: [0.2, 0.6],
            noise: [1.0, 4.0],
            scale: [0.92, 1.05],
            shift: 50.0,
            tilt: 0.0,
            bar_alpha: 0.65,
            soften: 0.45,
            jitter: 0.0,
        }
    }
}

impl Finish {
    fn set(&mut self, kv: &str) -> Result<()> {
        let (k, v) = kv
            .split_once('=')
            .ok_or_else(|| anyhow!("--set takes key=value: {kv}"))?;
        let pair = |v: &str| -> Result<[f32; 2]> {
            match v.split_once("..") {
                Some((a, b)) => Ok([a.parse()?, b.parse()?]),
                None => {
                    let x: f32 = v.parse()?;
                    Ok([x, x])
                }
            }
        };
        match k {
            "gamma" => self.gamma = v.parse()?,
            "occlude" => self.occlude = v.parse()?,
            "rim" => self.rim = v.parse()?,
            "rim_px" => self.rim_px = v.parse()?,
            "bloom" => self.bloom = v.parse()?,
            "bloom_px" => self.bloom_px = v.parse()?,
            "glow_occlude" => self.glow_occlude = v.parse()?,
            "blur" => self.blur = pair(v)?,
            "noise" => self.noise = pair(v)?,
            "scale" => self.scale = pair(v)?,
            "shift" => self.shift = v.parse()?,
            "tilt" => self.tilt = v.parse()?,
            "bar_alpha" => self.bar_alpha = v.parse()?,
            "soften" => self.soften = v.parse()?,
            "jitter" => self.jitter = v.parse()?,
            _ => bail!("--set: no {k}"),
        }
        Ok(())
    }
}

// ── Drawing ─────────────────────────────────────────────────────────────────

/// Colour times coverage and coverage, per pixel; overlapping draws keep
/// the stronger.
struct Layer {
    w: usize,
    h: usize,
    a: Vec<f32>,
    c: [Vec<f32>; 3],
    /// What was drawn on: x0, y0, x1, y1 (exclusive).
    bbox: [usize; 4],
}

impl Layer {
    fn new(w: usize, h: usize) -> Self {
        Self {
            w,
            h,
            a: vec![0.0; w * h],
            c: [vec![0.0; w * h], vec![0.0; w * h], vec![0.0; w * h]],
            bbox: [w, h, 0, 0],
        }
    }

    fn put(&mut self, x: i64, y: i64, cov: f32, col: [f32; 3]) {
        if cov <= 0.0 || x < 0 || y < 0 || x >= self.w as i64 || y >= self.h as i64 {
            return;
        }
        let (x, y) = (x as usize, y as usize);
        let i = y * self.w + x;
        let cov = cov.min(1.0);
        if cov > self.a[i] {
            self.a[i] = cov;
        }
        for k in 0..3 {
            self.c[k][i] = self.c[k][i].max(col[k] * cov);
        }
        self.bbox = [
            self.bbox[0].min(x),
            self.bbox[1].min(y),
            self.bbox[2].max(x + 1),
            self.bbox[3].max(y + 1),
        ];
    }

    /// `text` set in `st`, its line box's top-left at `at` (frame px),
    /// turned by `angle` degrees; nothing right of or under `clip` (frame
    /// x, y).
    #[allow(clippy::too_many_arguments)]
    fn text(
        &mut self,
        font: &Font,
        st: &Style,
        at: [f32; 2],
        angle: f32,
        text: &str,
        col: [f32; 3],
        clip: [f32; 2],
    ) {
        let keep = |x: i64, y: i64| {
            (clip[0] - x as f32).clamp(0.0, 1.0) * (clip[1] - y as f32).clamp(0.0, 1.0)
        };
        if angle.abs() < 0.05 {
            // the pen at its sub-pixel phase: the layout is the game's
            // glyphs at exactly this offset
            let (ix, iy) = (at[0].floor(), at[1].floor());
            let phase = (at[0] - ix, at[1] - iy);
            let l = font.layout(text, st, phase);
            let pad = (l.origin.0 - phase.0).round() as i64;
            for j in 0..l.image.h {
                for i in 0..l.image.w {
                    let (x, y) = (ix as i64 + i as i64 - pad, iy as i64 + j as i64 - pad);
                    self.put(x, y, l.image.get(i, j) * keep(x, y), col);
                }
            }
            return;
        }
        let l = font.layout(text, st, (0.0, 0.0));
        let pad = l.origin.0;
        let (s, c) = angle.to_radians().sin_cos();
        let (w, h) = (l.image.w as f32, l.image.h as f32);
        let corners = [[0.0, 0.0], [w, 0.0], [0.0, h], [w, h]].map(|[u, v]| {
            let (u, v) = (u - pad, v - pad);
            [at[0] + c * u - s * v, at[1] + s * u + c * v]
        });
        let lo = [0, 1].map(|k| {
            corners
                .iter()
                .map(|p| p[k])
                .fold(f32::MAX, f32::min)
                .floor()
        });
        let hi = [0, 1].map(|k| corners.iter().map(|p| p[k]).fold(f32::MIN, f32::max).ceil());
        for y in lo[1] as i64..hi[1] as i64 {
            for x in lo[0] as i64..hi[0] as i64 {
                let (dx, dy) = (x as f32 + 0.5 - at[0], y as f32 + 0.5 - at[1]);
                let (u, v) = (c * dx + s * dy + pad - 0.5, -s * dx + c * dy + pad - 0.5);
                if u < 0.0 || v < 0.0 || u > w - 1.0 || v > h - 1.0 {
                    continue;
                }
                let cov = l.image.at(u, v) * keep(x, y);
                self.put(x, y, cov, col);
            }
        }
    }

    /// The upright rect x0..x1, y0..y1 (frame px), each pixel by how much
    /// of it the rect covers.
    fn rect(&mut self, [x0, y0, x1, y1]: [f32; 4], col: [f32; 3], alpha: f32) {
        for y in y0.floor() as i64..y1.ceil() as i64 {
            let cy = (y1.min(y as f32 + 1.0) - y0.max(y as f32)).max(0.0);
            for x in x0.floor() as i64..x1.ceil() as i64 {
                let cx = (x1.min(x as f32 + 1.0) - x0.max(x as f32)).max(0.0);
                self.put(x, y, cx * cy * alpha, col);
            }
        }
    }
}

/// A colour of the data, as `[r, g, b]` 0..255.
fn rgb(hud: &Hud, c: &Color) -> Option<[f32; 3]> {
    match c {
        Color::Solid([r, g, b, a]) => {
            let a = *a as f32 / 255.0;
            Some([*r as f32 * a, *g as f32 * a, *b as f32 * a])
        }
        Color::Role { role, alpha } => hud
            .palette
            .iter()
            .find(|(n, _)| n == role)
            .map(|(_, [r, g, b, _])| [*r as f32 * alpha, *g as f32 * alpha, *b as f32 * alpha]),
        Color::Unknown => None,
    }
}

fn role(hud: &Hud, name: &str) -> [f32; 3] {
    rgb(
        hud,
        &Color::Role {
            role: name.into(),
            alpha: 1.0,
        },
    )
    .unwrap_or([255.0, 255.0, 255.0])
}

/// What the panel is drawn with: one ship's HUD, fonts and texts.
struct Painter<'s> {
    session: &'s Session,
    /// How far each glyph is drawn off its pen, px of the predicted
    /// screen (uniform, half of it vertically); 0: on it.
    jitter: std::cell::Cell<f32>,
    rng: std::cell::RefCell<Rng>,
}

/// What a draw puts where: every fixed text, or only the scan panel's.
#[derive(Clone, Copy, PartialEq)]
enum Scope {
    Hud,
    Panel,
}

impl<'s> Painter<'s> {
    fn hud(&self) -> &'s Hud {
        &self.session.hud
    }

    fn font(&self, on: &OnScreen) -> Option<&'s Font> {
        let face = on.element.text.as_ref()?.font.as_deref()?;
        let fonts = self.session.fonts();
        fonts
            .faces(face)
            .find(|f| !f.bold())
            .or_else(|| fonts.face(face))
    }

    /// `text` drawn as `on` sets it, `pose` placing its rect; `clip`: the
    /// local x nothing is drawn right of, the local y nothing under.
    fn text(
        &self,
        layer: &mut Layer,
        on: &OnScreen,
        pose: Pose,
        text: &str,
        col: [f32; 3],
        clip: [Option<f32>; 2],
    ) {
        let (Some(style), Some(font)) = (on.element.text.as_ref(), self.font(on)) else {
            return;
        };
        let Some(px) = style.px else { return };
        if on.scale[1] <= 0.0 || pose.scale <= 0.0 {
            return;
        }
        let st = Style {
            px: px * on.scale[1] * pose.scale,
            spacing: style.letter_spacing * on.scale[0] * pose.scale,
            stretch: on.scale[0] / on.scale[1],
            case: match style.case {
                spec::Case::Upper => Case::Upper,
                spec::Case::Lower => Case::Lower,
                _ => Case::AsIs,
            },
            kerning: style.kerning,
        };
        let probe = font.layout(text, &st, (0.0, 0.0));
        let (asc, desc) = font.line(&st);
        // the line box in the rect's own px: an axis the content sizes
        // hangs from the pivot, a fixed one takes the alignment
        let (adv, line) = (probe.advance / pose.scale, (asc + desc) / pose.scale);
        let r = on.rect;
        let (free, pivot) = match on.element.place {
            Place::Anchored { pivot, size, .. } => ([size[0].is_none(), size[1].is_none()], pivot),
            Place::Rect(_) => ([false; 2], [0.0; 2]),
        };
        let u = match (free[0], style.h_align) {
            (true, _) => -pivot[0] * adv,
            (_, spec::HAlign::Left | spec::HAlign::Justify) => 0.0,
            (_, spec::HAlign::Center) => (r.w - adv) / 2.0,
            (_, spec::HAlign::Right) => r.w - adv,
        };
        let v = match (free[1], style.v_align) {
            (true, _) => -pivot[1] * line,
            (_, spec::VAlign::Top) => 0.0,
            (_, spec::VAlign::Center) => (r.h - line) / 2.0,
            (_, spec::VAlign::Bottom) => r.h - line,
        };
        let (x, y) = pose.to_screen(u, v);
        let clip = [
            clip[0].map_or(f32::INFINITY, |c| pose.to_screen(c, v).0),
            clip[1].map_or(f32::INFINITY, |c| pose.to_screen(u, c).1),
        ];
        let jitter = self.jitter.get() * pose.scale;
        if jitter <= 0.0 {
            layer.text(font, &st, [x, y], pose.angle, text, col, clip);
            return;
        }
        // each glyph a little off its pen, as a rasteriser that snaps
        // glyphs to its own grid draws them
        let (sn, cs) = pose.angle.to_radians().sin_cos();
        let mut rng = self.rng.borrow_mut();
        for (ch, pen) in &probe.pens {
            let (dx, dy) = (rng.range(-jitter, jitter), rng.range(-jitter, jitter) * 0.5);
            let at = [x + cs * pen + dx, y + sn * pen + dy];
            layer.text(font, &st, at, pose.angle, &ch.to_string(), col, clip);
        }
    }

    /// The local rect `[u, v, w, h]` of `on`, upright.
    fn rect(&self, layer: &mut Layer, pose: Pose, r: [f32; 4], col: [f32; 3], alpha: f32) {
        if pose.angle.abs() < 0.05 {
            let (x0, y0) = pose.to_screen(r[0], r[1]);
            let (x1, y1) = pose.to_screen(r[0] + r[2], r[1] + r[3]);
            layer.rect([x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)], col, alpha);
            return;
        }
        // turned: each pixel by how many of its 4x4 samples fall inside
        let corners = [(0.0, 0.0), (r[2], 0.0), (0.0, r[3]), (r[2], r[3])]
            .map(|(u, v)| pose.to_screen(r[0] + u, r[1] + v));
        let lo = (
            corners.iter().map(|p| p.0).fold(f32::MAX, f32::min).floor() as i64,
            corners.iter().map(|p| p.1).fold(f32::MAX, f32::min).floor() as i64,
        );
        let hi = (
            corners.iter().map(|p| p.0).fold(f32::MIN, f32::max).ceil() as i64,
            corners.iter().map(|p| p.1).fold(f32::MIN, f32::max).ceil() as i64,
        );
        let (s, c) = pose.angle.to_radians().sin_cos();
        for y in lo.1..hi.1 {
            for x in lo.0..hi.0 {
                let mut n = 0;
                for k in 0..16 {
                    let (dx, dy) = (
                        x as f32 + (k % 4) as f32 * 0.25 + 0.125 - pose.x,
                        y as f32 + (k / 4) as f32 * 0.25 + 0.125 - pose.y,
                    );
                    let (u, v) = (
                        (c * dx + s * dy) / pose.scale,
                        (-s * dx + c * dy) / pose.scale,
                    );
                    n += usize::from(u >= r[0] && u < r[0] + r[2] && v >= r[1] && v < r[1] + r[3]);
                }
                layer.put(x, y, n as f32 / 16.0 * alpha, col);
            }
        }
    }

    fn key_text(&self, key: &str) -> Option<&'s str> {
        let texts = self.session.texts();
        texts
            .get(key)
            .or_else(|| texts.get(key.trim_start_matches('@')))
            .map(String::as_str)
    }

    /// The difficulty's texts, as the install spells them.
    fn difficulties(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let options = self
            .hud()
            .element(Mining::Difficulty)
            .and_then(|e| e.bound.as_ref())
            .map_or(&[][..], |b| b.options());
        for o in options {
            if let spec::Bound::Key(k) = o
                && let Some(t) = self.key_text(k)
                && !out.iter().any(|x| x == t)
            {
                out.push(t.to_string());
            }
        }
        out
    }

    /// The HUD and `panel` on it: the fixed texts (of the whole HUD, or of
    /// the scan panel) and the panel's values on `card`, each element
    /// where `pose` places it. Bars go to `bars`, everything else to
    /// `layer`.
    #[allow(clippy::too_many_arguments)]
    fn draw(
        &self,
        layer: &mut Layer,
        bars: &mut Layer,
        located: &[OnScreen],
        card: &Card,
        pose: &dyn Fn(&OnScreen) -> Pose,
        panel: &Panel,
        scope: Scope,
    ) {
        let hud = self.hud();
        let base = role(hud, "Base");
        let colour = |on: &OnScreen, tone: Option<i64>| -> [f32; 3] {
            let switched = tone.and_then(|t| {
                let f = on.element.fill.as_ref()?;
                let c = f
                    .options
                    .iter()
                    .find(|(k, _)| *k == t)
                    .map(|(_, c)| c)
                    .or(f.default.as_ref())?;
                rgb(hud, c)
            });
            switched
                .or_else(|| rgb(hud, on.element.text.as_ref()?.color.as_ref()?))
                .unwrap_or(base)
        };
        let is = |on: &OnScreen, m: Mining| on.element.id() == m.id();
        // another card of the same canvas is another seat's copy
        let own = |on: &OnScreen| std::ptr::eq(on.card, card);
        let other_seat = |on: &OnScreen| !own(on) && on.card.canvas == card.canvas;
        for on in located {
            if other_seat(on) || !on.element.active {
                continue;
            }
            let e = on.element;
            let p = pose(on);
            if let Some(key) = &e.key {
                if OTHER_STATE.iter().any(|m| is(on, *m))
                    || (scope == Scope::Panel && e.canvas != SCAN)
                {
                    continue;
                }
                if let Some(text) = self.key_text(key) {
                    self.text(layer, on, p, text, colour(on, None), [None; 2]);
                }
                continue;
            }
            if !own(on) || e.canvas != SCAN {
                continue;
            }
            let row = on.row as usize;
            // a row is masked by the list's box, as far as the data has it
            let list_bottom = e.repeat.and_then(|_| {
                let list = located
                    .iter()
                    .find(|c| own(c) && is(c, Mining::CompositionList))?;
                Some(list.rect.y + list.rect.h - on.rect.y)
            });
            let value: Option<(&str, Option<i64>)> = if is(on, Mining::RockName) {
                Some((&panel.rock, None))
            } else if is(on, Mining::Mass) {
                Some((&panel.mass, None))
            } else if is(on, Mining::Resistance) {
                Some((&panel.resistance, Some(panel.tones[0])))
            } else if is(on, Mining::Instability) {
                Some((&panel.instability, Some(panel.tones[1])))
            } else if is(on, Mining::Difficulty) {
                Some((&panel.difficulty, None))
            } else if is(on, Mining::Volume) {
                Some((&panel.volume, None))
            } else if is(on, Mining::CompositionAmount) {
                panel.rows.get(row).map(|r| (r.0.as_str(), None))
            } else if is(on, Mining::CompositionQuality) {
                panel.rows.get(row).map(|r| (r.2.as_str(), None))
            } else {
                None
            };
            if let Some((text, tone)) = value {
                self.text(layer, on, p, text, colour(on, tone), [None, list_bottom]);
                continue;
            }
            if is(on, Mining::CompositionName) {
                let Some(r) = panel.rows.get(row) else {
                    continue;
                };
                // the name scrolls in its container, which clips it
                let name = Mining::CompositionName.id();
                let parent = name.path.rsplit_once('/').map_or("", |(p, _)| p);
                let clip = located
                    .iter()
                    .find(|c| {
                        own(c)
                            && c.row == on.row
                            && c.element.canvas == SCAN
                            && c.element.path == parent
                    })
                    .map(|c| c.rect.x + c.rect.w - on.rect.x);
                self.text(layer, on, p, &r.1, colour(on, None), [clip, list_bottom]);
                continue;
            }
            // the panel's line work, as far as the data places it
            let path = e.path.as_str();
            let r = on.rect;
            if path.ends_with("DifficultyForecastColour") {
                self.rect(
                    bars,
                    p,
                    [0.0, 0.0, r.w * panel.fill, r.h],
                    bar(&panel.difficulty),
                    1.0,
                );
            } else if path.ends_with("DifficultyForecastBrackets") {
                for x in [0.0, r.w - 1.75] {
                    self.rect(layer, p, [x, -2.0, 1.75, r.h + 4.0], base, 1.0);
                }
            } else if path == "Base/ScanResults/LineWork" || path.ends_with("Scan_Background") {
                self.rect(layer, p, [0.0, 0.0, r.w, r.h.max(1.0)], base, 0.6);
            } else if path.ends_with("Bar_CompositionFrame") {
                let t = 1.5;
                for q in [
                    [0.0, 0.0, r.w, t],
                    [0.0, r.h - t, r.w, t],
                    [0.0, 0.0, t, r.h],
                    [r.w - t, 0.0, t, r.h],
                ] {
                    self.rect(layer, p, q, base, 0.7);
                }
            } else if path.ends_with("Bar_CompositionBackground") {
                let bright = role(hud, "Bright");
                let mut x = 0.0;
                while x + 3.5 <= r.w {
                    self.rect(layer, p, [x, 0.0, 3.5, r.h], bright, 0.8);
                    x += 6.0;
                }
            }
        }
    }
}

// ── Backgrounds ─────────────────────────────────────────────────────────────

/// RGB planes, 0..255.
type Planes = [Vec<f32>; 3];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Ground {
    Real,
    Dark,
    Mid,
    BrightRock,
}

/// Where the Golem's captures show no HUD at 2560x1440 (the window right of
/// the scan panel): crops of it are backgrounds.
const CLEAR: [[u32; 4]; 1] = [[2170, 430, 390, 570]];

/// Crops of real frames: from the recording's whole frames and the
/// screenshots, the HUD-free regions only.
fn crops(recording: Option<&Path>, shots: Option<&Path>) -> Result<Vec<RgbaImage>> {
    let mut paths: Vec<PathBuf> = Vec::new();
    if let Some(dir) = recording {
        let all = images(dir)?;
        paths.extend(all.into_iter().step_by(61));
    }
    if let Some(dir) = shots {
        paths.extend(images(dir)?.into_iter().step_by(2));
    }
    let mut out = Vec::new();
    for p in paths {
        let img = image::open(&p)
            .with_context(|| p.display().to_string())?
            .to_rgba8();
        if img.width() != 2560 || img.height() != 1440 {
            continue;
        }
        for [x, y, w, h] in CLEAR {
            out.push(image::imageops::crop_imm(&img, x, y, w, h).to_image());
        }
    }
    Ok(out)
}

/// A smooth random field 0..1: two octaves of value noise.
fn noise_field(rng: &mut Rng, w: usize, h: usize, cell: f32) -> Vec<f32> {
    let octave = |rng: &mut Rng, cell: f32| {
        let (gw, gh) = (
            (w as f32 / cell) as usize + 2,
            (h as f32 / cell) as usize + 2,
        );
        let g: Vec<f32> = (0..gw * gh).map(|_| rng.f()).collect();
        let mut out = vec![0.0; w * h];
        for y in 0..h {
            let fy = y as f32 / cell;
            let (y0, ty) = (fy as usize, fy.fract());
            for x in 0..w {
                let fx = x as f32 / cell;
                let (x0, tx) = (fx as usize, fx.fract());
                let at = |i: usize, j: usize| g[j * gw + i];
                let a = at(x0, y0) * (1.0 - tx) + at(x0 + 1, y0) * tx;
                let b = at(x0, y0 + 1) * (1.0 - tx) + at(x0 + 1, y0 + 1) * tx;
                out[y * w + x] = a * (1.0 - ty) + b * ty;
            }
        }
        out
    };
    let a = octave(rng, cell);
    let b = octave(rng, cell / 4.0);
    a.iter().zip(&b).map(|(a, b)| 0.7 * a + 0.3 * b).collect()
}

fn background(ground: Ground, rng: &mut Rng, w: usize, h: usize, crops: &[RgbaImage]) -> Planes {
    let k = h as f32 / 1440.0;
    let mut p: Planes = [vec![0.0; w * h], vec![0.0; w * h], vec![0.0; w * h]];
    match ground {
        Ground::Real if !crops.is_empty() => {
            // mirrored tiles of a crop, at the frame's scale
            let c = &crops[rng.int(crops.len())];
            let (cw, ch) = (c.width() as f32, c.height() as f32);
            let s = k * rng.range(0.9, 1.3);
            let (ox, oy) = (rng.range(0.0, 4.0 * cw), rng.range(0.0, 4.0 * ch));
            let mirror = |v: f32, n: f32| {
                let m = v.rem_euclid(2.0 * n);
                if m < n { m } else { 2.0 * n - m - 1e-3 }
            };
            for y in 0..h {
                let sy = mirror(y as f32 / s + oy, ch).min(ch - 1.0);
                for x in 0..w {
                    let sx = mirror(x as f32 / s + ox, cw).min(cw - 1.0);
                    let px = c.get_pixel(sx as u32, sy as u32);
                    for (k, plane) in p.iter_mut().enumerate() {
                        plane[y * w + x] = px[k] as f32;
                    }
                }
            }
        }
        Ground::Real | Ground::Dark => {
            let f = noise_field(rng, w, h, 200.0 * k);
            for (i, v) in f.iter().enumerate() {
                let base = 4.0 + 14.0 * v;
                p[0][i] = base * 0.8;
                p[1][i] = base * 0.9;
                p[2][i] = base * 1.1;
            }
            // stars
            for _ in 0..(w * h / 4000) {
                let (x, y) = (rng.int(w), rng.int(h));
                let b = rng.range(60.0, 255.0);
                for plane in p.iter_mut() {
                    plane[y * w + x] = b;
                }
            }
        }
        Ground::Mid => {
            let f = noise_field(rng, w, h, 150.0 * k);
            for (i, v) in f.iter().enumerate() {
                let base = 70.0 + 90.0 * v;
                p[0][i] = base * 1.02;
                p[1][i] = base;
                p[2][i] = base * 0.95;
            }
        }
        Ground::BrightRock => {
            let f = noise_field(rng, w, h, 60.0 * k);
            for (i, v) in f.iter().enumerate() {
                let base = (150.0 + 100.0 * v + 8.0 * rng.normal()).clamp(0.0, 255.0);
                p[0][i] = base;
                p[1][i] = base * 0.97;
                p[2][i] = base * 0.92;
            }
        }
    }
    p
}

/// The drawn HUD over `bg`: the bars, then the text with its dark rim and
/// its glow, the frame blurred and noised.
fn finish(
    mut bg: Planes,
    w: usize,
    h: usize,
    bars: &Layer,
    text: &Layer,
    f: &Finish,
    rng: &mut Rng,
) -> RgbaImage {
    let k = h as f32 / 1440.0;
    // bars: translucent fills, no glow
    for y in bars.bbox[1]..bars.bbox[3] {
        for x in bars.bbox[0]..bars.bbox[2] {
            let i = y * w + x;
            let a = bars.a[i] * f.bar_alpha;
            if a > 0.0 {
                for c in 0..3 {
                    bg[c][i] = bg[c][i] * (1.0 - a) + bars.c[c][i] / bars.a[i] * a;
                }
            }
        }
    }
    let blur = rng.range(f.blur[0], f.blur[1]) * k;
    let noise = rng.range(f.noise[0], f.noise[1]);
    if text.bbox[2] > text.bbox[0] {
        let m = ((3.0 * f.bloom_px.max(f.rim_px) * k).ceil() as usize + 8).min(w.min(h));
        let (x0, y0) = (
            text.bbox[0].saturating_sub(m),
            text.bbox[1].saturating_sub(m),
        );
        let (x1, y1) = ((text.bbox[2] + m).min(w), (text.bbox[3] + m).min(h));
        let (rw, rh) = (x1 - x0, y1 - y0);
        let window = |v: &[f32]| Gray {
            w: rw,
            h: rh,
            v: (y0..y1)
                .flat_map(|y| v[y * w + x0..y * w + x1].iter().copied())
                .collect(),
        };
        let a = window(&text.a);
        let reach = ((f.rim_px * k).round() as usize).max(1);
        let rim = a.max_filter(2 * reach + 1).blur(0.7 * k);
        // the core on the tone curve
        let core: [Gray; 3] = [0, 1, 2].map(|c| {
            let mut g = window(&text.c[c]);
            for (v, al) in g.v.iter_mut().zip(&a.v) {
                if *al > 0.0 {
                    *v = 255.0 * (*v / al / 255.0).clamp(0.0, 1.0).powf(f.gamma) * al;
                }
            }
            g
        });
        let glow: [Gray; 3] = core.each_ref().map(|g| g.blur(f.bloom_px * k));
        let glow_a = a.blur(f.bloom_px * k);
        let mut out: [Gray; 3] = [0, 1, 2].map(|c| {
            let b = window(&bg[c]);
            let mut o = Gray::new(rw, rh);
            for i in 0..rw * rh {
                let dark = 1.0 - f.rim * (rim.v[i] - a.v[i]).max(0.0);
                let hidden = (f.occlude * a.v[i] + f.glow_occlude * f.bloom * glow_a.v[i]).min(1.0);
                o.v[i] = b.v[i] * dark * (1.0 - hidden) + core[c].v[i] + f.bloom * glow[c].v[i];
            }
            o
        });
        if blur > 0.05 {
            out = out.map(|g| g.blur(blur));
        }
        for c in 0..3 {
            for y in 0..rh {
                for x in 0..rw {
                    bg[c][(y0 + y) * w + x0 + x] = out[c].v[y * rw + x];
                }
            }
        }
    }
    let mut img = RgbaImage::new(w as u32, h as u32);
    for (i, px) in img.pixels_mut().enumerate() {
        for c in 0..3 {
            px[c] = (bg[c][i] + noise * rng.normal()).round().clamp(0.0, 255.0) as u8;
        }
        px[3] = 255;
    }
    img
}

// ── Scoring ─────────────────────────────────────────────────────────────────

/// A field's reads in one cell: right, wrong, none, sure and wrong.
type Tally = [u32; 4];

const FIELDS: [&str; 8] = [
    "rock",
    "mass",
    "resistance",
    "instability",
    "difficulty",
    "percent",
    "name",
    "quality",
];

/// Whether a read says what the truth says: numbers by value, names
/// without case (as `lab read` scores).
fn same(want: &str, got: &str) -> bool {
    let num = |s: &str| s.trim().trim_end_matches('%').parse::<f64>().ok();
    match (num(want), num(got)) {
        (Some(a), Some(b)) => (a - b).abs() < 0.005,
        _ => want.trim().eq_ignore_ascii_case(got.trim()),
    }
}

/// One field of one frame: the truth's text and what was read.
struct Field {
    name: &'static str,
    row: Option<usize>,
    want: String,
    got: Option<(String, bool)>,
}

fn fields(panel: &Panel, read: &ScanRead) -> Vec<Field> {
    fn got<T>(
        r: &Option<sc_screenscan::read::scan::Read<T>>,
        f: impl Fn(&T) -> String,
    ) -> Option<(String, bool)> {
        r.as_ref().map(|r| (f(&r.value), r.sure))
    }
    let num = |v: &f32| format!("{v:.2}");
    let mut out = vec![
        Field {
            name: "rock",
            row: None,
            want: panel.rock.clone(),
            got: got(&read.rock, String::clone),
        },
        Field {
            name: "mass",
            row: None,
            want: panel.mass.clone(),
            got: got(&read.mass, num),
        },
        Field {
            name: "resistance",
            row: None,
            want: panel.resistance.clone(),
            got: got(&read.resistance, u8::to_string),
        },
        Field {
            name: "instability",
            row: None,
            want: panel.instability.clone(),
            got: got(&read.instability, num),
        },
        Field {
            name: "difficulty",
            row: None,
            want: panel.difficulty.clone(),
            got: got(&read.difficulty, String::clone),
        },
    ];
    for (i, (p, n, q)) in panel.rows.iter().enumerate() {
        let r = read.rows.get(i);
        out.push(Field {
            name: "percent",
            row: Some(i),
            want: p.clone(),
            got: r.and_then(|r| got(&r.percent, num)),
        });
        out.push(Field {
            name: "name",
            row: Some(i),
            want: n.clone(),
            got: r.and_then(|r| got(&r.name, String::clone)),
        });
        out.push(Field {
            name: "quality",
            row: Some(i),
            want: q.clone(),
            got: r.and_then(|r| got(&r.quality, u16::to_string)),
        });
    }
    out
}

/// Why a field was not read right.
fn cause(f: &Field, read: &ScanRead, trace: &[Trace]) -> String {
    if read.registration.is_none() {
        return "HUD not registered".into();
    }
    if read.state != PanelState::Scanned {
        return format!("panel read as {:?} (title or labels missed)", read.state);
    }
    if let Some(i) = f.row
        && i >= read.rows.len()
    {
        return "row not read (the list ended early)".into();
    }
    let t = trace.iter().find(|t| t.field == f.name && t.row == f.row);
    match &f.got {
        None => match t {
            None => "not looked for".into(),
            Some(t) if t.text.is_none() && t.score == 0.0 => "nothing legible".into(),
            Some(_) => "under the least score".into(),
        },
        Some((got, _)) => {
            let digits = |s: &str| -> String { s.chars().filter(char::is_ascii_digit).collect() };
            let want = f.want.trim_end_matches('%');
            if want.chars().any(|c| c.is_ascii_digit()) {
                let (a, b) = (digits(want), digits(got));
                // the read is formatted with two decimals; compare at the
                // truth's own decimals
                let b = match (want.split_once('.'), got.split_once('.')) {
                    (None, Some((i, _))) => digits(i),
                    _ => b,
                };
                if a.len() != b.len() {
                    "a digit lost or gained".into()
                } else {
                    let diff: Vec<String> = a
                        .chars()
                        .zip(b.chars())
                        .filter(|(x, y)| x != y)
                        .map(|(x, y)| format!("{x}>{y}"))
                        .collect();
                    match diff.len() {
                        1 => format!("look-alike {}", diff[0]),
                        _ => "several digits".into(),
                    }
                }
            } else {
                "another name".into()
            }
        }
    }
}

/// One cell's scores.
#[derive(Default)]
struct Cell {
    frames: u32,
    registered: u32,
    fields: BTreeMap<&'static str, Tally>,
    tracked: Vec<f32>,
    cold: Vec<f32>,
    /// What the reader could not even be made for.
    error: Option<String>,
    /// The panel's mass text size, px.
    px: f32,
}

// ── The run ─────────────────────────────────────────────────────────────────

pub struct Args<'a> {
    pub ships: &'a [String],
    pub sizes: &'a [String],
    pub fovs: &'a [f32],
    pub frames: usize,
    pub seed: u64,
    pub names: &'a Path,
    pub p4k: Option<&'a Path>,
    pub recording: Option<&'a Path>,
    pub shots: Option<&'a Path>,
    pub truth: Option<&'a Path>,
    pub recording_truth: Option<&'a Path>,
    pub validate: bool,
    pub reader_fov: Option<f32>,
    pub set: &'a [String],
    pub grounds: &'a [String],
    pub dump: Option<&'a Path>,
    pub verbose: bool,
}

fn source(a: &Args, ship: &str) -> Source {
    Source {
        ship: ship.to_string(),
        view: ViewArgs {
            player: false,
            fov: None,
            eye_correction: None,
        },
        p4k: a.p4k.map(Path::to_path_buf),
        names: a.names.to_path_buf(),
    }
}

fn size(s: &str) -> Result<[usize; 2]> {
    let (w, h) = s
        .split_once('x')
        .ok_or_else(|| anyhow!("a size is WxH: {s}"))?;
    Ok([w.parse()?, h.parse()?])
}

pub fn run(cache: &Path, a: &Args) -> Result<()> {
    let mut finish = Finish::default();
    for kv in a.set {
        finish.set(kv)?;
    }
    eprintln!("finish: {finish:?}");
    if a.validate {
        return validate(cache, a, &finish);
    }
    let t = Instant::now();
    let crops = crops(a.recording, a.shots)?;
    eprintln!(
        "{} background crops in {:.1} s",
        crops.len(),
        t.elapsed().as_secs_f32()
    );
    let grounds: Vec<Ground> = if a.grounds.is_empty() {
        vec![
            Ground::Real,
            Ground::Real,
            Ground::Dark,
            Ground::Mid,
            Ground::BrightRock,
        ]
    } else {
        a.grounds
            .iter()
            .map(|g| match g.as_str() {
                "real" => Ok(Ground::Real),
                "dark" => Ok(Ground::Dark),
                "mid" => Ok(Ground::Mid),
                "bright" => Ok(Ground::BrightRock),
                _ => Err(anyhow!("--grounds: real, dark, mid, bright")),
            })
            .collect::<Result<_>>()?
    };
    let sizes: Vec<[usize; 2]> = a.sizes.iter().map(|s| size(s)).collect::<Result<_>>()?;
    let mut table: Vec<(String, String, String, Cell)> = Vec::new();
    // cause → (count, the text sizes it was met at, sure and wrong)
    let mut causes: BTreeMap<(String, String), (u32, Vec<f32>, u32)> = BTreeMap::new();
    let mut sure_wrong: Vec<String> = Vec::new();
    for ship in a.ships {
        let session = match Session::load(cache, &source(a, ship)) {
            Ok(s) => s,
            Err(e) => {
                println!("{ship}: {e}");
                continue;
            }
        };
        let painter = Painter {
            session: &session,
            jitter: std::cell::Cell::new(0.0),
            rng: std::cell::RefCell::new(Rng(a.seed ^ 0x5eed)),
        };
        let hud = &session.hud;
        let difficulties = painter.difficulties();
        let names: Vec<String> = session.ids.values().cloned().collect();
        for &[w, h] in &sizes {
            for &fov in a.fovs {
                let rendered = hud.rendered_fov(fov, None).unwrap_or(fov);
                let viewport = [w as f32, h as f32];
                let view = stand_in(viewport, rendered);
                let located = hud.locate(&view);
                let label = format!(
                    "{fov}{}",
                    if rendered != fov {
                        format!(">{rendered}")
                    } else {
                        String::new()
                    }
                );
                let mut cell = Cell::default();
                let Some(card) = seen_card(&located, viewport) else {
                    cell.error = Some("no scan panel placed (no seat or eye)".into());
                    table.push((ship.clone(), format!("{w}x{h}"), label, cell));
                    continue;
                };
                cell.px = located
                    .rows(Mining::Mass)
                    .find(|p| std::ptr::eq(p.card, card))
                    .and_then(|p| Some(p.element.text.as_ref()?.px? * p.scale[1]))
                    .unwrap_or(0.0);
                let rows = located
                    .rows(Mining::CompositionAmount)
                    .filter(|p| std::ptr::eq(p.card, card))
                    .count();
                let reader_view = View {
                    vertical_fov: a.reader_fov.unwrap_or(rendered),
                    ..view.clone()
                };
                let reader = match ScanReader::new(
                    hud,
                    &reader_view,
                    session.fonts(),
                    session.texts(),
                    &session.names,
                ) {
                    Ok(r) => r,
                    Err(e) => {
                        // the faces the panel names that the font movie lacks
                        let mut lacking: Vec<&str> = located
                            .iter()
                            .filter(|p| std::ptr::eq(p.card, card) && p.element.canvas == SCAN)
                            .filter_map(|p| p.element.text.as_ref()?.font.as_deref())
                            .filter(|f| session.fonts().face(f).is_none())
                            .collect();
                        lacking.sort_unstable();
                        lacking.dedup();
                        cell.error = Some(format!(
                            "no reader: {e}{}",
                            match lacking.is_empty() {
                                true => String::new(),
                                false => format!(
                                    " (faces not in the font movie: {})",
                                    lacking.join(", ")
                                ),
                            }
                        ));
                        table.push((ship.clone(), format!("{w}x{h}"), label, cell));
                        continue;
                    }
                };
                let mut rng = Rng(a.seed ^ (w as u64 * 31 + h as u64 * 7 + (fov * 100.0) as u64));
                painter.jitter.set(finish.jitter * h as f32 / 1440.0);
                let mut shots = Shots::default();
                for n in 0..a.frames {
                    let panel = Panel::random(&mut rng, &names, &difficulties, rows);
                    let k = h as f32 / 1440.0;
                    let s = rng.range(finish.scale[0], finish.scale[1]);
                    let d = [0, 1].map(|_| rng.range(-1.0, 1.0) * finish.shift * k);
                    let tilt = rng.range(-1.0, 1.0) * finish.tilt;
                    let c = [viewport[0] / 2.0, viewport[1] / 2.0];
                    let (sn, cs) = tilt.to_radians().sin_cos();
                    let pose = |on: &OnScreen| {
                        let (px, py) = (on.rect.x - c[0], on.rect.y - c[1]);
                        Pose {
                            x: c[0] + s * (cs * px - sn * py) + d[0],
                            y: c[1] + s * (sn * px + cs * py) + d[1],
                            scale: s,
                            angle: tilt,
                        }
                    };
                    let ground = grounds[n % grounds.len()];
                    let bg = background(ground, &mut rng, w, h, &crops);
                    let (mut layer, mut bars) = (Layer::new(w, h), Layer::new(w, h));
                    painter.draw(
                        &mut layer,
                        &mut bars,
                        &located,
                        card,
                        &pose,
                        &panel,
                        Scope::Hud,
                    );
                    let img = finish_frame(bg, w, h, &bars, &layer, &finish, &mut rng);
                    if let Some(dir) = a.dump {
                        std::fs::create_dir_all(dir)?;
                        img.save(dir.join(format!("{ship}-{w}x{h}-{fov}-{n:02}.png")))?;
                    }
                    let truth = panel.truth();
                    let t0 = Instant::now();
                    let (read, trace, _) = shots.shot(&reader, &img, &truth)?;
                    cell.cold.push(t0.elapsed().as_secs_f32() * 1e3);
                    cell.frames += 1;
                    cell.registered += u32::from(read.registration.is_some());
                    for f in fields(&panel, &read) {
                        let tally = cell.fields.entry(f.name).or_default();
                        let right = f.got.as_ref().is_some_and(|g| same(&f.want, &g.0));
                        let sure = f.got.as_ref().is_some_and(|g| g.1);
                        match (&f.got, right) {
                            (_, true) => tally[0] += 1,
                            (Some(_), false) => tally[1] += 1,
                            (None, _) => tally[2] += 1,
                        }
                        if right {
                            continue;
                        }
                        let why = cause(&f, &read, &trace);
                        let entry = causes.entry((f.name.to_string(), why.clone())).or_default();
                        entry.0 += 1;
                        entry.1.push(cell.px);
                        if sure {
                            tally[3] += 1;
                            entry.2 += 1;
                            let t = trace.iter().find(|t| t.field == f.name && t.row == f.row);
                            sure_wrong.push(format!(
                                "{ship} {w}x{h} FOV {label} frame {n} ({ground:?}): {}{} read {:?}, is {:?} [{why}]{}",
                                f.name,
                                f.row.map_or(String::new(), |r| format!(" row {r}")),
                                f.got.as_ref().map_or("", |g| g.0.as_str()),
                                f.want,
                                t.map_or(String::new(), |t| format!(
                                    " score {:.3} margin {:.3} by {} px {:.2}",
                                    t.score, t.margin, t.by, t.px
                                )),
                            ));
                        }
                        if a.verbose {
                            println!(
                                "  {ship} {w}x{h} {label} #{n} {ground:?}: {}{} read {:?}, is {:?}{} [{why}]",
                                f.name,
                                f.row.map_or(String::new(), |r| format!(" row {r}")),
                                f.got.as_ref().map(|g| g.0.as_str()),
                                f.want,
                                if sure { " SURE" } else { "" }
                            );
                        }
                    }
                }
                cell.tracked = shots.tracked.clone();
                eprintln!(
                    "{ship} {w}x{h} FOV {label}: {}/{} registered",
                    cell.registered, cell.frames
                );
                table.push((ship.clone(), format!("{w}x{h}"), label, cell));
            }
        }
    }
    print_table(&table);
    println!(
        "\nfields not read right, by cause (count; mass text px at 1x: median, min; sure and wrong):"
    );
    for ((field, why), (n, px, sw)) in &causes {
        let mut px = px.clone();
        px.sort_by(f32::total_cmp);
        println!(
            "  {field:<12} {why:<44} {n:>5}   px {:>5.1} {:>5.1}{}",
            px[px.len() / 2],
            px[0],
            if *sw > 0 {
                format!("   !{sw}")
            } else {
                String::new()
            }
        );
    }
    println!("\nsure and wrong: {}", sure_wrong.len());
    for l in &sure_wrong {
        println!("  {l}");
    }
    Ok(())
}

fn finish_frame(
    bg: Planes,
    w: usize,
    h: usize,
    bars: &Layer,
    text: &Layer,
    f: &Finish,
    rng: &mut Rng,
) -> RgbaImage {
    let mut text_layer = text;
    let softened;
    if f.soften > 0.0 {
        let k = h as f32 / 1440.0;
        let mut t = Layer::new(w, h);
        t.bbox = text.bbox;
        let soft = |v: &[f32]| {
            Gray {
                w,
                h,
                v: v.to_vec(),
            }
            .blur(f.soften * k)
            .v
        };
        t.a = soft(&text.a);
        t.c = [soft(&text.c[0]), soft(&text.c[1]), soft(&text.c[2])];
        softened = t;
        text_layer = &softened;
    }
    finish(bg, w, h, bars, text_layer, f, rng)
}

fn median(v: &[f32]) -> f32 {
    let mut v = v.to_vec();
    v.sort_by(f32::total_cmp);
    v.get(v.len() / 2).copied().unwrap_or(f32::NAN)
}

fn print_table(table: &[(String, String, String, Cell)]) {
    println!(
        "\nright/wrong/none per field, !n sure and wrong; registered n/N; cold and tracked read ms (median); mass text px"
    );
    print!("{:<16} {:<10} {:<9} {:>7}", "ship", "size", "FOV", "reg");
    for f in FIELDS {
        print!(" {:>13}", f);
    }
    println!(" {:>7} {:>7} {:>5}", "cold", "tracked", "px");
    for (ship, size, fov, c) in table {
        print!("{ship:<16} {size:<10} {fov:<9}");
        if let Some(e) = &c.error {
            println!(" {e}");
            continue;
        }
        print!(" {:>3}/{:<3}", c.registered, c.frames);
        for f in FIELDS {
            let t = c.fields.get(f).copied().unwrap_or_default();
            let cell = format!(
                "{}/{}/{}{}",
                t[0],
                t[1],
                t[2],
                if t[3] > 0 {
                    format!(" !{}", t[3])
                } else {
                    String::new()
                }
            );
            print!(" {cell:>13}");
        }
        println!(
            " {:>7.0} {:>7.1} {:>5.1}",
            median(&c.cold),
            median(&c.tracked),
            c.px
        );
    }
}

// ── Validation against real frames ──────────────────────────────────────────

/// The labelled scanned frames of a recording (`truth-2026-12-09.json`), as
/// `lab read`'s truth entries.
fn recording_truth(path: &Path) -> Result<Vec<(String, Value)>> {
    let v: Value = serde_json::from_slice(&std::fs::read(path)?)?;
    let visits: HashMap<&str, &Value> = v["visits"]
        .as_array()
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .filter_map(|x| Some((x["id"].as_str()?, x)))
        .collect();
    let mut out = Vec::new();
    let frames = v["frames"]
        .as_object()
        .ok_or_else(|| anyhow!("no frames"))?;
    for (name, f) in frames {
        if f["state"] != "scanned" {
            continue;
        }
        let Some(visit) = f["visit"].as_str().and_then(|id| visits.get(id)) else {
            continue;
        };
        let Some(values) = visit["values"].as_array().and_then(|vs| {
            vs.iter().find(|x| {
                x["frames"]
                    .as_array()
                    .is_some_and(|fs| fs.iter().any(|n| n == name.as_str()))
            })
        }) else {
            continue;
        };
        let rows: Vec<Value> = visit["rows"]
            .as_array()
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .map(|r| {
                json!({
                    "pct": format!("{:.2}%", r["pct"].as_f64().unwrap_or(0.0)),
                    "element": r["element"],
                    "quality": r["quality"].as_i64().map(|q| q.to_string()),
                })
            })
            .collect();
        let num = |x: &Value, d: usize| x.as_f64().map(|v| format!("{v:.d$}"));
        out.push((
            name.clone(),
            json!({
                "mode": "mining",
                "state": "scanned",
                "rock": visit["rock"],
                "mass": num(&visit["mass"], 0),
                "resist": values["resist"].as_i64().map(|r| format!("{r}%")),
                "resist_color": "white",
                "instab": num(&values["instab"], 2),
                "instab_color": if values["beam"] == true { "red" } else { "white" },
                "difficulty": visit["difficulty"],
                "composition_scu": num(&visit["volume_scu"], 2),
                "rows": rows,
            }),
        ));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

/// The frame with the scan panel's region covered by the frame beside it
/// (right, or left at the edge): what the panel is drawn again over.
fn covered(
    img: &RgbaImage,
    reg: &Registration,
    located: &[OnScreen],
    card: &Card,
    rows: usize,
) -> RgbaImage {
    let mut b = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
    // the panel's texts, its shown rows only: its box and its lists of
    // icons reach over the labels around it (`LOCK TARG AUTO`)
    for on in located.iter().filter(|p| {
        std::ptr::eq(p.card, card)
            && p.element.canvas == SCAN
            && p.element.text.is_some()
            && (p.element.repeat.is_none() || (p.row as usize) < rows)
    }) {
        let r = on.line(6.0).unwrap_or(on.rect);
        let pose = reg.place(on);
        let (u0, v0) = (r.x - on.rect.x, r.y - on.rect.y);
        for (u, v) in [
            (u0, v0),
            (u0 + r.w, v0),
            (u0, v0 + r.h),
            (u0 + r.w, v0 + r.h),
        ] {
            let (x, y) = pose.to_screen(u, v);
            b = [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)];
        }
    }
    let (w, h) = (img.width() as i64, img.height() as i64);
    let pad = 8.0;
    let [x0, y0, x1, y1] = [
        (b[0] - pad).max(0.0) as i64,
        (b[1] - pad).max(0.0) as i64,
        ((b[2] + pad) as i64).min(w),
        ((b[3] + pad) as i64).min(h),
    ];
    let span = x1 - x0 + 4;
    let dx = if x1 + span <= w { span } else { -span };
    let mut out = img.clone();
    for y in y0..y1 {
        for x in x0..x1 {
            let sx = (x + dx).clamp(0, w - 1);
            out.put_pixel(x as u32, y as u32, *img.get_pixel(sx as u32, y as u32));
        }
    }
    out
}

/// Per field kind: the real and the drawn frame's reads, side by side.
#[derive(Default)]
struct Pairs {
    real: Tally,
    synth: Tally,
    /// The weakest glyph's score and margin on both, where both traced it.
    score: Vec<[f32; 2]>,
    margin: Vec<[f32; 2]>,
}

fn validate(cache: &Path, a: &Args, f: &Finish) -> Result<()> {
    let session = Session::load(cache, &source(a, "DRAK_Golem"))?;
    let painter = Painter {
        session: &session,
        jitter: std::cell::Cell::new(f.jitter),
        rng: std::cell::RefCell::new(Rng(a.seed ^ 0x5eed)),
    };
    let hud = &session.hud;
    let mut labelled: Vec<(String, PathBuf, Value)> = Vec::new();
    if let (Some(dir), Some(truth)) = (a.shots, a.truth) {
        let t: serde_json::Map<String, Value> = serde_json::from_slice(&std::fs::read(truth)?)?;
        for path in images(dir)? {
            let name = path
                .file_name()
                .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            if let Some((k, v)) = t.iter().find(|(k, _)| name.contains(k.as_str()))
                && scored(v)
            {
                labelled.push((k.clone(), path, v.clone()));
            }
        }
    }
    if let (Some(dir), Some(truth)) = (a.recording, a.recording_truth) {
        // every fourth labelled frame: the rest are the same rocks
        for (name, v) in recording_truth(truth)?.into_iter().step_by(4) {
            labelled.push((name.clone(), dir.join(&name), v));
        }
    }
    if labelled.is_empty() {
        bail!("--validate takes --shots and --truth, or --recording and --recording-truth");
    }
    let reader = session.reader(2560, 1440)?;
    let view = session.view().view(hud, [2560.0, 1440.0])?;
    let located = hud.locate(&view);
    let card = seen_card(&located, view.viewport).ok_or_else(|| anyhow!("no scan panel"))?;
    // the reader's labels, in its order: what a fit's index names
    let keys = Labels::prepare(&located, session.fonts(), session.texts());
    let mut rng = Rng(a.seed);
    let mut pairs: BTreeMap<&'static str, Pairs> = BTreeMap::new();
    let mut regs: Vec<[f32; 4]> = Vec::new();
    let (mut n, mut lost, mut turned) = (0, 0, 0);
    let mass_at = located
        .rows(Mining::Mass)
        .find(|p| std::ptr::eq(p.card, card))
        .map(|p| [p.rect.x, p.rect.y])
        .ok_or_else(|| anyhow!("no mass"))?;
    for (key, path, t) in &labelled {
        let img = image::open(path)
            .with_context(|| path.display().to_string())?
            .to_rgba8();
        if img.width() != 2560 {
            continue;
        }
        let Some(panel) = Panel::from_truth(t) else {
            continue;
        };
        n += 1;
        let mut real_trace = Vec::new();
        let real = reader.read_traced(&frame(&img)?, None, Some(&mut real_trace));
        let Some(reg) = &real.registration else {
            lost += 1;
            continue;
        };
        // a panel turned by the head: the upright box covering it would
        // take the HUD beside it along
        if reg.local(mass_at).1.abs() > 3.0 {
            turned += 1;
            continue;
        }
        let bg_img = covered(&img, reg, &located, card, panel.rows.len());
        let (w, h) = (img.width() as usize, img.height() as usize);
        let mut bg: Planes = [vec![0.0; w * h], vec![0.0; w * h], vec![0.0; w * h]];
        for (i, px) in bg_img.pixels().enumerate() {
            for c in 0..3 {
                bg[c][i] = px[c] as f32;
            }
        }
        let (mut layer, mut bars) = (Layer::new(w, h), Layer::new(w, h));
        let pose = |on: &OnScreen| reg.place(on);
        painter.draw(
            &mut layer,
            &mut bars,
            &located,
            card,
            &pose,
            &panel,
            Scope::Panel,
        );
        let fixed = Finish {
            scale: [1.0, 1.0],
            shift: 0.0,
            tilt: 0.0,
            ..f.clone()
        };
        let synth = finish_frame(bg, w, h, &bars, &layer, &fixed, &mut rng);
        if let Some(dir) = a.dump {
            std::fs::create_dir_all(dir)?;
            synth.save(dir.join(format!("validate-{key}")).with_extension("png"))?;
        }
        let mut synth_trace = Vec::new();
        let drawn = reader.read_traced(&frame(&synth)?, None, Some(&mut synth_trace));
        if let Some(r2) = &drawn.registration {
            regs.push([
                reg.inliers() as f32,
                reg.rms(),
                r2.inliers() as f32,
                r2.rms(),
            ]);
            if a.verbose {
                // the labels one frame's map holds and the other's not
                let held = |r: &Registration| -> Vec<usize> {
                    r.fits
                        .iter()
                        .filter(|f| f.inlier)
                        .map(|f| f.label)
                        .collect()
                };
                let (x, y) = (held(reg), held(r2));
                let only = |p: &[usize], q: &[usize]| -> Vec<String> {
                    p.iter()
                        .filter(|i| !q.contains(i))
                        .map(|i| keys.key(*i).trim_start_matches('@').to_string())
                        .collect()
                };
                println!(
                    "  {key} labels held only by the real frame: {:?}; only by the drawn: {:?}",
                    only(&x, &y),
                    only(&y, &x)
                );
            }
        }
        let (fr, fs) = (fields(&panel, &real), fields(&panel, &drawn));
        for (x, y) in fr.iter().zip(&fs) {
            let p = pairs.entry(x.name).or_default();
            for (field, tally) in [(x, &mut p.real), (y, &mut p.synth)] {
                let right = field.got.as_ref().is_some_and(|g| same(&field.want, &g.0));
                let sure = field.got.as_ref().is_some_and(|g| g.1);
                match (&field.got, right) {
                    (_, true) => tally[0] += 1,
                    (Some(_), false) => tally[1] += 1,
                    (None, _) => tally[2] += 1,
                }
                tally[3] += u32::from(sure && !right);
            }
            let find = |tr: &[Trace]| {
                tr.iter()
                    .find(|t| t.field == x.name && t.row == x.row && t.text.is_some())
                    .map(|t| (t.score, t.margin))
            };
            if let (Some(r), Some(s)) = (find(&real_trace), find(&synth_trace)) {
                p.score.push([r.0, s.0]);
                p.margin.push([r.1, s.1]);
            }
            let wrong =
                |field: &Field| !field.got.as_ref().is_some_and(|g| same(&field.want, &g.0));
            if a.verbose && (wrong(x) || wrong(y)) {
                println!(
                    "  {key} {}{}: is {:?}, real {:?}, drawn {:?}",
                    x.name,
                    x.row.map_or(String::new(), |r| format!(" row {r}")),
                    x.want,
                    x.got,
                    y.got
                );
            }
        }
    }
    println!(
        "\n{n} labelled Golem frames, {lost} not registered and {turned} turned over 3° (not drawn again); registration of the real and the drawn frame: inliers {:.0} / {:.0}, rms {:.2} / {:.2} (median)",
        median(&regs.iter().map(|r| r[0]).collect::<Vec<_>>()),
        median(&regs.iter().map(|r| r[2]).collect::<Vec<_>>()),
        median(&regs.iter().map(|r| r[1]).collect::<Vec<_>>()),
        median(&regs.iter().map(|r| r[3]).collect::<Vec<_>>()),
    );
    println!(
        "{:<12} {:>16} {:>16}   {:>17} {:>17} {:>17}   {:>17}",
        "field",
        "real r/w/n !sw",
        "drawn r/w/n !sw",
        "score med r/d",
        "score p10 r/d",
        "margin med r/d",
        "margin p10 r/d"
    );
    let q = |v: &[[f32; 2]], k: usize, at: f32| {
        let mut x: Vec<f32> = v.iter().map(|p| p[k]).collect();
        x.sort_by(f32::total_cmp);
        x.get(((x.len() as f32 - 1.0) * at).round() as usize)
            .copied()
            .unwrap_or(f32::NAN)
    };
    for name in FIELDS {
        let Some(p) = pairs.get(name) else { continue };
        let t = |t: Tally| format!("{}/{}/{} !{}", t[0], t[1], t[2], t[3]);
        println!(
            "{name:<12} {:>16} {:>16}   {:>8.3}/{:<8.3} {:>8.3}/{:<8.3} {:>8.3}/{:<8.3}   {:>8.3}/{:<8.3}",
            t(p.real),
            t(p.synth),
            q(&p.score, 0, 0.5),
            q(&p.score, 1, 0.5),
            q(&p.score, 0, 0.1),
            q(&p.score, 1, 0.1),
            q(&p.margin, 0, 0.5),
            q(&p.margin, 1, 0.5),
            q(&p.margin, 0, 0.1),
            q(&p.margin, 1, 0.1),
        );
    }
    Ok(())
}
