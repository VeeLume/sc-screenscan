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
//! - the policy that joins the primitives: a number is read on the ink
//!   map under its field's grammars (pinned where the layout sets it),
//!   then decided again on a clear view of its colour channels when there
//!   is one (`clear_view`, `second_look`); the difficulty is read against
//!   its bar on the dimmest channel; what counts as a sure read
//!   (`sure_*`). All of it belongs to the element spec's reader.
//!
//! `--recording <dir>` measures a Starlume recording instead (its
//! `reads.jsonl` gives the pose and what stands in for truth; `*` marks
//! the fields whose truth is another reader's unchecked text), `--sample`
//! and `--part from:to` pick the frames, `--tsv` writes every read with
//! its score and margin.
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
use sc_screenscan::read::glyph::{GlyphSet, Grammar, Line, Params, second_look};
use sc_screenscan::read::image::{Channel, ClearParams, Features, Frame, Gray, InkParams, Pose, clear_view};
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
            // 1: a line's digits are decided again on its clear view (the
            // colour channels that don't clip), where it has one; drawn
            // as `--looks`, or as below
            ("clear", 1.0),
            ("clear_blur", 0.55),
            ("clear_lo", 0.15),
            ("clear_clipped", 0.1),
            ("clear_contrast", 20.0),
            ("clear_filled", 0.25),
            // unclipped channels a view needs: the rows' orange text is
            // read from one; the values' near-white text only from two,
            // whose difference drops the rock behind it
            ("clear_channels", 1.0),
            ("clear_channels_value", 2.0),
            // a clear read counts when its weakest glyph scores this
            ("clear_floor", 0.6),
            // the second look's phases per axis
            ("phases2", 3.0),
            // where the numbers are pinned in their bands (first pen, or
            // the last advance's end), and how loosely; 0: nowhere
            ("value_x", 8.0),
            ("pct_x", 8.5),
            ("quality_x1", 42.0),
            ("pin_tol", 4.0),
            ("reach", 0.75),
            // row names and the difficulty
            ("name_px", 16.0),
            ("name_stretch", 1.05),
            ("name_blur", 0.8),
            ("name_lo", 0.1),
            ("name_hi", 0.4),
            ("diff_px", 15.5),
            ("diff_stretch", 1.2),
            ("diff_spacing", 0.0),
            // the difficulty's ink is taken against an opening this wide
            // (wider than a stroke, lower than its bar); 0: the panel's
            ("diff_open", 11.0),
            ("diff_dim", 1.0),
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
            // a read at least this good in score and margin counts as
            // sure: digits, words
            ("sure_ds", 0.75),
            ("sure_dm", 0.25),
            ("sure_ws", 0.6),
            ("sure_wm", 0.08),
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
    /// The looks digits are rendered in: `blur:lo:hi` each (lo < 0: no
    /// ramp), comma-separated; and the sizes, as factors of the fitted px.
    looks: Vec<Look>,
    sizes: Vec<f32>,
    /// A Starlume mining recording to read instead of the labelled shots,
    /// and how many of its frames.
    recording: Option<PathBuf>,
    sample: usize,
    /// The part of the recording sampled, as fractions of its length:
    /// one part to look at failures in, the rest held out.
    part: (f32, f32),
    /// Every read with its score and margin, tab-separated.
    tsv: Option<PathBuf>,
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
        looks: Vec::new(),
        sizes: vec![1.0],
        recording: None,
        sample: 300,
        part: (0.0, 1.0),
        tsv: None,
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
            "--recording" => a.recording = Some(value()?.into()),
            "--sample" => a.sample = value()?.parse()?,
            "--part" => {
                let v = value()?;
                let (lo, hi) = v.split_once(':').ok_or_else(|| anyhow!("--part from:to"))?;
                a.part = (lo.parse()?, hi.parse()?);
            }
            "--tsv" => a.tsv = Some(value()?.into()),
            "--looks" => {
                for l in value()?.split(',') {
                    let n: Vec<f32> = l.split(':').map(str::parse).collect::<Result<_, _>>()?;
                    let [blur, lo, hi] = n[..] else {
                        return Err(anyhow!("--looks blur:lo:hi,..."));
                    };
                    a.looks.push(Look { blur, ramp: (lo >= 0.0).then_some((lo, hi)) });
                }
            }
            "--sizes" => a.sizes = value()?.split(',').map(str::parse).collect::<Result<_, _>>()?,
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
    /// The digits as the ink shows them, then as a clear view shows them
    /// (a set per look and size, at the second look's finer phases).
    values: [Vec<GlyphSet>; 2],
    row_digits: [Vec<GlyphSet>; 2],
    clear: ClearParams,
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

fn kit(fonts: &Fonts, names: &[String], a: &Args) -> Result<Kit> {
    let (k, scanbin) = (&a.knobs, a.scanbin.as_deref());
    let face = |name: &str| fonts.face(name).ok_or_else(|| anyhow!("no face {name}"));
    let bold = face("Blender Pro Bold")?;
    let look = |what: &str| Look {
        blur: k.get(&format!("{what}_blur")),
        ramp: (k.get(&format!("{what}_lo")) >= 0.0)
            .then(|| (k.get(&format!("{what}_lo")), k.get(&format!("{what}_hi")))),
    };
    let digits = |what: &str, looks: &[Look], sizes: &[f32], phases: &str| -> Vec<GlyphSet> {
        let mut sets = Vec::new();
        for look in looks {
            for size in sizes {
                let style = Style {
                    stretch: k.get(&format!("{what}_stretch")),
                    ..Style::new(k.get(&format!("{what}_px")) * size)
                };
                sets.push(GlyphSet::render(bold, "0123456789.%", &style, look, k.get(phases) as usize));
            }
        }
        sets
    };
    let clear_looks = if a.looks.is_empty() {
        vec![Look::blurred(k.get("clear_blur"))]
    } else {
        a.looks.clone()
    };
    let all = |what: &str| -> Result<[Vec<GlyphSet>; 2]> {
        Ok([
            match scanbin {
                Some(path) => vec![scanbin_set(path)?],
                None => digits(what, &[look("digit")], &[1.0], "phases"),
            },
            digits(what, &clear_looks, &a.sizes, "phases2"),
        ])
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
        values: all("value")?,
        row_digits: all("row")?,
        clear: ClearParams {
            lo: k.get("clear_lo"),
            clipped: k.get("clear_clipped"),
            contrast: k.get("clear_contrast"),
            filled: k.get("clear_filled"),
            channels: k.get("clear_channels") as usize,
            open: k.get("ink_open") as usize,
            ..ClearParams::default()
        },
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
            reach: k.get("reach"),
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

/// The panel's red, green and blue, for the lines' clear views.
fn colours(frame: &Frame, pose: &Pose, k: &Knobs) -> Option<[Gray; 3]> {
    let rect = [PANEL.0, PANEL.1, PANEL.2 - PANEL.0, PANEL.3 - PANEL.1];
    (k.get("clear") > 0.5)
        .then(|| [Channel::Red, Channel::Green, Channel::Blue].map(|c| frame.patch_of(pose, rect, c)))
}

/// One field's read: its text (`None`: not read), the weakest glyph's or
/// the word's score, and the margin over the runner-up.
#[derive(Debug, Default, Clone)]
struct Got {
    text: Option<String>,
    score: f32,
    margin: f32,
    /// What decided it: `1` the first read, `c` a second look at the
    /// clear view.
    by: char,
    /// The columns of its band a number's pens span.
    span: (f32, f32),
}

/// One frame's reads.
#[derive(Debug, Default, Clone)]
struct Reads {
    rock: Got,
    mass: Got,
    resist: Got,
    instab: Got,
    difficulty: Got,
    /// (percent, name, quality)
    rows: Vec<[Got; 3]>,
    views: Vec<Gray>,
    ms: [f32; 4],
}

struct Reader<'a> {
    kit: &'a Kit,
    /// The panel's brightest channel and how its ink is cut.
    value: &'a Gray,
    ink: InkParams,
    f: &'a Features,
    colours: Option<&'a [Gray; 3]>,
    knobs: &'a Knobs,
    /// The lines' clear views, for `--out`.
    views: Vec<Gray>,
    /// ms spent: first reads, clear views, second looks, words.
    ms: [f32; 4],
}

impl Reader<'_> {
    fn number(&mut self, what: &str, b: Band, g: &[Grammar]) -> Got {
        let sets = if what == "pct" { &self.kit.row_digits } else { &self.kit.values };
        let p = &self.kit.params;
        let map = if self.kit.feature == 1 { &self.f.shadow } else { &self.f.ink };
        let ink = band(map, b);
        let chars = g.iter().map(Grammar::chars).collect::<String>();
        let t = Instant::now();
        let first = sets[0]
            .iter()
            .filter_map(|set| Line::new(&ink, set, &chars, p).read_any(g))
            .max_by(|x, y| x.1.evidence(p.bias).total_cmp(&y.1.evidence(p.bias)));
        self.ms[0] += t.elapsed().as_secs_f32() * 1e3;
        let Some((gi, first)) = first else {
            self.views.push(Gray::new(1, 1));
            return Got::default();
        };
        // where the text is, a pixel around: a neighbour's text is not
        // this text's colour
        let (x0, x1) = first.span();
        let cols = (x0 - 1.0).max(0.0) as usize..(x1 + 2.0) as usize;
        let t = Instant::now();
        let row = matches!(what, "pct" | "quality");
        let how = ClearParams {
            channels: if row { self.kit.clear.channels } else { self.knobs.get("clear_channels_value") as usize },
            ..self.kit.clear
        };
        let clear = self
            .colours
            .and_then(|c| clear_view([&band(&c[0], b), &band(&c[1], b), &band(&c[2], b)], &ink, cols, &how));
        self.ms[1] += t.elapsed().as_secs_f32() * 1e3;
        // a view that shows the text matches its glyphs well; one that
        // doesn't is no witness
        let t = Instant::now();
        let again = clear.as_ref().and_then(|view| {
            second_look(view, &first, &g[gi], &sets[1], p)
                .filter(|r| r.score() >= self.knobs.get("clear_floor"))
                .map(|r| (r, 'c'))
        });
        self.ms[2] += t.elapsed().as_secs_f32() * 1e3;
        self.views.push(clear.unwrap_or_else(|| Gray::new(1, 1)));
        let (r, by) = again.unwrap_or((first, '1'));
        Got {
            score: r.score(),
            margin: r.margin(),
            span: r.span(),
            text: Some(r.text),
            by,
        }
    }

    /// `open`: the ink's opening for this band, when it isn't the panel's.
    fn word(&mut self, b: Band, v: &Vocabulary, min: f32, open: Option<usize>) -> Got {
        let t = Instant::now();
        // White text on a coloured bar: against the bar, not against what
        // is behind it, and in the weakest channel, where the bar is dark
        // and the text still white (a red bar clips the brightest one).
        let own = open.map(|open| {
            let mut v = band(self.value, b);
            if let Some(c) = self.colours.filter(|_| self.knobs.get("diff_dim") > 0.5) {
                let (g, bl) = (band(&c[1], b), band(&c[2], b));
                v = band(&c[0], b);
                for (v, (g, b)) in v.v.iter_mut().zip(g.v.iter().zip(&bl.v)) {
                    *v = v.min(*g).min(*b);
                }
            }
            Features::of(&v, &InkParams { open, ..self.ink })
        });
        self.views.extend(own.as_ref().map(|f| f.ink.clone()));
        let f = own.as_ref().map_or(self.f, |f| f);
        let b = if own.is_some() { (PANEL.0, PANEL.1, PANEL.0 + b.2 - b.0, PANEL.1 + b.3 - b.1) } else { b };
        let on = |f: &Gray| v.best(&band(f, b), self.kit.fit);
        let pick = |a: Option<WordMatch>, b: Option<WordMatch>| match (a, b) {
            (Some(a), Some(b)) => Some(if b.score > a.score { b } else { a }),
            (a, b) => a.or(b),
        };
        let m = match self.kit.feature {
            0 => on(&f.ink),
            1 => on(&f.shadow),
            _ => pick(on(&f.ink), on(&f.shadow)),
        };
        self.ms[3] += t.elapsed().as_secs_f32() * 1e3;
        m.map_or_else(Got::default, |m| Got {
            text: (m.score >= min).then(|| v.text(m.index).to_uppercase()),
            score: m.score,
            margin: m.margin,
            by: '1',
            span: (m.x as f32, m.y as f32),
        })
    }
}

fn read(
    kit: &Kit,
    value: &Gray,
    ink: InkParams,
    f: &Features,
    colours: Option<&[Gray; 3]>,
    knobs: &Knobs,
) -> Reads {
    let mut r = Reader {
        kit,
        value,
        ink,
        f,
        colours,
        knobs,
        views: Vec::new(),
        ms: [0.0; 4],
    };
    let bar = (knobs.get("diff_open") > 0.5).then(|| knobs.get("diff_open") as usize);
    // what the panel can show: a mass is whole or has two decimals, a
    // resistance is 0..100, a quality 0..1000
    let n = Grammar::number;
    // where the layout sets them in their bands: the values and the
    // percentages from the left, the qualities from the right
    let tol = knobs.get("pin_tol");
    let pin = |g: Grammar, what: &str| match (tol > 0.0, what) {
        (false, _) => g,
        (_, "quality") => g.ending(knobs.get("quality_x1"), tol),
        _ => g.starting(knobs.get(&format!("{what}_x")), tol),
    };
    let pct = [n((1, 2), 2, Some('%')), Grammar::literal("100.00%")].map(|g| pin(g, "pct"));
    let quality = [n((1, 3), 0, None), Grammar::literal("1000")].map(|g| pin(g, "quality"));
    let value = |g: [Grammar; 2]| g.map(|g| pin(g, "value"));
    let mut out = Reads {
        mass: r.number("mass", MASS, &value([n((1, 6), 0, None), n((1, 4), 2, None)])),
        resist: r.number("resist", RESIST, &value([n((1, 2), 0, Some('%')), Grammar::literal("100%")])),
        instab: r.number("instab", INSTAB, &[pin(n((1, 4), 2, None), "value")]),
        difficulty: r.word(DIFFICULTY, &kit.difficulty, 0.35, bar),
        rock: r.word(ROCK_NAME, &kit.rocks, 0.35, None),
        ..Reads::default()
    };
    let row0 = first_row(&f.ink).unwrap_or(ROW0);
    for i in 0..MAX_ROWS {
        let dy = row0 - 6.0 + i as f32 * ROW_PITCH;
        let pct = r.number("pct", shift(ROW_PCT, dy), &pct);
        let name = r.word(shift(ROW_NAME, dy), &kit.names, 0.5, None);
        // a row has a percentage and a name; what follows the list has
        // neither (one of them may be covered by a world marker)
        if pct.text.is_none() && name.text.is_none() {
            break;
        }
        let quality = r.number("quality", shift(ROW_QUAL, dy), &quality);
        let inert = name.text.as_deref() == Some(INERT);
        let had_ore = !out.rows.is_empty();
        out.rows.push([pct, name, quality]);
        if inert && had_ore {
            break;
        }
    }
    out.views = r.views;
    out.ms = r.ms;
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

/// What a frame shows, as far as it is known; `None`: not known.
#[derive(Debug, Default, Clone)]
struct Truth {
    rock: Option<String>,
    mass: Option<String>,
    resist: Option<String>,
    instab: Option<String>,
    difficulty: Option<String>,
    /// (percent, name, quality)
    rows: Vec<[Option<String>; 3]>,
    /// The rock's name, the difficulty and the qualities are another
    /// reader's unchecked reads: tallied apart, as agreement.
    hearsay: bool,
}

/// One frame to read.
struct Shot {
    key: String,
    shot: PathBuf,
    /// Where the MASS label is said to be.
    pose: Pose,
    truth: Truth,
    note: String,
}

/// The labelled screenshots.
fn shots(a: &Args) -> Result<Vec<Shot>> {
    let truth: serde_json::Value = serde_json::from_slice(
        &std::fs::read(&a.truth).with_context(|| a.truth.display().to_string())?,
    )?;
    let mut out = Vec::new();
    for (key, v) in truth.as_object().ok_or_else(|| anyhow!("truth.json: not an object"))? {
        if v["mode"] != "mining" || v["state"] != "scanned" {
            continue;
        }
        let Some(bx) = v["mass_label_box"].as_array() else {
            eprintln!("{key}: no MASS label box");
            continue;
        };
        let bx: Vec<f32> = bx.iter().filter_map(|n| n.as_f64().map(|n| n as f32)).collect();
        let s = |k: &str| v[k].as_str().map(str::to_string);
        let rows = v["rows"].as_array().cloned().unwrap_or_default();
        out.push(Shot {
            key: key.clone(),
            shot: shot_of(&a.shots, key)?.ok_or_else(|| anyhow!("{key}: no screenshot"))?,
            // the labelled box is the label's 70x18 reference box on screen
            pose: Pose {
                x: bx[0],
                y: bx[1],
                scale: (bx[2] - bx[0]) / 70.0,
                angle: 0.0,
            },
            truth: Truth {
                rock: s("rock"),
                mass: s("mass"),
                resist: s("resist"),
                instab: s("instab"),
                difficulty: s("difficulty"),
                rows: rows
                    .iter()
                    .map(|r| ["pct", "element", "quality"].map(|k| r[k].as_str().map(str::to_string)))
                    .collect(),
                hearsay: false,
            },
            note: v["conditions"]
                .as_array()
                .map(|c| c.iter().filter_map(|s| s.as_str()).collect::<Vec<_>>().join(", "))
                .unwrap_or_default(),
        });
    }
    Ok(out)
}

/// `n` frames spread evenly over a Starlume mining recording's scans that
/// passed its physics check (`basis` set, nothing `unsure`): near-truth for
/// the mass, the resistance, the instability, the rows' percentages and
/// elements (`ids`: the names file's id → name; the recorded name is that
/// reader's unchecked text). The panel truncates, so the recorded numbers
/// are what it showed.
fn recording(dir: &Path, n: usize, part: (f32, f32), ids: &BTreeMap<String, String>) -> Result<Vec<Shot>> {
    let lines = std::fs::read_to_string(dir.join("reads.jsonl"))?;
    let mut all = Vec::new();
    for line in lines.lines() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let r = &v["reading"];
        let sure = r["unsure"].as_array().is_some_and(|u| u.is_empty());
        if v["kind"] != "scan" || r["basis"].is_null() || !sure {
            continue;
        }
        let (Some(frame), Some(mass)) = (v["frame"].as_str(), r["mass"].as_f64()) else {
            continue;
        };
        let num = |v: &serde_json::Value| v.as_f64().unwrap_or(0.0);
        let p = &r["panel"];
        let rows = r["rows"].as_array().cloned().unwrap_or_default();
        all.push(Shot {
            key: frame.trim_end_matches(".png").to_string(),
            shot: dir.join(frame),
            pose: Pose {
                x: num(&p["x"]) as f32,
                y: num(&p["y"]) as f32,
                scale: num(&p["scale"]) as f32,
                angle: num(&p["angle"]) as f32,
            },
            truth: Truth {
                rock: r["rock_name"].as_str().map(str::to_string),
                mass: Some(if mass.fract() == 0.0 { format!("{mass:.0}") } else { format!("{mass:.2}") }),
                resist: r["resistance"].as_f64().map(|v| format!("{v:.0}%")),
                instab: r["instability"].as_f64().map(|v| format!("{v:.2}")),
                difficulty: r["difficulty"].as_str().map(str::to_string),
                rows: rows
                    .iter()
                    .map(|row| {
                        [
                            row["percent"].as_f64().map(|v| format!("{v:.2}%")),
                            if row["inert"] == true {
                                Some(INERT.to_string())
                            } else {
                                row["element"].as_str().and_then(|id| ids.get(id)).cloned()
                            },
                            Some(row["quality"].as_u64().unwrap_or(0).to_string()),
                        ]
                    })
                    .collect(),
                hearsay: true,
            },
            note: r["basis"].as_str().unwrap_or_default().to_string(),
        });
    }
    let len = all.len() as f32;
    let mut all: Vec<Shot> = all
        .into_iter()
        .enumerate()
        .filter(|(i, _)| (*i as f32) >= part.0 * len && (*i as f32) < part.1 * len)
        .map(|(_, s)| s)
        .collect();
    all.retain(|c| c.shot.exists());
    let step = (all.len() as f32 / n.max(1) as f32).max(1.0);
    let mut out = Vec::new();
    let mut at = 0.0f32;
    let mut all: Vec<Option<Shot>> = all.into_iter().map(Some).collect();
    while (at as usize) < all.len() && out.len() < n {
        out.extend(all[at as usize].take());
        at += step;
    }
    Ok(out)
}

/// A field's reads against the truth.
#[derive(Default, Clone, Copy)]
struct Count {
    of: u32,
    right: u32,
    wrong: u32,
    /// Of those, the reads that pass the confidence thresholds.
    sure_right: u32,
    sure_wrong: u32,
}

impl Count {
    fn add(&mut self, o: Count) {
        self.of += o.of;
        self.right += o.right;
        self.wrong += o.wrong;
        self.sure_right += o.sure_right;
        self.sure_wrong += o.sure_wrong;
    }
}

fn main() -> Result<()> {
    let a = args()?;
    // id, name per line
    let ids: BTreeMap<String, String> = std::fs::read_to_string(&a.names)
        .with_context(|| a.names.display().to_string())?
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .map(|(id, n)| (id.trim().to_string(), n.trim().to_uppercase()))
        .filter(|(_, n)| !n.is_empty())
        .collect();
    let names: Vec<String> = ids.values().cloned().collect();
    let t = Instant::now();
    let fonts = Fonts::load_from(&a.p4k)?;
    let fonts_ms = t.elapsed().as_secs_f32() * 1e3;
    if let Some(what) = &a.fit {
        return fit(&a, &fonts, what);
    }
    let t = Instant::now();
    let kit = kit(&fonts, &names, &a)?;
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
    let cases = match &a.recording {
        Some(dir) => recording(dir, a.sample, a.part, &ids)?,
        None => shots(&a)?,
    };
    // field → [pose bad, pose good]
    let mut tally: BTreeMap<String, [Count; 2]> = BTreeMap::new();
    let (mut frames, mut read_ms, mut register_ms) = (0u32, 0.0f32, 0.0f32);
    let (mut maps_ms, mut parts_ms) = (0.0f32, [0.0f32; 4]);
    let (mut whole, mut posed) = (0u32, 0u32);
    // wrong row percentages read, and those in frames whose rows still add
    // up to 100
    let (mut pct_wrong, mut pct_unseen) = (0u32, 0u32);
    let mut tsv = String::from("frame\tposed\tfield\ttruth\tread\tscore\tmargin\tby\tx0\tx1\n");
    for case in &cases {
        let key = &case.key;
        if a.only.as_ref().is_some_and(|o| !key.contains(o.as_str())) {
            continue;
        }
        let img = image::open(&case.shot)?.to_rgba8();
        let (w, h) = (img.width() as usize, img.height() as usize);
        let frame = Frame::rgba(img.as_raw(), w, h).ok_or_else(|| anyhow!("{key}: bad frame"))?;
        let mut pose = case.pose;
        let t = Instant::now();
        let (label_score, comp_score);
        if a.knobs.get("register") > 0.5 {
            (pose, label_score, comp_score) = register(&frame, &kit, pose, &ink);
        } else {
            // how well the labels sit where the given pose has them
            let near = |i, b: Band, home: (f32, f32)| {
                anchor(&frame, &kit.label, i, &pose, b, &ink)
                    .filter(|m| (m.1 - home.0).abs() <= 2.5 && (m.2 - home.1).abs() <= 2.5)
                    .map_or(0.0, |m| m.0)
            };
            label_score = near(0, LABEL, kit.home);
            comp_score = near(1, COMPOSITION, kit.comp_home);
        }
        // Both labels found where the layout has them: the pose is good,
        // and a wrong read is the reader's.
        let good = label_score >= 0.6 && comp_score >= 0.6;
        register_ms += t.elapsed().as_secs_f32() * 1e3;
        let t = Instant::now();
        let rect = [PANEL.0, PANEL.1, PANEL.2 - PANEL.0, PANEL.3 - PANEL.1];
        let value = frame.patch(&pose, rect);
        let f = Features::of(&value, &ink);
        let colours = colours(&frame, &pose, &a.knobs);
        maps_ms += t.elapsed().as_secs_f32() * 1e3;
        let r = read(&kit, &value, ink, &f, colours.as_ref(), &a.knobs);
        read_ms += t.elapsed().as_secs_f32() * 1e3;
        for (sum, ms) in parts_ms.iter_mut().zip(r.ms) {
            *sum += ms;
        }
        frames += 1;
        posed += good as u32;

        let mut wrong: Vec<String> = Vec::new();
        let mut detail: Vec<String> = Vec::new();
        let none = Got::default();
        let star = if case.truth.hearsay { "*" } else { "" };
        let mut check = |field: &str, digits: bool, got: &Got, truth: &Option<String>, what: String| -> bool {
            let Some(truth) = truth else { return true };
            // a row's `?` is a value the labeller couldn't see
            if truth == "?" {
                return true;
            }
            let ok = got.text.as_deref() == Some(truth.as_str());
            let (s, m) = if digits { ("sure_ds", "sure_dm") } else { ("sure_ws", "sure_wm") };
            let sure = got.score >= a.knobs.get(s) && got.margin >= a.knobs.get(m);
            let c = &mut tally.entry(field.to_string()).or_default()[good as usize];
            c.of += 1;
            c.right += ok as u32;
            c.wrong += (!ok && got.text.is_some()) as u32;
            c.sure_right += (ok && sure) as u32;
            c.sure_wrong += (!ok && got.text.is_some() && sure) as u32;
            let read = got.text.as_deref().unwrap_or("-");
            tsv += &format!(
                "{key}\t{}\t{field}\t{truth}\t{read}\t{:.3}\t{:.3}\t{}\t{:.1}\t{:.1}\n",
                good as u8, got.score, got.margin, got.by, got.span.0, got.span.1
            );
            detail.push(format!("{what:<14} {read:<18} score {:.2} margin {:.2} {}", got.score, got.margin, got.by));
            if !ok {
                wrong.push(format!(
                    "{what}: read {read:?} ({:.2}, {:.2}{}), is {truth:?}",
                    got.score,
                    got.margin,
                    if sure { ", SURE" } else { "" }
                ));
            }
            ok || got.text.is_none()
        };
        let tr = &case.truth;
        check(&format!("rock{star}"), false, &r.rock, &tr.rock, "rock".into());
        check("mass", true, &r.mass, &tr.mass, "mass".into());
        check("resistance", true, &r.resist, &tr.resist, "resist".into());
        check("instability", true, &r.instab, &tr.instab, "instab".into());
        check(&format!("difficulty{star}"), false, &r.difficulty, &tr.difficulty, "difficulty".into());
        let mut bad_pcts = 0;
        for (i, row) in tr.rows.iter().enumerate() {
            let got = r.rows.get(i).unwrap_or(&[none.clone(), none.clone(), none.clone()]).clone();
            bad_pcts += !check("row percent", true, &got[0], &row[0], format!("row{i} pct")) as u32;
            check("row name", false, &got[1], &row[1], format!("row{i} name"));
            check(&format!("quality{star}"), true, &got[2], &row[2], format!("row{i} quality"));
        }
        if r.rows.len() > tr.rows.len() {
            wrong.push(format!("{} rows read, {} shown", r.rows.len(), tr.rows.len()));
        }
        // the cross-check a later layer makes: the rows add up to 100
        // (99.9 and up: each is truncated)
        let sum: Option<f32> = r
            .rows
            .iter()
            .map(|row| row[0].text.as_ref().and_then(|t| t.trim_end_matches('%').parse::<f32>().ok()))
            .sum();
        pct_wrong += bad_pcts;
        if sum.is_some_and(|s| (99.9..=100.005).contains(&s)) {
            pct_unseen += bad_pcts;
        }
        whole += wrong.is_empty() as u32;
        if !wrong.is_empty() || a.verbose {
            println!(
                "{key}  pose ({:.1}, {:.1}) [{:+.1}, {:+.1}] x{:.3} {:+.1}°  labels {label_score:.2} {comp_score:.2}{}  {:?}",
                pose.x,
                pose.y,
                pose.x - case.pose.x,
                pose.y - case.pose.y,
                pose.scale,
                pose.angle,
                if good { "" } else { "  POSE?" },
                case.note
            );
            for line in &wrong {
                println!("    {line}");
            }
            if a.verbose {
                for line in &detail {
                    println!("      {line}");
                }
            }
        }
        if let Some(dir) = &a.out
            && (!wrong.is_empty() || a.only.is_some())
        {
            save(dir, &format!("{key}-value.png"), &value, 1.0)?;
            save(dir, &format!("{key}-ink.png"), &f.ink, 255.0)?;
            save(dir, &format!("{key}-shadow.png"), &f.shadow, 255.0)?;
            // the digit lines' clear views, stacked in reading order
            let (w, h) = (r.views.iter().map(|v| v.w).max().unwrap_or(1), r.views.iter().map(|v| v.h + 1).sum());
            let mut all = Gray::new(w, h);
            let mut y0 = 0;
            for v in &r.views {
                for y in 0..v.h {
                    all.v[(y0 + y) * w..(y0 + y) * w + v.w].copy_from_slice(&v.v[y * v.w..(y + 1) * v.w]);
                }
                y0 += v.h + 1;
            }
            save(dir, &format!("{key}-clear.png"), &all, 255.0)?;

        }
    }
    if let Some(path) = &a.tsv {
        std::fs::write(path, tsv)?;
    }
    println!("\n{frames} frames, {whole} read whole, {posed} with a good pose");
    println!(
        "  {:<13} {:>9} {:>5}   {:>9} {:>5}   wrong  sure&wrong   sure&right",
        "", "all", "", "good pose", ""
    );
    let pc = |a: u32, b: u32| 100.0 * a as f32 / b.max(1) as f32;
    for (field, [bad, good]) in &tally {
        let mut all = *bad;
        all.add(*good);
        println!(
            "  {field:<13} {:>4}/{:<4} {:>4.0}%   {:>4}/{:<4} {:>4.0}%   {:>5}  {:>3} ({:>3.0}%)   {:>4} ({:>3.0}%)",
            all.right,
            all.of,
            pc(all.right, all.of),
            good.right,
            good.of,
            pc(good.right, good.of),
            all.wrong,
            all.sure_wrong,
            pc(all.sure_wrong, all.wrong),
            all.sure_right,
            pc(all.sure_right, all.right),
        );
    }
    println!("  wrong row percentages: {pct_wrong}, of them {pct_unseen} in rows that still add up to 100");
    if case_hearsay(&cases) {
        println!("  * against another reader's unchecked reads");
    }
    let n = frames.max(1) as f32;
    println!(
        "  read {:.1} ms/frame (patch, features, every field); registering the pose {:.1} ms/frame",
        read_ms / n,
        register_ms / n
    );
    println!(
        "    patches and maps {:.1}, digits' first reads {:.1}, clear views {:.1}, second looks {:.1}, words {:.1}",
        maps_ms / n,
        parts_ms[0] / n,
        parts_ms[1] / n,
        parts_ms[2] / n,
        parts_ms[3] / n
    );
    Ok(())
}

fn case_hearsay(cases: &[Shot]) -> bool {
    cases.iter().any(|c| c.truth.hearsay)
}
