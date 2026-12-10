//! Measures the mining HUD's gauge readers (`read::arc`, `read::gauge`) on
//! real captures, seeded from the locate layer.
//!
//! `recording`: a Starlume overlay recording (a folder with `reads.jsonl`
//! and frames). The arcs are traced on its whole-screen scan frames around
//! the rect `Hud::locate` has for the charge arc; every kept arc crop is
//! then read (fill, sections, mode, throttle, rate) and set beside what
//! the overlay read at the time, the hand-labelled mode ranges of
//! Starlume's `tests/real_readout.rs` and, with `--baseline`, the lines of
//! Starlume's own `readout_probe` on the same frames.
//!
//! `video`: a screen recording with a reference series (`series2.csv`:
//! `t,charge,throttle,...`), frames pulled by ffmpeg (on PATH) at 4 a
//! second.
//!
//! ```text
//! cargo run --release -p sc-screenscan --example gauge_probe -- \
//!   recording <folder> [--out <scratch dir>] [--dump 01132,01488] [--baseline probe.jsonl]
//! cargo run --release -p sc-screenscan --example gauge_probe -- \
//!   video <file.mp4> <series2.csv> [--out <scratch dir>]
//! ```
//! The fonts come from the user's install (`--p4k` or `SCREENSCAN_P4K`);
//! nothing rendered from them is written: `--out` gets JSON lines and
//! marked copies of captures only.

use std::collections::HashMap;
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

use anyhow::{Context, Result, anyhow, bail};
use clap::{Args, Parser, Subcommand, ValueEnum};
use sc_screenscan::read::arc::{Arc, BEND, Charge, SEED_ROW, Sections, Seed, TRACED};
use sc_screenscan::read::font::{Font, Fonts};
use sc_screenscan::read::gauge::{
    Forms, Labels, Mode, Readout, ReadoutReader, ReadoutStyle, Search, readout_font,
};
use sc_screenscan::read::image::Frame;
use sc_screenscan::read::register::texts_from;
use sc_screenscan::read::scan::keys;
use sc_screenscan::{Body, EyeFrom, Hud, Mining, TextStyle, View};
use serde_json::{Value, json};

/// A throttle or rate counts as read from this match up (Starlume's
/// overlay shows a throttle from there).
const SCORE: f32 = 0.6;

#[derive(Parser)]
struct Cli {
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Replay a Starlume overlay recording.
    Recording {
        dir: PathBuf,
        /// Frames to write marked copies of, by number (`01132,01488`).
        #[arg(long, value_delimiter = ',')]
        dump: Vec<String>,
        /// The JSON lines Starlume's `readout_probe` wrote for this
        /// recording, to compare frame by frame.
        #[arg(long)]
        baseline: Option<PathBuf>,
        /// Write every traced arc (its x on each row) here as JSON lines,
        /// after a first line with the charge arc's flat rect and, per
        /// inset, the ring the data's bend projects ([`ring`]).
        #[arg(long)]
        traces: Option<PathBuf>,
        #[command(flatten)]
        setup: SetupArgs,
    },
    /// Follow a screen recording against its reference series.
    Video {
        video: PathBuf,
        series: PathBuf,
        #[arg(long, default_value_t = 2560)]
        width: usize,
        #[arg(long, default_value_t = 1440)]
        height: usize,
        #[command(flatten)]
        setup: SetupArgs,
    },
}

#[derive(Args)]
struct SetupArgs {
    /// The vehicle's record name.
    #[arg(long, default_value = "DRAK_Golem")]
    ship: String,
    /// Locate with the install profile's FOV and the ship's measured eye
    /// correction; default: the 65° stand-in with the data's eye.
    #[arg(long)]
    player: bool,
    /// The rendered vertical FOV the locate layer places the HUD with.
    #[arg(long)]
    fov: Option<f32>,
    /// Metres the data's eye is moved along the view (negative: back).
    #[arg(long, allow_hyphen_values = true)]
    eye_correction: Option<f32>,
    /// How far around locate's rect the arc is looked for, px: x,y.
    #[arg(long, value_delimiter = ',', default_values_t = [80.0, 50.0])]
    arc_reach: Vec<f32>,
    /// How far around its predicted place the readout is looked for, px.
    #[arg(long, value_delimiter = ',', default_values_t = [40.0, 36.0])]
    readout_reach: Vec<f32>,
    /// Where the readout's sizes come from.
    #[arg(long, value_enum, default_value = "data")]
    style: StyleFrom,
    /// The install's `Data.p4k`; default: `SCREENSCAN_P4K`, then the
    /// LIVE install's usual place.
    #[arg(long)]
    p4k: Option<PathBuf>,
    /// Where cooked game data is cached.
    #[arg(long)]
    cache: Option<PathBuf>,
    /// Where JSON lines and marked frames go.
    #[arg(long)]
    out: Option<PathBuf>,
}

#[derive(Clone, Copy, ValueEnum, PartialEq)]
enum StyleFrom {
    /// Starlume's fitted look, scaled by the traced arc (the value's
    /// place against its label is calibrated for the other, so this one
    /// starts 1.6 px off).
    Fitted,
    /// The data's sizes and letter spacings, as the face is, at the
    /// traced arc's scale.
    Data,
}

/// What the locate layer says about the gauge for one screen size.
struct Placed {
    /// The charge arc's flat track and the readout's label: `[x, y, w, h]`
    /// on screen.
    arc: [f32; 4],
    label: [f32; 4],
    /// The track's height in card px, and the two texts' styles.
    arc_card: f32,
    value_style: TextStyle,
    label_style: TextStyle,
}

struct Setup {
    hud: Hud,
    font: Font,
    forms: Forms,
    /// The view at 1x1 px: the FOV and eye every size shares.
    view: View,
    arc_reach: [f32; 2],
    readout_reach: [f32; 2],
    style: StyleFrom,
    out: Option<PathBuf>,
    placed: HashMap<(usize, usize), Placed>,
}

impl Setup {
    fn new(a: &SetupArgs) -> Result<Self> {
        let cache = a.cache.clone().unwrap_or_else(|| {
            std::env::var_os("LOCALAPPDATA")
                .map_or_else(std::env::temp_dir, PathBuf::from)
                .join("sc-screenscan")
        });
        let hud = Hud::cook(&a.ship, &cache)?;
        let p4k = a.p4k.clone().unwrap_or_else(|| {
            std::env::var_os("SCREENSCAN_P4K")
                .map_or_else(|| r"C:\Games\StarCitizen\LIVE\Data.p4k".into(), PathBuf::from)
        });
        let fonts = Fonts::load_from(&p4k)?;
        let texts = texts_from(&p4k, keys(&hud))?;
        let bound = |m: Mining| {
            hud.element(m)
                .and_then(|e| e.bound.as_ref())
                .ok_or_else(|| anyhow!("{m:?} has no bound text"))
        };
        let forms = Forms::from_data(
            bound(Mining::LaserPercentage)?,
            bound(Mining::ExtractionPercentage)?,
            &texts,
        )
        .ok_or_else(|| anyhow!("the readout's values have no number form"))?;
        let font = readout_font(&fonts)
            .ok_or_else(|| anyhow!("no Audimat Mono in the font movie"))?
            .clone();
        let two = |v: &[f32]| match v {
            [x, y] => Ok([*x, *y]),
            _ => Err(anyhow!("a reach takes x,y")),
        };
        if let Some(out) = &a.out {
            std::fs::create_dir_all(out)?;
        }
        let mut view = if a.player {
            hud.player_view(Body::Female, [1.0; 2])?
        } else {
            View {
                eye: EyeFrom::Body(Body::Female),
                seat: None,
                vertical_fov: 65.0,
                viewport: [1.0; 2],
                eye_correction: 0.0,
            }
        };
        view.vertical_fov = a.fov.unwrap_or(view.vertical_fov);
        view.eye_correction = a.eye_correction.unwrap_or(view.eye_correction);
        println!(
            "{} ({}), FOV {:.2}, eye correction {:+.4} m, forms {forms:?}",
            hud.ship, hud.build, view.vertical_fov, view.eye_correction
        );
        Ok(Self {
            hud,
            font,
            forms,
            view,
            arc_reach: two(&a.arc_reach)?,
            readout_reach: two(&a.readout_reach)?,
            style: a.style,
            out: a.out.clone(),
            placed: HashMap::new(),
        })
    }

    /// Locate's gauge for a `w` x `h` screen.
    fn placed(&mut self, w: usize, h: usize) -> Result<&Placed> {
        if !self.placed.contains_key(&(w, h)) {
            let view = View {
                viewport: [w as f32, h as f32],
                ..self.view.clone()
            };
            let located = self.hud.locate(&view);
            let find = |m: Mining| {
                located
                    .find(m)
                    .ok_or_else(|| anyhow!("{}: no {m:?} on its HUD", self.hud.ship))
            };
            let rect = |m: Mining| find(m).map(|p| [p.rect.x, p.rect.y, p.rect.w, p.rect.h]);
            let style = |m: Mining| {
                find(m)?
                    .element
                    .text
                    .clone()
                    .ok_or_else(|| anyhow!("{m:?} has no text style"))
            };
            let p = Placed {
                arc: rect(Mining::ChargeArc)?,
                label: rect(Mining::LaserTitle)?,
                arc_card: find(Mining::ChargeArc)?.element.place.rect()[3],
                value_style: style(Mining::LaserPercentage)?,
                label_style: style(Mining::LaserTitle)?,
            };
            println!(
                "locate at {w}x{h}: arc {:.0?}, value {} {:?} px, spacing {}; label {:.0?}, {:?} px, spacing {}",
                p.arc,
                p.value_style.font.as_deref().unwrap_or("?"),
                p.value_style.px,
                p.value_style.letter_spacing,
                p.label,
                p.label_style.px,
                p.label_style.letter_spacing
            );
            self.placed.insert((w, h), p);
        }
        Ok(&self.placed[&(w, h)])
    }

    /// The reader for a traced arc.
    fn reader(&self, arc: &Arc, placed: &Placed) -> Result<ReadoutReader> {
        let style = match self.style {
            // what Starlume fitted to captures: a 31 px em at the
            // reference arc, 15 % wider, the label 0.68 of it
            StyleFrom::Fitted => {
                let value_px = 31.0 * arc.scale();
                ReadoutStyle {
                    value_px,
                    value_spacing: 0.0,
                    label_px: value_px * 0.68,
                    label_spacing: 0.058 * value_px * 0.68 * 1.15,
                    stretch: 1.15,
                    blur: 0.7,
                }
            }
            StyleFrom::Data => ReadoutStyle::from_data(
                &placed.value_style,
                &placed.label_style,
                arc.card_scale(placed.arc_card),
            )
            .ok_or_else(|| anyhow!("the data decides no font size"))?,
        };
        ReadoutReader::new(&self.font, &style, &Labels::default(), &self.forms)
            .ok_or_else(|| anyhow!("the face lacks the readout's characters"))
    }
}

/// One frame's reading.
struct Reading {
    charge: Charge,
    sections: Sections,
    readout: Readout,
    /// Where the readout was looked for: locate's label box carried to
    /// the frame, and the reach.
    search: Search,
    /// ms for the fill, the sections, the readout.
    parts: [f32; 3],
}

fn read(
    frame: &Frame,
    arc: &Arc,
    reader: &ReadoutReader,
    placed: &Placed,
    reach: [f32; 2],
) -> Reading {
    let t0 = Instant::now();
    let charge = arc.charge(frame);
    let t1 = Instant::now();
    let k = arc.scale();
    let search = Search {
        label: arc.place(charge.shift, placed.arc, placed.label),
        reach: [reach[0] * k, reach[1] * k],
    };
    let sections = arc.sections(frame, charge.shift);
    let t2 = Instant::now();
    let readout = reader.read(frame, &search, Some((arc, charge.shift)));
    let t3 = Instant::now();
    Reading {
        charge,
        sections,
        readout,
        search,
        parts: [
            (t1 - t0).as_secs_f32() * 1000.0,
            (t2 - t1).as_secs_f32() * 1000.0,
            (t3 - t2).as_secs_f32() * 1000.0,
        ],
    }
}

fn mode_name(m: Mode) -> &'static str {
    match m {
        Mode::Fracture => "fracture",
        Mode::Extraction => "extraction",
        Mode::Unknown => "unknown",
    }
}

/// `img` with the reading drawn on it.
fn mark(img: &mut image::RgbaImage, arc: &Arc, r: &Reading) {
    let mut dot = |x: f32, y: f32, c: [u8; 3]| {
        let (x, y) = (x.round() as i32, y.round() as i32);
        if x >= 0 && y >= 0 && (x as u32) < img.width() && (y as u32) < img.height() {
            img.put_pixel(x as u32, y as u32, image::Rgba([c[0], c[1], c[2], 255]));
        }
    };
    const CYAN: [u8; 3] = [0, 255, 255];
    const MAGENTA: [u8; 3] = [255, 0, 255];
    const GREEN: [u8; 3] = [0, 255, 0];
    const RED: [u8; 3] = [255, 60, 60];
    let shift = r.charge.shift;
    for p in 0..=400 {
        let (x, y) = arc.point(p as f32 / 400.0, shift);
        dot(x - 2.0, y, CYAN);
    }
    if let Some((x, y)) = r.charge.at {
        for d in -12..=12 {
            dot(x + d as f32, y, MAGENTA);
        }
    }
    let mut tick = |share: f32, c: [u8; 3]| {
        let (x, y) = arc.point(share, shift);
        for d in 6..40 {
            dot(x - d as f32, y, c);
        }
    };
    if let Some(o) = r.sections.optimal {
        tick(o.from, GREEN);
        tick(o.to, GREEN);
    }
    if let Some(o) = r.sections.overcharge {
        tick(o.from, RED);
    }
    let [x, y, w, h] = r.search.label;
    let [mx, my] = r.search.reach;
    for (l, t, rr, b, c) in [
        (x, y, x + w, y + h, CYAN),
        (x - mx, y - my, x + w + mx, y + h + my, [0, 120, 120]),
    ] {
        for xx in l as i32..rr as i32 {
            dot(xx as f32, t, c);
            dot(xx as f32, b, c);
        }
        for yy in t as i32..b as i32 {
            dot(l, yy as f32, c);
            dot(rr, yy as f32, c);
        }
    }
    if let Some((x, y)) = r.readout.label_at {
        for d in 0..10 {
            dot(x + d as f32, y, GREEN);
            dot(x, y + d as f32, GREEN);
        }
    }
}

fn open(path: &Path) -> Result<image::RgbaImage> {
    Ok(image::open(path)
        .with_context(|| format!("reading {}", path.display()))?
        .to_rgba8())
}

fn frame_of(img: &image::RgbaImage) -> Frame<'_> {
    Frame::rgba(img.as_raw(), img.width() as usize, img.height() as usize).expect("a whole image")
}

/// min, median, max.
fn spread(v: &mut [f32]) -> String {
    if v.is_empty() {
        return "none".into();
    }
    v.sort_by(|a, b| a.total_cmp(b));
    format!("{:.1} / {:.1} / {:.1}", v[0], v[v.len() / 2], v[v.len() - 1])
}

fn spread3(v: &mut [f32]) -> String {
    if v.is_empty() {
        return "none".into();
    }
    v.sort_by(|a, b| a.total_cmp(b));
    format!("{:.3} / {:.3} / {:.3}", v[0], v[v.len() / 2], v[v.len() - 1])
}

/// The hand-labelled frames of the 2026-12-09 recording in extraction
/// mode, by frame number (the rest are in fracture mode): Starlume's
/// `tests/real_readout.rs`.
fn extraction(frame: u32) -> bool {
    (887..=950).contains(&frame) || (1265..=1283).contains(&frame) || frame >= 1463
}

/// The charge arc's line `inset` card px inside the bend, as the data's
/// [`Curve`](sc_screenscan::Curve) would draw it if the game bent the flat
/// track into a ring: the track's length through `fraction` of a circle,
/// the circle's centre level with the track's middle on the bend's inside,
/// projected point by point. Bottom end first.
fn ring(hud: &Hud, view: &View, inset: f32) -> Result<Vec<[f32; 2]>> {
    let located = hud.locate(view);
    let on = located
        .find(Mining::ChargeArc)
        .ok_or_else(|| anyhow!("no charge arc"))?;
    let curve = on.element.curve.ok_or_else(|| anyhow!("the arc has no curve"))?;
    let [x, y, w, h] = on.element.place.rect();
    let theta = std::f32::consts::TAU * curve.fraction.abs();
    let radius = h / theta;
    let side = curve.fraction.signum();
    let (cx, cy) = (x + w / 2.0 - side * radius, y + h / 2.0);
    (0..=400)
        .map(|i| {
            let phi = theta * (0.5 - i as f32 / 400.0);
            let p = [
                cx + side * (radius - inset) * phi.cos(),
                cy + (radius - inset) * phi.sin(),
            ];
            hud.project(view, on.card, p)
                .ok_or_else(|| anyhow!("the arc is behind the eye"))
        })
        .collect()
}

fn recording(
    setup: &mut Setup,
    dir: &Path,
    dump: &[String],
    baseline: Option<&Path>,
    traces: Option<&Path>,
) -> Result<()> {
    let mut traces = match traces {
        Some(p) => {
            let mut f = std::fs::File::create(p)?;
            let view = View {
                viewport: [2560.0, 1440.0],
                ..setup.view.clone()
            };
            let flat = setup.placed(2560, 1440)?.arc;
            let rings: Vec<Value> = (0..=28)
                .map(|k| k as f32 * 0.5)
                .map(|d| Ok(json!({ "inset": d, "points": ring(&setup.hud, &view, d)? })))
                .collect::<Result<_>>()?;
            writeln!(f, "{}", json!({ "flat": flat, "rings": rings }))?;
            Some(f)
        }
        None => None,
    };
    let base: HashMap<String, Value> = match baseline {
        Some(p) => std::fs::read_to_string(p)?
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .filter_map(|v| Some((v["frame"].as_str()?.to_string(), v)))
            .collect(),
        None => HashMap::new(),
    };
    let lines = std::io::BufReader::new(
        std::fs::File::open(dir.join("reads.jsonl")).context("reads.jsonl")?,
    );
    let mut out = match &setup.out {
        Some(d) => Some(std::fs::File::create(d.join("gauge_probe.jsonl"))?),
        None => None,
    };
    let mut traced: Vec<(Arc, Option<ReadoutReader>)> = Vec::new();
    let (mut scans, mut filled) = (0, 0);
    // the traced arc against locate's flat rect
    let (mut off_x, mut off_y, mut off_h) = (Vec::new(), Vec::new(), Vec::new());
    // the label found against where locate's box was carried to
    let (mut lab_x, mut lab_y) = (Vec::new(), Vec::new());
    // the value against its label, em of the value: [fracture, extraction]
    let mut val = [(Vec::new(), Vec::new()), (Vec::new(), Vec::new())];
    let (mut frames, mut read_n, mut ms) = (0usize, 0usize, 0.0f32);
    let mut parts = [0.0f32; 3];
    // [truth][read]: truth fracture, extraction; read fracture, extraction, unknown
    let mut table = [[0usize; 3]; 2];
    let (mut throttle, mut throttle_same, mut throttle_both) = (0, 0, 0);
    let (mut charge_same, mut unfit) = (0, 0);
    let (mut rates, mut rate_values) = (0, HashMap::<String, usize>::new());
    let (mut windows, mut overs) = (0, 0);
    // against the baseline: frames in both, charges within a point, modes
    // equal, throttles in both and equal, in one only
    let (mut b_n, mut b_charge, mut b_mode, mut b_thr_both, mut b_thr_same) = (0, 0, 0, 0, 0);
    let (mut b_thr_only_here, mut b_thr_only_there) = (0, 0);
    let mut b_modes: HashMap<(String, &'static str), usize> = HashMap::new();

    for line in lines.lines() {
        let rec: Value = serde_json::from_str(&line?)?;
        let Some(file) = rec["frame"].as_str() else {
            continue;
        };
        match rec["kind"].as_str() {
            // as Starlume's overlay traces: where it read an upright panel
            Some("scan") if rec["reading"]["panel"]["angle"].as_f64() == Some(0.0) => {
                let img = open(&dir.join(file))?;
                let frame = frame_of(&img);
                let reach = setup.arc_reach;
                let flat = setup.placed(frame.width(), frame.height())?.arc;
                scans += 1;
                let seed = Seed { rect: flat, reach };
                let Some(arc) = Arc::find(&frame, &seed) else {
                    continue;
                };
                filled += usize::from(arc.charge(&frame).at.is_some());
                if let Some(f) = traces.as_mut() {
                    let xs: Vec<f32> = (arc.top..=arc.bottom)
                        .filter_map(|y| arc.x_at(y, (0, 0)))
                        .collect();
                    writeln!(
                        f,
                        "{}",
                        json!({ "frame": file, "top": arc.top, "bottom": arc.bottom, "xs": xs })
                    )?;
                }
                let seed_y = flat[1] + (BEND[1] + SEED_ROW) * flat[3];
                if let Some(x) = arc.x_at(seed_y as i32, (0, 0)) {
                    off_x.push(x - (flat[0] + BEND[0] * flat[3]));
                }
                off_y.push(arc.top as f32 - (flat[1] + BEND[1] * flat[3]));
                off_h.push(arc.height() / (TRACED * flat[3]));
                traced.push((arc, None));
            }
            Some("arc") => {
                frames += 1;
                let number: u32 = file[..5].parse().context("frame number")?;
                let r: Vec<i32> = rec["region"]
                    .as_array()
                    .context("region")?
                    .iter()
                    .filter_map(|v| v.as_i64())
                    .map(|v| v as i32)
                    .collect();
                // The recording copied the rectangle of the arc Starlume
                // had traced then (10 px above and below it, 16 left): the
                // trace here that sits in it the same way.
                let off = |a: &Arc| {
                    (a.top - (r[1] + 10)).abs()
                        + (a.bottom - (r[1] + r[3] - 10)).abs()
                        + (a.span_x().0 - 16.0 - r[0] as f32).abs().round() as i32
                };
                // the nearest, of equals the newest
                let Some(i) = (0..traced.len())
                    .rev()
                    .min_by_key(|&i| off(&traced[i].0))
                    .filter(|&i| off(&traced[i].0) <= 8)
                else {
                    continue;
                };
                read_n += 1;
                let img = open(&dir.join(file))?;
                let frame = frame_of(&img);
                let reach = setup.readout_reach;
                let (whole, slot) = &mut traced[i];
                if slot.is_none() {
                    setup.placed(2560, 1440)?;
                    *slot = Some(setup.reader(whole, &setup.placed[&(2560, 1440)])?);
                }
                let placed = &setup.placed[&(2560, 1440)];
                let reader = slot.as_ref().expect("just set");
                let local = whole.translated(-r[0], -r[1]);
                // locate's rects, in the crop
                let moved = |b: [f32; 4]| [b[0] - r[0] as f32, b[1] - r[1] as f32, b[2], b[3]];
                let here = Placed {
                    arc: moved(placed.arc),
                    label: moved(placed.label),
                    arc_card: placed.arc_card,
                    value_style: placed.value_style.clone(),
                    label_style: placed.label_style.clone(),
                };
                let t = Instant::now();
                let got = read(&frame, &local, reader, &here, reach);
                ms += t.elapsed().as_secs_f32() * 1000.0;
                for (a, b) in parts.iter_mut().zip(got.parts) {
                    *a += b;
                }

                let (c, hud) = (&got.charge, &got.readout);
                let truth = usize::from(extraction(number));
                let as_read = match hud.mode {
                    Mode::Fracture => 0,
                    Mode::Extraction => 1,
                    Mode::Unknown => 2,
                };
                table[truth][as_read] += 1;
                let thr = hud.throttle.filter(|t| t.score >= SCORE);
                if truth == 0 && thr.is_some() {
                    throttle += 1;
                }
                let was = &rec["throttle_raw"];
                if let (Some(t), Some(w)) = (
                    thr,
                    was["value"]
                        .as_u64()
                        .filter(|_| was["score"].as_f64().unwrap_or(0.0) >= SCORE as f64),
                ) {
                    throttle_both += 1;
                    throttle_same += usize::from(t.value as u64 == w);
                }
                let charge_was = rec["charge"].as_f64().unwrap_or(-1.0) as f32;
                charge_same += usize::from((c.share - charge_was).abs() <= 0.01);
                unfit += usize::from(c.fit < 0.5);
                if let Some((x, y)) = hud.label_at {
                    lab_x.push(x - got.search.label[0]);
                    lab_y.push(y - got.search.label[1]);
                    if let Some((vx, vy)) = hud.value_at.filter(|_| as_read < 2) {
                        val[as_read].0.push((vx - x) / reader.px());
                        val[as_read].1.push((vy - y) / reader.px());
                    }
                }
                if let Some(rate) = hud.rate.filter(|r| r.score >= SCORE) {
                    rates += 1;
                    *rate_values.entry(format!("{:.2}", rate.value)).or_default() += 1;
                }
                windows += usize::from(got.sections.optimal.is_some());
                overs += usize::from(got.sections.overcharge.is_some());
                if let Some(b) = base.get(file) {
                    b_n += 1;
                    let bc = b["charge"].as_f64().unwrap_or(-1.0) as f32;
                    b_charge += usize::from((c.share - bc).abs() <= 0.01);
                    let bm = b["mode"].as_str().unwrap_or("?").to_string();
                    b_mode += usize::from(bm == mode_name(hud.mode));
                    *b_modes.entry((bm, mode_name(hud.mode))).or_default() += 1;
                    let bt = b["throttle"]
                        .as_u64()
                        .filter(|_| b["throttle_score"].as_f64().unwrap_or(0.0) >= SCORE as f64);
                    match (thr, bt) {
                        (Some(t), Some(v)) => {
                            b_thr_both += 1;
                            b_thr_same += usize::from(t.value as u64 == v);
                        }
                        (Some(_), None) => b_thr_only_here += 1,
                        (None, Some(_)) => b_thr_only_there += 1,
                        (None, None) => {}
                    }
                }
                if let Some(o) = out.as_mut() {
                    let span = |s: Option<sc_screenscan::read::arc::Span>| s.map(|s| json!([s.from, s.to, s.score]));
                    writeln!(
                        o,
                        "{}",
                        json!({
                            "frame": file, "mode": mode_name(hud.mode),
                            "fracture": hud.fracture, "extraction": hud.extraction,
                            "label_at": hud.label_at,
                            "throttle": hud.throttle.map(|t| t.value),
                            "throttle_score": hud.throttle.map(|t| t.score),
                            "rate": hud.rate.map(|r| r.value),
                            "rate_score": hud.rate.map(|r| r.score),
                            "rate_margin": hud.rate.map(|r| r.margin),
                            "charge": c.share, "shift": [c.shift.0, c.shift.1], "fit": c.fit,
                            "optimal": span(got.sections.optimal),
                            "overcharge": span(got.sections.overcharge),
                            "arc_scale": whole.scale(),
                            "was": { "charge": rec["charge"], "throttle": rec["throttle_raw"] },
                        })
                    )?;
                }
                if let Some(d) = setup.out.as_ref().filter(|_| dump.iter().any(|n| file.starts_with(n.as_str()))) {
                    let mut marked = img.clone();
                    mark(&mut marked, &local, &got);
                    marked.save(d.join(format!("dump_{file}")))?;
                }
            }
            _ => {}
        }
    }
    println!(
        "{scans} scan frames with an upright panel: {} arcs traced, {filled} of them with a filled track",
        traced.len()
    );
    println!(
        "the trace against locate's flat rect, min / median / max: dx {} px, dy {} px, height ratio {}",
        spread(&mut off_x),
        spread(&mut off_y),
        spread3(&mut off_h)
    );
    println!("{frames} arc frames, {read_n} with their arc traced");
    println!("mode by hand-labelled range -> read:      fracture  extraction  unknown");
    println!("  fracture   ({:4})                        {:8}  {:10}  {:7}", table[0].iter().sum::<usize>(), table[0][0], table[0][1], table[0][2]);
    println!("  extraction ({:4})                        {:8}  {:10}  {:7}", table[1].iter().sum::<usize>(), table[1][0], table[1][1], table[1][2]);
    println!(
        "throttle (match >= {SCORE}) on fracture frames: {throttle} of {}",
        table[0].iter().sum::<usize>()
    );
    println!("throttle equal to the recorded one: {throttle_same} of {throttle_both} read by both");
    println!("charge within a point of the recorded: {charge_same} of {read_n}");
    println!("arc not under the curve (fit < 0.5): {unfit}");
    println!(
        "the label against locate's box carried over, min / median / max: dx {} px, dy {} px",
        spread(&mut lab_x),
        spread(&mut lab_y)
    );
    for (i, name) in ["the \"%\"", "the rate's line box"].iter().enumerate() {
        let (x, y) = &mut val[i];
        println!(
            "{name} against its label, em, min / median / max: x {}, y {}",
            spread3(x),
            spread3(y)
        );
    }
    let mut values: Vec<_> = rate_values.into_iter().collect();
    values.sort();
    println!(
        "rate (match >= {SCORE}) on {rates} of {} frames read as extraction: {values:?}",
        table[0][1] + table[1][1]
    );
    println!("sections: a window on {windows} frames, an overcharge zone on {overs}");
    if b_n > 0 {
        println!("against Starlume's reader on the same {b_n} frames:");
        println!("  charge within a point: {b_charge}");
        let mut modes: Vec<_> = b_modes.into_iter().collect();
        modes.sort();
        println!("  mode equal: {b_mode}; (Starlume, here) -> frames: {modes:?}");
        println!(
            "  throttle: both {b_thr_both} ({b_thr_same} equal), only here {b_thr_only_here}, only Starlume {b_thr_only_there}"
        );
    }
    let n = read_n.max(1) as f32;
    println!(
        "{:.2} ms a frame: the fill {:.2}, the sections {:.2}, the readout {:.2}",
        ms / n,
        parts[0] / n,
        parts[1] / n,
        parts[2] / n
    );
    Ok(())
}

fn video(setup: &mut Setup, video: &Path, series: &Path, w: usize, h: usize) -> Result<()> {
    const FPS: f32 = 4.0;
    let refs: Vec<(f32, f32, i32)> = std::fs::read_to_string(series)
        .context("reference series")?
        .lines()
        .skip(1)
        .filter_map(|l| {
            let c: Vec<&str> = l.split(',').collect();
            Some((c.first()?.parse().ok()?, c.get(1)?.parse().ok()?, c.get(2)?.parse().ok()?))
        })
        .collect();
    let mut ff = Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(video)
        .args(["-vf", &format!("fps={FPS}"), "-f", "rawvideo", "-pix_fmt", "rgba", "-"])
        .stdout(Stdio::piped())
        .spawn()
        .context("ffmpeg on PATH")?;
    let mut pipe = ff.stdout.take().context("ffmpeg's output")?;
    let mut buf = vec![0u8; w * h * 4];
    let mut traced: Option<(Arc, ReadoutReader)> = None;
    let (mut k, mut n, mut within, mut thr, mut ms) = (0usize, 0usize, 0usize, 0usize, 0.0f32);
    let (mut modes, mut unfit, mut windows) = ([0usize; 3], 0, 0);
    let (mut lab_x, mut lab_y) = (Vec::new(), Vec::new());
    let (mut win_from, mut win_to) = (Vec::new(), Vec::new());
    let mut out = match &setup.out {
        Some(d) => {
            let name = series
                .parent()
                .and_then(|p| p.file_name())
                .map_or("video".into(), |n| n.to_string_lossy().to_string());
            Some(std::fs::File::create(d.join(format!("gauge_probe_{name}.jsonl")))?)
        }
        None => None,
    };
    while pipe.read_exact(&mut buf).is_ok() {
        let frame = Frame::rgba(&buf, w, h).context("the frame size")?;
        if traced.is_none() {
            let reach = setup.arc_reach;
            let flat = setup.placed(w, h)?.arc;
            if let Some(arc) = Arc::find(&frame, &Seed { rect: flat, reach })
                && arc.charge(&frame).at.is_none()
            {
                println!(
                    "traced at frame {k}: top {} bottom {}, against locate's flat rect dx {:.1} dy {:.1} height ratio {:.3}",
                    arc.top,
                    arc.bottom,
                    arc.x_at((flat[1] + (BEND[1] + SEED_ROW) * flat[3]) as i32, (0, 0)).unwrap_or(0.0)
                        - (flat[0] + BEND[0] * flat[3]),
                    arc.top as f32 - (flat[1] + BEND[1] * flat[3]),
                    arc.height() / (TRACED * flat[3])
                );
                let reader = setup.reader(&arc, &setup.placed[&(w, h)])?;
                traced = Some((arc, reader));
            }
        }
        if let Some((arc, reader)) = &traced {
            let t = k as f32 / FPS;
            if let Some(r) = refs.iter().find(|r| (r.0 - t).abs() < 0.01) {
                let started = Instant::now();
                let got = read(&frame, arc, reader, &setup.placed[&(w, h)], setup.readout_reach);
                ms += started.elapsed().as_secs_f32() * 1000.0;
                n += 1;
                within += usize::from((got.charge.share * 100.0 - r.1).abs() <= 1.0);
                thr += usize::from(got.readout.throttle.is_some_and(|t| t.value as i32 == r.2));
                modes[match got.readout.mode {
                    Mode::Fracture => 0,
                    Mode::Extraction => 1,
                    Mode::Unknown => 2,
                }] += 1;
                unfit += usize::from(got.charge.fit < 0.5);
                if let Some((x, y)) = got.readout.label_at {
                    lab_x.push(x - got.search.label[0]);
                    lab_y.push(y - got.search.label[1]);
                }
                if let Some(o) = got.sections.optimal {
                    windows += 1;
                    win_from.push(o.from * 100.0);
                    win_to.push(o.to * 100.0);
                }
                if let Some(o) = out.as_mut() {
                    writeln!(
                        o,
                        "{}",
                        json!({
                            "t": t, "charge": got.charge.share, "fit": got.charge.fit,
                            "shift": [got.charge.shift.0, got.charge.shift.1],
                            "mode": mode_name(got.readout.mode),
                            "throttle": got.readout.throttle.map(|t| t.value),
                            "throttle_score": got.readout.throttle.map(|t| t.score),
                            "optimal": got.sections.optimal.map(|s| [s.from, s.to, s.score]),
                            "overcharge": got.sections.overcharge.map(|s| [s.from, s.to, s.score]),
                            "ref": { "charge": r.1, "throttle": r.2 },
                        })
                    )?;
                }
                if let Some(d) = setup.out.as_ref().filter(|_| n % 60 == 30) {
                    let mut img = image::RgbaImage::from_raw(w as u32, h as u32, buf.clone())
                        .context("the frame")?;
                    mark(&mut img, arc, &got);
                    let b = arc.bounds();
                    let crop = image::imageops::crop_imm(
                        &img,
                        (b[0] - 20).max(0) as u32,
                        (b[1] - 20).max(0) as u32,
                        b[2] as u32 + 260,
                        b[3] as u32 + 40,
                    )
                    .to_image();
                    let name = video.file_stem().map_or("video".into(), |s| s.to_string_lossy().replace(' ', "_"));
                    crop.save(d.join(format!("dump_{name}_{k:05}.png")))?;
                }
            }
        }
        k += 1;
    }
    let _ = ff.wait();
    if traced.is_none() {
        bail!("{}: no arc found on {k} frames", video.display());
    }
    println!("{}: {n} frames of the series", video.display());
    println!("charge within a point of the series: {within} of {n}");
    println!("throttle equal to the series: {thr} of {n}");
    println!(
        "mode: {} fracture, {} extraction, {} unknown; arc not under the curve: {unfit}",
        modes[0], modes[1], modes[2]
    );
    println!(
        "the label against locate's box carried over, min / median / max: dx {} px, dy {} px",
        spread(&mut lab_x),
        spread(&mut lab_y)
    );
    println!(
        "a window on {windows} frames: from {} %, to {} % (min / median / max)",
        spread(&mut win_from),
        spread(&mut win_to)
    );
    println!("{:.2} ms a frame", ms / n.max(1) as f32);
    Ok(())
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Cmd::Recording {
            dir,
            dump,
            baseline,
            traces,
            setup,
        } => recording(
            &mut Setup::new(&setup)?,
            &dir,
            &dump,
            baseline.as_deref(),
            traces.as_deref(),
        ),
        Cmd::Video {
            video: file,
            series,
            width,
            height,
            setup,
        } => video(&mut Setup::new(&setup)?, &file, &series, width, height),
    }
}
