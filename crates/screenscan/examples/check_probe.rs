//! Replays a recording's scan readings through the cross-check layer: the
//! panel rules on each reading, and the consensus across them.
//!
//! The input is a Starlume mining recording's `reads.jsonl`: one line per
//! frame with another reader's output (`reading`: mass, resistance,
//! instability, rows, notes, unsure). No images are read. That reader
//! "corrected" values to fit its model and said so in its notes; the
//! corrections are undone here (`--as-recorded` keeps them), so what is
//! replayed is what was read.
//!
//! ```text
//! cargo run --release --example check_probe -- <reads.jsonl> [--blind] [--as-recorded] [--events]
//! ```
//!
//! `--blind` takes every value as sure (the recording's own flags come
//! from its model check, which this layer would not have).

use std::collections::BTreeMap;

use anyhow::{Context, Result};
use sc_screenscan::check::{
    Event, Field, Mark, PanelState, Read, RockView, Row, Rule, Scan, Settled, Tracker, Value,
    hundredths,
};
use serde_json::Value as Json;

/// The margin given to a value the recording flags unsure (it has none):
/// the check layer's full margin, so such a read counts half a clear one.
/// A stand-in. The thresholds are set on this crate's own reads with
/// their real margins: `lab replay --truth`.
const UNSURE_MARGIN: f32 = sc_screenscan::check::FULL_MARGIN;

struct Opts {
    path: String,
    blind: bool,
    as_recorded: bool,
    events: bool,
}

fn opts() -> Result<Opts> {
    let mut o = Opts {
        path: String::new(),
        blind: false,
        as_recorded: false,
        events: false,
    };
    for a in std::env::args().skip(1) {
        match a.as_str() {
            "--blind" => o.blind = true,
            "--as-recorded" => o.as_recorded = true,
            "--events" => o.events = true,
            _ => o.path = a,
        }
    }
    anyhow::ensure!(
        !o.path.is_empty(),
        "usage: check_probe <reads.jsonl> [--blind] [--as-recorded] [--events]"
    );
    Ok(o)
}

/// "… read 10393 and corrected to 10333 …": the value read.
fn undone(note: &str, what: &str) -> Option<f32> {
    let rest = note.strip_prefix(what)?.strip_prefix(" read ")?;
    let (read, _) = rest.split_once(" and corrected to ")?;
    read.trim_end_matches('%').trim().parse().ok()
}

/// One recorded reading as this layer's input; `None` without a panel.
fn scan(reading: &Json, o: &Opts) -> Option<Scan> {
    if reading["panel"].is_null() {
        return None;
    }
    let notes: Vec<&str> = reading["notes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Json::as_str)
        .collect();
    let unsure: Vec<&str> = reading["unsure"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Json::as_str)
        .collect();
    let field = |key: &str, scale: fn(f32) -> u32| -> Option<Read<u32>> {
        let mut v = reading[key].as_f64()? as f32;
        let mut sure = !unsure.contains(&key);
        if !o.as_recorded
            && let Some(read) = notes.iter().find_map(|n| undone(n, key))
        {
            v = read;
            sure = false;
        }
        Some(if sure || o.blind {
            Read::sure(scale(v))
        } else {
            Read::unsure(scale(v), UNSURE_MARGIN)
        })
    };
    let whole = |v: f32| v.max(0.0).round() as u32;
    let rows = reading["rows"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .map(|(i, r)| {
            let label = format!("row {}", i + 1);
            let mut percent = r["percent"].as_f64().map(|p| p as f32);
            let mut sure = !unsure.contains(&format!("{label} %").as_str());
            if !o.as_recorded {
                if let Some(read) = notes.iter().find_map(|n| undone(n, &label)) {
                    percent = Some(read);
                    sure = false;
                }
                if notes
                    .iter()
                    .any(|n| n.starts_with(&format!("{label} is the remainder")))
                {
                    percent = None;
                }
            }
            Row {
                name: r["name"].as_str().map(|n| Read::sure(n.to_string())),
                percent: percent.map(|p| {
                    if sure || o.blind {
                        Read::sure(hundredths(p))
                    } else {
                        Read::unsure(hundredths(p), UNSURE_MARGIN)
                    }
                }),
                quality: r["quality"].as_u64().map(|q| Read::sure(q as u32)),
                inert: r["inert"].as_bool().unwrap_or(false),
            }
        })
        .collect();
    Some(Scan {
        mass: field("mass", whole),
        resistance: field("resistance", whole),
        instability: field("instability", hundredths),
        volume: None,
        difficulty: reading["difficulty"]
            .as_str()
            .map(|d| Read::sure(d.to_string())),
        rows,
    })
}

/// What happened to one rock while the tracker held it.
#[derive(Default)]
struct Life {
    first: usize,
    last: usize,
    view: Option<RockView>,
    /// Field → the rock's reading at which it first settled.
    settled_at: BTreeMap<&'static str, u32>,
    /// Field → the reading at which it settled on the value it ended with.
    final_at: BTreeMap<&'static str, u32>,
    flips: Vec<String>,
    /// Row-sum repairs proposed on its readings: (frame, row, from, to).
    proposals: Vec<(usize, usize, u32, u32)>,
    /// What was read on it, per reading.
    reads: Vec<Seen>,
}

/// One reading's values, to hold against what the rock settled on.
struct Seen {
    mass: Option<u32>,
    instability: Option<u32>,
    percents: Vec<Option<u32>>,
    sum_holds: bool,
}

fn fixed(v: u32) -> String {
    format!("{}.{:02}", v / 100, v % 100)
}

fn show(s: &Option<Settled<u32>>, decimals: bool) -> String {
    match s {
        None => "-".into(),
        Some(s) => format!(
            "{}{} ({:.2})",
            if decimals {
                fixed(s.value)
            } else {
                s.value.to_string()
            },
            if s.settled { "" } else { "?" },
            s.confidence
        ),
    }
}

fn value(v: &Value) -> String {
    match v {
        Value::Number(n) => n.to_string(),
        Value::Name(n) => n.clone(),
    }
}

fn main() -> Result<()> {
    let o = opts()?;
    let text = std::fs::read_to_string(&o.path).with_context(|| o.path.clone())?;
    let mut tracker = Tracker::new();
    let mut lives: Vec<Life> = Vec::new();
    let mut events: BTreeMap<&'static str, usize> = BTreeMap::new();
    let mut rules: BTreeMap<String, usize> = BTreeMap::new();
    let mut sums: BTreeMap<(usize, u32), usize> = BTreeMap::new();
    let (mut frames, mut no_panel) = (0usize, 0usize);
    let count = |rules: &mut BTreeMap<String, usize>, key: &str| {
        *rules.entry(key.to_string()).or_default() += 1;
    };

    for line in text.lines() {
        let json: Json = serde_json::from_str(line)?;
        if json["kind"] != "scan" {
            continue;
        }
        frames += 1;
        let Some(scan) = scan(&json["reading"], &o) else {
            no_panel += 1;
            continue;
        };
        let step = tracker.feed(&scan);
        let name = match step.event {
            Event::Same => "same",
            Event::NewRock => "new rock",
            Event::Unmatched => "unmatched",
            Event::Incomplete => "incomplete",
            Event::Cleared => "cleared",
        };
        *events.entry(name).or_default() += 1;
        if o.events && step.event != Event::Same {
            println!("  frame {frames}: {name}");
        }

        // rule 1 on this reading
        let v = &step.verdict;
        match v.state {
            PanelState::Filling => count(&mut rules, "state: filling"),
            PanelState::Lagging => count(&mut rules, "state: lagging"),
            PanelState::Complete => {
                count(&mut rules, "state: complete");
                let n = scan.rows.len();
                match v.mark(Field::RowPercent(0)) {
                    Mark::Confirmed => {
                        count(&mut rules, "row sum: confirmed");
                        *sums
                            .entry((n, 10_000 - v.row_sum.unwrap_or(10_000)))
                            .or_default() += 1;
                    }
                    Mark::Contradicted => count(&mut rules, "row sum: contradicted"),
                    Mark::Untested if v.row_sum.is_some() => {
                        count(&mut rules, "row sum: short, list open (untested)")
                    }
                    Mark::Untested => count(&mut rules, "row sum: a percent unread (untested)"),
                }
                for f in v.findings.iter().filter(|f| f.mark == Mark::Contradicted) {
                    match (f.rule, f.field) {
                        (Rule::Range, Field::Resistance) => {
                            count(&mut rules, "range: resistance over 100")
                        }
                        (Rule::Range, Field::RowPercent(_)) => {
                            count(&mut rules, "range: percent over 100.00")
                        }
                        (Rule::Range, Field::RowQuality(_)) => {
                            count(&mut rules, "range: quality over 1000")
                        }
                        (Rule::InertRow, _) => count(&mut rules, "inert row: quality not 0"),
                        _ => {}
                    }
                }
                for p in &v.proposals {
                    if p.rule == Rule::RowSum {
                        count(&mut rules, "row sum: repair proposed");
                    }
                }
            }
        }

        // the rock's life
        match step.event {
            Event::NewRock => {
                lives.push(Life {
                    first: frames,
                    ..Life::default()
                });
            }
            Event::Same => {}
            _ => continue,
        }
        let Some(view) = tracker.rock() else { continue };
        let life = lives.last_mut().expect("a rock is held");
        life.last = frames;
        for (key, s) in [("mass", &view.mass), ("instability", &view.instability)] {
            if s.as_ref().is_some_and(|s| s.settled) {
                life.settled_at.entry(key).or_insert(view.reads);
                life.final_at.entry(key).or_insert(view.reads);
            }
        }
        for c in &step.changes {
            let key = match c.field {
                Field::Mass => Some("mass"),
                Field::Instability => Some("instability"),
                _ => None,
            };
            if let Some(key) = key {
                life.final_at.insert(key, view.reads);
            }
            life.flips.push(format!(
                "{:?} {} -> {} at read {}",
                c.field,
                value(&c.from),
                value(&c.to),
                view.reads
            ));
        }
        for p in &v.proposals {
            if let (Rule::RowSum, Field::RowPercent(i)) = (p.rule, p.field) {
                life.proposals.push((frames, i, p.from, p.to));
            }
        }
        life.reads.push(Seen {
            mass: scan.mass.as_ref().map(|m| m.value),
            instability: scan.instability.as_ref().map(|m| m.value),
            percents: scan
                .rows
                .iter()
                .map(|r| r.percent.as_ref().map(|p| p.value))
                .collect(),
            sum_holds: v.mark(Field::RowPercent(0)) == Mark::Confirmed,
        });
        life.view = Some(view);
    }

    println!(
        "{} scan frames, {} without a panel, {} fed",
        frames,
        no_panel,
        frames - no_panel
    );
    println!("\n== events ==");
    for (k, n) in &events {
        println!("{n:6}  {k}");
    }
    println!("\n== rule 1, per reading ==");
    for (k, n) in &rules {
        println!("{n:6}  {k}");
    }
    println!("\nconfirmed sums by rows and hundredths short of 100.00:");
    for ((rows, short), n) in &sums {
        println!("{n:6}  {rows} rows, {short} short");
    }

    println!("\n== rocks ==");
    let (mut good, mut bad, mut blind_spot) = (0usize, 0usize, 0usize);
    let (mut mass_wrong, mut mass_reads, mut inst_wrong, mut inst_reads) = (0, 0, 0, 0);
    let mut flips = 0;
    for life in &lives {
        let Some(view) = &life.view else { continue };
        let rows: Vec<String> = view
            .rows
            .iter()
            .map(|r| {
                format!(
                    "{} {} q{}",
                    r.name
                        .as_ref()
                        .map_or("?", |n| n.value.split(' ').next().unwrap_or("?")),
                    r.percent.as_ref().map_or("-".into(), |p| format!(
                        "{}{}",
                        fixed(p.value),
                        if p.settled { "" } else { "?" }
                    )),
                    r.quality
                        .as_ref()
                        .map_or("-".into(), |q| q.value.to_string()),
                )
            })
            .collect();
        let voted = sc_screenscan::check::check_scan(&view.scan());
        let sum = match voted.mark(Field::RowPercent(0)) {
            Mark::Confirmed => "sum ok",
            Mark::Contradicted => "SUM FAILS",
            Mark::Untested => "sum untested",
        };
        let at = |m: &BTreeMap<&'static str, u32>, k| {
            m.get(k).map_or("-".into(), |n: &u32| n.to_string())
        };
        println!(
            "#{:<3} frames {:>4}..{:<4} {:>3} reads{} | mass {} settled@{} final@{} | res {} | inst {} settled@{} final@{} | {} | {}",
            view.id,
            life.first,
            life.last,
            view.reads,
            if view.state == PanelState::Lagging {
                " LAG"
            } else {
                ""
            },
            show(&view.mass, false),
            at(&life.settled_at, "mass"),
            at(&life.final_at, "mass"),
            show(&view.resistance, false),
            show(&view.instability, true),
            at(&life.settled_at, "instability"),
            at(&life.final_at, "instability"),
            rows.join(", "),
            sum,
        );
        for f in &life.flips {
            println!("       flip: {f}");
        }
        flips += life.flips.len();
        // the readings against what the rock settled on
        let final_rows: Vec<Option<u32>> = view
            .rows
            .iter()
            .map(|r| r.percent.as_ref().map(|p| p.value))
            .collect();
        for seen in &life.reads {
            if let (Some(m), Some(f)) = (seen.mass, &view.mass) {
                mass_reads += 1;
                mass_wrong += usize::from(m != f.value);
            }
            if let (Some(i), Some(f)) = (seen.instability, &view.instability) {
                inst_reads += 1;
                inst_wrong += usize::from(i != f.value);
            }
            if seen.sum_holds && seen.percents.iter().zip(&final_rows).any(|(a, b)| a != b) {
                blind_spot += 1;
            }
        }
        for (frame, row, from, to) in &life.proposals {
            let voted = final_rows.get(*row).copied().flatten();
            if voted == Some(*to) {
                good += 1;
            } else {
                bad += 1;
                if o.events {
                    println!(
                        "       frame {frame}: row {} {} -> {} proposed, the rock has {}",
                        row + 1,
                        fixed(*from),
                        fixed(*to),
                        voted.map_or("-".into(), fixed)
                    );
                }
            }
        }
    }
    println!("\n== against what each rock settled on ==");
    println!("{} rocks, {flips} flips of a settled value", lives.len());
    println!("mass reads differing from the rock's: {mass_wrong} of {mass_reads}");
    println!("instability reads differing from the rock's last: {inst_wrong} of {inst_reads}");
    println!("row-sum repairs equal to the rock's percent: {good}, not equal: {bad}");
    println!("readings whose sum was confirmed with a percent other than the rock's: {blind_spot}");
    Ok(())
}
