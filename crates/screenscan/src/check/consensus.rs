//! The same rock read many times.
//!
//! The panel is read up to eight times a second, so a rock is seen tens of
//! times and each read gets other digits wrong. A [`Tracker`] is fed one
//! reading after another and holds one rock:
//!
//! - **Which rock.** The rows' percents are a rock's fingerprint: a
//!   reading whose percents are far from the rock's (most digits differ,
//!   not one or two) is another rock once a second reading agrees with it.
//!   The mass alone is no signal, it is the most misread value; only the
//!   same quite different mass three times running on unchanged rows
//!   counts (two rocks of 100.00 % one ore). Names and qualities are not
//!   asked: neighbouring rocks share them, and a name read both ways on
//!   the same rock would split it. An incomplete panel twice running ends
//!   the rock, so no card outlives it beside a new scan.
//! - **Each value.** A vote per digit, each read weighing its margin: the
//!   count of digits first (a read that lost one is outvoted, not shifted
//!   into the others), then each place on its own, so 8511, 8011, 6811 and
//!   8861 give 8811 though no read had it. A value is *settled* once its
//!   weakest digit leads clearly and stays so until another value settles;
//!   that flip is reported as a [`Change`]. The mass needs more behind it
//!   than the others ([`Config::mass_support`]).
//! - **What is not claimed.** After a reading that fits no rock, and while
//!   a quite different mass is read on the same rows, the values concerned
//!   are shown unsettled: the panel may already be another rock's.
//!
//! Resistance and instability change on the same rock (the beam goes on),
//! so their votes fade and follow a value read three times running; mass
//! and rows don't, theirs count every read.
//!
//! The thresholds count in clear reads ([`super::FULL_MARGIN`]) and were
//! set on the hand-labelled 2026-12-09 recording, a second between its
//! frames: no value settled wrong on it, nor from a start at any of its
//! 443 labelled frames. A vote cannot do better than its reads: a misread
//! that every frame repeats for longer than it takes to settle settles.
//! Readings closer in time than that recording's are to be fed for their
//! share ([`Tracker::feed_spaced`]).

use serde::{Deserialize, Serialize};

use super::digits::{digits, distance, number};
use super::panel::{PanelState, ScanVerdict, check_scan};
use super::{Field, Mark, Read, Row, Rule, Scan};

/// The tracker's thresholds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Config {
    /// A value settles when its weakest digit's lead over the runner-up,
    /// as a share of all the weight read (plus `prior`), reaches this.
    pub settle: f32,
    /// Weight counted against every value, so a share of few reads is not
    /// taken for one of many.
    pub prior: f32,
    /// The weight a value's weakest digit needs to settle: more than one
    /// clear read, since one frame cannot settle a look-alike.
    pub support: f32,
    /// The same for the mass, which needs more. No rule of the panel
    /// reaches it and it is the value misread most (5 % of the reads on
    /// the 2026-12-09 recording, the others about 1 %), in runs: glare
    /// made a 2800 read 2000 on five of seven frames running, four of them
    /// with a clear margin, 2.9 clear reads together and 3.4 with the
    /// next. A session that first met the rock there must not settle on
    /// it: from 3.0 on none of that recording's 443 possible starts does.
    pub mass_support: f32,
    /// What a read of resistance or instability is still worth one
    /// reading later.
    pub live_decay: f32,
    /// Identical reads running that make a changed resistance or
    /// instability (or, far off, a new rock's mass) a fact.
    pub run: u32,
    /// The weight those reads need together: unsure ones don't make a run.
    pub run_weight: f32,
    /// The weight of reads running on another value from which a settled
    /// resistance or instability is no longer shown as settled: one clear
    /// read. The value may just have changed (the beam), and until the run
    /// is long enough to say so the old one is not what the panel shows.
    /// Misreads of these two are nearly all doubted ones, which weigh
    /// less.
    pub run_doubt: f32,
    /// The share of a reading's percent digits that must differ from the
    /// rock's for it to be another rock. Misreads stay near a third at
    /// worst; two rocks share a digit in ten.
    pub far: f32,
    /// Incomplete panels running that end the rock.
    pub clear_after: u32,
    /// How far behind the leader (as that same share) a settled value
    /// falls before the leader is shown in its place, unsettled. Short of
    /// it the settled value stays: two look-alikes trading a narrow lead
    /// must not make the shown value flicker.
    pub unsettle: f32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            settle: 0.4,
            prior: 0.5,
            support: 1.5,
            mass_support: 4.0,
            live_decay: 0.9,
            run: 3,
            run_weight: 2.0,
            run_doubt: 0.5,
            far: 0.4,
            clear_after: 2,
            unsettle: 0.2,
        }
    }
}

/// A value the votes give.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Settled<T> {
    /// The settled value; before any settles, the one leading.
    pub value: T,
    /// 0..1: the lead of this value's weakest digit as a share of all the
    /// weight read. 0.4 settles; a clean run of reads nears 1.
    pub confidence: f32,
    /// Whether it settled and still leads.
    pub settled: bool,
    /// How many reads of this field went in.
    pub reads: u32,
}

/// A row of the rock as voted.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RowView {
    pub name: Option<Settled<String>>,
    pub percent: Option<Settled<u32>>,
    pub quality: Option<Settled<u32>>,
    pub inert: bool,
}

/// The rock the tracker holds, as voted so far.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RockView {
    /// Counts up with every new rock.
    pub id: u64,
    /// Readings that went into it.
    pub reads: u32,
    /// The last reading's panel state: a lagging panel's rows are a
    /// stand-in, not the rock's.
    pub state: PanelState,
    pub mass: Option<Settled<u32>>,
    pub resistance: Option<Settled<u32>>,
    pub instability: Option<Settled<u32>>,
    pub rows: Vec<RowView>,
}

impl RockView {
    /// Takes every value's `settled` back: for a frame that did not show
    /// this rock (another's panel, or none), where nothing voted is to
    /// stand as certain.
    pub fn doubt(&mut self) {
        fn off<T>(s: &mut Option<Settled<T>>) {
            if let Some(s) = s {
                s.settled = false;
            }
        }
        off(&mut self.mass);
        off(&mut self.resistance);
        off(&mut self.instability);
        for row in &mut self.rows {
            off(&mut row.name);
            off(&mut row.percent);
            off(&mut row.quality);
        }
    }

    /// The voted values as a reading, sure where settled, to run
    /// [`check_scan`] or [`super::check_model`] on what many frames agree
    /// on instead of on one.
    pub fn scan(&self) -> Scan {
        fn read<T: Clone>(s: &Option<Settled<T>>) -> Option<Read<T>> {
            s.as_ref().map(|s| Read {
                value: s.value.clone(),
                score: s.confidence,
                margin: s.confidence,
                sure: s.settled,
            })
        }
        Scan {
            mass: read(&self.mass),
            resistance: read(&self.resistance),
            instability: read(&self.instability),
            volume: None,
            difficulty: None,
            rows: self
                .rows
                .iter()
                .map(|r| Row {
                    name: read(&r.name),
                    percent: read(&r.percent),
                    quality: read(&r.quality),
                    inert: r.inert,
                })
                .collect(),
        }
    }
}

/// A number or a name, for a [`Change`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Value {
    Number(u32),
    Name(String),
}

/// A settled value that flipped: the consumer shows a hint.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Change {
    pub field: Field,
    pub from: Value,
    pub to: Value,
}

/// What a reading did to the tracker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Event {
    /// The rock it holds, read once more.
    Same,
    /// Another rock: the one held before is gone.
    NewRock,
    /// A reading that fits neither the rock nor the reading before it.
    /// The rock is kept; one more like it makes a new rock.
    Unmatched,
    /// An incomplete panel, nothing voted.
    Incomplete,
    /// Incomplete again: the rock is dropped, the tracker holds none.
    Cleared,
}

/// A reading's outcome.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Step {
    pub event: Event,
    /// Settled values this reading flipped (never on a new rock).
    pub changes: Vec<Change>,
    /// The reading's own verdict ([`check_scan`]), as worked out for the
    /// vote.
    pub verdict: ScanVerdict,
}

#[derive(Debug, Clone, Default)]
struct Run {
    value: Option<u32>,
    count: u32,
    weight: f32,
}

/// The reads of one digit count: per place, the weight behind each digit.
#[derive(Debug, Clone)]
struct Class {
    weight: f32,
    places: Vec<[f32; 10]>,
}

/// One number's vote.
#[derive(Debug, Clone)]
struct Vote {
    /// Digits the panel always shows (3 for a figure with two decimals).
    min: usize,
    /// Fades and follows runs: the value can change on the same rock.
    live: bool,
    /// Settles on [`Config::mass_support`].
    mass: bool,
    classes: Vec<Class>,
    total: f32,
    reads: u32,
    settled: Option<u32>,
    run: Run,
}

impl Vote {
    fn new(min: usize, live: bool) -> Self {
        Self {
            min,
            live,
            mass: false,
            classes: Vec::new(),
            total: 0.0,
            reads: 0,
            settled: None,
            run: Run::default(),
        }
    }

    fn tally(&mut self, v: u32, w: f32) {
        let d = digits(v, self.min);
        let at = match self.classes.iter().position(|c| c.places.len() == d.len()) {
            Some(at) => at,
            None => {
                self.classes.push(Class {
                    weight: 0.0,
                    places: vec![[0.0; 10]; d.len()],
                });
                self.classes.len() - 1
            }
        };
        let class = &mut self.classes[at];
        class.weight += w;
        for (place, &x) in class.places.iter_mut().zip(&d) {
            place[x as usize] += w;
        }
        self.total += w;
    }

    /// Adds a read; returns the flip when the settled value changed.
    fn add(&mut self, v: u32, w: f32, cfg: &Config) -> Option<(u32, u32)> {
        self.reads += 1;
        if self.run.value == Some(v) {
            self.run.count += 1;
            self.run.weight += w;
        } else {
            self.run = Run {
                value: Some(v),
                count: 1,
                weight: w,
            };
        }
        let stepped = self.live
            && self.run.count >= cfg.run
            && self.run.weight >= cfg.run_weight
            && self.shown(cfg).is_some_and(|s| s != v);
        if stepped {
            // The value itself changed: what was read before is about
            // another value and no longer counts against this one.
            self.classes.clear();
            self.total = 0.0;
            self.tally(v, self.run.weight);
        } else {
            if self.live {
                self.total *= cfg.live_decay;
                for c in &mut self.classes {
                    c.weight *= cfg.live_decay;
                    c.places
                        .iter_mut()
                        .flatten()
                        .for_each(|x| *x *= cfg.live_decay);
                }
            }
            self.tally(v, w);
        }
        let top = self.top()?;
        if self.settled == Some(top) {
            return None;
        }
        let (lead, own) = self.lead(top);
        let support = if self.mass {
            cfg.mass_support
        } else {
            cfg.support
        };
        if lead / (self.total + cfg.prior) >= cfg.settle && own >= support {
            return self.settled.replace(top).map(|old| (old, top));
        }
        None
    }

    /// The value leading: the digit count with the most weight, then each
    /// place's heaviest digit.
    fn top(&self) -> Option<u32> {
        let class = self.classes.iter().max_by(|a, b| {
            a.weight
                .total_cmp(&b.weight)
                .then(a.places.len().cmp(&b.places.len()))
        })?;
        let d: Vec<u8> = class
            .places
            .iter()
            .map(|p| {
                (0..10u8)
                    .max_by(|&a, &b| p[a as usize].total_cmp(&p[b as usize]).then(b.cmp(&a)))
                    .unwrap_or(0)
            })
            .collect();
        Some(number(&d))
    }

    /// `v`'s lead (its digit count over the next, and its weakest digit
    /// over that place's runner-up, the least of them) and the weight
    /// behind its weakest digit.
    fn lead(&self, v: u32) -> (f32, f32) {
        let d = digits(v, self.min);
        let Some(class) = self.classes.iter().find(|c| c.places.len() == d.len()) else {
            return (0.0, 0.0);
        };
        let other = self
            .classes
            .iter()
            .filter(|c| c.places.len() != d.len())
            .map(|c| c.weight)
            .fold(0.0, f32::max);
        let mut lead = class.weight - other;
        let mut own = class.weight;
        for (place, &x) in class.places.iter().zip(&d) {
            let mine = place[x as usize];
            let next = (0..10)
                .filter(|&i| i != x as usize)
                .map(|i| place[i])
                .fold(0.0, f32::max);
            lead = lead.min(mine - next);
            own = own.min(mine);
        }
        (lead, own)
    }

    /// `v`'s lead as a share of all the weight read.
    fn share(&self, v: u32, cfg: &Config) -> f32 {
        self.lead(v).0 / (self.total + cfg.prior)
    }

    /// The settled value, unless it fell clearly behind; else the leader.
    fn shown(&self, cfg: &Config) -> Option<u32> {
        self.settled
            .filter(|&s| self.share(s, cfg) > -cfg.unsettle)
            .or_else(|| self.top())
    }

    fn view(&self, cfg: &Config) -> Option<Settled<u32>> {
        let value = self.shown(cfg)?;
        let share = self.share(value, cfg);
        let changing =
            self.live && self.run.value != Some(value) && self.run.weight >= cfg.run_doubt;
        Some(Settled {
            value,
            confidence: share.clamp(0.0, 1.0),
            settled: self.settled == Some(value) && share > 0.0 && !changing,
            reads: self.reads,
        })
    }
}

/// A name's vote: whole strings, this crate knows no letters' look-alikes.
#[derive(Debug, Clone, Default)]
struct NameVote {
    names: Vec<(String, f32)>,
    total: f32,
    reads: u32,
    settled: Option<String>,
}

impl NameVote {
    fn add(&mut self, name: &str, w: f32, cfg: &Config) -> Option<(String, String)> {
        self.reads += 1;
        self.total += w;
        match self.names.iter_mut().find(|(n, _)| n == name) {
            Some((_, x)) => *x += w,
            None => self.names.push((name.to_string(), w)),
        }
        let top = self.top()?.to_string();
        if self.settled.as_deref() == Some(top.as_str()) {
            return None;
        }
        let (lead, own) = self.lead(&top);
        if lead / (self.total + cfg.prior) >= cfg.settle && own >= cfg.support {
            return self.settled.replace(top.clone()).map(|old| (old, top));
        }
        None
    }

    fn top(&self) -> Option<&str> {
        self.names
            .iter()
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map(|x| x.0.as_str())
    }

    fn lead(&self, name: &str) -> (f32, f32) {
        let own = self
            .names
            .iter()
            .find(|(n, _)| n == name)
            .map_or(0.0, |x| x.1);
        let next = self
            .names
            .iter()
            .filter(|(n, _)| n != name)
            .map(|x| x.1)
            .fold(0.0, f32::max);
        (own - next, own)
    }

    fn share(&self, name: &str, cfg: &Config) -> f32 {
        self.lead(name).0 / (self.total + cfg.prior)
    }

    fn shown(&self, cfg: &Config) -> Option<&str> {
        self.settled
            .as_deref()
            .filter(|s| self.share(s, cfg) > -cfg.unsettle)
            .or_else(|| self.top())
    }

    fn view(&self, cfg: &Config) -> Option<Settled<String>> {
        let value = self.shown(cfg)?;
        let share = self.share(value, cfg);
        Some(Settled {
            value: value.to_string(),
            confidence: share.clamp(0.0, 1.0),
            settled: self.settled.as_deref() == Some(value) && share > 0.0,
            reads: self.reads,
        })
    }
}

#[derive(Debug, Clone)]
struct RowVote {
    name: NameVote,
    percent: Vote,
    quality: Vote,
}

impl RowVote {
    fn new() -> Self {
        Self {
            name: NameVote::default(),
            percent: Vote::new(3, false),
            quality: Vote::new(1, false),
        }
    }

    fn view(&self, inert: bool, cfg: &Config) -> RowView {
        RowView {
            name: self.name.view(cfg),
            percent: self.percent.view(cfg),
            quality: self.quality.view(cfg),
            inert,
        }
    }
}

/// The rock's rows. The inert row is kept apart from the ores: it is
/// always last, so when a reader loses a row above it, it still is the
/// inert row and not the ore whose place it slid into.
#[derive(Debug, Clone)]
struct Rock {
    id: u64,
    reads: u32,
    state: PanelState,
    mass: Vote,
    resistance: Vote,
    instability: Vote,
    ores: Vec<RowVote>,
    inert: RowVote,
    /// Weight per count of ore rows read.
    ore_counts: Vec<f32>,
    /// Weight of the readings with an inert row, less those without.
    has_inert: f32,
}

/// The least a percent weighs when its list of rows adds up: no single
/// digit of it is likely wrong, whatever its margin was.
const SUM_HOLDS: f32 = 1.0;
/// And the share a row's values keep when the list doesn't: a percent is
/// wrong, or a row was lost and the ones below sit a place too high.
const SUM_FAILS: f32 = 0.3;
/// A row count from a list that adds up, against one from a list that
/// doesn't (a lost row leaves a sum that fails).
const COUNT_HOLDS: f32 = 3.0;

/// The inert row's place in a [`Change`] until the ore count is known.
const INERT_AT: usize = usize::MAX;

impl Rock {
    fn new(id: u64) -> Self {
        Self {
            id,
            reads: 0,
            state: PanelState::Complete,
            mass: Vote {
                mass: true,
                ..Vote::new(1, false)
            },
            resistance: Vote::new(1, true),
            instability: Vote::new(3, true),
            ores: Vec::new(),
            inert: RowVote::new(),
            ore_counts: Vec::new(),
            has_inert: 0.0,
        }
    }

    /// `share`: what this reading counts for, 0..=1 ([`Tracker::feed_spaced`]).
    fn add(&mut self, scan: &Scan, verdict: &ScanVerdict, share: f32, cfg: &Config) -> Vec<Change> {
        let mut changes = Vec::new();
        self.reads += 1;
        self.state = verdict.state;
        let number = |vote: &mut Vote, read: &Option<Read<u32>>, scale: f32, field: Field| {
            let r = read.as_ref()?;
            let (from, to) = vote.add(r.value, r.weight() * scale * share, cfg)?;
            Some(Change {
                field,
                from: Value::Number(from),
                to: Value::Number(to),
            })
        };
        changes.extend(number(&mut self.mass, &scan.mass, 1.0, Field::Mass));
        let list_of = |sum: Option<Mark>| {
            if sum == Some(Mark::Contradicted) {
                SUM_FAILS
            } else {
                1.0
            }
        };
        changes.extend(number(
            &mut self.resistance,
            &scan.resistance,
            1.0,
            Field::Resistance,
        ));
        changes.extend(number(
            &mut self.instability,
            &scan.instability,
            1.0,
            Field::Instability,
        ));

        let sum = verdict
            .findings
            .iter()
            .find(|f| f.rule == Rule::RowSum)
            .map(|f| f.mark);
        let list = list_of(sum);
        let (mut ores, mut inert) = (0, false);
        for (i, row) in scan.rows.iter().enumerate() {
            let (vote, at) = if row.inert {
                inert = true;
                (&mut self.inert, INERT_AT)
            } else {
                if self.ores.len() == ores {
                    self.ores.push(RowVote::new());
                }
                ores += 1;
                (&mut self.ores[ores - 1], ores - 1)
            };
            if let Some(p) = &row.percent {
                let w = match verdict.mark(Field::RowPercent(i)) {
                    Mark::Confirmed => p.weight().max(SUM_HOLDS),
                    Mark::Contradicted => p.weight() * SUM_FAILS,
                    Mark::Untested => p.weight(),
                };
                if let Some((from, to)) = vote.percent.add(p.value, w * share, cfg) {
                    changes.push(Change {
                        field: Field::RowPercent(at),
                        from: Value::Number(from),
                        to: Value::Number(to),
                    });
                }
            }
            changes.extend(number(
                &mut vote.quality,
                &row.quality,
                list,
                Field::RowQuality(at),
            ));
            if let Some(name) = &row.name
                && let Some((from, to)) =
                    vote.name
                        .add(&name.value, name.weight() * list * share, cfg)
            {
                changes.push(Change {
                    field: Field::RowName(at),
                    from: Value::Name(from),
                    to: Value::Name(to),
                });
            }
        }
        let w = share
            * if sum == Some(Mark::Confirmed) {
                COUNT_HOLDS
            } else {
                1.0
            };
        if self.ore_counts.len() <= ores {
            self.ore_counts.resize(ores + 1, 0.0);
        }
        self.ore_counts[ores] += w;
        self.has_inert += if inert { w } else { -w };

        // the inert row comes after the ores, however many those are now
        let last = self.ore_count();
        for c in &mut changes {
            c.field = match c.field {
                Field::RowPercent(INERT_AT) => Field::RowPercent(last),
                Field::RowQuality(INERT_AT) => Field::RowQuality(last),
                Field::RowName(INERT_AT) => Field::RowName(last),
                other => other,
            };
        }
        changes
    }

    /// How many ore rows the rock has: the count most reads showed, the
    /// larger of two that tie.
    fn ore_count(&self) -> usize {
        let mut best = 0;
        for (n, &w) in self.ore_counts.iter().enumerate() {
            if w > 0.0 && w >= self.ore_counts[best] {
                best = n;
            }
        }
        best.min(self.ores.len())
    }

    /// Whether the rock has an inert row: most reads showed one (a tie
    /// says yes, as for the ores).
    fn inert_row(&self) -> bool {
        self.has_inert >= 0.0 && self.inert.percent.reads + self.inert.name.reads > 0
    }

    fn rows(&self, cfg: &Config) -> Rows {
        Rows {
            ores: self.ores[..self.ore_count()]
                .iter()
                .map(|r| r.percent.shown(cfg))
                .collect(),
            inert: self.inert.percent.shown(cfg).filter(|_| self.inert_row()),
        }
    }

    /// The same mass, quite another than the settled one, `run` times
    /// running: the rows match but the rock is not the one held.
    fn another_mass(&self, cfg: &Config) -> bool {
        self.mass.run.count >= cfg.run
            && self.mass.run.weight >= cfg.run_weight
            && self.mass_differs()
    }

    /// Whether the mass now read running is quite another than the settled
    /// one: two digits off, which a misread of the same text rarely is.
    fn mass_differs(&self) -> bool {
        let (Some(settled), Some(run)) = (self.mass.settled, self.mass.run.value) else {
            return false;
        };
        distance(&digits(settled, 1), &digits(run, 1)) >= 2
    }

    fn view(&self, cfg: &Config) -> RockView {
        let mut rows: Vec<RowView> = self.ores[..self.ore_count()]
            .iter()
            .map(|r| r.view(false, cfg))
            .collect();
        if self.inert_row() {
            rows.push(self.inert.view(true, cfg));
        }
        let mut mass = self.mass.view(cfg);
        // The same quite different mass twice running: likely another rock
        // with the same rows, a reading short of being one. Its mass is
        // not shown as certain meanwhile.
        if let Some(m) = &mut mass
            && self.mass.run.count >= 2
            && self.mass_differs()
        {
            m.settled = false;
        }
        RockView {
            id: self.id,
            reads: self.reads,
            state: self.state,
            mass,
            resistance: self.resistance.view(cfg),
            instability: self.instability.view(cfg),
            rows,
        }
    }
}

/// A rock's fingerprint: its rows' percents, the inert row's apart.
#[derive(Debug, Clone, PartialEq)]
struct Rows {
    ores: Vec<Option<u32>>,
    inert: Option<u32>,
}

fn rows(scan: &Scan) -> Rows {
    let percent = |r: &Row| r.percent.as_ref().map(|p| p.value);
    Rows {
        ores: scan.rows.iter().filter(|r| !r.inert).map(percent).collect(),
        inert: scan.rows.iter().rfind(|r| r.inert).and_then(percent),
    }
}

/// The share of two row lists' percent digits that differ: ore row by ore
/// row over the rows both have, and inert row against inert row. A row one
/// of them lacks says nothing, readers lose rows; lists with no row in
/// common (a lone inert row against ores) are as far apart as can be.
fn apart(a: &Rows, b: &Rows) -> f32 {
    let (mut places, mut differ) = (0usize, 0usize);
    let pairs = a
        .ores
        .iter()
        .zip(&b.ores)
        .chain(std::iter::once((&a.inert, &b.inert)));
    for (x, y) in pairs {
        if let (Some(x), Some(y)) = (x, y) {
            let (x, y) = (digits(*x, 3), digits(*y, 3));
            places += x.len().max(y.len());
            differ += distance(&x, &y);
        }
    }
    if places == 0 {
        1.0
    } else {
        differ as f32 / places as f32
    }
}

/// Follows the scan panel from reading to reading. See the module docs.
///
/// A frame without a panel is not fed: it says nothing about the rock.
/// How long a rock outlives its panel is the caller's call
/// ([`Tracker::reset`]); [`crate::session`] makes it.
#[derive(Debug, Clone, Default)]
pub struct Tracker {
    cfg: Config,
    rock: Option<Rock>,
    /// The last reading, when it fit no rock: a second like it is a rock.
    pending: Option<(Scan, ScanVerdict)>,
    incomplete: u32,
    rocks: u64,
}

impl Tracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with(cfg: Config) -> Self {
        Self {
            cfg,
            ..Self::default()
        }
    }

    /// The rock held, as voted so far. After a reading that fit neither
    /// the rock nor the reading before it ([`Event::Unmatched`]) nothing
    /// of it is `settled` until a reading fits again: one more like that
    /// one and the rock is gone, so it must not stand as certain beside
    /// another rock's panel.
    pub fn rock(&self) -> Option<RockView> {
        let mut view = self.rock.as_ref()?.view(&self.cfg);
        if self.pending.is_some() {
            view.doubt();
        }
        Some(view)
    }

    /// Forgets the rock (the consumer knows it is gone).
    pub fn reset(&mut self) {
        self.rock = None;
        self.pending = None;
        self.incomplete = 0;
    }

    fn start(&mut self) -> &mut Rock {
        self.rocks += 1;
        self.rock.insert(Rock::new(self.rocks))
    }

    /// Takes one reading of the panel.
    pub fn feed(&mut self, scan: &Scan) -> Step {
        self.feed_spaced(scan, 1.0)
    }

    /// Takes one reading that counts for `share` (0..=1) of one: readings
    /// a fraction of a second apart see the same glare and repeat the same
    /// misread, so eight of them are not eight witnesses. The caller, who
    /// knows the time between them, says how much of one each is. Which
    /// rock it is does not wait: that goes by readings, not by weight.
    pub fn feed_spaced(&mut self, scan: &Scan, share: f32) -> Step {
        let share = if share.is_finite() {
            share.clamp(0.0, 1.0)
        } else {
            1.0
        };
        let verdict = check_scan(scan);
        let step = |event, changes, verdict| Step {
            event,
            changes,
            verdict,
        };
        if verdict.state == PanelState::Filling {
            self.pending = None;
            self.incomplete += 1;
            let event = if self.incomplete >= self.cfg.clear_after && self.rock.take().is_some() {
                Event::Cleared
            } else {
                Event::Incomplete
            };
            return step(event, Vec::new(), verdict);
        }
        self.incomplete = 0;
        // a part of a reading fades the live votes by that part
        let cfg = Config {
            live_decay: self.cfg.live_decay.powf(share),
            ..self.cfg.clone()
        };
        let read = rows(scan);
        let held = self.rock.as_ref().map(|r| r.rows(&cfg));
        let Some(held) = held else {
            self.pending = None;
            self.start().add(scan, &verdict, share, &cfg);
            return step(Event::NewRock, Vec::new(), verdict);
        };
        if apart(&read, &held) >= cfg.far {
            return match self.pending.take() {
                Some((before, its)) if apart(&read, &rows(&before)) < cfg.far => {
                    let rock = self.start();
                    rock.add(&before, &its, share, &cfg);
                    rock.add(scan, &verdict, share, &cfg);
                    step(Event::NewRock, Vec::new(), verdict)
                }
                _ => {
                    self.pending = Some((scan.clone(), verdict.clone()));
                    step(Event::Unmatched, Vec::new(), verdict)
                }
            };
        }
        self.pending = None;
        let rock = self.rock.as_mut().expect("held above");
        let changes = rock.add(scan, &verdict, share, &cfg);
        if rock.another_mass(&cfg) {
            let run = rock.mass.run.clone();
            let rock = self.start();
            rock.add(scan, &verdict, share, &cfg);
            // the run's earlier reads were of this rock too
            if let Some(v) = run.value {
                let before = run.weight - share * scan.mass.as_ref().map_or(0.0, Read::weight);
                rock.mass.add(v, before.max(0.0), &cfg);
            }
            return step(Event::NewRock, Vec::new(), verdict);
        }
        step(Event::Same, changes, verdict)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const IRON: &str = "IRON (ORE)";
    const TIN: &str = "TIN (ORE)";
    const INERT: &str = "INERT MATERIALS";

    fn row(name: &str, percent: u32, quality: Option<u32>) -> Row {
        Row {
            name: Some(Read::sure(name.to_string())),
            percent: Some(Read::sure(percent)),
            quality: quality.map(Read::sure),
            inert: name == INERT,
        }
    }

    fn scan(mass: u32, instability: u32, rows: Vec<Row>) -> Scan {
        Scan {
            mass: Some(Read::sure(mass)),
            resistance: Some(Read::sure(0)),
            instability: Some(Read::sure(instability)),
            difficulty: Some(Read::sure("Easy".to_string())),
            rows,
            ..Scan::default()
        }
    }

    /// The recording's 2800 t rock: 17.57 / 82.42, no inert row.
    fn small(mass: u32, instability: u32) -> Scan {
        scan(
            mass,
            instability,
            vec![row(IRON, 1757, Some(710)), row(IRON, 8242, Some(325))],
        )
    }

    /// The 11,153 t iron rock: 13.62 / 83.68 / 2.68.
    fn big(mass: u32) -> Scan {
        scan(
            mass,
            1377,
            vec![
                row(IRON, 1362, Some(710)),
                row(IRON, 8368, Some(325)),
                row(INERT, 268, None),
            ],
        )
    }

    fn vote(reads: &[(u32, f32)]) -> Vote {
        let mut v = Vote::new(1, false);
        for &(x, w) in reads {
            v.add(x, w, &Config::default());
        }
        v
    }

    #[test]
    fn one_misread_among_right_reads_is_outvoted() {
        let cfg = Config::default();
        // 2000, 2800, 2800: leading but not settled
        let v = vote(&[(2000, 1.0), (2800, 1.0), (2800, 1.0)]);
        let s = v.view(&cfg).unwrap();
        assert_eq!((s.value, s.settled), (2800, false));
        // the fourth settles it, and says how sure: the 8 leads the 0 by
        // two reads of 4.5
        let v = vote(&[(2000, 1.0), (2800, 1.0), (2800, 1.0), (2800, 1.0)]);
        let s = v.view(&cfg).unwrap();
        assert_eq!((s.value, s.settled), (2800, true));
        assert!((s.confidence - 2.0 / 4.5).abs() < 1e-5, "{}", s.confidence);
        // and the more it is read, the surer
        let mut more = v.clone();
        for _ in 0..8 {
            assert_eq!(more.add(2800, 1.0, &cfg), None);
        }
        assert!(more.view(&cfg).unwrap().confidence > 0.75);
    }

    #[test]
    fn one_read_settles_nothing() {
        let cfg = Config::default();
        let s = vote(&[(2000, 1.0)]).view(&cfg).unwrap();
        assert_eq!((s.value, s.settled), (2000, false));
        assert!(
            vote(&[(2000, 1.0), (2000, 1.0)])
                .view(&cfg)
                .unwrap()
                .settled
        );
    }

    #[test]
    fn digits_vote_each_on_their_own() {
        // the 8811 t rock: no read here is right, each digit mostly is
        let v = vote(&[
            (8511, 1.0),
            (8011, 1.0),
            (6811, 1.0),
            (8861, 1.0),
            (8611, 1.0),
        ]);
        assert_eq!(v.top(), Some(8811));
        // 10393 against 10333 and 10383
        let v = vote(&[(10383, 1.0), (10393, 1.0), (10333, 1.0), (10393, 1.0)]);
        assert_eq!(v.top(), Some(10393));
    }

    #[test]
    fn a_lost_digit_is_outvoted_not_shifted_in() {
        // quality 359 read as 35; 316 t as 16 and 1; 11153 as 1153
        assert_eq!(vote(&[(359, 1.0), (35, 1.0), (359, 1.0)]).top(), Some(359));
        assert_eq!(
            vote(&[(16, 1.0), (316, 1.0), (1, 1.0), (315, 1.0), (316, 1.0)]).top(),
            Some(316)
        );
        let v = vote(&[
            (1153, 1.0),
            (11153, 1.0),
            (11153, 1.0),
            (1153, 1.0),
            (11153, 1.0),
        ]);
        assert_eq!(v.top(), Some(11153));
        // the lost-digit reads count against it all the same
        assert!(!v.view(&Config::default()).unwrap().settled);
    }

    #[test]
    fn reads_weigh_their_margin() {
        // a clear read counts in full from half the margin two shapes allow
        assert_eq!(Read::unsure(0u32, 0.5).weight(), 0.5);
        assert_eq!(
            Read {
                sure: true,
                ..Read::unsure(0u32, 0.25)
            }
            .weight(),
            0.5
        );
        assert_eq!(Read::sure(0u32).weight(), 1.0);
        // three doubted 2000 against two clear 2800
        let doubted = Read::unsure(2000u32, 0.1).weight();
        assert!((doubted - 0.1).abs() < 1e-6);
        let v = vote(&[
            (2000, doubted),
            (2000, doubted),
            (2000, doubted),
            (2800, 1.0),
            (2800, 1.0),
        ]);
        let s = v.view(&Config::default()).unwrap();
        assert_eq!((s.value, s.settled), (2800, true));
        // doubted reads settle only in number
        assert!(
            !vote(&[(2000, doubted); 13])
                .view(&Config::default())
                .unwrap()
                .settled
        );
        assert!(
            vote(&[(2000, doubted); 17])
                .view(&Config::default())
                .unwrap()
                .settled
        );
    }

    #[test]
    fn two_wrong_reads_first_do_not_settle_the_mass() {
        let mut t = Tracker::new();
        // two confident wrong reads first (the playtest's 2000), then right
        assert_eq!(t.feed(&small(2000, 468)).event, Event::NewRock);
        let s = t.feed(&small(2000, 468));
        assert_eq!((s.event, s.changes.len()), (Event::Same, 0));
        // leading, and not settled: the mass takes more than the rows do
        let rock = t.rock().unwrap();
        let mass = rock.mass.unwrap();
        assert_eq!((mass.value, mass.settled), (2000, false));
        assert!(rock.rows[0].percent.as_ref().unwrap().settled);
        for _ in 0..6 {
            let s = t.feed(&small(2800, 468));
            assert_eq!((s.event, s.changes.len()), (Event::Same, 0));
        }
        let rock = t.rock().unwrap();
        assert_eq!((rock.id, rock.reads), (1, 8));
        let mass = rock.mass.unwrap();
        assert_eq!((mass.value, mass.settled), (2800, true));
        assert_eq!(rock.instability.unwrap().value, 468);
        assert_eq!(rock.rows.len(), 2);
        assert_eq!(rock.rows[1].percent.as_ref().unwrap().value, 8242);
    }

    #[test]
    fn a_settled_mass_that_was_wrong_flips_once() {
        // four clear wrong reads do settle it; the right ones then take
        // it over, and that is reported once
        let mut t = Tracker::new();
        for _ in 0..4 {
            t.feed(&small(2000, 468));
        }
        assert!(t.rock().unwrap().mass.unwrap().settled);
        let mut flips = Vec::new();
        let mut shown = Vec::new();
        for _ in 0..10 {
            flips.extend(t.feed(&small(2800, 468)).changes);
            let mass = t.rock().unwrap().mass.unwrap();
            shown.push((mass.value, mass.settled));
        }
        assert_eq!(
            flips,
            [Change {
                field: Field::Mass,
                from: Value::Number(2000),
                to: Value::Number(2800)
            }]
        );
        // on the way: the old value while it nearly leads, then the new
        // one unsettled, never the old one settled while it trails
        assert_eq!(shown[0], (2000, true));
        assert_eq!(shown[4], (2000, false));
        assert_eq!(shown[6], (2800, false));
        assert_eq!(shown[9], (2800, true));
    }

    #[test]
    fn mass_misreads_are_not_a_new_rock() {
        // the 2800 t rock's masses in the recording, as read
        let mut t = Tracker::new();
        for m in [
            2800, 2800, 2800, 2898, 2800, 2880, 2900, 2808, 2608, 2608, 2898, 2898, 2908, 2000,
            2660,
        ] {
            let s = t.feed(&small(m, 468));
            assert_ne!(s.event, Event::Unmatched, "{m}");
            assert!(s.changes.is_empty(), "{m}");
        }
        let rock = t.rock().unwrap();
        assert_eq!(rock.id, 1);
        assert_eq!(rock.mass.unwrap().value, 2800);
    }

    #[test]
    fn other_rows_are_a_new_rock_at_the_second_reading() {
        let mut t = Tracker::new();
        for _ in 0..3 {
            t.feed(&big(11153));
        }
        // one reading of other rows: kept apart, the rock stays
        assert_eq!(t.feed(&small(2800, 468)).event, Event::Unmatched);
        assert_eq!(t.rock().unwrap().id, 1);
        // back on the rock: forgotten
        assert_eq!(t.feed(&big(11153)).event, Event::Same);
        assert_eq!(t.feed(&small(2800, 468)).event, Event::Unmatched);
        // the second makes it the rock, with both readings in
        assert_eq!(t.feed(&small(2800, 468)).event, Event::NewRock);
        let rock = t.rock().unwrap();
        assert_eq!((rock.id, rock.reads), (2, 2));
        assert_eq!(rock.mass.unwrap().value, 2800);
        assert_eq!(rock.rows.len(), 2);
    }

    #[test]
    fn nothing_is_settled_while_a_reading_fits_no_rock() {
        let mut t = Tracker::new();
        for _ in 0..5 {
            t.feed(&big(11153));
        }
        assert!(t.rock().unwrap().mass.unwrap().settled);
        assert_eq!(t.feed(&small(2800, 468)).event, Event::Unmatched);
        let rock = t.rock().unwrap();
        assert_eq!(rock.mass.as_ref().unwrap().value, 11153);
        assert!(!rock.mass.unwrap().settled && !rock.instability.unwrap().settled);
        assert!(rock.rows.iter().all(|r| {
            !r.percent.as_ref().unwrap().settled && !r.name.as_ref().unwrap().settled
        }));
        // it was a garbled frame: the rock is as it was
        assert_eq!(t.feed(&big(11153)).event, Event::Same);
        assert!(t.rock().unwrap().mass.unwrap().settled);
    }

    #[test]
    fn a_reading_can_count_for_a_part() {
        // a quarter each: four make one reading's weight
        let mut t = Tracker::new();
        for _ in 0..8 {
            t.feed_spaced(&big(11153), 0.25);
        }
        let rock = t.rock().unwrap();
        assert_eq!(rock.reads, 8);
        // 2.0 of weight: the rows are settled, the mass is not
        assert!(rock.rows[0].percent.as_ref().unwrap().settled);
        assert!(!rock.mass.unwrap().settled);
        // which rock it is goes by readings all the same
        assert_eq!(
            t.feed_spaced(&small(2800, 468), 0.25).event,
            Event::Unmatched
        );
        assert_eq!(t.feed_spaced(&small(2800, 468), 0.25).event, Event::NewRock);
    }

    #[test]
    fn close_compositions_are_still_two_rocks() {
        // the recording's 2800 t (17.57 / 82.42) and 356 t (17.15 / 82.84),
        // same names and qualities
        let a = rows(&small(2800, 468));
        let b = Rows {
            ores: vec![Some(1715), Some(8284)],
            inert: None,
        };
        assert!(apart(&a, &b) >= Config::default().far);
    }

    #[test]
    fn row_misreads_are_the_same_rock() {
        let mut t = Tracker::new();
        for _ in 0..3 {
            t.feed(&big(11153));
        }
        // the recording's misreads of this rock: the inert row lost and
        // 83.68 as 93.68; Tin for Iron and a lost digit
        let lost = scan(
            1153,
            1377,
            vec![row(IRON, 1362, Some(710)), row(IRON, 9368, Some(325))],
        );
        let tin = scan(
            11153,
            1377,
            vec![
                row(TIN, 1362, Some(710)),
                row(TIN, 368, Some(325)),
                row(INERT, 268, None),
            ],
        );
        for s in [&lost, &tin, &lost, &lost] {
            assert_eq!(t.feed(s).event, Event::Same);
        }
        // a reading with five of eleven digits wrong (63.06 / 2.05) is
        // kept out of the vote, and the rock stays
        let garbled = scan(
            1,
            1377,
            vec![
                row(IRON, 1362, Some(710)),
                row(IRON, 6306, Some(335)),
                row(INERT, 205, None),
            ],
        );
        assert_eq!(t.feed(&garbled).event, Event::Unmatched);
        assert_eq!(t.feed(&tin).event, Event::Same);
        let rock = t.rock().unwrap();
        assert_eq!(rock.id, 1);
        // three rows still, with the values most reads had
        let rows: Vec<_> = rock
            .rows
            .iter()
            .map(|r| r.percent.as_ref().unwrap().value)
            .collect();
        assert_eq!(rows, [1362, 8368, 268]);
        assert_eq!(rock.rows[1].name.as_ref().unwrap().value, IRON);
        assert!(rock.rows[2].inert && !rock.rows[1].inert);
        assert_eq!(rock.mass.unwrap().value, 11153);
    }

    #[test]
    fn a_list_that_adds_up_outweighs_lists_that_do_not() {
        // one reading whose rows add up against three that lost the inert
        // row: the row count and the percent follow the one
        let lost = scan(
            11153,
            1377,
            vec![row(IRON, 1362, Some(710)), row(IRON, 9368, Some(325))],
        );
        let mut t = Tracker::new();
        t.feed(&lost);
        t.feed(&lost);
        t.feed(&big(11153));
        t.feed(&lost);
        let rock = t.rock().unwrap();
        assert_eq!(rock.rows.len(), 3);
        assert_eq!(rock.rows[1].percent.as_ref().unwrap().value, 8368);
    }

    #[test]
    fn the_same_rows_with_another_mass_three_times_is_a_new_rock() {
        // two rocks of 100.00 % iron at quality 325 (the recording has
        // 2423 t, 585 t and 2137 t)
        let lone = |mass| scan(mass, 300, vec![row(IRON, 10_000, Some(325))]);
        let mut t = Tracker::new();
        for _ in 0..4 {
            t.feed(&lone(2423));
        }
        assert_eq!(t.feed(&lone(585)).event, Event::Same);
        assert_eq!(t.feed(&lone(585)).event, Event::Same);
        // meanwhile the old mass is not shown as certain
        assert!(!t.rock().unwrap().mass.unwrap().settled);
        assert_eq!(t.feed(&lone(585)).event, Event::NewRock);
        let rock = t.rock().unwrap();
        assert_eq!(rock.id, 2);
        // the run's three reads are the new rock's: one more settles it
        let mass = rock.mass.unwrap();
        assert_eq!((mass.value, mass.settled), (585, false));
        t.feed(&lone(585));
        let mass = t.rock().unwrap().mass.unwrap();
        assert_eq!((mass.value, mass.settled), (585, true));
        // a look-alike three times running is not: 2423 against 2428
        let mut t = Tracker::new();
        for m in [2423, 2423, 2423, 2423, 2428, 2428, 2428] {
            assert_ne!(t.feed(&lone(m)).event, Event::Unmatched);
        }
        assert_eq!(t.rock().unwrap().id, 1);
    }

    #[test]
    fn an_incomplete_panel_twice_ends_the_rock() {
        let filling = Scan {
            mass: Some(Read::sure(0)),
            ..Scan::default()
        };
        let mut t = Tracker::new();
        t.feed(&big(11153));
        t.feed(&big(11153));
        assert_eq!(t.feed(&filling).event, Event::Incomplete);
        assert!(t.rock().is_some());
        assert_eq!(t.feed(&big(11153)).event, Event::Same);
        assert_eq!(t.feed(&filling).event, Event::Incomplete);
        assert_eq!(t.feed(&filling).event, Event::Cleared);
        assert!(t.rock().is_none());
        assert_eq!(t.feed(&filling).event, Event::Incomplete);
        // the next scan is a rock of its own at once
        assert_eq!(t.feed(&small(2800, 468)).event, Event::NewRock);
        assert_eq!(t.rock().unwrap().id, 2);
    }

    #[test]
    fn a_lagging_panel_gives_way_to_the_real_rows() {
        // 2880 t under server lag (06-11-22), then its ice rows (06-11-39)
        let lag = scan(2880, 0, vec![row(INERT, 10_000, None)]);
        let real = scan(
            2880,
            0,
            vec![
                row("RAW ICE", 1240, Some(561)),
                row("RAW ICE", 4182, Some(322)),
                row(INERT, 4577, None),
            ],
        );
        let mut t = Tracker::new();
        t.feed(&lag);
        t.feed(&lag);
        assert_eq!(t.rock().unwrap().state, PanelState::Lagging);
        assert_eq!(t.feed(&real).event, Event::Unmatched);
        assert_eq!(t.feed(&real).event, Event::NewRock);
        let rock = t.rock().unwrap();
        assert_eq!((rock.state, rock.rows.len()), (PanelState::Complete, 3));
    }

    #[test]
    fn the_beam_going_on_changes_the_instability_in_three_reads() {
        // 11,153 t: 13.77 bare, 18.60 under the beam
        let mut t = Tracker::new();
        let mut at = |instability: u32| {
            let mut s = big(11153);
            s.instability = Some(Read::sure(instability));
            t.feed(&s).changes
        };
        for _ in 0..20 {
            assert!(at(1377).is_empty());
        }
        assert!(at(1860).is_empty());
        assert!(at(1860).is_empty());
        // on the way the old value stands, but not as certain
        let now = t.rock().unwrap().instability.unwrap();
        assert_eq!((now.value, now.settled), (1377, false));
        let mut at = |instability: u32| {
            let mut s = big(11153);
            s.instability = Some(Read::sure(instability));
            t.feed(&s).changes
        };
        assert_eq!(
            at(1860),
            [Change {
                field: Field::Instability,
                from: Value::Number(1377),
                to: Value::Number(1860)
            }]
        );
        // a lone misread of it (16.60, 18.80) changes nothing
        assert!(at(1660).is_empty() && at(1860).is_empty() && at(1880).is_empty());
        assert_eq!(t.rock().unwrap().instability.unwrap().value, 1860);
    }

    #[test]
    fn a_name_read_both_ways_settles_on_the_one_read_more() {
        // Tin for Iron on about one read in six
        let mut t = Tracker::new();
        let mut changes = 0;
        for i in 0..18 {
            let name = if i % 6 == 1 { TIN } else { IRON };
            let step = t.feed(&scan(2423, 300, vec![row(name, 10_000, Some(325))]));
            assert_ne!(step.event, Event::Unmatched);
            changes += step.changes.len();
        }
        assert_eq!(changes, 0);
        let rock = t.rock().unwrap();
        let name = rock.rows[0].name.as_ref().unwrap();
        assert_eq!((name.value.as_str(), name.settled), (IRON, true));
    }

    #[test]
    fn the_voted_rock_can_be_checked_as_a_reading() {
        let mut t = Tracker::new();
        for _ in 0..4 {
            t.feed(&big(11153));
        }
        let voted = t.rock().unwrap().scan();
        assert!(voted.mass.as_ref().unwrap().sure);
        let v = check_scan(&voted);
        assert_eq!(v.mark(Field::RowPercent(1)), Mark::Confirmed);
    }
}
