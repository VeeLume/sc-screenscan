//! Ignored-by-default checks of the mining HUD's gauge readers
//! (`read::arc`, `read::gauge`) against real captures, seeded from the
//! locate layer: the same material and bars as Starlume's
//! `tests/real_readout.rs` and `tests/real_arc.rs`.
//!
//! Needs the game's fonts, a cooked Golem HUD (cooked on first use, a
//! minute or two), and:
//! - `SCREENSCAN_GAUGE_RECORDING`: the 2026-12-09 overlay recording
//!   (`...\starlume-dev\mining\recordings\2026-12-09_19-27-45`);
//! - `SCREENSCAN_RECORDINGS`: the folder with the 2026-10-17 videos and
//!   their reference series (`starlume-ocr/calib/*/series2.csv`), and
//!   ffmpeg on PATH.
//!
//! ```text
//! SCREENSCAN_P4K="C:\Games\StarCitizen\LIVE\Data.p4k" \
//! SCREENSCAN_GAUGE_RECORDING="%APPDATA%\starlume-dev\mining\recordings\2026-12-09_19-27-45" \
//! SCREENSCAN_RECORDINGS="D:\Recordings\Gaming" \
//!   cargo test -p sc-screenscan --release --test real_gauges -- --ignored --nocapture
//! ```
//! `SCREENSCAN_FOV` (default 65, the stand-in the readers are tuned to)
//! and `SCREENSCAN_EYE_CORRECTION` (metres along the view, default 0) are
//! the view the HUD is located with, `SCREENSCAN_CACHE` where cooked data
//! is kept.

use std::io::{BufRead, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use sc_screenscan::read::arc::{Arc, Charge, Sections, Seed};
use sc_screenscan::read::font::{Font, Fonts};
use sc_screenscan::read::gauge::{
    Forms, Labels, Mode, Readout, ReadoutReader, ReadoutStyle, Search, readout_font,
};
use sc_screenscan::read::image::Frame;
use sc_screenscan::read::register::texts_from;
use sc_screenscan::read::scan::keys;
use sc_screenscan::{Body, EyeFrom, Hud, Mining, TextStyle, View};
use serde_json::Value;

const W: usize = 2560;
const H: usize = 1440;
/// How far around locate's rect the arc is looked for, and around its
/// carried-over place the readout's label, px at the reference size.
const ARC_REACH: [f32; 2] = [80.0, 50.0];
const READOUT_REACH: [f32; 2] = [40.0, 36.0];

/// What the locate layer says about the Golem's gauge at 2560x1440.
struct Placed {
    arc: [f32; 4],
    label: [f32; 4],
    arc_card: f32,
    value_style: TextStyle,
    label_style: TextStyle,
    font: Font,
    forms: Forms,
}

fn env(key: &str) -> PathBuf {
    PathBuf::from(std::env::var_os(key).unwrap_or_else(|| panic!("set {key}")))
}

fn placed() -> Placed {
    let cache = std::env::var_os("SCREENSCAN_CACHE").map_or_else(
        || {
            std::env::var_os("LOCALAPPDATA")
                .map_or_else(std::env::temp_dir, PathBuf::from)
                .join("sc-screenscan")
        },
        PathBuf::from,
    );
    let hud = Hud::cook("DRAK_Golem", &cache).expect("the Golem's HUD");
    let var = |k: &str, d: f32| std::env::var(k).map_or(d, |v| v.parse().expect(k));
    let view = View {
        eye: EyeFrom::Body(Body::Female),
        seat: None,
        vertical_fov: var("SCREENSCAN_FOV", 65.0),
        viewport: [W as f32, H as f32],
        eye_correction: var("SCREENSCAN_EYE_CORRECTION", 0.0),
    };
    let located = hud.locate(&view);
    let find = |m: Mining| *located.find(m).unwrap_or_else(|| panic!("no {m:?}"));
    let rect = |m: Mining| {
        let r = find(m).rect;
        [r.x, r.y, r.w, r.h]
    };
    let style = |m: Mining| find(m).element.text.clone().expect("a text style");
    let p4k = env("SCREENSCAN_P4K");
    let fonts = Fonts::load_from(&p4k).expect("the font movie");
    let texts = texts_from(&p4k, keys(&hud)).expect("the install's texts");
    let bound = |m: Mining| {
        find(m)
            .element
            .bound
            .clone()
            .unwrap_or_else(|| panic!("{m:?}: no bound text"))
    };
    let forms = Forms::from_data(
        &bound(Mining::LaserPercentage),
        &bound(Mining::ExtractionPercentage),
        &texts,
    )
    .expect("the readout's number forms");
    Placed {
        arc: rect(Mining::ChargeArc),
        label: rect(Mining::LaserTitle),
        arc_card: find(Mining::ChargeArc).element.place.rect()[3],
        value_style: style(Mining::LaserPercentage),
        label_style: style(Mining::LaserTitle),
        font: readout_font(&fonts).expect("Audimat Mono").clone(),
        forms,
    }
}

impl Placed {
    fn reader(&self, arc: &Arc) -> ReadoutReader {
        let scale = arc.card_scale(self.arc_card);
        let style = ReadoutStyle::from_data(&self.value_style, &self.label_style, scale)
            .expect("font sizes in the data");
        ReadoutReader::new(&self.font, &style, &Labels::default(), &self.forms).expect("rendered")
    }

    /// One frame's reading; `origin` is the frame's place on the screen
    /// (a crop's top-left), `arc` already moved into the frame.
    fn read(
        &self,
        frame: &Frame,
        arc: &Arc,
        reader: &ReadoutReader,
        origin: (i32, i32),
    ) -> (Charge, Sections, Readout) {
        let moved = |b: [f32; 4]| [b[0] - origin.0 as f32, b[1] - origin.1 as f32, b[2], b[3]];
        let c = arc.charge(frame);
        let k = arc.scale();
        let search = Search {
            label: arc.place(c.shift, moved(self.arc), moved(self.label)),
            reach: [READOUT_REACH[0] * k, READOUT_REACH[1] * k],
        };
        let hud = reader.read(frame, &search, Some((arc, c.shift)));
        (c, arc.sections(frame, c.shift), hud)
    }
}

fn open(path: &Path) -> image::RgbaImage {
    image::open(path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .to_rgba8()
}

fn frame_of(img: &image::RgbaImage) -> Frame<'_> {
    Frame::rgba(img.as_raw(), img.width() as usize, img.height() as usize).expect("a whole image")
}

/// The labelled frames of the 2026-12-09 recording in extraction mode, by
/// frame number (the rest are in fracture mode): every sixth kept arc
/// frame was labelled by eye for Starlume's `tests/real_readout.rs`.
fn extraction(frame: u32) -> bool {
    (887..=950).contains(&frame) || (1265..=1283).contains(&frame) || frame >= 1463
}

#[test]
#[ignore = "needs the game install and the 2026-12-09 recording"]
fn the_recording_names_the_mode_and_reads_the_throttle() {
    let dir = env("SCREENSCAN_GAUGE_RECORDING");
    let placed = placed();
    let lines =
        std::io::BufReader::new(std::fs::File::open(dir.join("reads.jsonl")).expect("reads.jsonl"));
    let mut traced: Vec<(Arc, Option<ReadoutReader>)> = Vec::new();
    let mut kept = 0usize;
    // labelled frames: (fracture, extraction) seen, named right, named
    // wrong; fracture frames with a throttle, with a window; extraction
    // frames with a rate
    let (mut seen, mut right, mut wrong) = ([0; 2], [0; 2], 0);
    let (mut throttle, mut windows, mut rates) = (0, 0, 0);
    for line in lines.lines() {
        let rec: Value = serde_json::from_str(&line.expect("line")).expect("json");
        let Some(file) = rec["frame"].as_str() else {
            continue;
        };
        match rec["kind"].as_str() {
            // as Starlume's overlay traced: where it read an upright panel
            Some("scan") if rec["reading"]["panel"]["angle"].as_f64() == Some(0.0) => {
                let img = open(&dir.join(file));
                let seed = Seed {
                    rect: placed.arc,
                    reach: ARC_REACH,
                };
                if let Some(a) = Arc::find(&frame_of(&img), &seed) {
                    traced.push((a, None));
                }
            }
            Some("arc") => {
                kept += 1;
                let number: u32 = file[..5].parse().expect("frame number");
                // every sixth is labelled; 01132 is "20% LASER" beside a
                // well-charged arc, which the overlay left unread
                let labelled = (kept - 1).is_multiple_of(6);
                if !labelled && number != 1132 {
                    continue;
                }
                let r: Vec<i32> = rec["region"]
                    .as_array()
                    .expect("region")
                    .iter()
                    .filter_map(|v| v.as_i64())
                    .map(|v| v as i32)
                    .collect();
                // The recording copied the rectangle of the arc Starlume
                // had traced (10 px above and below it, 16 left): the
                // nearest trace here, of equals the newest.
                let off = |a: &Arc| {
                    (a.top - (r[1] + 10)).abs()
                        + (a.bottom - (r[1] + r[3] - 10)).abs()
                        + (a.span_x().0 - 16.0 - r[0] as f32).abs().round() as i32
                };
                let i = (0..traced.len())
                    .rev()
                    .min_by_key(|&i| off(&traced[i].0))
                    .filter(|&i| off(&traced[i].0) <= 8)
                    .unwrap_or_else(|| panic!("{file}: no traced arc has its region"));
                let (whole, reader) = &mut traced[i];
                let reader = reader.get_or_insert_with(|| placed.reader(whole));
                let img = open(&dir.join(file));
                let local = whole.translated(-r[0], -r[1]);
                let (c, sections, hud) =
                    placed.read(&frame_of(&img), &local, reader, (r[0], r[1]));
                if number == 1132 {
                    assert_eq!(hud.throttle.map(|t| t.value), Some(20), "{file}: {hud:?}");
                    assert!((c.share - 0.706).abs() < 0.01, "{file}: charge {}", c.share);
                    // by eye: the window from the OPTIMAL marker up to the
                    // OVERCHARGE one, the fill just inside it
                    let w = sections.optimal.expect("a window");
                    assert!(
                        (w.from - 0.55).abs() < 0.02 && (w.to - 0.73).abs() < 0.02,
                        "{file}: {w:?}"
                    );
                    assert!(c.share > w.from && c.share < w.to);
                }
                if !labelled {
                    continue;
                }
                let m = usize::from(extraction(number));
                seen[m] += 1;
                let named = [hud.mode == Mode::Fracture, hud.mode == Mode::Extraction];
                if named[m] {
                    right[m] += 1;
                } else if named[1 - m] {
                    wrong += 1;
                    println!("{file}: named the other mode ({hud:?})");
                }
                if m == 0 {
                    throttle += usize::from(hud.throttle.is_some_and(|t| t.score >= 0.6));
                    windows += usize::from(sections.optimal.is_some());
                    assert_eq!(hud.rate, None, "{file}: a rate in fracture mode");
                } else {
                    assert_eq!(hud.throttle, None, "{file}: a throttle in extraction mode");
                    assert_eq!(sections.optimal, None, "{file}: a window on the cargo gauge");
                    rates += usize::from(hud.rate.is_some_and(|r| r.score >= 0.6));
                }
            }
            _ => {}
        }
    }
    println!(
        "fracture {} of {} named, extraction {} of {}, {wrong} wrong; throttle on {throttle} fracture frames, a window on {windows}; a rate on {rates} extraction frames",
        right[0], seen[0], right[1], seen[1]
    );
    assert_eq!(seen, [138, 51], "the labelled frames");
    assert_eq!(wrong, 0);
    // Starlume's bars: 3 fracture frames may stay unknown (cut by the
    // capture's edge, over a bright planet, blurred by a fast turn)
    assert!(right[0] >= 134 && right[1] >= 50, "{right:?}");
    assert!(throttle >= 134, "throttle on {throttle} of 138");
}

/// The |charge - reference| of every frame the reference covers, in
/// points, and how many throttle readings agree with it.
fn diffs(placed: &Placed, video: &Path, reference: &Path) -> (Vec<f32>, usize) {
    const FPS: f32 = 4.0;
    let refs: Vec<(f32, f32, i32)> = std::fs::read_to_string(reference)
        .expect("reference series")
        .lines()
        .skip(1)
        .map(|l| {
            let c: Vec<&str> = l.split(',').collect();
            (
                c[0].parse().unwrap(),
                c[1].parse().unwrap(),
                c[2].parse().unwrap(),
            )
        })
        .collect();
    let mut ff = Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(video)
        .args([
            "-vf",
            &format!("fps={FPS}"),
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
            "-",
        ])
        .stdout(Stdio::piped())
        .spawn()
        .expect("ffmpeg on PATH");
    let mut out = ff.stdout.take().unwrap();
    let mut buf = vec![0u8; W * H * 4];
    let mut traced: Option<(Arc, ReadoutReader)> = None;
    let (mut k, mut d, mut thr) = (0usize, Vec::new(), 0);
    while out.read_exact(&mut buf).is_ok() {
        let frame = Frame::rgba(&buf, W, H).unwrap();
        if traced.is_none() {
            let seed = Seed {
                rect: placed.arc,
                reach: ARC_REACH,
            };
            // on an empty track: the fill would pull the trace off the line
            if let Some(a) = Arc::find(&frame, &seed).filter(|a| a.charge(&frame).at.is_none()) {
                let reader = placed.reader(&a);
                traced = Some((a, reader));
            }
        }
        if let Some((arc, reader)) = &traced {
            let t = k as f32 / FPS;
            if let Some(r) = refs.iter().find(|r| (r.0 - t).abs() < 0.01) {
                let (c, _, hud) = placed.read(&frame, arc, reader, (0, 0));
                d.push((c.share * 100.0 - r.1).abs());
                thr += usize::from(hud.throttle.is_some_and(|t| t.value as i32 == r.2));
            }
        }
        k += 1;
    }
    let _ = ff.wait();
    (d, thr)
}

#[test]
#[ignore = "needs the game install, the 2026-10-17 videos and ffmpeg"]
fn the_videos_match_the_prototype_series() {
    let dir = env("SCREENSCAN_RECORDINGS");
    let placed = placed();
    // the copper recording's busy rock costs a few throttle frames, and
    // the prototype's series was wrong on some
    for (video, calib, thr_share) in [
        ("2026-10-17 03-57-57.mp4", "copper-03-57-57", 85),
        ("2026-10-17 04-04-06.mp4", "laranite-04-04-06", 99),
    ] {
        let (d, thr) = diffs(
            &placed,
            &dir.join(video),
            &dir.join("starlume-ocr/calib")
                .join(calib)
                .join("series2.csv"),
        );
        let within = d.iter().filter(|&&x| x <= 1.0).count();
        println!(
            "{video}: {} frames, charge {within} within 1 pt, throttle {thr} agree",
            d.len()
        );
        assert!(
            d.len() > 200,
            "{video}: the arc was found on too few frames"
        );
        assert!(
            within * 100 >= d.len() * 98,
            "{video}: {within} of {} within 1 pt",
            d.len()
        );
        assert!(
            thr * 100 >= d.len() * thr_share,
            "{video}: throttle {thr} of {} agree",
            d.len()
        );
    }
}
