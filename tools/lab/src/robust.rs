//! `lab robust`: the two scorings under views a hair apart.
//!
//! A reader that reads one view's exact pixels and not a view that places
//! the panel within a fifth of a pixel of it will not carry to another
//! ship, size or FOV. So the labelled screenshots (`lab read`'s scoring)
//! and a labelled recording (`lab replay`'s) are read under a set of
//! views at once, each frame decoded once, and every view's scores are
//! tabled side by side: right, wrong, none and sure-and-wrong per field,
//! and the scale and rms the registration found the HUD at.
//!
//! `--diff a,b` prints, per screenshot field that one view reads right
//! and the other not, both views' traces: what changed under it.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use anyhow::{Context, Result, bail};
use image::RgbaImage;
use sc_screenscan::read::scan::{ScanReader, Trace};
use serde_json::Value;

use crate::read::{Shots, images, scored};
use crate::replay::{Run, Summary, Truth, frames};
use crate::session::{Session, ViewArgs, shrunk};

/// One view the scorings run under.
pub struct Variant {
    pub name: String,
    pub view: ViewArgs,
    /// The frames shrunk by this before reading, the view at their size.
    pub shrink: Option<f32>,
}

/// The views a robust reader must read alike: the session's own, the
/// player's true view and the one that places the scan panel within
/// 0.15 px of the 65° stand-in, the eye a millimetre and five off, the FOV
/// a degree off, and the frames at 1920x1080.
pub fn variants(base: ViewArgs) -> Vec<Variant> {
    let at = |name: &str, fov: f32, eye: f32| Variant {
        name: name.into(),
        view: ViewArgs {
            player: false,
            fov: Some(fov),
            eye_correction: Some(eye),
        },
        shrink: None,
    };
    vec![
        Variant {
            name: "base".into(),
            view: base,
            shrink: None,
        },
        at("65 +0", 65.0, 0.0),
        at("63.09 -21mm", 63.09, -0.021),
        at("63.09 -20.24mm", 63.09, -0.02024),
        at("65 +1mm", 65.0, 0.001),
        at("65 -1mm", 65.0, -0.001),
        at("65 +5mm", 65.0, 0.005),
        at("65 -5mm", 65.0, -0.005),
        at("64 +0", 64.0, 0.0),
        at("66 +0", 66.0, 0.0),
        Variant {
            name: "base 1080p".into(),
            view: base,
            shrink: Some(0.75),
        },
    ]
}

pub struct Args<'a> {
    pub shots: Option<&'a Path>,
    pub truth: Option<&'a Path>,
    pub recording: Option<&'a Path>,
    pub recording_truth: Option<&'a Path>,
    /// Only the variants whose name is one of these.
    pub only: &'a [String],
    /// Two variants' names: their differing screenshot reads, traced.
    pub diff: &'a [String],
    pub limit: usize,
}

/// The readers of a run: one per variant and frame size.
struct Readers<'s> {
    session: &'s Session,
    by: HashMap<(usize, u32, u32), ScanReader<'s>>,
}

impl<'s> Readers<'s> {
    fn of(&mut self, v: usize, view: &ViewArgs, img: &RgbaImage) -> Result<&ScanReader<'s>> {
        let key = (v, img.width(), img.height());
        if !self.by.contains_key(&key) {
            let r = self.session.reader_as(view, key.1, key.2, false)?;
            self.by.insert(key, r);
        }
        Ok(&self.by[&key])
    }
}

/// `img` as variant `v` sees it.
fn as_seen<'i>(
    img: &'i RgbaImage,
    v: &Variant,
    cache: &'i mut HashMap<u32, RgbaImage>,
) -> &'i RgbaImage {
    match v.shrink {
        None => img,
        Some(k) => cache
            .entry(k.to_bits())
            .or_insert_with(|| shrunk(img, k)),
    }
}

fn median(v: &[f32]) -> f32 {
    let mut v = v.to_vec();
    v.sort_by(f32::total_cmp);
    v.get(v.len() / 2).copied().unwrap_or(f32::NAN)
}

fn p95(v: &[f32]) -> f32 {
    let mut v = v.to_vec();
    v.sort_by(f32::total_cmp);
    v.get(v.len() * 95 / 100).copied().unwrap_or(f32::NAN)
}

pub fn run(session: &Session, a: &Args) -> Result<()> {
    let all = variants(session.view());
    let chosen: Vec<&Variant> = all
        .iter()
        .filter(|v| a.only.is_empty() || a.only.contains(&v.name))
        .collect();
    if chosen.is_empty() {
        bail!(
            "no such variant; there are: {}",
            all.iter().map(|v| v.name.as_str()).collect::<Vec<_>>().join(", ")
        );
    }
    for v in &chosen {
        let view = v.view.view(&session.hud, [2560.0, 1440.0])?;
        eprintln!(
            "variant {:<16} FOV {:.2}, eye correction {:+.5} m{}",
            v.name,
            view.vertical_fov,
            view.eye_correction,
            v.shrink.map_or(String::new(), |k| format!(", frames x{k}"))
        );
    }
    // the pairs compared: two named, or one against every other
    let find = |n: &String| {
        chosen
            .iter()
            .position(|v| v.name == *n)
            .ok_or_else(|| anyhow::anyhow!("--diff: {n} is not among the variants run"))
    };
    let pairs: Vec<[usize; 2]> = match a.diff {
        [] => Vec::new(),
        [x] => {
            let i = find(x)?;
            (0..chosen.len()).filter(|&j| j != i).map(|j| [i, j]).collect()
        }
        [x, y] => vec![[find(x)?, find(y)?]],
        _ => bail!("--diff takes one or two variant names"),
    };
    let mut causes: Vec<BTreeMap<&'static str, u32>> = vec![BTreeMap::new(); pairs.len()];
    let mut readers = Readers {
        session,
        by: HashMap::new(),
    };

    let mut shots: Vec<Shots> = chosen.iter().map(|_| Shots::default()).collect();
    if let (Some(dir), Some(truth)) = (a.shots, a.truth) {
        let bytes = std::fs::read(truth).with_context(|| format!("reading {}", truth.display()))?;
        let truth: serde_json::Map<String, Value> = serde_json::from_slice(&bytes)?;
        for path in images(dir)? {
            let name = path
                .file_name()
                .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            let Some((key, t)) = truth.iter().find(|(k, _)| name.contains(k.as_str())) else {
                continue;
            };
            if !scored(t) {
                continue;
            }
            let img = image::open(&path).with_context(|| name.clone())?.to_rgba8();
            let mut small = HashMap::new();
            let mut seen: Vec<(Vec<Trace>, Vec<String>)> = Vec::new();
            let mut maps = Vec::new();
            for (i, v) in chosen.iter().enumerate() {
                let img = as_seen(&img, v, &mut small);
                let reader = readers.of(i, &v.view, img)?;
                let (read, trace, wrong) = shots[i].shot(reader, img, t)?;
                // where the mass's text hangs in the frame: one point of
                // the map at the panel
                let mass = trace.iter().find(|t| t.field == "mass").map(|t| {
                    let g = &t.grid;
                    [0, 1].map(|k| g.origin[k] + t.home[0] * g.right[k] + t.home[1] * g.down[k])
                });
                maps.push(match (&read.registration, mass) {
                    (Some(r), Some(m)) => format!(
                        "{:?} {} rms {:.2} conf {:.1} scale {:.4} mass at ({:.2}, {:.2})",
                        r.model,
                        r.inliers(),
                        r.rms(),
                        r.confidence,
                        crate::read::scale(r),
                        m[0],
                        m[1]
                    ),
                    (Some(r), None) => format!(
                        "{:?} {} rms {:.2} conf {:.1}, {:?}",
                        r.model,
                        r.inliers(),
                        r.rms(),
                        r.confidence,
                        read.state
                    ),
                    (None, _) => "not found".into(),
                });
                seen.push((trace, wrong));
            }
            if !pairs.is_empty() {
                println!("{key} registrations:");
                for (v, m) in chosen.iter().zip(&maps) {
                    println!("    {:<16} {m}", v.name);
                }
            }
            for (pair, sum) in pairs.iter().zip(&mut causes) {
                for (cause, n) in flips(key, &chosen, *pair, &seen) {
                    *sum.entry(cause).or_insert(0) += n;
                }
            }
        }
    }

    let mut replays: Vec<Option<Summary>> = chosen.iter().map(|_| None).collect();
    if let (Some(dir), Some(truth)) = (a.recording, a.recording_truth) {
        let truth = Truth::load(truth)?;
        let cfg = sc_screenscan::session::Config::default();
        let mut runs: Vec<Run> = chosen
            .iter()
            .map(|v| Run::new(session, v.view, cfg.clone(), false))
            .collect();
        let mut whole = 0;
        for (name, at, theirs) in frames(dir)? {
            if whole >= a.limit {
                break;
            }
            let img = image::open(dir.join(&name))
                .with_context(|| name.clone())?
                .to_rgba8();
            // the recording's crops of the panel are no whole frames
            if img.width() < 1000 {
                continue;
            }
            whole += 1;
            let mut small = HashMap::new();
            for (run, v) in runs.iter_mut().zip(&chosen) {
                let img = as_seen(&img, v, &mut small);
                run.feed(&name, at, &theirs, img, false, &truth)?;
            }
        }
        for (slot, run) in replays.iter_mut().zip(runs) {
            *slot = Some(run.finish(&truth));
        }
    }

    if !pairs.is_empty() {
        println!(
            "\nscreenshot fields read right on one side only, by what differed under them: lost (no read: the HUD or the panel not found), map (the registration 0.5 px or 0.5 % apart), layout (template size or band), sampling (all that alike)"
        );
        for ([x, y], sum) in pairs.iter().zip(&causes) {
            let line: Vec<String> = sum.iter().map(|(c, n)| format!("{c} {n}")).collect();
            println!(
                "  {:<16} vs {:<16} {}",
                chosen[*x].name,
                chosen[*y].name,
                line.join(", ")
            );
        }
    }
    table(&chosen, &shots, &replays);
    Ok(())
}

/// The screenshot fields one of two variants reads right and the other
/// not (or reads otherwise), with what each saw.
fn flips(
    key: &str,
    chosen: &[&Variant],
    [x, y]: [usize; 2],
    seen: &[(Vec<Trace>, Vec<String>)],
) -> BTreeMap<&'static str, u32> {
    // a wrong line's field: "row 2 percent: read ..." → ("percent", Some(2))
    let field_of = |line: &str| -> Option<(String, Option<usize>)> {
        let what = line.trim().split(':').next()?;
        let parts: Vec<&str> = what.split(' ').collect();
        match parts.as_slice() {
            ["row", i, f] => Some((f.to_string(), i.parse().ok())),
            [f] => Some((f.to_string(), None)),
            _ => None,
        }
    };
    let mut why = BTreeMap::new();
    let (a, b) = (&seen[x].1, &seen[y].1);
    let mut fields: Vec<(String, Option<usize>)> = a
        .iter()
        .filter(|l| !b.contains(l))
        .chain(b.iter().filter(|l| !a.contains(l)))
        .filter_map(|l| field_of(l))
        .collect();
    fields.sort();
    fields.dedup();
    for (field, row) in fields {
        let traced = [x, y].map(|s| seen[s].0.iter().find(|t| t.field == field && t.row == row));
        let mut apart = String::new();
        let cause = match traced {
            [Some(p), Some(q)] => {
                // where the text hangs in the frame, and how tall the
                // templates stand there: the same for one map
                let home = |t: &Trace| {
                    let g = &t.grid;
                    [0, 1].map(|k| g.origin[k] + t.home[0] * g.right[k] + t.home[1] * g.down[k])
                };
                let tall = |t: &Trace| t.px * t.grid.down[0].hypot(t.grid.down[1]);
                let (hp, hq) = (home(p), home(q));
                let off = (hp[0] - hq[0]).hypot(hp[1] - hq[1]);
                apart = format!(
                    " home {off:.2} px apart, sizes {:+.2} %",
                    (tall(q) / tall(p) - 1.0) * 100.0
                );
                if off > 0.5 || (tall(p) / tall(q) - 1.0).abs() > 0.005 {
                    "map"
                } else if p.px != q.px || p.home != q.home || p.size != q.size {
                    "layout"
                } else {
                    "sampling"
                }
            }
            _ => "lost",
        };
        *why.entry(cause).or_insert(0) += 1;
        println!(
            "{key} {field}{} [{cause}]{apart}",
            row.map_or(String::new(), |r| format!(" row {r}"))
        );
        for (i, side) in [x, y].into_iter().enumerate() {
            let wrong = seen[side]
                .1
                .iter()
                .find(|l| field_of(l).is_some_and(|f| f.0 == field && f.1 == row));
            let t = seen[side].0.iter().find(|t| t.field == field && t.row == row);
            let name = &chosen[side].name;
            match t {
                Some(t) => println!(
                    "  {}{name:<16} {:<10} score {:.3} margin {:+.3} by {} at ({:.2}, {:.2}) y {:.2} home ({:.2}, {:.2}) px {:.2} origin ({:.3}, {:.3}) right ({:.5}, {:.5}) down ({:.5}, {:.5}) {}",
                    if i == 0 { "A " } else { "B " },
                    t.text.as_deref().unwrap_or("-"),
                    t.score,
                    t.margin,
                    t.by,
                    t.at.0,
                    t.at.1,
                    t.y,
                    t.home[0],
                    t.home[1],
                    t.px,
                    t.grid.origin[0],
                    t.grid.origin[1],
                    t.grid.right[0],
                    t.grid.right[1],
                    t.grid.down[0],
                    t.grid.down[1],
                    wrong.map_or("right".to_string(), |w| w.trim().to_string()),
                ),
                None => println!(
                    "  {}{name:<16} not traced {}",
                    if i == 0 { "A " } else { "B " },
                    wrong.map_or("right".to_string(), |w| w.trim().to_string())
                ),
            }
        }
    }
    why
}

fn table(chosen: &[&Variant], shots: &[Shots], replays: &[Option<Summary>]) {
    let width = chosen.iter().map(|v| v.name.len()).max().unwrap_or(4).max(8);
    if shots.iter().any(|s| s.labelled > 0) {
        let fields: Vec<&'static str> = {
            let mut f: Vec<&'static str> =
                shots.iter().flat_map(|s| s.fields().into_keys()).collect();
            f.sort();
            f.dedup();
            f
        };
        println!("\nscreenshots: right/wrong/none, !n sure and wrong; registration scale and rms (median); tracked panel read ms (median, p95)");
        print!("{:<width$}", "");
        for f in &fields {
            print!(" {f:>15}");
        }
        println!("  {:>5} {:>6} {:>5} {:>11}", "reg", "scale", "rms", "ms");
        for (v, s) in chosen.iter().zip(shots) {
            print!("{:<width$}", v.name);
            let got = s.fields();
            for f in &fields {
                let c = got.get(f).copied().unwrap_or_default();
                let cell = format!(
                    "{}/{}/{}{}",
                    c[0],
                    c[1],
                    c[2],
                    if c[3] > 0 { format!(" !{}", c[3]) } else { String::new() }
                );
                print!(" {cell:>15}");
            }
            println!(
                "  {:>2}/{:<2} {:>6.4} {:>5.2} {:>5.1} {:>5.1}",
                s.registered,
                s.labelled,
                median(&s.scales),
                median(&s.rms),
                median(&s.tracked),
                p95(&s.tracked)
            );
        }
    }
    if replays.iter().any(Option::is_some) {
        let kinds: Vec<&'static str> = {
            let mut k: Vec<&'static str> = replays
                .iter()
                .flatten()
                .flat_map(|s| s.raw.keys().copied())
                .collect();
            k.sort();
            k.dedup();
            k
        };
        println!("\nrecording, raw reads per frame: right/wrong/none, !n sure and wrong; settled and wrong; mass settled right after (median readings); registered frames; scale, rms; tracked panel read ms");
        print!("{:<width$}", "");
        for k in &kinds {
            print!(" {k:>17}");
        }
        println!(" {:>5} {:>4} {:>7} {:>6} {:>5} {:>11}", "SW", "mass", "reg", "scale", "rms", "ms");
        for (v, s) in chosen.iter().zip(replays) {
            let Some(s) = s else { continue };
            print!("{:<width$}", v.name);
            for k in &kinds {
                let c = s.raw.get(k).copied().unwrap_or_default();
                let cell = format!(
                    "{}/{}/{}{}",
                    c[0],
                    c[1],
                    c[2],
                    if c[3] > 0 { format!(" !{}", c[3]) } else { String::new() }
                );
                print!(" {cell:>17}");
            }
            println!(
                " {:>5} {:>4} {:>3}/{:<3} {:>6.4} {:>5.2} {:>5.1} {:>5.1}",
                s.settled_wrong,
                s.mass_settles.map_or("-".into(), |m| m.to_string()),
                s.registered[0],
                s.registered[1],
                median(&s.scales),
                median(&s.rms),
                median(&s.tracked),
                p95(&s.tracked)
            );
        }
    }
}
