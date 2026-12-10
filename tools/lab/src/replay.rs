//! `lab replay`: a recording's whole frames read in play order, each
//! tracked from the one before, and compared with what was read when it
//! was recorded.
//!
//! The recorded reads are another reader's output, with its own digit
//! confusions: agreement is an indicator, not a score.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Instant;

use anyhow::{Context, Result};
use sc_screenscan::read::register::Registration;
use sc_screenscan::read::scan::{PanelState, Read, ScanRead};
use serde_json::Value;

use crate::session::{INERT, Readers, Session, frame, times};

/// A field read here against the recording's.
#[derive(Default, Clone, Copy)]
struct Agreement {
    /// Both have a value: the same, or not.
    same: u32,
    differ: u32,
    /// Only the recording has one; only this reader has one.
    missed: u32,
    added: u32,
    /// Of `differ`, the reads this reader is sure of.
    sure_differ: u32,
}

#[derive(Default)]
struct Tally(BTreeMap<&'static str, Agreement>);

impl Tally {
    fn add(&mut self, field: &'static str, theirs: Option<String>, ours: Option<(String, bool)>) {
        let a = self.0.entry(field).or_default();
        match (theirs, ours) {
            (Some(t), Some((o, sure))) => {
                let num = |s: &str| s.parse::<f64>().ok();
                let same = match (num(&t), num(&o)) {
                    (Some(a), Some(b)) => (a - b).abs() < 0.005,
                    _ => t.eq_ignore_ascii_case(&o),
                };
                a.same += u32::from(same);
                a.differ += u32::from(!same);
                a.sure_differ += u32::from(!same && sure);
            }
            (Some(_), None) => a.missed += 1,
            (None, Some(_)) => a.added += 1,
            (None, None) => {}
        }
    }
}

fn ours<T>(r: &Option<Read<T>>, show: impl Fn(&T) -> String) -> Option<(String, bool)> {
    r.as_ref().map(|r| (show(&r.value), r.sure))
}

fn compare(tally: &mut Tally, session: &Session, theirs: &Value, r: &ScanRead) {
    let num = |v: &Value| v.as_f64().map(|v| format!("{v:.2}"));
    let text = |v: &Value| v.as_str().map(str::to_string);
    let f2 = |v: &f32| format!("{v:.2}");
    tally.add(
        "rock",
        text(&theirs["rock_name"]),
        ours(&r.rock, String::clone),
    );
    tally.add("mass", num(&theirs["mass"]), ours(&r.mass, f2));
    let resistance = ours(&r.resistance, |v| format!("{v}.00"));
    tally.add("resistance", num(&theirs["resistance"]), resistance);
    tally.add(
        "instability",
        num(&theirs["instability"]),
        ours(&r.instability, f2),
    );
    let difficulty = ours(&r.difficulty, String::clone);
    tally.add("difficulty", text(&theirs["difficulty"]), difficulty);
    let rows = theirs["rows"].as_array().map_or(&[][..], Vec::as_slice);
    for i in 0..rows.len().max(r.rows.len()) {
        let (t, o) = (rows.get(i), r.rows.get(i));
        let percent = o.and_then(|o| ours(&o.percent, f2));
        tally.add("row percent", t.and_then(|t| num(&t["percent"])), percent);
        // the recording names a row by the element's id
        let name = t.and_then(|t| match t["inert"] == true {
            true => Some(INERT.to_string()),
            false => t["element"]
                .as_str()
                .and_then(|id| session.ids.get(id))
                .cloned(),
        });
        tally.add(
            "row name",
            name,
            o.and_then(|o| ours(&o.name, String::clone)),
        );
        // an inert row has no quality there, and `0` here
        let quality = t.and_then(|t| t["quality"].as_u64()).map(|q| q.to_string());
        let read = o.and_then(|o| ours(&o.quality, u16::to_string));
        if t.is_some_and(|t| t["inert"] != true) || t.is_none() {
            tally.add("quality", quality, read);
        }
    }
}

pub fn run(session: &Session, dir: &Path, limit: usize, verbose: bool) -> Result<()> {
    let reads = std::fs::read_to_string(dir.join("reads.jsonl"))
        .with_context(|| format!("reading {}", dir.join("reads.jsonl").display()))?;
    let mut readers = Readers::new(session);
    let mut hint: Option<Registration> = None;
    let mut size = (0, 0);
    let mut tally = Tally::default();
    let (mut frames, mut registered, mut by_track, mut lost) = (0u32, 0u32, 0u32, 0u32);
    let (mut cold, mut tracked, mut idle, mut lost_ms) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    // (their panel, our state) → frames
    let mut panels: BTreeMap<(bool, String), u32> = BTreeMap::new();
    for line in reads.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let (Some(name), Some("scan")) = (v["frame"].as_str(), v["kind"].as_str()) else {
            continue;
        };
        if frames as usize >= limit {
            break;
        }
        let img = image::open(dir.join(name))
            .with_context(|| name.to_string())?
            .to_rgba8();
        // the recording also keeps crops of the panel: not whole frames
        if img.width() < 1000 {
            continue;
        }
        if (img.width(), img.height()) != size {
            size = (img.width(), img.height());
            hint = None;
        }
        let reader = readers.of(&img)?;
        let f = frame(&img)?;
        frames += 1;
        let had_hint = hint.is_some();
        let t = Instant::now();
        let read = reader.read(&f, hint.as_ref());
        let ms = t.elapsed().as_secs_f32() * 1e3;
        match (&read.registration, had_hint, read.state) {
            (None, true, _) => {
                lost += 1;
                lost_ms.push(ms);
            }
            (_, false, _) => cold.push(ms),
            (Some(_), true, PanelState::Scanned) => tracked.push(ms),
            (Some(_), true, _) => idle.push(ms),
        }
        registered += u32::from(read.registration.is_some());
        by_track += u32::from(read.registration.is_some() && had_hint);
        let theirs = &v["reading"];
        let their_panel = theirs["panel"].is_object();
        *panels
            .entry((their_panel, format!("{:?}", read.state)))
            .or_default() += 1;
        if their_panel && read.state == PanelState::Scanned {
            compare(&mut tally, session, theirs, &read);
        }
        if verbose {
            println!(
                "{name} {:?} {ms:.1} ms  mass {:?} / {}  rows {} / {}",
                read.state,
                read.mass.map(|m| m.value),
                theirs["mass"],
                read.rows.len(),
                theirs["rows"].as_array().map_or(0, Vec::len),
            );
        }
        hint = read.registration;
    }
    let pc = |a: u32, b: u32| 100.0 * a as f32 / b.max(1) as f32;
    println!(
        "{frames} whole frames: HUD registered on {registered} ({:.1} %), {by_track} of them by tracking; {lost} tracks lost",
        pc(registered, frames)
    );
    for ((theirs, state), n) in &panels {
        println!(
            "  recorded {}, read {state}: {n}",
            if *theirs { "a panel" } else { "no panel" }
        );
    }
    println!("\nagreement with the recorded reads, on frames both read a panel on:");
    println!(
        "  {:<12} {:>5} {:>6} {:>6} {:>6} {:>6}   {:>11}",
        "", "same", "differ", "missed", "added", "", "sure&differ"
    );
    for (field, a) in &tally.0 {
        println!(
            "  {field:<12} {:>5} {:>6} {:>6} {:>6} {:>5.1}%   {:>11}",
            a.same,
            a.differ,
            a.missed,
            a.added,
            pc(a.same, a.same + a.differ + a.missed),
            a.sure_differ
        );
    }
    println!("\ntime per frame, registration and panel:");
    println!("  tracked, panel read: {}", times(&mut tracked));
    println!("  tracked, no panel:   {}", times(&mut idle));
    println!("  track lost:          {}", times(&mut lost_ms));
    println!("  cold (whole frame):  {}", times(&mut cold));
    Ok(())
}
