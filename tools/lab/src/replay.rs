//! `lab replay`: a recording's whole frames through the pipeline a consumer
//! runs ([`sc_screenscan::session`]), in play order and at the recording's
//! own times: what each rock visit settled on, after how many frames, how
//! sure, and every flip.
//!
//! With `--truth` (hand labels: `visits` and a `frames` map) both the raw
//! per-frame reads and the settled values are scored. Without it the few
//! rocks known by eye ([`KNOWN`]) stand in, matched to a visit by its rows
//! or its mass: a rough check, not a score.
//!
//! `--dump` keeps every frame's sight; `--sights` replays such a file
//! without the frames, in a second instead of a minute, to try thresholds
//! (`--set tracker.settle=0.5`).
//!
//! The recording's own reads (`reads.jsonl`) are another reader's output
//! with its own digit confusions: `--recorded` prints the agreement with
//! them, an indicator only.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use sc_screenscan::check::{self, Change, Field, Mark, RockView, Rule, Scan, Settled};
use sc_screenscan::read::scan::{PanelState, Read, ScanRead};
use sc_screenscan::session::{Config, Event, Follower, Panel, Session as Pipeline, Sight, sight};
use serde_json::{Value, json};

use crate::session::{INERT, Session, Source, ViewArgs, frame, times};

pub struct Args<'a> {
    pub dir: &'a Path,
    pub limit: usize,
    pub verbose: bool,
    pub truth: Option<&'a Path>,
    pub dump: Option<&'a Path>,
    pub sights: Option<&'a Path>,
    pub set: &'a [String],
    pub recorded: bool,
    pub starts: bool,
}

// ---------------------------------------------------------------------
// the recording's own reads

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

    fn print(&self) {
        println!("\nagreement with the recorded reads, on frames both read a panel on:");
        println!(
            "  {:<12} {:>5} {:>6} {:>6} {:>6} {:>6}   {:>11}",
            "", "same", "differ", "missed", "added", "", "sure&differ"
        );
        for (field, a) in &self.0 {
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
    }
}

fn pc(a: u32, b: u32) -> f32 {
    100.0 * a as f32 / b.max(1) as f32
}

fn ours<T>(r: &Option<Read<T>>, show: impl Fn(&T) -> String) -> Option<(String, bool)> {
    r.as_ref().map(|r| (show(&r.value), r.sure))
}

fn compare(tally: &mut Tally, ids: &BTreeMap<String, String>, theirs: &Value, r: &ScanRead) {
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
            false => t["element"].as_str().and_then(|id| ids.get(id)).cloned(),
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

// ---------------------------------------------------------------------
// values as text, one spelling for reads, votes and labels

fn fixed(v: u32) -> String {
    format!("{}.{:02}", v / 100, v % 100)
}

/// A label's or a read's number as hundredths: `7.96%`, `0%`, `44047`.
fn hundredths_of(s: &str) -> Option<u32> {
    let v: f64 = s
        .trim()
        .trim_end_matches('%')
        .replace(',', "")
        .parse()
        .ok()?;
    Some((v * 100.0).round() as u32)
}

/// The kinds of value scored, in print order.
const KINDS: [&str; 6] = [
    "mass",
    "resistance",
    "instability",
    "row percent",
    "row quality",
    "row name",
];

/// A value's place on the panel: its kind and, for a row's, the row.
type Key = (&'static str, usize);

fn show_key((kind, row): Key) -> String {
    match kind.strip_prefix("row ") {
        Some(what) => format!("row {} {what}", row + 1),
        None => kind.to_string(),
    }
}

/// A reading's values: text, and whether the reader was sure.
fn read_values(scan: &Scan) -> BTreeMap<Key, (String, bool)> {
    let mut out = BTreeMap::new();
    let mut put = |key: Key, r: Option<(String, bool)>| {
        if let Some(r) = r {
            out.insert(key, r);
        }
    };
    let n = |r: &Option<check::Read<u32>>, f: fn(u32) -> String| {
        r.as_ref().map(|r| (f(r.value), r.sure))
    };
    let whole = |v: u32| v.to_string();
    put(("mass", 0), n(&scan.mass, whole));
    put(("resistance", 0), n(&scan.resistance, whole));
    put(("instability", 0), n(&scan.instability, fixed));
    for (i, row) in scan.rows.iter().enumerate() {
        put(("row percent", i), n(&row.percent, fixed));
        put(("row quality", i), n(&row.quality, whole));
        put(
            ("row name", i),
            row.name.as_ref().map(|r| (r.value.clone(), r.sure)),
        );
    }
    out
}

/// A voted value: text, confidence, settled.
type Voted = (String, f32, bool);

fn rock_values(rock: &RockView) -> BTreeMap<Key, Voted> {
    let mut out = BTreeMap::new();
    let n = |s: &Option<Settled<u32>>, f: fn(u32) -> String| {
        s.as_ref().map(|s| (f(s.value), s.confidence, s.settled))
    };
    let whole = |v: u32| v.to_string();
    let mut put = |key: Key, v: Option<Voted>| {
        if let Some(v) = v {
            out.insert(key, v);
        }
    };
    put(("mass", 0), n(&rock.mass, whole));
    put(("resistance", 0), n(&rock.resistance, whole));
    put(("instability", 0), n(&rock.instability, fixed));
    for (i, row) in rock.rows.iter().enumerate() {
        put(("row percent", i), n(&row.percent, fixed));
        put(("row quality", i), n(&row.quality, whole));
        put(
            ("row name", i),
            row.name
                .as_ref()
                .map(|s| (s.value.clone(), s.confidence, s.settled)),
        );
    }
    out
}

// ---------------------------------------------------------------------
// truth

/// What a value is by the labels: any of these (a rock's resistance and
/// instability have one value per beam state).
#[derive(Debug, Clone, Default)]
struct Want {
    /// What it is in this frame.
    now: Vec<String>,
    /// What it is in the rock's other states: a vote that has not followed
    /// the beam yet shows one of these, late but not misread.
    other: Vec<String>,
}

#[derive(Debug, Clone, Default)]
struct TruthVisit {
    label: String,
    /// Which rock: revisits share it.
    rock: String,
    /// The fields that do not change.
    fixed: BTreeMap<Key, String>,
    /// state → resistance and instability in it.
    states: BTreeMap<String, BTreeMap<Key, String>>,
}

#[derive(Default)]
pub struct Truth {
    visits: Vec<TruthVisit>,
    /// frame → (visit, beam state)
    frames: BTreeMap<String, (usize, Option<String>)>,
    /// Whether the labels cover every frame (a file), or a few rocks.
    whole: bool,
}

/// The first of `keys` an object has.
fn pick<'v>(v: &'v Value, keys: &[&str]) -> &'v Value {
    keys.iter()
        .map(|k| &v[*k])
        .find(|x| !x.is_null())
        .unwrap_or(&Value::Null)
}

/// A label as text; `None` for none or one the labeller could not see.
fn label(v: &Value) -> Option<String> {
    let s = match v {
        Value::String(s) => s.trim().to_string(),
        Value::Number(n) => n.to_string(),
        _ => return None,
    };
    (!s.is_empty() && !s.contains('?')).then_some(s)
}

fn stem(frame: &str) -> String {
    Path::new(frame)
        .file_stem()
        .map_or(frame.to_string(), |s| s.to_string_lossy().into_owned())
}

impl Truth {
    /// What the panel shows on visit `at` in `state` (`None`: any of its
    /// states). The values the same rock has in other states, on this
    /// visit or another, are `other`.
    fn wants(&self, at: usize, state: Option<&str>) -> BTreeMap<Key, Want> {
        let visit = &self.visits[at];
        let mut out: BTreeMap<Key, Want> = BTreeMap::new();
        for (k, v) in &visit.fixed {
            out.entry(*k).or_default().now.push(v.clone());
        }
        let known = state.filter(|s| visit.states.contains_key(*s));
        for (i, other) in self.visits.iter().enumerate() {
            if other.rock != visit.rock {
                continue;
            }
            for (name, values) in &other.states {
                for (k, v) in values {
                    let want = out.entry(*k).or_default();
                    let list = if i == at && known.is_none_or(|s| s == name) {
                        &mut want.now
                    } else {
                        &mut want.other
                    };
                    if !list.contains(v) {
                        list.push(v.clone());
                    }
                }
            }
        }
        for want in out.values_mut() {
            want.other.retain(|v| !want.now.contains(v));
        }
        out
    }

    /// The labels file (`truth-2026-12-09.json`): `visits`, each a rock's
    /// `mass`, its `rows` (`pct`, `element`, `quality`), the `values` it
    /// showed (`resist`, `instab` and the `frames` of each: the beam
    /// changes them) and what the labeller is `certain` of; and `frames`,
    /// each frame's `visit` and `state`.
    pub fn load(path: &Path) -> Result<Self> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let v: Value = serde_json::from_str(&text)?;
        let mut truth = Truth {
            whole: true,
            ..Truth::default()
        };
        let mut index: BTreeMap<String, usize> = BTreeMap::new();
        let visits: Vec<(String, &Value)> = match &v["visits"] {
            Value::Array(a) => a
                .iter()
                .enumerate()
                .map(|(i, x)| (label(pick(x, &["id", "visit"])).unwrap_or(i.to_string()), x))
                .collect(),
            Value::Object(o) => o.iter().map(|(k, x)| (k.clone(), x)).collect(),
            _ => return Err(anyhow!("{}: no `visits`", path.display())),
        };
        let number = |x: &Value, whole: bool| {
            let h = hundredths_of(&label(x)?)?;
            Some(if whole {
                (h / 100).to_string()
            } else {
                fixed(h)
            })
        };
        let live = |x: &Value| {
            let mut m = BTreeMap::new();
            if let Some(r) = number(pick(x, &["resistance", "resist"]), true) {
                m.insert(("resistance", 0), r);
            }
            if let Some(i) = number(pick(x, &["instability", "instab"]), false) {
                m.insert(("instability", 0), i);
            }
            m
        };
        // frame → the index of the visit's `values` entry that lists it
        let mut state_of: BTreeMap<String, String> = BTreeMap::new();
        for (id, x) in visits {
            let mut t = TruthVisit {
                label: id.clone(),
                rock: label(&x["rock_key"]).unwrap_or(id.clone()),
                ..TruthVisit::default()
            };
            // a value the labeller marks uncertain is not held against a read
            let certain = |what: &str| x["certain"][what] != false;
            if let Some(m) = number(&x["mass"], true).filter(|_| certain("mass")) {
                t.label = format!("{id}: {m} t");
                t.fixed.insert(("mass", 0), m);
            }
            let rows = x["rows"].as_array().map_or(&[][..], Vec::as_slice);
            for (i, row) in rows.iter().enumerate().filter(|_| certain("rows")) {
                if let Some(p) = number(pick(row, &["percent", "pct"]), false) {
                    t.fixed.insert(("row percent", i), p);
                }
                if let Some(q) = number(&row["quality"], true) {
                    t.fixed.insert(("row quality", i), q);
                }
                if let Some(n) = label(pick(row, &["name", "element"])) {
                    t.fixed.insert(("row name", i), n.to_uppercase());
                }
            }
            let live = |x: &Value| {
                let mut m = live(x);
                if !certain("resist") {
                    m.remove(&("resistance", 0));
                }
                if !certain("instab") {
                    m.remove(&("instability", 0));
                }
                m
            };
            // resistance and instability per beam state, each with the
            // frames it was shown on
            match &x["values"] {
                Value::Array(a) => {
                    for (i, values) in a.iter().enumerate() {
                        t.states.insert(i.to_string(), live(values));
                        for f in values["frames"].as_array().into_iter().flatten() {
                            if let Some(f) = f.as_str() {
                                state_of.insert(stem(f), i.to_string());
                            }
                        }
                    }
                }
                _ => {
                    t.states.insert(String::new(), live(x));
                }
            }
            index.insert(id, truth.visits.len());
            truth.visits.push(t);
        }
        let Value::Object(frames) = &v["frames"] else {
            return Err(anyhow!("{}: no `frames`", path.display()));
        };
        for (name, x) in frames {
            // a filled panel only: a scan still filling in points at its
            // visit, but its values are not the rock's yet
            if x["state"] != "scanned" {
                continue;
            }
            if let Some(at) = label(&x["visit"]).and_then(|v| index.get(&v).copied()) {
                let state = state_of.get(&stem(name)).cloned();
                truth.frames.insert(stem(name), (at, state));
            }
        }
        Ok(truth)
    }

    /// The rocks of the 2026-12-09 recording known by eye, for when no
    /// labels file is given. No frame map: a visit is matched by what it
    /// settled on ([`Truth::guess`]).
    fn known() -> Self {
        let mut truth = Truth::default();
        for k in KNOWN {
            let mut t = TruthVisit {
                label: format!("{} t", k.mass),
                rock: k.mass.to_string(),
                ..TruthVisit::default()
            };
            t.fixed.insert(("mass", 0), k.mass.to_string());
            for (i, &p) in k.rows.iter().enumerate() {
                t.fixed.insert(("row percent", i), fixed(p));
            }
            for (i, &v) in k.instability.iter().enumerate() {
                let state = t.states.entry(i.to_string()).or_default();
                state.insert(("instability", 0), fixed(v));
            }
            truth.visits.push(t);
        }
        truth
    }

    /// The known rock a visit's final votes are nearest to: by its rows
    /// where they are known (at most a quarter of the digits off), else by
    /// a mass at most one digit off. A wrong settled value so still finds
    /// its rock; a rock not in the list finds none.
    fn guess(&self, rock: &RockView) -> Option<usize> {
        let values = rock_values(rock);
        let digits = |s: &str| s.bytes().filter(u8::is_ascii_digit).collect::<Vec<u8>>();
        let off = |a: &str, b: &str| {
            let (a, b) = (digits(a), digits(b));
            match a.len() == b.len() {
                true => a.iter().zip(&b).filter(|(x, y)| x != y).count(),
                false => a.len().max(b.len()),
            }
        };
        let mut best: Option<(usize, f32)> = None;
        for (at, t) in self.visits.iter().enumerate() {
            let rows: Vec<&String> = t
                .fixed
                .iter()
                .filter(|(k, _)| k.0 == "row percent")
                .map(|(_, v)| v)
                .collect();
            let score = if rows.is_empty() {
                let (Some(want), Some(got)) = (t.fixed.get(&("mass", 0)), values.get(&("mass", 0)))
                else {
                    continue;
                };
                match off(want, &got.0) {
                    0 => 0.0,
                    1 => 0.24,
                    _ => continue,
                }
            } else {
                let (mut places, mut differ) = (0, 0);
                for (i, want) in rows.iter().enumerate() {
                    places += digits(want).len();
                    differ += values
                        .get(&("row percent", i))
                        .map_or(digits(want).len(), |got| off(want, &got.0));
                }
                if rock.rows.len() != rows.len() {
                    continue;
                }
                differ as f32 / places.max(1) as f32
            };
            if score < 0.25 && best.is_none_or(|b| score < b.1) {
                best = Some((at, score));
            }
        }
        best.map(|b| b.0)
    }
}

/// A rock known by eye.
struct Known {
    mass: u32,
    /// Hundredths, one per beam state seen.
    instability: &'static [u32],
    /// Percents, hundredths.
    rows: &'static [u32],
}

const KNOWN: &[Known] = &[
    Known {
        mass: 316,
        instability: &[39],
        rows: &[],
    },
    Known {
        mass: 8811,
        instability: &[1892],
        rows: &[226, 356, 1119, 4031, 4266],
    },
    Known {
        mass: 10393,
        instability: &[2487],
        rows: &[413, 337, 1036, 4139, 4072],
    },
    Known {
        mass: 11153,
        instability: &[],
        rows: &[],
    },
    Known {
        mass: 1831,
        instability: &[],
        rows: &[],
    },
    Known {
        mass: 2800,
        instability: &[468, 632],
        rows: &[],
    },
    Known {
        mass: 659,
        instability: &[],
        rows: &[],
    },
    Known {
        mass: 1599,
        instability: &[],
        rows: &[],
    },
    Known {
        mass: 508,
        instability: &[],
        rows: &[],
    },
];

// ---------------------------------------------------------------------
// what happened to each rock

/// One value over a visit.
#[derive(Default)]
struct Life {
    /// The rock's reading (1-based) at which it first showed settled, and
    /// on what.
    settled_at: Option<(u32, String)>,
    /// The reading at which it settled on a value its labels have.
    right_at: Option<u32>,
    /// Frames shown settled: right, on another beam state's value, wrong.
    settled: [u32; 3],
    /// Frames shown unsettled: right, wrong.
    leading: [u32; 2],
    /// Spans shown settled and wrong: value, first frame, last frame, and
    /// what the labels have there.
    wrong: Vec<(String, String, String, String)>,
}

/// A kind of value over all visits.
#[derive(Default)]
struct Total {
    /// Frames, as in [`Life`].
    settled: [u32; 3],
    leading: [u32; 2],
    /// Per visit and value: the reading it first settled at, the reading
    /// it settled right at.
    settled_at: Vec<u32>,
    right_at: Vec<u32>,
    values: u32,
    never: u32,
}

/// One frame of a visit: what the rock showed after it.
struct Shown {
    frame: String,
    reads: u32,
    values: BTreeMap<Key, Voted>,
}

struct Visit {
    id: u64,
    /// Frames since the panel first showed something else than the rock
    /// before (0: the rock was the first thing read).
    latency: u32,
    shown: Vec<Shown>,
    flips: Vec<(String, u32, Change)>,
    last: Option<RockView>,
    /// Row-sum repairs proposed on its frames: field, from, to.
    proposals: Vec<(Field, u32, u32)>,
    /// How it ended.
    end: &'static str,
    /// The labelled visit each of its frames belongs to → frames.
    of: BTreeMap<usize, u32>,
    /// Readings running that fit neither it nor each other.
    pending: u32,
}

/// A count per kind of value.
#[derive(Default, Clone, Copy)]
struct Count {
    right: u32,
    wrong: u32,
    none: u32,
    sure_wrong: u32,
    sure_right: u32,
}

#[derive(Default)]
struct Report {
    visits: Vec<Visit>,
    /// The raw reads against the labels.
    raw: BTreeMap<&'static str, Count>,
    raw_lines: Vec<String>,
    events: BTreeMap<&'static str, u32>,
    panels: BTreeMap<&'static str, u32>,
    sums: BTreeMap<&'static str, u32>,
    /// Frames a rock was shown on while the labels say another one (or
    /// none) is on the panel.
    lingered: Vec<String>,
    /// Frames the labels put on a rock before the tracker held it.
    unmatched: u32,
    /// Every frame: its name and what it did.
    log: Vec<(String, Event)>,
}

impl Report {
    fn open(&mut self) -> Option<&mut Visit> {
        self.visits.last_mut().filter(|v| v.end.is_empty())
    }

    fn close(&mut self, how: &'static str) {
        if let Some(v) = self.open() {
            v.end = how;
        }
    }

    /// One frame's outcome.
    fn frame(
        &mut self,
        name: &str,
        seen: &Sight,
        update: &sc_screenscan::session::Update,
        truth: &Truth,
    ) {
        let event = match update.event {
            Event::Idle => "idle",
            Event::Same => "same rock",
            Event::NewRock => "new rock",
            Event::Unmatched => "unmatched",
            Event::Held => "held",
            Event::Cleared => "cleared",
        };
        *self.events.entry(event).or_default() += 1;
        self.log.push((stem(name), update.event));
        let panel = match update.panel {
            Panel::None => "no panel",
            Panel::Filling => "filling",
            Panel::Lagging => "lagging",
            Panel::Complete => "complete",
        };
        *self.panels.entry(panel).or_default() += 1;
        if let (Panel::Complete, Some(v)) = (update.panel, &update.verdict) {
            let sum = match v
                .findings
                .iter()
                .find(|f| f.rule == Rule::RowSum)
                .map(|f| f.mark)
            {
                Some(Mark::Confirmed) => "row sum confirmed",
                Some(Mark::Contradicted) => "row sum contradicted",
                _ => "row sum untested",
            };
            *self.sums.entry(sum).or_default() += 1;
        }
        let labelled = truth.frames.get(&stem(name));

        // the raw read against the labels
        if let (Sight::Panel(scan), Some((at, state))) = (seen, labelled) {
            let wants = truth.wants(*at, state.as_deref());
            let got = read_values(scan);
            for (key, want) in &wants {
                let c = self.raw.entry(key.0).or_default();
                match got.get(key) {
                    None => c.none += 1,
                    Some((v, sure)) if want.now.contains(v) => {
                        c.right += 1;
                        c.sure_right += u32::from(*sure);
                    }
                    Some((v, sure)) => {
                        c.wrong += 1;
                        c.sure_wrong += u32::from(*sure);
                        if *sure {
                            self.raw_lines.push(format!(
                                "    {name} {}: read {v} (SURE), is {}",
                                show_key(*key),
                                want.now.join(" or ")
                            ));
                        }
                    }
                }
            }
        }

        // the rock's life
        match update.event {
            Event::NewRock => {
                let latency = match self.open() {
                    Some(v) => v.pending,
                    None => 0,
                };
                self.close("another rock");
                self.visits.push(Visit {
                    id: update.rock.as_ref().map_or(0, |r| r.id),
                    latency,
                    shown: Vec::new(),
                    flips: Vec::new(),
                    last: None,
                    proposals: Vec::new(),
                    end: "",
                    of: BTreeMap::new(),
                    pending: 0,
                });
            }
            Event::Cleared => {
                let how = match update.panel {
                    Panel::None => "no panel",
                    _ => "a new scan",
                };
                self.close(how);
            }
            _ => {}
        }
        let Some(rock) = &update.rock else {
            if labelled.is_some() && matches!(seen, Sight::Panel(_)) {
                self.unmatched += 1;
            }
            return;
        };
        let Some(visit) = self.visits.last_mut().filter(|v| v.end.is_empty()) else {
            return;
        };
        visit.pending = match update.event {
            Event::Unmatched => visit.pending + 1,
            Event::Same | Event::NewRock => 0,
            _ => visit.pending,
        };
        if let (Some((at, _)), Event::Same | Event::NewRock) = (labelled, update.event) {
            *visit.of.entry(*at).or_default() += 1;
        }
        for c in &update.changes {
            visit.flips.push((name.to_string(), rock.reads, c.clone()));
        }
        if let Some(v) = &update.verdict {
            for p in v.proposals.iter().filter(|p| p.rule == Rule::RowSum) {
                visit.proposals.push((p.field, p.from, p.to));
            }
        }
        visit.shown.push(Shown {
            frame: name.to_string(),
            reads: rock.reads,
            values: rock_values(rock),
        });
        // as it stood when last read: a held frame claims nothing
        if matches!(update.event, Event::Same | Event::NewRock) {
            visit.last = Some(rock.clone());
        }
    }
}

/// How a visit's frames compare with what its rock is.
fn score(visit: &Visit, truth: &Truth, of: Option<usize>) -> BTreeMap<Key, Life> {
    let mut lives: BTreeMap<Key, Life> = BTreeMap::new();
    for shown in &visit.shown {
        // each frame against what the labels say the panel shows in it: a
        // rock still shown beside another's panel is wrong there. Without
        // a frame map, against the visit's rock.
        let wants = match truth.frames.get(&stem(&shown.frame)) {
            Some((at, state)) => Some(truth.wants(*at, state.as_deref())),
            None if truth.whole => None,
            None => of.map(|at| truth.wants(at, None)),
        };
        for (key, (value, _, settled)) in &shown.values {
            let life = lives.entry(*key).or_default();
            if *settled && life.settled_at.is_none() {
                life.settled_at = Some((shown.reads, value.clone()));
            }
            let Some(want) = wants.as_ref().and_then(|w| w.get(key)) else {
                continue;
            };
            let (right, other) = (want.now.contains(value), want.other.contains(value));
            match (*settled, right, other) {
                (true, true, _) => {
                    life.settled[0] += 1;
                    life.right_at.get_or_insert(shown.reads);
                }
                (true, _, true) => life.settled[1] += 1,
                (true, ..) => {
                    life.settled[2] += 1;
                    match life.wrong.last_mut() {
                        Some(last) if last.0 == *value => last.2 = shown.frame.clone(),
                        _ => life.wrong.push((
                            value.clone(),
                            shown.frame.clone(),
                            shown.frame.clone(),
                            want.now.join(" or "),
                        )),
                    }
                }
                (false, true, _) => life.leading[0] += 1,
                (false, ..) => life.leading[1] += 1,
            }
        }
    }
    lives
}

fn change(c: &Change) -> String {
    let v = |v: &check::Value, f: Field| match (v, f) {
        (check::Value::Number(n), Field::Instability | Field::RowPercent(_)) => fixed(*n),
        (check::Value::Number(n), _) => n.to_string(),
        (check::Value::Name(n), _) => n.clone(),
    };
    let field = match c.field {
        Field::RowPercent(i) => format!("row {} percent", i + 1),
        Field::RowQuality(i) => format!("row {} quality", i + 1),
        Field::RowName(i) => format!("row {} name", i + 1),
        other => format!("{other:?}").to_lowercase(),
    };
    format!("{field} {} -> {}", v(&c.from, c.field), v(&c.to, c.field))
}

fn median(v: &mut [u32]) -> String {
    v.sort_unstable();
    match v.len() {
        0 => "-".into(),
        n => format!("median {}, worst {} (n {n})", v[n / 2], v[n - 1]),
    }
}

impl Report {
    /// Prints the report when `loud`; either way its scores.
    fn print(&self, truth: &Truth, verbose: bool, loud: bool) -> Summary {
        // quiet for `lab robust`, which tables many runs' scores
        macro_rules! println {
            ($($t:tt)*) => {
                if loud {
                    std::println!($($t)*)
                }
            };
        }
        let mut summary = Summary::default();
        println!("\n== frames ==");
        for (k, n) in self.panels.iter().chain(&self.sums).chain(&self.events) {
            println!("{n:6}  {k}");
        }

        println!("\n== rock visits ==");
        println!(
            "value (confidence) @reading it first settled at; `?` not settled; [is ...] the label where it differs"
        );
        let mut totals: BTreeMap<&'static str, Total> = BTreeMap::new();
        let (mut flips, mut live_flips, mut bad_flips) = (0, 0, Vec::new());
        let (mut good, mut bad) = (0, 0);
        let mut latencies = Vec::new();
        let mut wrong_lines = Vec::new();
        for visit in &self.visits {
            let Some(rock) = &visit.last else { continue };
            // the labelled visit most of its frames belong to
            let of = match truth.whole {
                true => visit.of.iter().max_by_key(|x| x.1).map(|x| *x.0),
                false => truth.guess(rock),
            };
            let lives = score(visit, truth, of);
            let wants = of.map(|at| truth.wants(at, None));
            let values = rock_values(rock);
            let cell = |key: Key| -> String {
                let Some((value, conf, settled)) = values.get(&key) else {
                    return "-".into();
                };
                let life = lives.get(&key);
                let at = life
                    .and_then(|l| l.settled_at.as_ref())
                    .map_or(String::new(), |s| format!(" @{}", s.0));
                let is = wants
                    .as_ref()
                    .and_then(|w| w.get(&key))
                    .filter(|w| !w.now.contains(value))
                    .map_or(String::new(), |w| format!(" [is {}]", w.now.join(" or ")));
                format!(
                    "{value}{} ({conf:.2}){at}{is}",
                    if *settled { "" } else { "?" }
                )
            };
            let (first, last) = (
                &visit.shown[0].frame,
                &visit.shown[visit.shown.len() - 1].frame,
            );
            println!(
                "#{:<3} {}..{}  {} readings, noticed after {} frame(s), ended by {}{}",
                visit.id,
                stem(first),
                stem(last),
                rock.reads,
                visit.latency,
                if visit.end.is_empty() {
                    "the recording's end"
                } else {
                    visit.end
                },
                match of {
                    Some(at) => format!("  = {}", truth.visits[at].label),
                    None => "  (no label)".into(),
                }
            );
            println!(
                "     mass {} | resistance {} | instability {}",
                cell(("mass", 0)),
                cell(("resistance", 0)),
                cell(("instability", 0))
            );
            for (i, row) in rock.rows.iter().enumerate() {
                println!(
                    "     row {}: {} | {} | q {}{}",
                    i + 1,
                    cell(("row percent", i)),
                    cell(("row name", i)),
                    cell(("row quality", i)),
                    if row.inert { " (inert)" } else { "" }
                );
            }
            let voted = check::check_scan(&rock.scan());
            if voted.mark(Field::RowPercent(0)) == Mark::Contradicted {
                println!(
                    "     the voted rows do not add up: {}",
                    fixed(voted.row_sum.unwrap_or(0))
                );
            }
            for (frame, reads, c) in &visit.flips {
                let live = matches!(c.field, Field::Resistance | Field::Instability);
                println!(
                    "     flip at {} (reading {reads}): {}",
                    stem(frame),
                    change(c)
                );
                flips += 1;
                live_flips += u32::from(live);
                if !live {
                    bad_flips.push(format!("#{} {}: {}", visit.id, stem(frame), change(c)));
                }
            }
            latencies.push(visit.latency);
            for (field, _, to) in &visit.proposals {
                let Field::RowPercent(i) = field else {
                    continue;
                };
                // the inert row's proposals are indexed as read, like the rows here
                match values.get(&("row percent", *i)) {
                    Some((v, ..)) if *v == fixed(*to) => good += 1,
                    _ => bad += 1,
                }
            }
            for (key, life) in &lives {
                let t = totals.entry(key.0).or_default();
                for k in 0..3 {
                    t.settled[k] += life.settled[k];
                }
                for k in 0..2 {
                    t.leading[k] += life.leading[k];
                }
                t.values += 1;
                match &life.settled_at {
                    Some((at, _)) => t.settled_at.push(*at),
                    None => t.never += 1,
                }
                t.right_at.extend(life.right_at);
                for (value, a, b, is) in &life.wrong {
                    let line = format!(
                        "#{} {}: settled on {value} from {} to {}, is {is}",
                        visit.id,
                        show_key(*key),
                        stem(a),
                        stem(b),
                    );
                    println!("     SETTLED AND WRONG: {line}");
                    wrong_lines.push(line);
                }
            }
        }

        println!("\n== totals ==");
        println!(
            "{} visits; new rock noticed after frames: {}",
            self.visits.len(),
            median(&mut latencies)
        );
        println!(
            "{flips} flips of a settled value: {live_flips} of resistance or instability (the beam, or a misread run), {} of a value that cannot change",
            bad_flips.len()
        );
        for f in &bad_flips {
            println!("    {f}");
        }
        println!("row-sum repairs equal to what the rock ended on: {good}, not equal: {bad}");
        println!("\nreadings until a value first settled, per visit and value:");
        for kind in KINDS {
            if let Some(t) = totals.get_mut(kind) {
                println!(
                    "  {kind:<12} {}; never settled {} of {}",
                    median(&mut t.settled_at),
                    t.never,
                    t.values
                );
            }
        }
        let scored = if truth.whole {
            "the labels"
        } else {
            "the rocks known by eye (matched by their rows or mass; NOT the full truth)"
        };
        println!("\nthe voted values against {scored}, in frames:");
        println!(
            "  {:<12} {:>8} {:>8} {:>8} {:>9} {:>9}   readings until settled right",
            "", "settled", "settled", "SETTLED", "unsettled", "unsettled"
        );
        println!(
            "  {:<12} {:>8} {:>8} {:>8} {:>9} {:>9}",
            "", "right", "stale", "WRONG", "right", "wrong"
        );
        let mut all_wrong = 0;
        for kind in KINDS {
            if let Some(t) = totals.get_mut(kind) {
                all_wrong += t.settled[2];
                println!(
                    "  {kind:<12} {:>8} {:>8} {:>8} {:>9} {:>9}   {}",
                    t.settled[0],
                    t.settled[1],
                    t.settled[2],
                    t.leading[0],
                    t.leading[1],
                    median(&mut t.right_at)
                );
                if kind == "mass" && !t.right_at.is_empty() {
                    summary.mass_settles = Some(t.right_at[t.right_at.len() / 2]);
                }
            }
        }
        summary.settled_wrong = all_wrong;
        println!("settled and wrong: {all_wrong} frame-values");
        for l in &wrong_lines {
            println!("    {l}");
        }
        if truth.whole {
            let noticed = self.noticed(truth);
            let mut after: Vec<u32> = noticed.iter().filter_map(|n| n.1.ok()).collect();
            println!(
                "\na labelled visit's first frame to the tracker's new rock, in frames: {}",
                median(&mut after)
            );
            for (label, n) in &noticed {
                match n {
                    Ok(n) if *n > 0 => println!("    {label}: after {n} frame(s)"),
                    Err(why) => println!("    {label}: {why}"),
                    _ => {}
                }
            }
            println!("\nthe raw reads against the labels, per frame:");
            println!(
                "  {:<12} {:>6} {:>6} {:>6} {:>6}   {:>10} {:>10}",
                "", "right", "wrong", "none", "", "sure&wrong", "sure&right"
            );
            for kind in KINDS {
                if let Some(c) = self.raw.get(kind) {
                    summary
                        .raw
                        .insert(kind, [c.right, c.wrong, c.none, c.sure_wrong]);
                    println!(
                        "  {kind:<12} {:>6} {:>6} {:>6} {:>5.1}%   {:>10} {:>10}",
                        c.right,
                        c.wrong,
                        c.none,
                        pc(c.right, c.right + c.wrong + c.none),
                        c.sure_wrong,
                        c.sure_right
                    );
                }
            }
            if verbose {
                for l in &self.raw_lines {
                    println!("{l}");
                }
            }
            println!(
                "labelled panel frames with no rock held: {}; frames a rock was shown on that the labels give to another or none: {}",
                self.unmatched,
                self.lingered.len()
            );
            for l in &self.lingered {
                println!("    {l}");
            }
        }
        summary
    }

    /// The frames each visit showed its rock on while the labels have
    /// another rock on the panel, or none.
    fn linger(&mut self, truth: &Truth) {
        if !truth.whole {
            return;
        }
        for visit in &self.visits {
            let Some(of) = visit.of.iter().max_by_key(|x| x.1).map(|x| *x.0) else {
                continue;
            };
            for shown in &visit.shown {
                let at = truth.frames.get(&stem(&shown.frame)).map(|x| x.0);
                if at.is_some_and(|a| truth.visits[a].rock == truth.visits[of].rock) {
                    continue;
                }
                let settled = shown.values.values().filter(|v| v.2).count();
                self.lingered.push(format!(
                    "#{} ({}) shown on {}, {} values settled: the panel has {}",
                    visit.id,
                    truth.visits[of].label,
                    stem(&shown.frame),
                    settled,
                    at.map_or("no rock".into(), |a| truth.visits[a].label.clone())
                ));
            }
        }
    }

    /// Per labelled visit, the frames from its first until the tracker
    /// started a rock (`Ok`), or how it went without (`Err`).
    fn noticed(&self, truth: &Truth) -> Vec<(String, Result<u32, &'static str>)> {
        let mut out = Vec::new();
        for (at, t) in truth.visits.iter().enumerate() {
            let mut of = self
                .log
                .iter()
                .enumerate()
                .filter(|(_, (f, _))| truth.frames.get(f).is_some_and(|x| x.0 == at));
            let Some((first, _)) = of.next() else {
                continue;
            };
            let last = of.next_back().map_or(first, |x| x.0);
            let new = (first..=last).find(|&i| self.log[i].1 == Event::NewRock);
            out.push((
                t.label.clone(),
                match (new, self.log[first].1) {
                    (Some(i), _) => Ok((i - first) as u32),
                    (None, Event::Same) => Err("carried over from the visit before"),
                    (None, _) => Err("never held"),
                },
            ));
        }
        out
    }
}

// ---------------------------------------------------------------------
// the run

/// `--set key=value` on the pipeline's thresholds: `tracker.<field>`, or
/// `gone_after_ms`, `gone_frames`, `full_every_ms`, `search_every_ms`.
/// The follower started afresh at every labelled frame and run to the end
/// of that frame's visit: whatever a recording's rocks were first read as,
/// a session might have met them at any of these frames. Prints, per kind
/// of value, the starts that ever showed a wrong value settled, and how
/// many readings a right one took.
fn starts(sights: &[(String, Duration, Sight)], truth: &Truth, cfg: &Config) {
    let mut wrong: BTreeMap<&'static str, Vec<String>> = BTreeMap::new();
    let mut took: BTreeMap<&'static str, Vec<u32>> = BTreeMap::new();
    let mut never: BTreeMap<&'static str, u32> = BTreeMap::new();
    let mut runs = 0;
    for (i, (name, _, _)) in sights.iter().enumerate() {
        let Some((of, _)) = truth.frames.get(&stem(name)) else {
            continue;
        };
        runs += 1;
        let mut follower = Follower::with(None, cfg.clone());
        let mut right_at: BTreeMap<Key, u32> = BTreeMap::new();
        let mut bad: BTreeMap<Key, String> = BTreeMap::new();
        let mut keys: BTreeMap<Key, ()> = BTreeMap::new();
        let mut readings = 0;
        for (frame, at, seen) in &sights[i..] {
            let label = truth.frames.get(&stem(frame));
            if label.is_some_and(|l| truth.visits[l.0].rock != truth.visits[*of].rock) {
                break;
            }
            let update = follower.take(seen, *at);
            if matches!(update.event, Event::Cleared) && readings > 0 {
                break;
            }
            let (Some(rock), Some((at, state))) = (&update.rock, label) else {
                continue;
            };
            readings = rock.reads;
            let wants = truth.wants(*at, state.as_deref());
            for (key, (value, _, settled)) in rock_values(rock) {
                let Some(want) = wants.get(&key) else {
                    continue;
                };
                keys.insert(key, ());
                if !settled {
                    continue;
                }
                if want.now.contains(&value) {
                    right_at.entry(key).or_insert(rock.reads);
                } else if !want.other.contains(&value) {
                    bad.entry(key).or_insert_with(|| {
                        format!(
                            "from {}: {} settled on {value} at {} (reading {}), is {}",
                            stem(name),
                            show_key(key),
                            stem(frame),
                            rock.reads,
                            want.now.join(" or ")
                        )
                    });
                }
            }
        }
        for key in keys.keys() {
            match right_at.get(key) {
                Some(n) => took.entry(key.0).or_default().push(*n),
                // a run of a reading or two settles nothing: not counted
                None if readings >= 8 => *never.entry(key.0).or_default() += 1,
                None => {}
            }
        }
        for (key, line) in bad {
            wrong.entry(key.0).or_default().push(line);
        }
    }
    println!("\n== started afresh at each of {runs} labelled frames ==");
    println!("starts that showed a wrong value settled; readings until a right one settled:");
    let mut all = 0;
    for kind in KINDS {
        let w = wrong.get(kind).map_or(0, Vec::len);
        all += w;
        println!(
            "  {kind:<12} {w:>4} wrong   {}; never in 8 or more readings: {}",
            median(took.entry(kind).or_default()),
            never.get(kind).copied().unwrap_or(0)
        );
    }
    println!("settled and wrong over all starts: {all}");
    for lines in wrong.values() {
        for l in lines.iter().take(12) {
            println!("    {l}");
        }
        if lines.len() > 12 {
            println!("    ... and {} more", lines.len() - 12);
        }
    }
}

fn config(set: &[String]) -> Result<Config> {
    let mut cfg = Config::default();
    let mut tracker = serde_json::to_value(&cfg.tracker)?;
    for s in set {
        let (key, value) = s
            .split_once('=')
            .ok_or_else(|| anyhow!("--set {s}: key=value"))?;
        let number: f64 = value.parse().with_context(|| format!("--set {s}"))?;
        match key {
            "gone_after_ms" => cfg.gone_after = Duration::from_millis(number as u64),
            "search_every_ms" => cfg.search_every = Duration::from_millis(number as u64),
            "gone_frames" => cfg.gone_frames = number as u32,
            "full_every_ms" => cfg.full_every = Duration::from_millis(number as u64),
            _ => {
                let field = key.strip_prefix("tracker.").unwrap_or(key);
                let slot = tracker
                    .get_mut(field)
                    .ok_or_else(|| anyhow!("--set {s}: no such threshold"))?;
                *slot = match slot.is_u64() {
                    true => json!(number as u64),
                    false => json!(number),
                };
            }
        }
    }
    cfg.tracker = serde_json::from_value(tracker)?;
    Ok(cfg)
}

/// The recording's whole frames in order: name and capture time.
pub fn frames(dir: &Path) -> Result<Vec<(String, Duration, Value)>> {
    let reads = std::fs::read_to_string(dir.join("reads.jsonl"))
        .with_context(|| format!("reading {}", dir.join("reads.jsonl").display()))?;
    let mut out = Vec::new();
    let mut origin = None;
    for line in reads.lines() {
        let Ok(mut v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let (Some(name), Some("scan")) = (v["frame"].as_str(), v["kind"].as_str()) else {
            continue;
        };
        let ms = v["unix_ms"].as_u64().unwrap_or(0);
        let at = Duration::from_millis(ms - *origin.get_or_insert(ms));
        out.push((name.to_string(), at, v["reading"].take()));
    }
    Ok(out)
}

pub fn run(cache: &Path, source: &Source, a: &Args) -> Result<()> {
    let cfg = config(a.set)?;
    let truth = match a.truth {
        Some(path) => Truth::load(path)?,
        None => Truth::known(),
    };
    let mut report = Report::default();
    if let Some(path) = a.sights {
        // stored sights: the follower alone
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let mut follower = Follower::with(None, cfg.clone());
        let mut all = Vec::new();
        for line in text.lines().take(a.limit) {
            let v: Value = serde_json::from_str(line)?;
            if v["new_session"] == true {
                follower.reset();
            }
            let seen: Sight = serde_json::from_value(v["sight"].clone())?;
            let name = v["frame"].as_str().unwrap_or("?");
            let at = Duration::from_millis(v["at_ms"].as_u64().unwrap_or(0));
            let update = follower.take(&seen, at);
            if a.verbose {
                line_of(name, &seen, &update);
            }
            report.frame(name, &seen, &update, &truth);
            all.push((name.to_string(), at, seen));
        }
        if a.starts {
            report.close("");
            report.linger(&truth);
            report.print(&truth, a.verbose, true);
            starts(&all, &truth, &cfg);
            return Ok(());
        }
    } else {
        let session = Session::load(cache, source)?;
        let mut dump = match a.dump {
            Some(path) => Some(std::io::BufWriter::new(
                std::fs::File::create(path)
                    .with_context(|| format!("writing {}", path.display()))?,
            )),
            None => None,
        };
        let mut run = Run::new(&session, session.view(), cfg.clone(), true);
        for (name, at, theirs) in frames(a.dir)? {
            if run.whole as usize >= a.limit {
                break;
            }
            let img = image::open(a.dir.join(&name))
                .with_context(|| name.clone())?
                .to_rgba8();
            let Some(fed) = run.feed(&name, at, &theirs, &img, a.recorded, &truth)? else {
                continue;
            };
            if let Some(out) = &mut dump {
                let line = json!({
                    "frame": name,
                    "at_ms": at.as_millis() as u64,
                    "new_session": fed.fresh,
                    "ms": fed.ms,
                    "sight": fed.seen,
                });
                writeln!(out, "{line}")?;
            }
            if a.verbose {
                line_of(&name, &fed.seen, &fed.update);
            }
        }
        run.print_times();
        if a.recorded {
            run.tally.print();
        }
        report = run.report;
    }
    report.close("");
    report.linger(&truth);
    report.print(&truth, a.verbose, true);
    Ok(())
}

/// What one frame did, for the caller's own output.
pub struct Fed {
    pub fresh: bool,
    pub ms: f32,
    pub seen: Sight,
    pub update: sc_screenscan::session::Update,
}

/// The pipeline run over a recording's frames as one view sees them:
/// `lab replay` runs one, `lab robust` one per view over the same frames.
pub struct Run<'s> {
    session: &'s Session,
    view: ViewArgs,
    cfg: Config,
    say: bool,
    pipeline: Option<((u32, u32), Pipeline<'s>)>,
    report: Report,
    tally: Tally,
    pub whole: u32,
    registered: u32,
    lost: u32,
    skipped: u32,
    cold: Vec<f32>,
    tracked: Vec<f32>,
    idle: Vec<f32>,
    lost_ms: Vec<f32>,
    had_hint: bool,
    /// Per registered frame with a scanned panel: the map's scale at its
    /// inliers' middle, and their rms.
    scales: Vec<f32>,
    rms: Vec<f32>,
}

impl<'s> Run<'s> {
    pub fn new(session: &'s Session, view: ViewArgs, cfg: Config, say: bool) -> Self {
        Self {
            session,
            view,
            cfg,
            say,
            pipeline: None,
            report: Report::default(),
            tally: Tally::default(),
            whole: 0,
            registered: 0,
            lost: 0,
            skipped: 0,
            cold: Vec::new(),
            tracked: Vec::new(),
            idle: Vec::new(),
            lost_ms: Vec::new(),
            had_hint: false,
            scales: Vec::new(),
            rms: Vec::new(),
        }
    }

    /// One frame of the recording; `None` for a crop, which is no whole
    /// frame.
    pub fn feed(
        &mut self,
        name: &str,
        at: Duration,
        theirs: &Value,
        img: &image::RgbaImage,
        recorded: bool,
        truth: &Truth,
    ) -> Result<Option<Fed>> {
        // the recording also keeps crops of the panel: not whole frames
        if img.width() < 1000 {
            return Ok(None);
        }
        self.whole += 1;
        let size = (img.width(), img.height());
        // a reader is for one frame size: another size, another session
        let fresh = self.pipeline.as_ref().is_none_or(|p| p.0 != size);
        if fresh {
            let reader = self.session.reader_as(&self.view, size.0, size.1, self.say)?;
            let inert = self.session.names.inert.clone();
            self.pipeline = Some((size, Pipeline::with(reader, inert, None, self.cfg.clone())));
            self.had_hint = false;
        }
        let p = &mut self.pipeline.as_mut().expect("made above").1;
        let f = frame(img)?;
        let t = Instant::now();
        let update = p.feed_at(&f, at);
        let ms = t.elapsed().as_secs_f32() * 1e3;
        let found = update.registration().is_some();
        match (&update.read, found, self.had_hint) {
            (None, ..) => self.skipped += 1,
            (Some(_), false, true) => {
                self.lost += 1;
                self.lost_ms.push(ms);
            }
            (Some(_), _, false) => self.cold.push(ms),
            (Some(r), true, true) if r.state == PanelState::Scanned => self.tracked.push(ms),
            (Some(_), true, true) => self.idle.push(ms),
        }
        if let Some(r) = &update.read
            && r.state == PanelState::Scanned
            && let Some(reg) = &r.registration
        {
            self.scales.push(crate::read::scale(reg));
            self.rms.push(reg.rms());
        }
        self.registered += u32::from(found);
        self.had_hint = found;
        let seen = match &update.read {
            Some(r) => sight(r, self.session.names.inert.as_deref()),
            None => Sight::NoHud,
        };
        if let (true, Some(r)) = (recorded, &update.read)
            && theirs["panel"].is_object()
            && r.state == PanelState::Scanned
        {
            compare(&mut self.tally, &self.session.ids, theirs, r);
        }
        self.report.frame(name, &seen, &update, truth);
        Ok(Some(Fed {
            fresh,
            ms,
            seen,
            update,
        }))
    }

    fn print_times(&mut self) {
        println!(
            "{} whole frames: HUD registered on {} ({:.1} %); {} tracks lost; {} frames not searched",
            self.whole,
            self.registered,
            pc(self.registered, self.whole),
            self.lost,
            self.skipped
        );
        println!("time per frame, registration and panel:");
        println!("  tracked, panel read: {}", times(&mut self.tracked));
        println!("  tracked, no panel:   {}", times(&mut self.idle));
        println!("  track lost:          {}", times(&mut self.lost_ms));
        println!("  cold (whole frame):  {}", times(&mut self.cold));
    }

    /// The run's scores, nothing printed.
    pub fn finish(mut self, truth: &Truth) -> Summary {
        self.report.close("");
        self.report.linger(truth);
        let mut s = self.report.print(truth, false, false);
        s.tracked = std::mem::take(&mut self.tracked);
        s.scales = std::mem::take(&mut self.scales);
        s.rms = std::mem::take(&mut self.rms);
        s.registered = [self.registered, self.whole];
        s
    }
}

/// A replay's scores, for `lab robust`'s table.
#[derive(Default)]
pub struct Summary {
    /// Per kind of value: the raw reads against the labels, per frame.
    pub raw: BTreeMap<&'static str, [u32; 4]>,
    pub settled_wrong: u32,
    /// Readings until the mass first settled right: median.
    pub mass_settles: Option<u32>,
    /// Frames the HUD was registered on, of the whole frames.
    pub registered: [u32; 2],
    /// Tracked frames with a panel read, ms.
    pub tracked: Vec<f32>,
    /// Per frame with a scanned panel: the map's scale and rms.
    pub scales: Vec<f32>,
    pub rms: Vec<f32>,
}

/// A frame's line for `-v`: what was read, and what the rock shows after.
fn line_of(name: &str, seen: &Sight, update: &sc_screenscan::session::Update) {
    let read = match seen {
        Sight::NoHud => "no HUD".to_string(),
        Sight::NoPanel => "no panel".to_string(),
        Sight::Scanning => "scanning".to_string(),
        Sight::Panel(scan) => {
            let n = |r: &Option<check::Read<u32>>, f: fn(u32) -> String| match r {
                None => "-".to_string(),
                Some(r) => format!(
                    "{}{}({:.2})",
                    f(r.value),
                    if r.sure { "" } else { "?" },
                    r.margin
                ),
            };
            let rows: Vec<String> = scan
                .rows
                .iter()
                .map(|r| {
                    format!(
                        "{} {} q{}",
                        n(&r.percent, fixed),
                        r.name.as_ref().map_or("-", |n| n.value.as_str()),
                        n(&r.quality, |v| v.to_string())
                    )
                })
                .collect();
            format!(
                "{} t, {} %, {} | {}",
                n(&scan.mass, |v| v.to_string()),
                n(&scan.resistance, |v| v.to_string()),
                n(&scan.instability, fixed),
                rows.join(", ")
            )
        }
    };
    let rock = update.rock.as_ref().map_or(String::new(), |r| {
        let s = |s: &Option<Settled<u32>>, f: fn(u32) -> String| match s {
            None => "-".to_string(),
            Some(s) => format!("{}{}", f(s.value), if s.settled { "" } else { "?" }),
        };
        format!(
            "  => #{} {} t, {} %, {}",
            r.id,
            s(&r.mass, |v| v.to_string()),
            s(&r.resistance, |v| v.to_string()),
            s(&r.instability, fixed)
        )
    });
    println!(
        "{} {:?} {:?}: {read}{rock}",
        stem(name),
        update.panel,
        update.event
    );
}
