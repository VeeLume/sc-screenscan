//! The scan panel on screenshots: timings, accuracy against known values,
//! and what the readers see.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use sc_screenscan::mining_hud::panel_crop;
use sc_screenscan::vision::Features;
use sc_screenscan::{Frame, RockModel, ScanReading, mining_hud::Search};
use serde_json::{Value, json};

use crate::Bench;
use crate::report::{Out, Times};

/// The image files named, folders opened (not searched below).
pub fn images(paths: &[PathBuf]) -> Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    for p in paths {
        if p.is_dir() {
            let mut inside: Vec<PathBuf> = std::fs::read_dir(p)?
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
            out.extend(inside);
        } else {
            out.push(p.clone());
        }
    }
    Ok(out)
}

/// Right and total per field, and the wrong values no check flagged.
#[derive(Default)]
struct Score {
    fields: BTreeMap<&'static str, (u32, u32)>,
    unflagged: Vec<String>,
}

impl Score {
    fn add(&mut self, field: &'static str, right: bool) {
        let f = self.fields.entry(field).or_default();
        f.0 += u32::from(right);
        f.1 += 1;
    }

    fn print(&self, shots: usize, found: usize) {
        println!("\npanel found {found} of {shots} labelled");
        for (name, (right, total)) in &self.fields {
            println!(
                "{name:<12} {right:>4} of {total:<4} {:>5.1} %",
                100.0 * f64::from(*right) / f64::from((*total).max(1))
            );
        }
        println!("wrong and not flagged unsure: {}", self.unflagged.len());
        for u in &self.unflagged {
            println!("  {u}");
        }
    }
}

fn number(v: &Value) -> Option<f32> {
    v.as_str()?.trim().trim_end_matches('%').parse().ok()
}

/// Score one reading against its truth entry. Fields are only counted on
/// found panels.
fn score(s: &mut Score, shot: &str, t: &Value, r: &ScanReading) {
    let mut check = |field: &'static str, flag: &str, want: String, got: String| {
        let right = want == got;
        s.add(field, right);
        // a value read, wrong, and no check doubting it
        if !right && got != "-" && !r.unsure.iter().any(|u| u == flag) {
            s.unflagged
                .push(format!("{shot}: {flag} read {got}, is {want}"));
        }
    };
    let num = |v: Option<f32>| v.map_or("-".to_string(), |v| format!("{v:.2}"));
    let text = |v: Option<&str>| v.map_or("-".to_string(), str::to_uppercase);
    for (field, key, got) in [
        ("mass", "mass", r.mass),
        ("resistance", "resist", r.resistance),
        ("instability", "instab", r.instability),
    ] {
        if let Some(want) = number(&t[key]) {
            check(field, field, num(Some(want)), num(got));
        }
    }
    for (field, key, got) in [
        ("rock name", "rock", r.rock_name.as_deref()),
        ("difficulty", "difficulty", r.difficulty.as_deref()),
    ] {
        if let Some(want) = t[key].as_str() {
            check(field, field, want.to_uppercase(), text(got));
        }
    }
    for (i, row) in t["rows"].as_array().into_iter().flatten().enumerate() {
        let got = r.rows.get(i);
        let flag = format!("row {} %", i + 1);
        if let Some(want) = number(&row["pct"]) {
            check(
                "row %",
                &flag,
                num(Some(want)),
                num(got.and_then(|g| g.percent)),
            );
        }
        if let Some(want) = row["element"].as_str() {
            check(
                "row name",
                &flag,
                want.to_uppercase(),
                text(got.and_then(|g| g.name.as_deref())),
            );
        }
        // inert material has no quality in a reading
        if let Some(want) = number(&row["quality"]).filter(|q| *q > 0.0) {
            check(
                "quality",
                &flag,
                num(Some(want)),
                num(got.and_then(|g| g.quality).map(f32::from)),
            );
        }
    }
}

pub fn run(cx: &Bench, paths: &[PathBuf], truth: Option<&Path>, out: Option<&Path>) -> Result<()> {
    let truth: Option<serde_json::Map<String, Value>> = truth
        .map(|p| -> Result<_> {
            let bytes = std::fs::read(p).with_context(|| format!("reading {}", p.display()))?;
            Ok(serde_json::from_slice(&bytes)?)
        })
        .transpose()?;
    let model = cx.data.rocks(cx.loadout.clone());
    let mut out = Out::new(out)?;
    let mut times = Times::default();
    let mut s = Score::default();
    let (mut read, mut found, mut labelled, mut labelled_found) = (0, 0, 0, 0);
    for path in images(paths)? {
        let name = path
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let frame = Frame::open(&path).with_context(|| name.clone())?;
        let (reading, phases) = cx
            .reader
            .scan(&frame, Some(&model as &dyn RockModel), Search::Full)
            .context("no mining assets")?;
        read += 1;
        found += usize::from(reading.panel.is_some());
        times.add("total", phases.total_ms);
        times.add("features", phases.features_ms);
        times.add("vote", phases.vote_ms);
        times.add("digits", phases.digits_ms);
        times.add("names", phases.names_ms);
        println!(
            "{name}: {}",
            match reading.panel {
                Some(_) => format!(
                    "{:?} {:?} t, {} rows, unsure {:?}",
                    reading.rock_name.as_deref().unwrap_or("?"),
                    reading.mass,
                    reading.rows.len(),
                    reading.unsure
                ),
                None => "no panel".into(),
            }
        );
        if let Some((shot, t)) = truth
            .as_ref()
            .and_then(|m| m.iter().find(|(k, _)| name.contains(k.as_str())))
            && t["mode"] == "mining"
            && t["state"] == "scanned"
        {
            labelled += 1;
            if reading.panel.is_some() {
                labelled_found += 1;
                score(&mut s, shot, t, &reading);
            }
        }
        out.line(
            &name,
            serde_json::to_value(&reading)?,
            json!({ "total": phases.total_ms, "vote": phases.vote_ms,
                    "digits": phases.digits_ms, "names": phases.names_ms }),
        )?;
    }
    println!("\n{found} panels in {read} images");
    times.print();
    if truth.is_some() {
        s.print(labelled, labelled_found);
    }
    Ok(())
}

pub fn features(cx: &Bench, image: &Path, out: &Path) -> Result<()> {
    let frame = Frame::open(image)?;
    std::fs::create_dir_all(out)?;
    let f = Features::of(&frame);
    for (name, g) in [("ink", &f.ink), ("shadow", &f.shadow)] {
        let rgba: Vec<u8> =
            g.v.iter()
                .flat_map(|&v| {
                    let b = (v.clamp(0.0, 1.0) * 255.0).round() as u8;
                    [b, b, b, 255]
                })
                .collect();
        let img = Frame::from_rgba(g.w as u32, g.h as u32, rgba).context("image size")?;
        std::fs::write(out.join(format!("{name}.png")), img.to_png())?;
    }
    let model = cx.data.rocks(cx.loadout.clone());
    if let Some((reading, phases)) = cx.reader.scan(&frame, Some(&model), Search::Full) {
        if let Some(spot) = reading.panel {
            std::fs::write(out.join("panel.png"), panel_crop(&frame, &spot).to_png())?;
        }
        println!("{}", serde_json::to_string_pretty(&reading)?);
        println!("{}", serde_json::to_string_pretty(&phases)?);
    }
    println!("wrote {}", out.display());
    Ok(())
}
