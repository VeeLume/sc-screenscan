//! Following the mining HUD over time: where to look for the panel, when to
//! trace the arc again, when a reading is worth taking. Moved from
//! Starlume's overlay (`src-tauri/src/overlay_mining.rs`), with its tick
//! counts kept as counts of scan reads.

use std::collections::VecDeque;
use std::sync::Arc;

use sc_screenscan_mining::{
    Arc as ChargeArc, PanelSpot, RockModel, ScanReading, Search, THROTTLE_REF_PX, ThrottleReader,
    read_scan_timed,
};
use sc_screenscan_vision::{Frame, Rect};

use crate::reader::Mining;
use crate::session::{Elements, Event, Laser, Pictures, Status};

/// Without a known panel, scan reads between whole-frame searches: at first,
/// and the most they back off to.
const ACQUIRE_EVERY: u32 = 5;
const ACQUIRE_MAX: u32 = 60;
/// Scan reads without the panel before it is given up as the one to follow.
const LOSE_AFTER: u32 = 3;
/// Scan reads without the panel before the rock goes.
const CLEAR_AFTER: u32 = 6;
/// Failed reads of a found panel before it is called unreadable.
const UNREADABLE_AFTER: u32 = 5;
/// How far the panel moves (reference px) before the arc is traced again.
const RETRACE_PX: f32 = 40.0;
/// How far a traced arc's size may differ from the panel's.
const ARC_SIZE_SLACK: f32 = 0.15;
/// How far the panel's scale may differ from the known arc's panel.
const KNOWN_ARC_SCALE: f32 = 0.03;
/// Throttle readings smoothed over, how many of them must have read, and the
/// match a reading needs.
const THROTTLE_RUN: usize = 5;
const THROTTLE_QUORUM: usize = 3;
const THROTTLE_SCORE: f32 = 0.6;

/// The traced charge arc, in frame px.
#[derive(Debug, Clone, PartialEq)]
pub struct ArcShape {
    /// The arc from empty to full, one point per percent.
    pub points: Vec<[f32; 2]>,
    /// The throttle readout's box (left, top, right, bottom).
    pub readout: [f32; 4],
    /// The arc's size against the reference captures.
    pub scale: f32,
}

/// The arc being read, with what it is read with.
struct Live {
    /// Where the panel was when the arc was traced.
    spot: PanelSpot,
    arc: ChargeArc,
    /// The arc's rectangle, and the arc moved into it.
    region: Rect,
    local: ChargeArc,
    throttle: Option<Arc<ThrottleReader>>,
    /// The last throttle readings, newest last.
    recent: VecDeque<Option<u8>>,
}

impl Live {
    fn traced(arc: ChargeArc, spot: PanelSpot, throttle: Option<Arc<ThrottleReader>>) -> Self {
        let region = arc.bounds();
        let local = arc.translated(-(region.x as i32), -(region.y as i32));
        Self {
            spot,
            arc,
            region,
            local,
            throttle,
            recent: VecDeque::new(),
        }
    }

    /// Whether the panel at `spot` says the HUD moved off the traced arc.
    fn moved(&self, spot: &PanelSpot) -> bool {
        (spot.x - self.spot.x).hypot(spot.y - self.spot.y) > RETRACE_PX * spot.scale
    }

    fn shape(&self) -> ArcShape {
        let (l, t, r, b) = self.arc.readout((0, 0));
        ArcShape {
            points: (0..=100)
                .map(|p| {
                    let (x, y) = self.arc.point(p as f32 / 100.0, (0, 0));
                    [x, y]
                })
                .collect(),
            readout: [l, t, r, b],
            scale: self.arc.scale(),
        }
    }

    /// Read the charge and the throttle off the arc's rectangle.
    fn read(&mut self, part: &Frame) -> Laser {
        let c = self.local.charge(part);
        let raw = self
            .throttle
            .as_ref()
            .and_then(|r| r.read(part, self.local.readout(c.shift)));
        let t = raw.filter(|t| t.score >= THROTTLE_SCORE).map(|t| t.value);
        if self.recent.len() == THROTTLE_RUN {
            self.recent.pop_front();
        }
        self.recent.push_back(t);
        Laser {
            charge: c.share,
            throttle: median(&self.recent),
            raw,
            shift: c.shift,
        }
    }
}

/// When to search the whole frame for a panel while none is known.
struct Acquire {
    /// Scan reads between searches now.
    every: u32,
    /// Scan reads since the last search.
    since: u32,
}

impl Default for Acquire {
    /// Fresh: the first search on the next scan read.
    fn default() -> Self {
        Self {
            every: ACQUIRE_EVERY,
            since: ACQUIRE_EVERY - 1,
        }
    }
}

impl Acquire {
    /// One scan read without a known panel: whether it searches.
    fn due(&mut self) -> bool {
        self.since += 1;
        if self.since < self.every {
            return false;
        }
        self.since = 0;
        true
    }

    /// A search found nothing: wait longer for the next.
    fn missed(&mut self) {
        self.every = (self.every * 2).min(ACQUIRE_MAX);
    }
}

/// The median of the readings that read, once enough of them did.
fn median(recent: &VecDeque<Option<u8>>) -> Option<u8> {
    let mut v: Vec<u8> = recent.iter().flatten().copied().collect();
    if v.len() < THROTTLE_QUORUM {
        return None;
    }
    v.sort_unstable();
    Some(v[v.len() / 2])
}

/// The fields a rock is shown by: a reading that repeats them is the same.
fn key(r: &ScanReading) -> String {
    let rows: Vec<String> = r
        .rows
        .iter()
        .map(|w| format!("{:?}{:?}{:?}{}", w.percent, w.element, w.quality, w.inert))
        .collect();
    format!(
        "{:?}{:?}{:?}{}",
        r.mass,
        r.resistance,
        r.instability,
        rows.join("/")
    )
}

/// A reading worth taking: every field read and confirmed by the checks (a
/// wrong value is worse than none).
fn accepted(r: &ScanReading) -> bool {
    r.unsure.is_empty()
        && r.mass.is_some()
        && !r.rows.is_empty()
        && r.rows
            .iter()
            .all(|w| w.percent.is_some() && (w.inert || w.element.is_some()))
}

#[derive(Default)]
pub(crate) struct MiningState {
    pub model: Option<Arc<dyn RockModel>>,
    pub last_scan: Option<std::time::Instant>,
    /// The search the current plan asked for.
    pub job: Option<Search>,
    /// Where the panel was last seen: while it is away it is looked for there
    /// on every scan read, as it comes back in the same place.
    pub last_seen: Option<PanelSpot>,
    /// The panel being followed.
    hint: Option<PanelSpot>,
    live: Option<Live>,
    /// The last arc traced and its panel: the arc keeps its place and size
    /// against the panel within a session, so a retrace that fails (the
    /// separator washing out against a bright background) takes it.
    known: Option<(PanelSpot, ChargeArc)>,
    misses: u32,
    acquire: Acquire,
    /// The shown rock's key.
    shown: Option<String>,
    /// A reading the model didn't place, waiting for a second like it.
    pending: Option<String>,
    failing: u32,
    status: Option<Status>,
}

impl MiningState {
    /// The search for this scan read, if any.
    pub fn search(&mut self) -> Option<Search> {
        match self.hint {
            Some(h) => Some(Search::Near(h)),
            None if self.acquire.due() => Some(Search::Upright),
            None => self.last_seen.map(Search::Near),
        }
    }

    pub fn region(&self) -> Option<Rect> {
        self.live.as_ref().map(|l| l.region)
    }

    pub fn wake(&mut self) {
        self.acquire = Acquire::default();
        self.last_scan = None;
    }

    pub fn clear(&mut self) -> Vec<Event> {
        let mut events = Vec::new();
        if self.live.take().is_some() {
            events.push(Event::Arc(None));
        }
        if self.shown.take().is_some() {
            events.push(Event::RockGone);
        }
        self.pending = None;
        self.failing = 0;
        self.status = None;
        events
    }

    fn set_status(&mut self, status: Status, events: &mut Vec<Event>) {
        if self.status != Some(status) {
            self.status = Some(status);
            events.push(Event::Status(status));
        }
    }

    /// One tick's work: the scan read and the arc's (re)trace when it is due,
    /// then the laser, then what the reading means.
    pub fn read(
        &mut self,
        shared: &Mining,
        elements: Elements,
        pictures: &Pictures,
        events: &mut Vec<Event>,
    ) {
        let job = self.job.take();
        let scan = job.zip(pictures.whole.as_ref()).map(|(search, whole)| {
            let (reading, phases) =
                read_scan_timed(whole, &shared.names, self.model.as_deref(), search);
            if elements.has(Elements::MINING_LASER) {
                self.retrace(shared, &reading, whole, events);
            }
            (search, reading, phases)
        });
        if let Some(l) = self.live.as_mut()
            && let Some(part) = pictures.region(l.region)
        {
            events.push(Event::Laser(l.read(&part)));
        }
        let Some((search, reading, phases)) = scan else {
            return;
        };
        if !elements.has(Elements::MINING_SCAN) {
            // followed for the arc's sake only
            self.follow(search, reading.panel, events);
            return;
        }
        let taken = accepted(&reading);
        events.push(Event::ScanRead {
            reading: Box::new(reading.clone()),
            phases,
            accepted: taken,
        });
        if !self.follow(search, reading.panel, events) {
            if self.shown.is_none() {
                self.failing = 0;
                self.set_status(Status::Looking, events);
            }
            return;
        }
        if !taken {
            self.failing += 1;
            if self.shown.is_none() {
                let status = if self.failing >= UNREADABLE_AFTER {
                    Status::Unreadable
                } else {
                    // a reading waiting for its second still is
                    Status::Reading {
                        agreed: self.pending.is_some(),
                    }
                };
                self.set_status(status, events);
            }
            return;
        }
        self.failing = 0;
        let k = key(&reading);
        if self.shown.as_ref() == Some(&k) {
            return;
        }
        // A reading the model didn't place is taken only once a second frame
        // read the same: one frame can misread what the next gets right.
        if reading.basis.is_none() && self.pending.as_ref() != Some(&k) {
            self.pending = Some(k);
            if self.shown.is_none() {
                self.set_status(Status::Reading { agreed: true }, events);
            }
            return;
        }
        self.pending = None;
        self.shown = Some(k);
        events.push(Event::Rock(Box::new(reading)));
        self.set_status(Status::Shown, events);
    }

    /// Keep track of the panel after a search; whether it was found.
    fn follow(
        &mut self,
        search: Search,
        panel: Option<PanelSpot>,
        events: &mut Vec<Event>,
    ) -> bool {
        match panel {
            Some(spot) => {
                self.hint = Some(spot);
                self.last_seen = Some(spot);
                self.acquire = Acquire::default();
                self.misses = 0;
                true
            }
            None => {
                if search == Search::Upright {
                    self.acquire.missed();
                }
                self.misses += 1;
                if self.misses >= LOSE_AFTER {
                    self.hint = None;
                    if self.live.take().is_some() {
                        events.push(Event::Arc(None));
                    }
                }
                if self.misses == CLEAR_AFTER && self.shown.take().is_some() {
                    events.push(Event::RockGone);
                }
                false
            }
        }
    }

    /// Trace the arc anew when there is none or the panel moved off it. Only
    /// on an upright frame: the trace follows screen rows.
    fn retrace(
        &mut self,
        shared: &Mining,
        reading: &ScanReading,
        whole: &Frame,
        events: &mut Vec<Event>,
    ) {
        let Some(spot) = reading.panel.filter(|s| s.angle == 0.0) else {
            return;
        };
        if self.live.as_ref().is_some_and(|l| !l.moved(&spot)) {
            return;
        }
        let old = self.live.take();
        let was = old.is_some();
        // A trace cut short (the separator broken up by the laser's shake) is
        // smaller than the HUD the panel says.
        let traced = ChargeArc::locate(whole, &spot)
            .filter(|a| (a.scale() / spot.scale - 1.0).abs() <= ARC_SIZE_SLACK);
        let arc = match traced {
            Some(a) => {
                self.known = Some((spot, a.clone()));
                Some(a)
            }
            None => self.known_arc(&spot),
        };
        self.live = arc.map(|arc| {
            // The digits are rendered once per HUD size.
            let px = THROTTLE_REF_PX * arc.scale();
            let throttle = match old.and_then(|l| l.throttle) {
                Some(t) if (t.px() - px).abs() < 0.5 => Some(t),
                _ => shared
                    .throttle_font
                    .as_ref()
                    .and_then(|f| ThrottleReader::new(f, px))
                    .map(Arc::new),
            };
            Live::traced(arc, spot, throttle)
        });
        if self.live.is_some() || was {
            events.push(Event::Arc(self.live.as_ref().map(Live::shape)));
        }
    }

    /// The known arc moved to the panel at `spot`, when the panel's size
    /// agrees.
    fn known_arc(&self, spot: &PanelSpot) -> Option<ChargeArc> {
        let (at, arc) = self.known.as_ref()?;
        ((at.scale - spot.scale).abs() <= KNOWN_ARC_SCALE * spot.scale).then(|| {
            arc.translated(
                (spot.x - at.x).round() as i32,
                (spot.y - at.y).round() as i32,
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn searches_back_off_while_nothing_turns_up() {
        let mut m = MiningState::default();
        let mut searched = vec![];
        let mut events = vec![];
        for n in 0..40 {
            if let Some(s) = m.search() {
                searched.push(n);
                assert!(!m.follow(s, None, &mut events));
            }
        }
        assert_eq!(searched, [0, 10, 30]);
        m.wake();
        assert_eq!(m.search(), Some(Search::Upright));
    }

    #[test]
    fn the_throttle_needs_a_quorum() {
        let two: VecDeque<_> = [Some(10), None, Some(12)].into();
        assert_eq!(median(&two), None);
        let three: VecDeque<_> = [Some(10), None, Some(12), Some(90)].into();
        assert_eq!(median(&three), Some(12));
    }
}
