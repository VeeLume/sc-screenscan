//! Layers 2 and 3 joined: one pipeline from a frame to a settled rock.
//!
//! The read layer knows no cross-check and the check layer no reader, so
//! what joins them lives beside both:
//!
//! - [`sight`] turns one frame's [`ScanRead`] into the check layer's plain
//!   input (fixed-point, the inert row marked).
//! - A [`Follower`] takes sight after sight with the time each was
//!   captured at and says what the panel shows now: the rock, its values
//!   as voted over the frames, what changed. It needs no reader, so a
//!   consumer that reads frames elsewhere, or replays stored reads, drives
//!   it directly.
//! - A [`Session`] owns a [`ScanReader`] and a follower and is fed frames:
//!   it keeps the registration from frame to frame and rations the costly
//!   search for a HUD that is not there.
//!
//! **When a rock ends.** Three ways, and no other:
//!
//! 1. Another rock's rows are read twice running (or, on unchanged rows,
//!    another mass [`check::Config::run`] times): [`Event::NewRock`], at
//!    eight frames a second a quarter of a second after it shows.
//! 2. The panel is incomplete (`SCANNING`, or a list still filling in)
//!    [`check::Config::clear_after`] times running: a new scan has begun.
//! 3. No panel (the HUD not found, or found without a scan) for
//!    [`Config::gone_after`] and at least [`Config::gone_frames`] frames.
//!    Short of that the rock is held ([`Event::Held`]): a frame lost to
//!    glare, or the reader losing its track once, must not empty the
//!    consumer's card and cost the votes. Past it everything voted is
//!    forgotten, also when the same rock comes back: a rock kept in mind
//!    behind a gap would be shown settled for the frames it takes to tell
//!    that the panel now shows another with the same rows.
//!
//! Times are [`Duration`]s since any fixed moment, the capture's own clock
//! where there is one, so a replay behaves as the live run did.

use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::check::{
    self, Change, ModelVerdict, PanelState, RockView, Scan, ScanVerdict, Tracker, check_model,
    hundredths,
};
use crate::read::image::Frame;
use crate::read::register::Registration;
use crate::read::scan::{self, ScanRead, ScanReader};

/// What one frame showed, as the check layer takes it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Sight {
    /// The HUD was not found (or the frame was not searched).
    NoHud,
    /// The HUD without a scan: the bare header it keeps with no target.
    NoPanel,
    /// The title reads `SCANNING`: a scan has begun, no values yet.
    Scanning,
    /// A scan's values.
    Panel(Scan),
}

/// One frame's read as the check layer's input. `inert`: the name of the
/// row that is no ore, as the reader was given it ([`scan::Names::inert`]);
/// the check layer compares names, it knows none.
pub fn sight(read: &ScanRead, inert: Option<&str>) -> Sight {
    match (read.state, &read.registration) {
        (_, None) => Sight::NoHud,
        (scan::PanelState::NoPanel, _) => Sight::NoPanel,
        (scan::PanelState::Scanning, _) => Sight::Scanning,
        (scan::PanelState::Scanned, _) => Sight::Panel(scan_of(read, inert)),
    }
}

/// A read's values in the check layer's units, whatever its state.
///
/// Percents and the instability become hundredths. The mass becomes whole
/// tonnes, cut off like the panel cuts: the votes go digit by digit, and a
/// rounded 12.84 would share no digit with a 12.34 read beside it. The
/// reader reads no volume, so the check layer's rule on it stays untested.
pub fn scan_of(read: &ScanRead, inert: Option<&str>) -> Scan {
    fn to<T, U>(r: &Option<scan::Read<T>>, f: impl FnOnce(&T) -> U) -> Option<check::Read<U>> {
        r.as_ref().map(|r| check::Read {
            value: f(&r.value),
            score: r.score,
            margin: r.margin,
            sure: r.sure,
        })
    }
    Scan {
        mass: to(&read.mass, |&m| m.max(0.0) as u32),
        resistance: to(&read.resistance, |&r| u32::from(r)),
        instability: to(&read.instability, |&i| hundredths(i)),
        volume: None,
        difficulty: to(&read.difficulty, String::clone),
        rows: read
            .rows
            .iter()
            .map(|r| check::Row {
                name: to(&r.name, String::clone),
                percent: to(&r.percent, |&p| hundredths(p)),
                quality: to(&r.quality, |&q| u32::from(q)),
                inert: inert.is_some() && r.name.as_ref().map(|n| n.value.as_str()) == inert,
            })
            .collect(),
    }
}

/// What the panel shows in a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Panel {
    /// No scan: the HUD not found, or found without one.
    None,
    /// A scan still filling in (`SCANNING`, rows missing).
    Filling,
    /// The game's own incomplete scan under server lag: the mass may be
    /// right, the rows are a stand-in.
    Lagging,
    /// A finished scan.
    Complete,
}

/// What a frame did to the rock held.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Event {
    /// No rock held and none shown.
    Idle,
    /// The rock held, read once more.
    Same,
    /// Another rock: the one held before is gone, [`Update::rock`] is new.
    NewRock,
    /// A reading that fits neither the rock nor the reading before it: the
    /// rock is kept, one more like it makes a new rock.
    Unmatched,
    /// Nothing of the rock in this frame (no panel, or an incomplete one):
    /// it is kept for now, with no value `settled` in this update.
    Held,
    /// The rock is gone and forgotten: [`Update::rock`] is `None`.
    Cleared,
}

/// One frame's outcome.
#[derive(Debug, Clone)]
pub struct Update {
    /// This frame's read as the reader gave it. `None` when the frame was
    /// not read: a [`Follower`] fed directly, or a [`Session`] rationing
    /// its search for the HUD.
    pub read: Option<ScanRead>,
    pub panel: Panel,
    pub event: Event,
    /// The rock held, as voted so far: per field the value, its
    /// confidence, and whether it is settled.
    pub rock: Option<RockView>,
    /// Settled values this frame flipped. The beam going on shows here as
    /// a change of resistance and instability; never on a new rock.
    pub changes: Vec<Change>,
    /// The panel's rules on this frame's reading, with the repairs they
    /// pin (proposals: nothing is applied).
    pub verdict: Option<ScanVerdict>,
    /// The consumer's model on the *voted* rock, when the session has one.
    pub model: Option<ModelVerdict>,
}

impl Update {
    /// Where the HUD is in this frame, to anchor an overlay with
    /// ([`Registration::place`]). `None`: not found, or not looked for.
    pub fn registration(&self) -> Option<&Registration> {
        self.read.as_ref()?.registration.as_ref()
    }
}

/// The pipeline's thresholds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Config {
    pub tracker: check::Config,
    /// How long without a panel ends the rock. Long enough to bridge a
    /// lost track and the search after it, short enough that a card does
    /// not stand beside empty space.
    pub gone_after: Duration,
    /// And how many frames without one at least: at a slow feed a single
    /// frame lost to glare is `gone_after` from the last good one.
    pub gone_frames: u32,
    /// The time between two readings from which the later counts in full
    /// in the votes; closer ones count for their share of it
    /// ([`Tracker::feed_spaced`]). The vote's thresholds were set on a
    /// recording with a second between frames. At eight frames a second
    /// the same glare is read eight times: unscaled, a misread would
    /// settle in half a second.
    pub full_every: Duration,
    /// While no HUD is found, how often the whole frame is searched for
    /// one. A search costs 120 to 450 ms against 25 for a tracked frame;
    /// the frame after a lost track is always searched.
    pub search_every: Duration,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            tracker: check::Config::default(),
            gone_after: Duration::from_millis(1000),
            gone_frames: 2,
            full_every: Duration::from_millis(500),
            search_every: Duration::from_millis(1000),
        }
    }
}

/// Follows the panel from sight to sight. See the module docs for when a
/// rock ends.
pub struct Follower {
    cfg: Config,
    tracker: Tracker,
    model: Option<Box<dyn check::Model>>,
    /// When a panel was last seen, and the frames without one since.
    seen_at: Option<Duration>,
    gone: u32,
    /// When a reading last went into the votes.
    fed_at: Option<Duration>,
}

impl Follower {
    pub fn new(model: Option<Box<dyn check::Model>>) -> Self {
        Self::with(model, Config::default())
    }

    pub fn with(model: Option<Box<dyn check::Model>>, cfg: Config) -> Self {
        Self {
            tracker: Tracker::with(cfg.tracker.clone()),
            cfg,
            model,
            seen_at: None,
            gone: 0,
            fed_at: None,
        }
    }

    pub fn config(&self) -> &Config {
        &self.cfg
    }

    /// The rock held, as voted so far.
    pub fn rock(&self) -> Option<RockView> {
        self.tracker.rock()
    }

    /// Forgets the rock: the consumer knows it is gone (the ship left
    /// mining mode, the game closed).
    pub fn reset(&mut self) {
        self.tracker.reset();
        self.seen_at = None;
        self.gone = 0;
        self.fed_at = None;
    }

    /// Takes what one frame showed, captured at `at`.
    pub fn take(&mut self, sight: &Sight, at: Duration) -> Update {
        let filling;
        let scan = match sight {
            Sight::Panel(scan) => Some(scan),
            // an empty reading is the check layer's "still filling in"
            Sight::Scanning => {
                filling = Scan::default();
                Some(&filling)
            }
            Sight::NoHud | Sight::NoPanel => None,
        };
        let Some(scan) = scan else {
            return self.absent(at, Panel::None, None);
        };
        // the first reading, and one after a pause, count in full
        let share = match (self.fed_at, self.cfg.full_every.as_secs_f32()) {
            (Some(fed), every) if every > 0.0 => at.saturating_sub(fed).as_secs_f32() / every,
            _ => 1.0,
        };
        let step = self.tracker.feed_spaced(scan, share);
        let panel = match step.verdict.state {
            PanelState::Complete => Panel::Complete,
            PanelState::Filling => Panel::Filling,
            PanelState::Lagging => Panel::Lagging,
        };
        let event = match step.event {
            check::Event::Same => Event::Same,
            check::Event::NewRock => Event::NewRock,
            check::Event::Unmatched => Event::Unmatched,
            check::Event::Cleared => Event::Cleared,
            // nothing of the rock in it: as good as no panel for how long
            // the rock is held
            check::Event::Incomplete => return self.absent(at, panel, Some(step.verdict)),
        };
        let rock = self.tracker.rock();
        self.seen_at = rock.is_some().then_some(at);
        self.gone = 0;
        self.fed_at = Some(at);
        Update {
            read: None,
            panel,
            event,
            model: self.model(&rock),
            rock,
            changes: step.changes,
            verdict: Some(step.verdict),
        }
    }

    /// A frame with nothing of the rock: no panel, or an incomplete one.
    fn absent(&mut self, at: Duration, panel: Panel, verdict: Option<ScanVerdict>) -> Update {
        self.gone += 1;
        let mut rock = self.tracker.rock();
        let event = match (&rock, self.seen_at) {
            (None, _) => Event::Idle,
            (Some(_), Some(seen))
                if self.gone < self.cfg.gone_frames
                    || at.saturating_sub(seen) < self.cfg.gone_after =>
            {
                // kept, but this frame did not show it
                if let Some(rock) = &mut rock {
                    rock.doubt();
                }
                Event::Held
            }
            _ => {
                self.tracker.reset();
                rock = None;
                Event::Cleared
            }
        };
        Update {
            read: None,
            panel,
            event,
            model: self.model(&rock),
            rock,
            changes: Vec::new(),
            verdict,
        }
    }

    fn model(&self, rock: &Option<RockView>) -> Option<ModelVerdict> {
        let (model, rock) = (self.model.as_deref()?, rock.as_ref()?);
        // a lagging panel's rows are a stand-in: nothing to model
        (rock.state == PanelState::Complete).then(|| check_model(model, &rock.scan()))
    }
}

/// When the whole frame is searched for a HUD that the last frame did not
/// show.
#[derive(Debug, Clone, Default)]
struct Search {
    /// The last search of a whole frame that found nothing.
    failed_at: Option<Duration>,
}

impl Search {
    /// Whether a frame at `at`, with no registration to track from, is
    /// searched.
    fn due(&self, at: Duration, every: Duration) -> bool {
        self.failed_at
            .is_none_or(|failed| at.saturating_sub(failed) >= every || at < failed)
    }

    /// Notes how a frame went: `cold`, it was searched whole.
    fn done(&mut self, at: Duration, cold: bool, found: bool) {
        if found {
            self.failed_at = None;
        } else if cold {
            self.failed_at = Some(at);
        }
    }
}

/// A reader and a follower, fed frames: up to eight a second is what the
/// thresholds are set for, slower works.
///
/// ```no_run
/// # use sc_screenscan::read::{image::Frame, scan::ScanReader};
/// # use sc_screenscan::session::Session;
/// # fn f(reader: ScanReader, frames: &[Frame]) {
/// let mut session = Session::new(reader, Some("INERT MATERIALS".into()), None);
/// for frame in frames {
///     let update = session.feed(frame);
///     if let Some(rock) = &update.rock {
///         // rock.mass: value, confidence, settled
///     }
/// }
/// # }
/// ```
pub struct Session<'h> {
    reader: ScanReader<'h>,
    inert: Option<String>,
    follower: Follower,
    /// The last frame's registration: the next is tracked from it.
    hint: Option<Registration>,
    search: Search,
    started: Instant,
}

impl<'h> Session<'h> {
    /// `inert`: the name the reader was given for the row that is no ore
    /// ([`scan::Names::inert`]). `model`: the consumer's model of a rock,
    /// held against the voted values.
    pub fn new(
        reader: ScanReader<'h>,
        inert: Option<String>,
        model: Option<Box<dyn check::Model>>,
    ) -> Self {
        Self::with(reader, inert, model, Config::default())
    }

    pub fn with(
        reader: ScanReader<'h>,
        inert: Option<String>,
        model: Option<Box<dyn check::Model>>,
        cfg: Config,
    ) -> Self {
        Self {
            reader,
            inert,
            follower: Follower::with(model, cfg),
            hint: None,
            search: Search::default(),
            started: Instant::now(),
        }
    }

    pub fn reader(&self) -> &ScanReader<'h> {
        &self.reader
    }

    /// The rock held, as voted so far.
    pub fn rock(&self) -> Option<RockView> {
        self.follower.rock()
    }

    /// Forgets the rock and where the HUD was: the consumer knows both are
    /// gone. The next frame is searched whole.
    pub fn reset(&mut self) {
        self.follower.reset();
        self.hint = None;
        self.search = Search::default();
    }

    /// Reads a frame captured now.
    pub fn feed(&mut self, frame: &Frame) -> Update {
        self.feed_at(frame, self.started.elapsed())
    }

    /// Reads a frame captured at `at` (since any fixed moment, the same
    /// for every frame of the session).
    pub fn feed_at(&mut self, frame: &Frame, at: Duration) -> Update {
        let cold = self.hint.is_none();
        if cold && !self.search.due(at, self.follower.cfg.search_every) {
            // not looked at: no HUD as far as the follower can tell
            return self.follower.take(&Sight::NoHud, at);
        }
        let read = self.reader.read(frame, self.hint.as_ref());
        self.search.done(at, cold, read.registration.is_some());
        self.hint = read.registration.clone();
        let mut update = self.follower.take(&sight(&read, self.inert.as_deref()), at);
        update.read = Some(read);
        update
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::check::{Agreement, Field, Model, ModelRow, Prediction, Read, Row, Span, Value};

    const IRON: &str = "IRON (ORE)";
    const INERT: &str = "INERT MATERIALS";

    fn row(name: &str, percent: u32, quality: u32) -> Row {
        Row {
            name: Some(Read::sure(name.to_string())),
            percent: Some(Read::sure(percent)),
            quality: Some(Read::sure(quality)),
            inert: name == INERT,
        }
    }

    fn panel(mass: u32, instability: u32, rows: Vec<Row>) -> Sight {
        Sight::Panel(Scan {
            mass: Some(Read::sure(mass)),
            resistance: Some(Read::sure(0)),
            instability: Some(Read::sure(instability)),
            volume: None,
            difficulty: Some(Read::sure("Easy".to_string())),
            rows,
        })
    }

    /// The recording's rock B: 11153 t, 13.62 / 83.68 / 2.68.
    fn big(instability: u32) -> Sight {
        let rows = vec![
            row(IRON, 1362, 710),
            row(IRON, 8368, 325),
            row(INERT, 268, 0),
        ];
        panel(11153, instability, rows)
    }

    /// Its rock D: 2800 t, 17.57 / 82.42, no inert row.
    fn small(mass: u32) -> Sight {
        panel(mass, 468, vec![row(IRON, 1757, 710), row(IRON, 8242, 325)])
    }

    fn ms(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    /// A follower that has read `sight` `n` times, a second apart; the
    /// time of the last.
    fn held(sight: &Sight, n: u64) -> (Follower, Duration) {
        let mut f = Follower::new(None);
        for i in 0..n {
            f.take(sight, ms(i * 1000));
        }
        (f, ms((n - 1) * 1000))
    }

    fn settled(u: &Update) -> bool {
        u.rock
            .as_ref()
            .and_then(|r| r.mass.as_ref())
            .is_some_and(|m| m.settled)
    }

    #[test]
    fn a_read_becomes_the_check_layers_units() {
        let r = |value| scan::Read {
            value,
            score: 0.9,
            margin: 0.4,
            sure: true,
        };
        let name = |value: &str| scan::Read {
            value: value.to_string(),
            score: 0.9,
            margin: 0.4,
            sure: false,
        };
        let read = ScanRead {
            state: scan::PanelState::Scanned,
            registration: None,
            rock: Some(name(IRON)),
            mass: Some(r(12.84)),
            resistance: Some(scan::Read {
                value: 7u8,
                score: 0.9,
                margin: 0.4,
                sure: true,
            }),
            instability: Some(r(4.68)),
            difficulty: Some(name("Easy")),
            rows: vec![
                scan::Row {
                    percent: Some(r(17.57)),
                    name: Some(name(IRON)),
                    quality: Some(scan::Read {
                        value: 710u16,
                        score: 0.9,
                        margin: 0.4,
                        sure: true,
                    }),
                },
                scan::Row {
                    percent: Some(r(82.42)),
                    name: Some(name(INERT)),
                    quality: None,
                },
            ],
        };
        let scan = scan_of(&read, Some(INERT));
        // the mass is cut off, not rounded; the rest are hundredths
        assert_eq!(scan.mass.as_ref().unwrap().value, 12);
        assert_eq!(scan.resistance.as_ref().unwrap().value, 7);
        assert_eq!(scan.instability.as_ref().unwrap().value, 468);
        assert_eq!(scan.rows[0].percent.as_ref().unwrap().value, 1757);
        assert_eq!(scan.rows[1].percent.as_ref().unwrap().value, 8242);
        assert_eq!(scan.rows[0].quality.as_ref().unwrap().value, 710);
        assert!(!scan.rows[0].inert && scan.rows[1].inert);
        // score, margin and the reader's doubt come along
        let m = scan.mass.as_ref().unwrap();
        assert_eq!((m.score, m.margin, m.sure), (0.9, 0.4, true));
        assert!(!scan.rows[0].name.as_ref().unwrap().sure);
        // without the caller's name for it no row is the inert one
        assert!(!scan_of(&read, None).rows[1].inert);
        // a read without a registration found no HUD, whatever it holds
        assert_eq!(sight(&read, Some(INERT)), Sight::NoHud);
    }

    #[test]
    fn a_rock_settles_over_readings() {
        let mut f = Follower::new(None);
        let u = f.take(&big(1377), ms(0));
        assert_eq!((u.event, u.panel), (Event::NewRock, Panel::Complete));
        assert!(u.verdict.is_some() && u.read.is_none());
        let rock = u.rock.unwrap();
        assert_eq!((rock.id, rock.reads), (1, 1));
        assert!(!rock.mass.unwrap().settled);
        // the rows after two clear readings, the mass after four
        let u = f.take(&big(1377), ms(1000));
        assert_eq!(u.event, Event::Same);
        let rock = u.rock.unwrap();
        assert!(rock.rows[1].percent.as_ref().unwrap().settled);
        assert!(!rock.mass.unwrap().settled);
        f.take(&big(1377), ms(2000));
        let u = f.take(&big(1377), ms(3000));
        let mass = u.rock.unwrap().mass.unwrap();
        assert_eq!((mass.value, mass.settled), (11153, true));
        assert!(u.changes.is_empty());
    }

    #[test]
    fn readings_close_in_time_count_for_their_share() {
        // the playtest's wrong mass, eight frames a second for a second:
        // one glare, not eight witnesses
        let mut f = Follower::new(None);
        for i in 0..8 {
            let u = f.take(&small(2000), ms(i * 125));
            assert!(!settled(&u), "frame {i}");
        }
        // the same eight a second apart would settle it: a vote cannot
        // tell a misread every frame repeats from the value
        let (f, _) = held(&small(2000), 8);
        assert!(f.rock().unwrap().mass.unwrap().settled);
        // at eight a second it takes the time, not the frames
        let mut f = Follower::new(None);
        let mut at = None;
        for i in 0..40 {
            if settled(&f.take(&small(2800), ms(i * 125))) {
                at = Some(i);
                break;
            }
        }
        assert_eq!(at, Some(12), "1 + 12 quarters reach 4");
    }

    #[test]
    fn a_frame_without_the_panel_is_bridged_and_claims_nothing() {
        let (mut f, t) = held(&big(1377), 5);
        // the track lost for a frame: the rock is kept, nothing certain
        let u = f.take(&Sight::NoHud, t + ms(125));
        assert_eq!((u.event, u.panel), (Event::Held, Panel::None));
        let rock = u.rock.unwrap();
        assert_eq!(rock.id, 1);
        assert_eq!(rock.mass.as_ref().unwrap().value, 11153);
        assert!(!rock.mass.unwrap().settled);
        assert!(
            rock.rows
                .iter()
                .all(|r| !r.percent.as_ref().unwrap().settled)
        );
        // back: the same rock, with its votes
        let u = f.take(&big(1377), t + ms(250));
        assert_eq!(u.event, Event::Same);
        assert!(settled(&u));
        assert_eq!(u.rock.unwrap().id, 1);
    }

    #[test]
    fn the_rock_ends_a_second_after_its_panel() {
        let (mut f, t) = held(&big(1377), 5);
        // eight frames a second with the bare header
        for i in 1..8 {
            let u = f.take(&Sight::NoPanel, t + ms(i * 125));
            assert_eq!(u.event, Event::Held, "frame {i}");
        }
        let u = f.take(&Sight::NoPanel, t + ms(1000));
        assert_eq!(u.event, Event::Cleared);
        assert!(u.rock.is_none() && f.rock().is_none());
        assert_eq!(f.take(&Sight::NoHud, t + ms(1125)).event, Event::Idle);
        // the same rock again is a rock of its own, from nothing
        let u = f.take(&big(1377), t + ms(1250));
        assert_eq!(u.event, Event::NewRock);
        let rock = u.rock.unwrap();
        assert_eq!((rock.id, rock.reads), (2, 1));
    }

    #[test]
    fn a_slow_feed_needs_two_frames_without_the_panel() {
        let (mut f, t) = held(&big(1377), 3);
        // one frame, long after the last: it may be the one lost to glare
        assert_eq!(f.take(&Sight::NoHud, t + ms(5000)).event, Event::Held);
        assert_eq!(f.take(&Sight::NoHud, t + ms(10_000)).event, Event::Cleared);
    }

    #[test]
    fn a_new_scan_ends_the_rock() {
        let (mut f, t) = held(&big(1377), 5);
        let u = f.take(&Sight::Scanning, t + ms(125));
        assert_eq!((u.event, u.panel), (Event::Held, Panel::Filling));
        assert!(!settled(&u));
        let u = f.take(&Sight::Scanning, t + ms(250));
        assert_eq!(u.event, Event::Cleared);
        assert!(u.rock.is_none());
        assert_eq!(f.take(&Sight::Scanning, t + ms(375)).event, Event::Idle);
    }

    #[test]
    fn a_list_still_filling_in_is_no_rock() {
        // 00255..00279: mass and instability there, the first ore row and
        // the inert row, no difficulty word yet
        let Sight::Panel(mut scan) = big(1377) else {
            unreachable!()
        };
        scan.rows.remove(1);
        scan.difficulty = None;
        let filling = Sight::Panel(scan);
        let mut f = Follower::new(None);
        for i in 0..6 {
            let u = f.take(&filling, ms(i * 1000));
            assert_eq!((u.event, u.panel), (Event::Idle, Panel::Filling));
            assert!(u.rock.is_none());
        }
        // the finished list is the rock's first reading
        let u = f.take(&big(1377), ms(6000));
        assert_eq!(u.event, Event::NewRock);
        assert_eq!(u.rock.unwrap().rows.len(), 3);
    }

    #[test]
    fn another_rock_is_new_at_its_second_reading() {
        let (mut f, t) = held(&big(1377), 5);
        // its first: the old rock is kept, and nothing of it is certain
        let u = f.take(&small(2800), t + ms(125));
        assert_eq!(u.event, Event::Unmatched);
        let rock = u.rock.unwrap();
        assert_eq!(rock.id, 1);
        assert!(!rock.mass.unwrap().settled);
        assert!(
            rock.rows
                .iter()
                .all(|r| !r.percent.as_ref().unwrap().settled)
        );
        // a lost frame between does not start the count again
        assert_eq!(f.take(&Sight::NoHud, t + ms(250)).event, Event::Held);
        let u = f.take(&small(2800), t + ms(375));
        assert_eq!(u.event, Event::NewRock);
        assert!(u.changes.is_empty());
        let rock = u.rock.unwrap();
        assert_eq!((rock.id, rock.reads, rock.rows.len()), (2, 2, 2));
        assert_eq!(rock.mass.unwrap().value, 2800);
    }

    #[test]
    fn a_garbled_reading_does_not_cost_the_rock() {
        let (mut f, t) = held(&big(1377), 5);
        assert_eq!(f.take(&small(2800), t + ms(1000)).event, Event::Unmatched);
        let u = f.take(&big(1377), t + ms(2000));
        assert_eq!(u.event, Event::Same);
        assert!(settled(&u));
        assert_eq!(u.rock.unwrap().id, 1);
    }

    #[test]
    fn the_beam_is_a_change_of_two_values_not_a_rock() {
        let (mut f, t) = held(&big(1377), 6);
        let mut changes = Vec::new();
        for i in 1..=3 {
            let u = f.take(&big(1860), t + ms(i * 1000));
            assert_eq!(u.event, Event::Same);
            // until the run is a fact the old value stands
            if i < 3 {
                assert_eq!(u.rock.unwrap().instability.unwrap().value, 1377);
            }
            changes.extend(u.changes);
        }
        assert_eq!(
            changes,
            [Change {
                field: Field::Instability,
                from: Value::Number(1377),
                to: Value::Number(1860)
            }]
        );
        let rock = f.rock().unwrap();
        assert_eq!(rock.id, 1);
        let instability = rock.instability.unwrap();
        assert_eq!((instability.value, instability.settled), (1860, true));
        assert!(rock.mass.unwrap().settled);
    }

    /// A model that knows one rock: 0 % and 13.77 at any mass.
    struct OneRock;

    impl Model for OneRock {
        fn predict(&self, _mass: u32, _rows: &[ModelRow]) -> Vec<Prediction> {
            vec![Prediction {
                resistance: Span::point(0.0),
                instability: Span::new(13.77, 13.775),
            }]
        }
    }

    #[test]
    fn the_model_is_held_against_the_voted_rock() {
        let mut f = Follower::new(Some(Box::new(OneRock)));
        let u = f.take(&big(1377), ms(0));
        let verdict = u.model.expect("a rock and a model");
        assert_eq!(verdict.instability, Agreement::Agrees);
        assert_eq!(verdict.basis, Some(0));
        // a rock the model does not fit: said, and nothing is changed
        let (mut f, t) = held(&small(2800), 5);
        f.model = Some(Box::new(OneRock));
        let u = f.take(&small(2800), t + ms(1000));
        assert_eq!(u.model.unwrap().instability, Agreement::Disagrees);
        assert_eq!(u.rock.unwrap().instability.unwrap().value, 468);
        // no rock, no verdict
        assert!(f.take(&Sight::NoHud, t + ms(9000)).model.is_some());
        assert!(f.take(&Sight::NoHud, t + ms(10_000)).model.is_none());
    }

    #[test]
    fn the_whole_frame_is_searched_once_a_second() {
        let every = Config::default().search_every;
        let mut s = Search::default();
        // nothing known: search
        assert!(s.due(ms(0), every));
        // a tracked frame that lost the HUD is no failed search: the next
        // frame is searched at once
        s.done(ms(0), false, false);
        assert!(s.due(ms(125), every));
        s.done(ms(125), true, false);
        for t in [250, 500, 1000] {
            assert!(!s.due(ms(t), every), "{t}");
        }
        assert!(s.due(ms(1125), every));
        s.done(ms(1125), true, false);
        assert!(!s.due(ms(2000), every));
        // found: the next loss is searched at once again
        s.done(ms(2125), true, true);
        assert!(s.due(ms(2250), every));
    }
}
