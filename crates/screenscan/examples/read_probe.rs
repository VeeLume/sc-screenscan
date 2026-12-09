//! SCAFFOLDING, not a reader: measures the read layer's primitives
//! (`read::{image, font, glyph, words}`) on the labelled mining
//! screenshots, until the data-driven locate can place those frames.
//!
//! What stands in for the locate layer and the element spec here, and goes
//! away with them:
//! - the panel's place: the hand-labelled MASS label box of each shot
//!   (`truth.json`), registered by sliding the rendered `MASS:` label;
//! - the fields' offsets from that label: Starlume's fixed layout at
//!   2560x1440 (`mod-mining/src/hud/mod.rs`);
//! - each field's font size, stretch and bloom: fitted constants below;
//! - the names a band can show: a list file and a hardcoded difficulty
//!   list instead of the game's localisation.
//!
//! The fonts come from the user's install at run time. Nothing rendered
//! from them is written anywhere: `--out` saves crops of the screenshots
//! only.
//!
//! ```text
//! cargo run --release -p sc-screenscan --example read_probe -- \
//!   --out <scratch dir> [--only 06-05-23] [--set digit_px=19 ...]
//! ```
//! Paths default to this machine's: `--p4k`, `--shots`, `--truth`,
//! `--names` override them; so do `SCREENSCAN_P4K` and `SCREENSCAN_SHOTS`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result, anyhow};
use sc_screenscan::read::font::{Case, Font, Fonts, Look, Style};
use sc_screenscan::read::glyph::{GlyphSet, Grammar, LineRead, Params, Slot, read_line};
use sc_screenscan::read::image::{Features, Frame, Gray, InkParams, Pose};
use sc_screenscan::read::words::{Fit, Vocabulary, WordMatch};

/// A band in reference px from the MASS label's top-left:
/// (left, top, right, bottom). Starlume's layout.
type Band = (f32, f32, f32, f32);
const MASS: Band = (125.0, -4.0, 215.0, 22.0);
const RESIST: Band = (125.0, 24.0, 190.0, 50.0);
const INSTAB: Band = (125.0, 52.0, 200.0, 78.0);
const ROCK_NAME: Band = (-6.0, -32.0, 230.0, -8.0);
const DIFFICULTY: Band = (20.0, 78.0, 230.0, 100.0);
const ROW0: f32 = 193.0;
const ROW_PITCH: f32 = 22.3;
const MAX_ROWS: usize = 7;
const ROW_PCT: Band = (-8.0, -2.0, 75.0, 24.0);
const ROW_NAME: Band = (64.0, -2.0, 205.0, 24.0);
const ROW_QUAL: Band = (205.0, -2.0, 268.0, 24.0);
/// The whole panel, cut once per frame.
const PANEL: Band = (-12.0, -40.0, 270.0, 372.0);
/// Where the `MASS:` label is looked for around its labelled box.
const LABEL: Band = (-10.0, -10.0, 112.0, 28.0);
/// Where the `COMPOSITION` label is looked for.
const COMPOSITION: Band = (-14.0, 116.0, 190.0, 162.0);

/// The knobs a run can override with `--set key=value`.
#[derive(Debug, Clone)]
struct Knobs(BTreeMap<&'static str, f32>);

impl Knobs {
    fn new() -> Self {
        Self(BTreeMap::from([
            // the values' digits (mass, resistance, instability): Blender
            // Pro Bold
            ("value_px", 19.0),
            ("value_stretch", 1.0),
            // the rows' percentages; the quality is set like the values
            ("row_px", 19.0),
            ("row_stretch", 1.0),
            ("digit_blur", 0.8),
            // the ramp over the blurred coverage; lo < 0: none
            ("digit_lo", 0.1),
            ("digit_hi", 0.4),
            ("phases", 2.0),
            // row names and the difficulty
            ("name_px", 16.0),
            ("name_stretch", 1.05),
            ("name_blur", 0.8),
            ("name_lo", 0.1),
            ("name_hi", 0.4),
            ("diff_px", 15.5),
            ("diff_stretch", 1.2),
            ("diff_spacing", 0.0),
            // the ink map: against the local background
            ("ink_lo", 0.3),
            ("ink_hi", 1.0),
            ("ink_open", 21.0),
            ("shadow_gain", 60.0),
            // the rock's name: larger, unkerned
            ("rock_px", 18.0),
            ("rock_stretch", 1.05),
            // the labels: Audimat Mono
            ("label_px", 23.5),
            ("label_spacing", 1.5),
            ("label_blur", 0.8),
            // where the label's rendering sits in its band when the pose
            // is the reference layout's
            ("home_x", -2.0),
            ("home_y", -1.0),
            ("comp_x", -0.5),
            ("comp_y", 132.5),
            // 0: fit the window, 1: fit the whole band
            ("fit_band", 1.0),
            // 1: register the pose on the label before reading
            ("register", 1.0),
            // matcher
            ("bias", 0.45),
            ("min_score", 0.25),
            ("min_contrast", 0.3),
            ("step_tol", 1.5),
            // 0: ink, 1: shadow, 2: the better-scoring of the two
            ("feature", 0.0),
        ]))
    }

    fn get(&self, k: &str) -> f32 {
        *self.0.get(k).unwrap_or_else(|| panic!("no knob {k}"))
    }
}

struct Args {
    p4k: PathBuf,
    shots: PathBuf,
    truth: PathBuf,
    names: PathBuf,
    out: Option<PathBuf>,
    only: Option<String>,
    scanbin: Option<PathBuf>,
    fit: Option<String>,
    verbose: bool,
    knobs: Knobs,
}

fn args() -> Result<Args> {
    let env = |k: &str, d: &str| PathBuf::from(std::env::var(k).unwrap_or_else(|_| d.into()));
    let mut a = Args {
        p4k: env("SCREENSCAN_P4K", r"C:\Games\StarCitizen\LIVE\Data.p4k"),
        shots: env("SCREENSCAN_SHOTS", r"D:\Recordings\Gaming"),
        truth: PathBuf::new(),
        names: PathBuf::new(),
        out: None,
        only: None,
        scanbin: None,
        fit: None,
        verbose: false,
        knobs: Knobs::new(),
    };
    let mut it = std::env::args().skip(1);
    let mut truth = None;
    let mut names = None;
    while let Some(flag) = it.next() {
        let mut value = || it.next().ok_or_else(|| anyhow!("{flag} needs a value"));
        match flag.as_str() {
            "--p4k" => a.p4k = value()?.into(),
            "--shots" => a.shots = value()?.into(),
            "--truth" => truth = Some(PathBuf::from(value()?)),
            "--names" => names = Some(PathBuf::from(value()?)),
            "--out" => a.out = Some(value()?.into()),
            "--only" => a.only = Some(value()?),
            "--scanbin" => a.scanbin = Some(value()?.into()),
            "--fit" => a.fit = Some(value()?),
            "-v" => a.verbose = true,
            "--set" => {
                let kv = value()?;
                let (k, v) = kv.split_once('=').ok_or_else(|| anyhow!("--set key=value"))?;
                let slot = a
                    .knobs
                    .0
                    .iter_mut()
                    .find(|(name, _)| **name == k)
                    .ok_or_else(|| anyhow!("no knob {k}"))?;
                *slot.1 = v.parse()?;
            }
            other => return Err(anyhow!("unknown argument {other}")),
        }
    }
    a.truth = truth.unwrap_or_else(|| a.shots.join("starlume-ocr").join("truth.json"));
    a.names = names.unwrap_or_else(|| a.shots.join("starlume-ocr").join("elements.tsv"));
    Ok(a)
}

/// What the readers are built from, once per run.
struct Kit {
    values: GlyphSet,
    row_digits: GlyphSet,
    names: Vocabulary,
    rocks: Vocabulary,
    difficulty: Vocabulary,
    label: Vocabulary,
    params: Params,
    fit: Fit,
    feature: u8,
    /// The labels' renderings' top-lefts in the reference layout.
    home: (f32, f32),
    comp_home: (f32, f32),
}

const DIFFICULTIES: [&str; 6] = ["EASY", "MEDIUM", "HARD", "CHALLENGING", "EXTREME", "IMPOSSIBLE"];
const INERT: &str = "INERT MATERIALS";

fn kit(fonts: &Fonts, names: &[String], k: &Knobs, scanbin: Option<&Path>) -> Result<Kit> {
    let face = |name: &str| fonts.face(name).ok_or_else(|| anyhow!("no face {name}"));
    let bold = face("Blender Pro Bold")?;
    let look = |what: &str| Look {
        blur: k.get(&format!("{what}_blur")),
        ramp: (k.get(&format!("{what}_lo")) >= 0.0)
            .then(|| (k.get(&format!("{what}_lo")), k.get(&format!("{what}_hi")))),
    };
    let digits = |what: &str| -> Result<GlyphSet> {
        let style = Style {
            stretch: k.get(&format!("{what}_stretch")),
            ..Style::new(k.get(&format!("{what}_px")))
        };
        Ok(match scanbin {
            Some(path) => scanbin_set(path)?,
            None => GlyphSet::render(
                bold,
                "0123456789.%",
                &style,
                &look("digit"),
                k.get("phases") as usize,
            ),
        })
    };
    // names are set uppercase and unkerned, at a few sizes around the
    // fitted one (the pose's scale is only so good)
    let around = |what: &str| {
        [1.0, 0.97, 1.03].map(|s| Style {
            case: Case::Upper,
            kerning: false,
            stretch: k.get(&format!("{what}_stretch")),
            spacing: if what == "diff" { k.get("diff_spacing") } else { 0.0 },
            ..Style::new(k.get(&format!("{what}_px")) * s)
        })
    };
    let blur = &look("name");
    let phases = k.get("phases") as usize;
    let row_words: Vec<&str> = names.iter().map(String::as_str).chain([INERT]).collect();
    // of the two faces of that name, the one not flagged bold draws the
    // labels (fitted: `--fit label`)
    let mono = fonts
        .faces("Audimat Mono")
        .find(|f| !f.bold())
        .ok_or_else(|| anyhow!("no face Audimat Mono"))?;
    let label_style = Style {
        spacing: k.get("label_spacing"),
        kerning: false,
        ..Style::new(k.get("label_px"))
    };
    Ok(Kit {
        values: digits("value")?,
        row_digits: digits("row")?,
        names: Vocabulary::render(bold, &around("name"), blur, phases, row_words),
        rocks: Vocabulary::render(bold, &around("rock"), blur, phases, names),
        difficulty: Vocabulary::render(bold, &around("diff"), blur, phases, DIFFICULTIES),
        label: Vocabulary::render(
            mono,
            &[label_style],
            &Look::blurred(k.get("label_blur")),
            1,
            ["MASS:", "COMPOSITION"],
        ),
        params: Params {
            bias: k.get("bias"),
            min_score: k.get("min_score"),
            min_contrast: k.get("min_contrast"),
            step_tol: k.get("step_tol"),
            ..Params::default()
        },
        fit: if k.get("fit_band") > 0.5 { Fit::Band } else { Fit::Window },
        feature: k.get("feature") as u8,
        home: (k.get("home_x"), k.get("home_y")),
        comp_home: (k.get("comp_x"), k.get("comp_y")),
    })
}

/// Starlume's learned mean glyph templates (`scan.bin`, kind 2), for the
/// comparison with rendered ones: each cut to its ink and a pixel around,
/// chained by ink (advance = the cell's width; run with a wider
/// `step_tol`).
fn scanbin_set(path: &Path) -> Result<GlyphSet> {
    let bin = std::fs::read(path).with_context(|| path.display().to_string())?;
    let magic = b"SLHUD1";
    if !bin.starts_with(magic) {
        return Err(anyhow!("not a scan.bin"));
    }
    let mut out = Vec::new();
    let mut i = magic.len();
    while i + 7 <= bin.len() {
        let (kind, key) = (bin[i], bin[i + 1]);
        let w = u16::from_le_bytes([bin[i + 3], bin[i + 4]]) as usize;
        let h = u16::from_le_bytes([bin[i + 5], bin[i + 6]]) as usize;
        let px = &bin[i + 7..i + 7 + w * h];
        i += 7 + w * h;
        if kind != 2 {
            continue;
        }
        let g = Gray {
            w,
            h,
            v: px.iter().map(|&p| p as f32 / 255.0).collect(),
        };
        let mut cols = (0..w).filter(|&x| (0..h).any(|y| g.get(x, y) > 0.5));
        let Some(il) = cols.next() else { continue };
        let ir = cols.next_back().unwrap_or(il);
        let x0 = il.saturating_sub(1);
        let cell = g.crop(x0, 0, (ir + 2).min(w) - x0, h);
        let adv = cell.w as f32;
        out.push((key as char, cell, adv));
    }
    Ok(GlyphSet::from_images(out))
}

/// A band of the panel's feature maps (cut at whole reference px).
fn band(f: &Gray, b: Band) -> Gray {
    let (x, y) = ((b.0 - PANEL.0).round(), (b.1 - PANEL.1).round());
    f.crop(
        x.max(0.0) as usize,
        y.max(0.0) as usize,
        (b.2 - b.0) as usize,
        (b.3 - b.1) as usize,
    )
}

fn shift(b: Band, dy: f32) -> Band {
    (b.0, b.1 + dy, b.2, b.3 + dy)
}

/// The first composition row's text top (reference px from the MASS
/// label), from the ink's row profile under the bar. Starlume's.
fn first_row(ink: &Gray) -> Option<f32> {
    let p = band(ink, (-8.0, 180.0, 75.0, 215.0));
    let thr = (0.08 * p.w as f32).max(2.0);
    let mut start = None;
    for y in 0..=p.h {
        let sum: f32 = if y < p.h {
            p.v[y * p.w..(y + 1) * p.w].iter().sum()
        } else {
            0.0
        };
        match (sum > thr, start) {
            (true, None) => start = Some(y),
            (false, Some(s0)) => {
                if y - s0 >= 7 {
                    let top = 180.0 + s0 as f32;
                    return (top < 205.0).then_some(top);
                }
                start = None;
            }
            _ => {}
        }
    }
    None
}

/// One frame's reads, as text; `None`: not read.
#[derive(Debug, Default, Clone)]
struct Reads {
    rock: Option<String>,
    mass: Option<String>,
    resist: Option<String>,
    instab: Option<String>,
    difficulty: Option<String>,
    /// (percent, name, quality)
    rows: Vec<(Option<String>, Option<String>, Option<String>)>,
    /// Per field read: its label, the weakest glyph's or the word's score,
    /// and the margin.
    detail: Vec<(String, String, f32, f32)>,
}

struct Reader<'a> {
    kit: &'a Kit,
    f: &'a Features,
    detail: Vec<(String, String, f32, f32)>,
}

impl Reader<'_> {
    fn number(&mut self, what: &str, b: Band, g: &Grammar) -> Option<String> {
        let set = if what.ends_with("pct") {
            &self.kit.row_digits
        } else {
            &self.kit.values
        };
        let on = |f: &Gray| read_line(&band(f, b), set, g, &self.kit.params);
        let total = |r: &LineRead| r.glyphs.iter().map(|g| g.score).sum::<f32>();
        let read = match self.kit.feature {
            0 => on(&self.f.ink),
            1 => on(&self.f.shadow),
            _ => match (on(&self.f.ink), on(&self.f.shadow)) {
                (Some(a), Some(b)) => Some(if total(&b) > total(&a) { b } else { a }),
                (a, b) => a.or(b),
            },
        }?;
        self.detail
            .push((what.into(), read.text.clone(), read.score(), read.margin()));
        Some(read.text)
    }

    fn word(&mut self, what: &str, b: Band, v: &Vocabulary, min: f32) -> Option<String> {
        let on = |f: &Gray| v.best(&band(f, b), self.kit.fit);
        let pick = |a: Option<WordMatch>, b: Option<WordMatch>| match (a, b) {
            (Some(a), Some(b)) => Some(if b.score > a.score { b } else { a }),
            (a, b) => a.or(b),
        };
        let m = match self.kit.feature {
            0 => on(&self.f.ink),
            1 => on(&self.f.shadow),
            _ => pick(on(&self.f.ink), on(&self.f.shadow)),
        }?;
        let text = v.text(m.index).to_uppercase();
        self.detail
            .push((what.into(), text.clone(), m.score, m.runner_up.map_or(1.0, |r| r.1)));
        (m.score >= min).then_some(text)
    }
}

fn read(kit: &Kit, f: &Features) -> Reads {
    const D: &str = "0123456789";
    let mut r = Reader {
        kit,
        f,
        detail: Vec::new(),
    };
    let int = |max| Grammar::new(vec![Slot::new(D, 1, max)]);
    let mut out = Reads {
        mass: r.number("mass", MASS, &int(6)),
        resist: r.number("resist", RESIST, &Grammar::number((1, 3), 0, Some('%'))),
        instab: r.number("instab", INSTAB, &Grammar::number((1, 3), 2, None)),
        difficulty: r.word("difficulty", DIFFICULTY, &kit.difficulty, 0.35),
        rock: r.word("rock", ROCK_NAME, &kit.rocks, 0.35),
        ..Reads::default()
    };
    let row0 = first_row(&f.ink).unwrap_or(ROW0);
    let mut total = 0.0;
    for i in 0..MAX_ROWS {
        let dy = row0 - 6.0 + i as f32 * ROW_PITCH;
        let pct = r.number(
            &format!("row{i} pct"),
            shift(ROW_PCT, dy),
            &Grammar::number((1, 3), 2, Some('%')),
        );
        let name = r.word(&format!("row{i} name"), shift(ROW_NAME, dy), &kit.names, 0.5);
        // a row has a percentage and a name; what follows the list has
        // neither (one of them may be covered by a world marker)
        if pct.is_none() && name.is_none() {
            break;
        }
        let quality = r.number(&format!("row{i} quality"), shift(ROW_QUAL, dy), &int(4));
        if let Some(pct) = &pct {
            total += pct.trim_end_matches('%').parse::<f32>().unwrap_or(0.0);
        }
        let inert = name.as_deref() == Some(INERT);
        let had_ore = !out.rows.is_empty();
        out.rows.push((pct, name, quality));
        if (inert && had_ore) || total >= 101.0 {
            break;
        }
    }
    out.detail = r.detail;
    out
}

/// Where `text`'s rendering is in `b` of the pose's grid: its match and
/// its top-left in reference px.
fn anchor(
    frame: &Frame,
    v: &Vocabulary,
    text: usize,
    pose: &Pose,
    b: Band,
    ink: &InkParams,
) -> Option<(f32, f32, f32)> {
    let f = Features::of(&frame.patch(pose, [b.0, b.1, b.2 - b.0, b.3 - b.1]), ink);
    let m = v.best_of(&f.ink, Fit::Window, |i| i == text)?;
    Some((m.score, b.0 + m.x as f32, b.1 + m.y as f32))
}

/// The pose that puts the `MASS:` and `COMPOSITION` labels where the
/// reference layout has them: the first slid over its neighbourhood at a
/// few scales and tilts, then the two labels' distance and bearing set the
/// scale and the tilt (130 px apart: a pixel is 0.4°). Stands in for the
/// locate layer's placement. Returns the pose and the labels' matches.
fn register(frame: &Frame, kit: &Kit, pose: Pose, ink: &InkParams) -> (Pose, f32, f32) {
    let mut best = (pose, f32::MIN);
    for angle in [-16.0, -12.0, -8.0, -4.0, 0.0, 4.0, 8.0, 12.0, 16.0] {
        for scale in [0.94, 0.97, 1.0, 1.03, 1.06] {
            let p = Pose {
                angle,
                scale: pose.scale * scale,
                ..pose
            };
            if let Some((score, ..)) = anchor(frame, &kit.label, 0, &p, LABEL, ink)
                && score > best.1
            {
                best = (p, score);
            }
        }
    }
    let mut p = best.0;
    let (mut label_score, mut comp_score) = (best.1, 0.0);
    let (hl, hc) = (kit.home, kit.comp_home);
    for _ in 0..3 {
        let Some((ls, lu, lv)) = anchor(frame, &kit.label, 0, &p, LABEL, ink) else {
            break;
        };
        label_score = ls;
        let at_label = p.to_screen(lu, lv);
        let two = anchor(frame, &kit.label, 1, &p, COMPOSITION, ink).filter(|c| c.0 >= 0.45);
        if let Some((cs, cu, cv)) = two {
            comp_score = cs;
            let at_comp = p.to_screen(cu, cv);
            let seen = (at_comp.0 - at_label.0, at_comp.1 - at_label.1);
            let home = (hc.0 - hl.0, hc.1 - hl.1);
            p.scale = seen.0.hypot(seen.1) / home.0.hypot(home.1);
            p.angle = (seen.1.atan2(seen.0) - home.1.atan2(home.0)).to_degrees();
        }
        // the origin that puts the label's home where the label is
        let off = Pose { x: 0.0, y: 0.0, ..p }.to_screen(hl.0, hl.1);
        p.x = at_label.0 - off.0;
        p.y = at_label.1 - off.1;
        if two.is_none() {
            break;
        }
    }
    (p, label_score, comp_score)
}

/// The patch as a PNG, four times its size (a screenshot's pixels only).
fn save(dir: &Path, name: &str, g: &Gray, to_255: f32) -> Result<()> {
    let mut img = image::GrayImage::new(g.w as u32 * 4, g.h as u32 * 4);
    for (x, y, p) in img.enumerate_pixels_mut() {
        p.0 = [(g.get(x as usize / 4, y as usize / 4) * to_255).clamp(0.0, 255.0) as u8];
    }
    std::fs::create_dir_all(dir)?;
    img.save(dir.join(name))?;
    Ok(())
}

/// `--fit <what>`: which size, stretch, spacing and bloom draw a field's
/// known text most like the shots show it. Each labelled string is
/// rendered alone and slid over its band on the shots labelled at scale 1;
/// the mean best match per rendering is printed, best first.
fn fit(a: &Args, fonts: &Fonts, what: &str) -> Result<()> {
    let truth: serde_json::Value = serde_json::from_slice(&std::fs::read(&a.truth)?)?;
    let ink = InkParams {
        lo: a.knobs.get("ink_lo"),
        hi: a.knobs.get("ink_hi"),
        open: a.knobs.get("ink_open") as usize,
        gain: a.knobs.get("shadow_gain"),
        ..InkParams::default()
    };
    // (ink band, the text it shows)
    let mut samples: Vec<(Gray, String)> = Vec::new();
    for (key, v) in truth.as_object().ok_or_else(|| anyhow!("truth.json"))? {
        if v["mode"] != "mining" || v["state"] != "scanned" {
            continue;
        }
        let bx: Vec<f32> = v["mass_label_box"]
            .as_array()
            .map(|b| b.iter().filter_map(|n| n.as_f64().map(|n| n as f32)).collect())
            .unwrap_or_default();
        let clean = v["conditions"].as_array().is_some_and(|c| {
            c.iter().all(|c| matches!(c.as_str(), Some("snow" | "rock ground" | "asteroid field" | "dark background")))
        });
        if bx.len() != 4 || bx[2] - bx[0] != 70.0 || !clean {
            continue;
        }
        let Some(shot) = shot_of(&a.shots, key)? else { continue };
        let img = image::open(&shot)?.to_rgba8();
        let (w, h) = (img.width() as usize, img.height() as usize);
        let frame = Frame::rgba(img.as_raw(), w, h).ok_or_else(|| anyhow!("bad frame"))?;
        let pose = Pose::at(bx[0], bx[1]);
        let rect = [PANEL.0, PANEL.1, PANEL.2 - PANEL.0, PANEL.3 - PANEL.1];
        let f = Features::of(&frame.patch(&pose, rect), &ink);
        let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
        let row0 = first_row(&f.ink).unwrap_or(ROW0);
        let rows = v["rows"].as_array().cloned().unwrap_or_default();
        match what {
            "values" => {
                samples.push((band(&f.ink, MASS), s("mass")));
                samples.push((band(&f.ink, INSTAB), s("instab")));
            }
            "pct" | "quality" => {
                for (i, row) in rows.iter().enumerate() {
                    let dy = row0 - 6.0 + i as f32 * ROW_PITCH;
                    let t = |k: &str| row[k].as_str().unwrap_or_default().to_string();
                    if what == "pct" {
                        samples.push((band(&f.ink, shift(ROW_PCT, dy)), t("pct")));
                    } else if t("quality").len() > 1 {
                        samples.push((band(&f.ink, shift(ROW_QUAL, dy)), t("quality")));
                    }
                }
            }
            "names" => {
                for (i, row) in rows.iter().enumerate() {
                    let dy = row0 - 6.0 + i as f32 * ROW_PITCH;
                    let name = row["element"].as_str().unwrap_or_default().to_string();
                    samples.push((band(&f.ink, shift(ROW_NAME, dy)), name));
                }
            }
            "rock" => samples.push((band(&f.ink, ROCK_NAME), s("rock"))),
            "difficulty" => samples.push((band(&f.ink, DIFFICULTY), s("difficulty"))),
            "label" => samples.push((band(&f.ink, LABEL), "MASS:".into())),
            "composition" => samples.push((band(&f.ink, COMPOSITION), "COMPOSITION".into())),
            other => return Err(anyhow!("--fit {other}: digits, names, rock, difficulty or label")),
        }
    }
    let faces: Vec<&Font> = if what == "label" || what == "composition" {
        fonts.faces("Audimat Mono").collect()
    } else {
        fonts.faces("Blender Pro Bold").collect()
    };
    let grid = |lo: f32, hi: f32, step: f32| {
        let n = ((hi - lo) / step).round() as usize;
        (0..=n).map(move |i| lo + i as f32 * step)
    };
    let (pxs, stretches, spacings): (Vec<f32>, Vec<f32>, Vec<f32>) = match what {
        "label" => (grid(18.0, 24.0, 0.5).collect(), grid(0.9, 1.3, 0.05).collect(), grid(0.0, 3.0, 0.5).collect()),
        "composition" => (grid(23.0, 30.0, 0.5).collect(), grid(0.95, 1.1, 0.05).collect(), grid(0.0, 3.0, 0.5).collect()),
        "difficulty" => (grid(13.5, 17.0, 0.5).collect(), grid(1.0, 1.4, 0.05).collect(), grid(0.0, 2.0, 0.5).collect()),
        _ => (grid(15.5, 21.0, 0.5).collect(), grid(0.9, 1.2, 0.05).collect(), vec![0.0, 0.5, 1.0]),
    };
    let mut rows = Vec::new();
    for (fi, face) in faces.iter().enumerate() {
        for &px in &pxs {
            for &stretch in &stretches {
                for &spacing in &spacings {
                    for blur in [0.5, 0.8, 1.1] {
                        for ramp in [Some((0.1, 0.4))] {
                            let kerning = false;
                            let st = Style { px, stretch, spacing, kerning, case: Case::Upper };
                            let look = Look { blur, ramp };
                            let mut sum = 0.0;
                            for (b, text) in &samples {
                                let v = Vocabulary::render(face, &[st], &look, 2, [text]);
                                sum += v.best(b, Fit::Window).map_or(0.0, |m| m.score);
                            }
                            rows.push((sum / samples.len().max(1) as f32, fi, face.bold(), px, stretch, spacing, look, kerning));
                        }
                    }
                }
            }
        }
    }
    rows.sort_by(|a, b| b.0.total_cmp(&a.0));
    println!("{} samples", samples.len());
    for (m, fi, bold, px, stretch, spacing, look, kerning) in rows.iter().take(15) {
        println!("{m:.3}  {} #{fi} bold {bold} px {px} stretch {stretch:.2} spacing {spacing} {look:?} kerning {kerning}", faces[*fi].name());
    }
    Ok(())
}

/// The screenshot whose file name holds `key`.
fn shot_of(shots: &Path, key: &str) -> Result<Option<PathBuf>> {
    Ok(std::fs::read_dir(shots)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .find(|p| {
            p.extension().is_some_and(|e| e == "png")
                && p.file_name().is_some_and(|n| n.to_string_lossy().contains(key))
        }))
}

#[derive(Default)]
struct Tally {
    /// field → (right, of)
    fields: BTreeMap<&'static str, (u32, u32)>,
}

impl Tally {
    fn add(&mut self, field: &'static str, read: Option<&str>, truth: &str) -> bool {
        let ok = read == Some(truth);
        let e = self.fields.entry(field).or_default();
        e.0 += ok as u32;
        e.1 += 1;
        ok
    }
}

fn main() -> Result<()> {
    let a = args()?;
    let truth: serde_json::Value = serde_json::from_slice(
        &std::fs::read(&a.truth).with_context(|| a.truth.display().to_string())?,
    )?;
    let names: Vec<String> = std::fs::read_to_string(&a.names)
        .with_context(|| a.names.display().to_string())?
        .lines()
        .filter_map(|l| l.split('\t').nth(1).map(|n| n.trim().to_string()))
        .filter(|n| !n.is_empty())
        .collect();
    let t = Instant::now();
    let fonts = Fonts::load_from(&a.p4k)?;
    let fonts_ms = t.elapsed().as_secs_f32() * 1e3;
    if let Some(what) = &a.fit {
        return fit(&a, &fonts, what);
    }
    let t = Instant::now();
    let kit = kit(&fonts, &names, &a.knobs, a.scanbin.as_deref())?;
    eprintln!(
        "fonts {fonts_ms:.0} ms, templates {:.0} ms, {} names",
        t.elapsed().as_secs_f32() * 1e3,
        names.len()
    );
    let ink = InkParams {
        lo: a.knobs.get("ink_lo"),
        hi: a.knobs.get("ink_hi"),
        open: a.knobs.get("ink_open") as usize,
        gain: a.knobs.get("shadow_gain"),
        ..InkParams::default()
    };
    let mut tally = Tally::default();
    let (mut frames, mut read_ms, mut register_ms) = (0u32, 0.0f32, 0.0f32);
    let mut whole = 0u32;
    let entries = truth.as_object().ok_or_else(|| anyhow!("truth.json: not an object"))?;
    for (key, v) in entries {
        if v["mode"] != "mining" || v["state"] != "scanned" {
            continue;
        }
        if a.only.as_ref().is_some_and(|o| !key.contains(o.as_str())) {
            continue;
        }
        let Some(bx) = v["mass_label_box"].as_array() else {
            eprintln!("{key}: no MASS label box");
            continue;
        };
        let bx: Vec<f32> = bx.iter().filter_map(|n| n.as_f64().map(|n| n as f32)).collect();
        let shot = shot_of(&a.shots, key)?.ok_or_else(|| anyhow!("{key}: no screenshot"))?;
        let img = image::open(&shot)?.to_rgba8();
        let (w, h) = (img.width() as usize, img.height() as usize);
        let frame = Frame::rgba(img.as_raw(), w, h).ok_or_else(|| anyhow!("{key}: bad frame"))?;
        // the labelled box is the label's 70x18 reference box on screen
        let mut pose = Pose {
            x: bx[0],
            y: bx[1],
            scale: (bx[2] - bx[0]) / 70.0,
            angle: 0.0,
        };
        let (mut label_score, mut comp_score) = (0.0, 0.0);
        let t = Instant::now();
        if a.knobs.get("register") > 0.5 {
            (pose, label_score, comp_score) = register(&frame, &kit, pose, &ink);
        } else if a.verbose {
            // where the labels are in the labelled pose: the homes
            for (i, b) in [(0, LABEL), (1, COMPOSITION)] {
                if let Some((s, u, v)) = anchor(&frame, &kit.label, i, &pose, b, &ink) {
                    println!("  anchor {i}: {s:.2} at ({u:.0}, {v:.0})");
                }
            }
        }
        register_ms += t.elapsed().as_secs_f32() * 1e3;
        let t = Instant::now();
        let rect = [PANEL.0, PANEL.1, PANEL.2 - PANEL.0, PANEL.3 - PANEL.1];
        let value = frame.patch(&pose, rect);
        let f = Features::of(&value, &ink);
        let r = read(&kit, &f);
        read_ms += t.elapsed().as_secs_f32() * 1e3;
        frames += 1;

        let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
        let mut wrong: Vec<String> = Vec::new();
        let mut check = |field: &'static str, read: Option<&str>, truth: &str, what: String| {
            if !tally.add(field, read, truth) {
                wrong.push(format!("{what}: read {read:?}, is {truth:?}"));
            }
        };
        check("rock", r.rock.as_deref(), &s("rock"), "rock".into());
        check("mass", r.mass.as_deref(), &s("mass"), "mass".into());
        check("resistance", r.resist.as_deref(), &s("resist"), "resist".into());
        check("instability", r.instab.as_deref(), &s("instab"), "instab".into());
        check("difficulty", r.difficulty.as_deref(), &s("difficulty"), "difficulty".into());
        let rows = v["rows"].as_array().cloned().unwrap_or_default();
        for (i, row) in rows.iter().enumerate() {
            let t = |k: &str| row[k].as_str().unwrap_or_default().to_string();
            let got = r.rows.get(i).cloned().unwrap_or_default();
            check("row percent", got.0.as_deref(), &t("pct"), format!("row{i} pct"));
            check("row name", got.1.as_deref(), &t("element"), format!("row{i} name"));
            check("quality", got.2.as_deref(), &t("quality"), format!("row{i} quality"));
        }
        if r.rows.len() > rows.len() {
            wrong.push(format!("{} rows read, {} shown", r.rows.len(), rows.len()));
        }
        whole += wrong.is_empty() as u32;
        if !wrong.is_empty() || a.verbose {
            println!(
                "{key}  pose ({:.1}, {:.1}) [{:+.1}, {:+.1}] x{:.3} {:+.1}°  labels {label_score:.2} {comp_score:.2}  {:?}",
                pose.x,
                pose.y,
                pose.x - bx[0],
                pose.y - bx[1],
                pose.scale,
                pose.angle,
                v["conditions"].as_array().map(|c| c
                    .iter()
                    .filter_map(|s| s.as_str())
                    .collect::<Vec<_>>()
                    .join(", "))
                .unwrap_or_default()
            );
            for line in &wrong {
                println!("    {line}");
            }
            if a.verbose {
                for (what, text, score, margin) in &r.detail {
                    println!("      {what:<14} {text:<18} score {score:.2} margin {margin:.2}");
                }
            }
        }
        if let Some(dir) = &a.out
            && (!wrong.is_empty() || a.only.is_some())
        {
            save(dir, &format!("{key}-value.png"), &value, 1.0)?;
            save(dir, &format!("{key}-ink.png"), &f.ink, 255.0)?;
            save(dir, &format!("{key}-shadow.png"), &f.shadow, 255.0)?;
        }
    }
    println!("\n{frames} frames, {whole} read whole");
    for (field, (ok, of)) in &tally.fields {
        println!("  {field:<12} {ok:>3}/{of:<3} {:.0} %", 100.0 * *ok as f32 / (*of).max(1) as f32);
    }
    let n = frames.max(1) as f32;
    println!(
        "  read {:.1} ms/frame (patch, features, every field); registering the pose {:.1} ms/frame",
        read_ms / n,
        register_ms / n
    );
    Ok(())
}
