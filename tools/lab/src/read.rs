//! `lab read`: the scan panel read on screenshots, scored against
//! hand-labelled truth.
//!
//! Scored like the first scaffold's `lab scan`: only truth entries of mode
//! `mining` and state `scanned`, a field per labelled value. Unlike it,
//! every such shot counts, found or not: a panel the registration misses
//! is a miss of every field.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result};
use image::RgbaImage;
use sc_screenscan::read::image::{Channel, Features};
use sc_screenscan::read::register::Registration;
use sc_screenscan::read::scan::{PanelState, Policy, Read, ScanRead, ScanReader, Trace};
use serde_json::Value;

use crate::session::{Readers, Session, frame, times};

/// The image files named, a folder's own images for a folder.
pub fn images(path: &Path) -> Result<Vec<PathBuf>> {
    if !path.is_dir() {
        return Ok(vec![path.to_path_buf()]);
    }
    let mut inside: Vec<PathBuf> = std::fs::read_dir(path)?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.extension().is_some_and(|x| {
                ["png", "jpg", "jpeg"]
                    .iter()
                    .any(|y| x.eq_ignore_ascii_case(y))
            })
        })
        .collect();
    inside.sort();
    Ok(inside)
}

/// A field's reads against the truth.
#[derive(Default, Clone, Copy)]
struct Count {
    of: u32,
    right: u32,
    wrong: u32,
    sure_right: u32,
    sure_wrong: u32,
}

/// What was read where the truth has a value: its text, and whether the
/// read is sure.
type Got = Option<(String, bool)>;

fn text<T>(r: &Option<Read<T>>, show: impl Fn(&T) -> String) -> Got {
    r.as_ref().map(|r| (show(&r.value), r.sure))
}

/// Whether a read says what the label says: numbers by value (`0%` is 0,
/// `12.50` is 12.5), names without case.
fn same(want: &str, got: &str) -> bool {
    let num = |s: &str| s.trim().trim_end_matches('%').parse::<f64>().ok();
    match (num(want), num(got)) {
        (Some(a), Some(b)) => (a - b).abs() < 0.005,
        _ => want.trim().eq_ignore_ascii_case(got.trim()),
    }
}

#[derive(Default)]
struct Score {
    /// field → [every shot, the shots whose HUD was registered]
    fields: BTreeMap<&'static str, [Count; 2]>,
    lines: Vec<String>,
}

impl Score {
    fn check(&mut self, field: &'static str, what: &str, want: &Value, got: Got, registered: bool) {
        // `?`: a value the labeller could not see
        let Some(want) = want.as_str().filter(|w| !w.contains('?')) else {
            return;
        };
        let right = got.as_ref().is_some_and(|g| same(want, &g.0));
        let sure = got.as_ref().is_some_and(|g| g.1);
        for c in self.fields.entry(field).or_default()[..=usize::from(registered)].iter_mut() {
            c.of += 1;
            c.right += u32::from(right);
            c.wrong += u32::from(!right && got.is_some());
            c.sure_right += u32::from(right && sure);
            c.sure_wrong += u32::from(!right && sure);
        }
        if !right {
            self.lines.push(format!(
                "    {what}: read {}{}, is {want:?}",
                got.as_ref()
                    .map_or("nothing".into(), |g| format!("{:?}", g.0)),
                if sure { " (SURE)" } else { "" }
            ));
        }
    }

    fn shot(&mut self, t: &Value, r: &ScanRead) {
        let reg = r.registration.is_some();
        let num = |v: &f32| format!("{v:.2}");
        self.check(
            "rock",
            "rock",
            &t["rock"],
            text(&r.rock, String::clone),
            reg,
        );
        self.check("mass", "mass", &t["mass"], text(&r.mass, num), reg);
        let resistance = text(&r.resistance, u8::to_string);
        self.check("resistance", "resistance", &t["resist"], resistance, reg);
        let instability = text(&r.instability, num);
        self.check("instability", "instability", &t["instab"], instability, reg);
        let difficulty = text(&r.difficulty, String::clone);
        self.check(
            "difficulty",
            "difficulty",
            &t["difficulty"],
            difficulty,
            reg,
        );
        let rows = t["rows"].as_array().map_or(&[][..], Vec::as_slice);
        for (i, row) in rows.iter().enumerate() {
            let got = r.rows.get(i);
            let pct = got.and_then(|g| text(&g.percent, num));
            self.check(
                "row percent",
                &format!("row {i} percent"),
                &row["pct"],
                pct,
                reg,
            );
            let name = got.and_then(|g| text(&g.name, String::clone));
            self.check(
                "row name",
                &format!("row {i} name"),
                &row["element"],
                name,
                reg,
            );
            let quality = got.and_then(|g| text(&g.quality, u16::to_string));
            self.check(
                "quality",
                &format!("row {i} quality"),
                &row["quality"],
                quality,
                reg,
            );
        }
        if r.rows.len() > rows.len() {
            self.lines.push(format!(
                "    {} rows read, {} shown",
                r.rows.len(),
                rows.len()
            ));
        }
    }

    fn print(&self) {
        let pc = |a: u32, b: u32| 100.0 * a as f32 / b.max(1) as f32;
        println!(
            "  {:<12} {:>5} {:>5} {:>5} {:>4} {:>5}   {:>10} {:>10}   {:>14}",
            "", "right", "wrong", "none", "of", "", "sure&wrong", "sure&right", "registered"
        );
        for (field, [all, reg]) in &self.fields {
            println!(
                "  {field:<12} {:>5} {:>5} {:>5} {:>4} {:>4.0}%   {:>10} {:>10}   {:>4}/{:<4} {:>3.0}%",
                all.right,
                all.wrong,
                all.of - all.right - all.wrong,
                all.of,
                pc(all.right, all.of),
                all.sure_wrong,
                all.sure_right,
                reg.right,
                reg.of,
                pc(reg.right, reg.of),
            );
        }
    }
}

/// The frame's bands as they were read, one under the other, three times
/// their size, each beside its ink map: screenshot pixels only.
fn sheet(img: &RgbaImage, trace: &[Trace]) -> Result<RgbaImage> {
    const ZOOM: usize = 3;
    let f = frame(img)?;
    let how = Policy::default().ink;
    let m = how.open / 2;
    let bands: Vec<_> = trace
        .iter()
        .map(|t| {
            let (g, (w, h)) = (t.grid, t.size);
            // the band with the context its ink is cut with
            let origin = [0, 1].map(|k| g.origin[k] - m as f32 * (g.right[k] + g.down[k]));
            let around = f.patch_along(
                origin,
                g.right,
                g.down,
                (w + 2 * m, h + 2 * m),
                Channel::Brightest,
            );
            let ink = Features::ink(&around, &how).crop(m, m, w, h);
            (around.crop(m, m, w, h), ink.map(|v| v * 255.0))
        })
        .collect();
    let w = bands.iter().map(|b| b.0.w).max().unwrap_or(1);
    let h: usize = bands.iter().map(|b| b.0.h + 2).sum();
    let mut out = RgbaImage::from_pixel(
        ((2 * w + 2) * ZOOM) as u32,
        (h.max(1) * ZOOM) as u32,
        [40, 0, 60, 255].into(),
    );
    let mut y0 = 0;
    for (value, ink) in &bands {
        for (b, x0) in [(value, 0), (ink, w + 2)] {
            for y in 0..b.h * ZOOM {
                for x in 0..b.w * ZOOM {
                    let v = b.get(x / ZOOM, y / ZOOM).clamp(0.0, 255.0) as u8;
                    out.put_pixel(
                        (x0 * ZOOM + x) as u32,
                        (y0 * ZOOM + y) as u32,
                        [v, v, v, 255].into(),
                    );
                }
            }
        }
        y0 += value.h + 2;
    }
    Ok(out)
}

/// The map's scale (frame px per nominal px) at the middle of the labels
/// that agree with it.
pub fn scale(reg: &Registration) -> f32 {
    let inliers: Vec<_> = reg.fits.iter().filter(|f| f.inlier).collect();
    let n = inliers.len().max(1) as f32;
    let mid = [0, 1].map(|k| inliers.iter().map(|f| f.nominal[k]).sum::<f32>() / n);
    reg.local(mid).0
}

/// The labelled shots as one view reads them, for `lab robust`.
#[derive(Default)]
pub struct Shots {
    score: Score,
    pub labelled: u32,
    pub registered: u32,
    /// Per registered shot: the map's [`scale`] and its rms, px.
    pub scales: Vec<f32>,
    pub rms: Vec<f32>,
    /// The tracked read of a shot with a panel, ms.
    pub tracked: Vec<f32>,
}

impl Shots {
    /// Scores one shot labelled `t` (mode `mining`, state `scanned`), read
    /// cold and then tracked; the cold read and its trace.
    pub fn shot(
        &mut self,
        reader: &ScanReader,
        img: &RgbaImage,
        t: &Value,
    ) -> Result<(ScanRead, Vec<Trace>, Vec<String>)> {
        let f = frame(img)?;
        let mut trace = Vec::new();
        let read = reader.read_traced(&f, None, Some(&mut trace));
        if let Some(reg) = &read.registration {
            let at = Instant::now();
            let again = reader.read(&f, Some(reg));
            if again.state == PanelState::Scanned {
                self.tracked.push(at.elapsed().as_secs_f32() * 1e3);
            }
            self.scales.push(scale(reg));
            self.rms.push(reg.rms());
        }
        self.labelled += 1;
        self.registered += u32::from(read.registration.is_some());
        let before = self.score.lines.len();
        self.score.shot(t, &read);
        let wrong = self.score.lines[before..].to_vec();
        Ok((read, trace, wrong))
    }

    /// Per field: right, wrong, none, sure and wrong.
    pub fn fields(&self) -> BTreeMap<&'static str, [u32; 4]> {
        self.score
            .fields
            .iter()
            .map(|(k, [c, _])| (*k, [c.right, c.wrong, c.of - c.right - c.wrong, c.sure_wrong]))
            .collect()
    }
}

/// Whether a truth entry is one `lab read` scores.
pub fn scored(t: &Value) -> bool {
    t["mode"] == "mining" && t["state"] == "scanned"
}

pub struct Args<'a> {
    pub path: &'a Path,
    pub truth: Option<&'a Path>,
    pub only: Option<&'a str>,
    pub out: Option<&'a Path>,
    pub tsv: Option<&'a Path>,
    pub verbose: bool,
}

pub fn run(session: &Session, a: &Args) -> Result<()> {
    let truth: Option<serde_json::Map<String, Value>> = a
        .truth
        .map(|p| -> Result<_> {
            let bytes = std::fs::read(p).with_context(|| format!("reading {}", p.display()))?;
            Ok(serde_json::from_slice(&bytes)?)
        })
        .transpose()?;
    let mut readers = Readers::new(session);
    let mut score = Score::default();
    let (mut cold, mut tracked, mut idle) = (Vec::new(), Vec::new(), Vec::new());
    let (mut labelled, mut registered, mut scanned) = (0, 0, 0);
    // labelled state → read state → shots
    let mut states: BTreeMap<String, BTreeMap<String, u32>> = BTreeMap::new();
    let mut tsv =
        String::from("frame\tfield\trow\ttext\tscore\tmargin\tby\tat0\tat1\ty\thome_x\thome_y\n");
    for path in images(a.path)? {
        let name = path
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        if a.only.is_some_and(|o| !name.contains(o)) {
            continue;
        }
        let entry = truth
            .as_ref()
            .and_then(|m| m.iter().find(|(k, _)| name.contains(k.as_str())));
        let img = image::open(&path).with_context(|| name.clone())?.to_rgba8();
        let reader = readers.of(&img)?;
        let f = frame(&img)?;
        let mut trace = Vec::new();
        let t = Instant::now();
        let read = reader.read_traced(&f, None, Some(&mut trace));
        let cold_ms = t.elapsed().as_secs_f32() * 1e3;
        cold.push(cold_ms);
        // the same frame again as the one after it would be read
        let mut again_ms = None;
        if let Some(reg) = &read.registration {
            let t = Instant::now();
            let again = reader.read(&f, Some(reg));
            let ms = t.elapsed().as_secs_f32() * 1e3;
            again_ms = Some(ms);
            match again.state {
                PanelState::Scanned => tracked.push(ms),
                _ => idle.push(ms),
            }
        }
        let key = entry.map_or(name.as_str(), |(k, _)| k.as_str());
        let is = entry.map(|(_, t)| {
            let s = |k: &str| t[k].as_str().unwrap_or("-").to_string();
            format!("{} {}", s("mode"), s("state"))
        });
        if let Some(is) = &is {
            *states
                .entry(is.clone())
                .or_default()
                .entry(format!("{:?}", read.state))
                .or_default() += 1;
        }
        let before = score.lines.len();
        let scored = entry.filter(|(_, t)| t["mode"] == "mining" && t["state"] == "scanned");
        if let Some((_, t)) = scored {
            labelled += 1;
            registered += u32::from(read.registration.is_some());
            scanned += u32::from(read.state == PanelState::Scanned);
            score.shot(t, &read);
        }
        let wrong = &score.lines[before..];
        if a.verbose || !wrong.is_empty() || scored.is_none() {
            let conditions = entry
                .and_then(|(_, t)| t["conditions"].as_array())
                .map(|c| {
                    c.iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default();
            println!(
                "{key}  {:?}{}  cold {cold_ms:.0} ms{}  [{}; {conditions}]",
                read.state,
                match &read.registration {
                    Some(r) => format!(
                        ", {:?} of {} labels, rms {:.2}",
                        r.model,
                        r.inliers(),
                        r.rms()
                    ),
                    None => ", HUD not found".into(),
                },
                again_ms.map_or(String::new(), |ms| format!(", again {ms:.1} ms")),
                is.as_deref().unwrap_or("not labelled"),
            );
            for line in wrong {
                println!("{line}");
            }
        }
        for t in &trace {
            if a.verbose {
                println!(
                    "      {:<11} {:<2} {:<18} score {:.2} margin {:+.2} {} at ({:.1}, {:.1}) y {:.1}, home {:?} of {:?}",
                    t.field,
                    t.row.map_or(String::new(), |r| r.to_string()),
                    t.text.as_deref().unwrap_or("-"),
                    t.score,
                    t.margin,
                    t.by,
                    t.at.0,
                    t.at.1,
                    t.y,
                    t.home,
                    t.size
                );
            }
            tsv += &format!(
                "{key}\t{}\t{}\t{}\t{:.3}\t{:.3}\t{}\t{:.1}\t{:.1}\t{:.1}\t{:.1}\t{:.1}\n",
                t.field,
                t.row.map_or(String::new(), |r| r.to_string()),
                t.text.as_deref().unwrap_or("-"),
                t.score,
                t.margin,
                t.by,
                t.at.0,
                t.at.1,
                t.y,
                t.home[0],
                t.home[1]
            );
        }
        if let Some(dir) = a.out
            && (a.only.is_some() || !wrong.is_empty())
        {
            std::fs::create_dir_all(dir)?;
            sheet(&img, &trace)?.save(dir.join(format!("{key}-bands.png")))?;
        }
    }
    if let Some(path) = a.tsv {
        std::fs::write(path, tsv)?;
    }
    println!();
    for (is, read) in &states {
        let as_read: Vec<String> = read.iter().map(|(s, n)| format!("{n} {s}")).collect();
        println!("labelled {is}: read {}", as_read.join(", "));
    }
    if truth.is_some() {
        println!(
            "\n{labelled} shots labelled mining, scanned: HUD registered on {registered}, panel read as scanned on {scanned}"
        );
        score.print();
    }
    println!("\ntime per frame, registration and panel:");
    println!("  cold (the whole frame searched): {}", times(&mut cold));
    println!("  tracked, panel read:             {}", times(&mut tracked));
    println!("  tracked, no panel:               {}", times(&mut idle));
    Ok(())
}
