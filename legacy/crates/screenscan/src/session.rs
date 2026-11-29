//! A session: what to look at now, and what the pictures said.

use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sc_screenscan_displayinfo::{Fix, GrabLog, stream};
use sc_screenscan_mining::{PanelSpot, Phases, RockModel, ScanReading, Throttle};
use sc_screenscan_vision::{Frame, Rect};

use crate::mining::{ArcShape, MiningState};
use crate::reader::Reader;

/// How often the scan panel and the overlay are read.
const EVERY: Duration = Duration::from_millis(1000);
/// How early a read may come and still count as due (a caller ticking at an
/// interval lands just short of it).
const EARLY: Duration = Duration::from_millis(10);

/// What a session reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Elements(u8);

impl Elements {
    pub const NONE: Self = Self(0);
    /// The SCAN RESULTS panel: [`Event::ScanRead`], [`Event::Rock`].
    pub const MINING_SCAN: Self = Self(1);
    /// The charge arc and the laser throttle: [`Event::Arc`],
    /// [`Event::Laser`]. Finds them through the scan panel, so the panel is
    /// read too.
    pub const MINING_LASER: Self = Self(2);
    /// The `r_DisplayInfo` overlay: [`Event::DisplayInfo`].
    pub const DISPLAY_INFO: Self = Self(4);
    pub const MINING: Self = Self(1 | 2);
    pub const ALL: Self = Self(1 | 2 | 4);

    pub fn has(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    pub fn any(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }
}

impl std::ops::BitOr for Elements {
    type Output = Self;
    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

/// When a picture was taken. Given by the caller, so a replay schedules and
/// gates as the live run did.
#[derive(Debug, Clone, Copy)]
pub struct Now {
    pub at: Instant,
    pub unix_ms: i64,
}

impl Now {
    /// The PC clock.
    pub fn now() -> Self {
        let unix_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        Self {
            at: Instant::now(),
            unix_ms,
        }
    }

    /// `self` moved `by` later.
    pub fn after(self, by: Duration) -> Self {
        Self {
            at: self.at + by,
            unix_ms: self.unix_ms + by.as_millis() as i64,
        }
    }
}

/// What the session wants to see now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Plan {
    /// The whole picture. [`Plan::regions`] are then cut from it.
    pub whole: bool,
    /// Only these rectangles are needed (all that has to leave the GPU).
    pub regions: Vec<Rect>,
}

impl Plan {
    pub fn is_empty(&self) -> bool {
        !self.whole && self.regions.is_empty()
    }
}

/// The pictures answering a [`Plan`].
#[derive(Debug, Clone, Default)]
pub struct Pictures {
    pub whole: Option<Frame>,
    /// Each with the rectangle of the plan it answers.
    pub regions: Vec<(Rect, Frame)>,
}

impl Pictures {
    /// A whole frame (screenshots, recordings): it answers any plan.
    pub fn frame(frame: Frame) -> Self {
        Self {
            whole: Some(frame),
            regions: Vec::new(),
        }
    }

    /// The rectangle `r`: as given, else cut from the whole frame.
    pub(crate) fn region(&self, r: Rect) -> Option<Frame> {
        self.regions
            .iter()
            .find(|(at, _)| *at == r)
            .map(|(_, f)| f.clone())
            .or_else(|| self.whole.as_ref().map(|w| w.crop(r)))
    }
}

/// What the player is waiting for on the mining HUD.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// No scan panel in view.
    Looking,
    /// A panel, and no reading taken yet; `agreed`: one waits for a second
    /// frame that reads the same.
    Reading { agreed: bool },
    /// A panel that keeps failing the checks.
    Unreadable,
    /// A rock was taken ([`Event::Rock`]).
    Shown,
}

/// The mining laser, read every tick while the arc is traced.
#[derive(Debug, Clone, PartialEq)]
pub struct Laser {
    /// Charge, 0..1 of the arc.
    pub charge: f32,
    /// Throttle, percent: the median of the last readings, once enough read.
    pub throttle: Option<u8>,
    /// This frame's throttle as read, before smoothing.
    pub raw: Option<Throttle>,
    /// How far the arc moved from where it was traced, px.
    pub shift: (i32, i32),
}

/// What the screen said.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum Event {
    /// Every scan-panel read, found or not (statistics, recordings, keeping
    /// frames that didn't confirm).
    ScanRead {
        reading: Box<ScanReading>,
        phases: Phases,
        /// Every field read and confirmed by the checks.
        accepted: bool,
    },
    /// A new rock worth showing: every check passed, and the rock model
    /// placed the values or a second frame read the same.
    Rock(Box<ScanReading>),
    /// The panel has been gone for a while: the rock no longer shows.
    RockGone,
    /// [`Status`] changed.
    Status(Status),
    /// The charge arc was traced (in frame px), or lost.
    Arc(Option<ArcShape>),
    Laser(Laser),
    /// One read of the `r_DisplayInfo` overlay: what it gave, and the fix if
    /// the continuity gate let it through.
    DisplayInfo {
        log: GrabLog,
        fix: Option<Box<Fix>>,
    },
}

struct DisplayInfoState {
    reader: sc_screenscan_displayinfo::Reader,
    last: Option<Instant>,
    due: Option<Rect>,
    n: u64,
}

/// Reads a sequence of pictures. Not shared: one per picture source.
pub struct Session {
    reader: Reader,
    elements: Elements,
    mining: Option<MiningState>,
    display_info: Option<DisplayInfoState>,
}

impl Session {
    pub(crate) fn new(reader: Reader, elements: Elements) -> Self {
        let mining =
            (elements.any(Elements::MINING) && reader.mining.is_some()).then(MiningState::default);
        let display_info = reader
            .display_info
            .as_ref()
            .filter(|_| elements.has(Elements::DISPLAY_INFO))
            .and_then(|d| sc_screenscan_displayinfo::Reader::new(&d.font).ok())
            .map(|reader| DisplayInfoState {
                reader,
                last: None,
                due: None,
                n: 0,
            });
        Self {
            reader,
            elements,
            mining,
            display_info,
        }
    }

    pub fn elements(&self) -> Elements {
        self.elements
    }

    /// The rock maths the scan check uses from the next read on (the caller's
    /// current loadout).
    pub fn set_model(&mut self, model: Option<Arc<dyn RockModel>>) {
        if let Some(m) = self.mining.as_mut() {
            m.model = model;
        }
    }

    /// Where the scan panel was last seen: keep it across runs and hand it to
    /// [`Session::set_last_seen`], and the first search finds it at once.
    pub fn last_seen(&self) -> Option<PanelSpot> {
        self.mining.as_ref().and_then(|m| m.last_seen)
    }

    pub fn set_last_seen(&mut self, spot: Option<PanelSpot>) {
        if let Some(m) = self.mining.as_mut() {
            m.last_seen = spot;
        }
    }

    /// Reading starts again after a pause (the player sat down in a mining
    /// ship): search soon instead of at the backed-off interval.
    pub fn wake(&mut self) {
        if let Some(m) = self.mining.as_mut() {
            m.wake();
        }
    }

    /// Forget the rock and the arc (the player left the ship).
    pub fn clear(&mut self) -> Vec<Event> {
        self.mining
            .as_mut()
            .map_or_else(Vec::new, MiningState::clear)
    }

    /// What to capture for a read at `now` from a picture of `size`. Call it
    /// once per tick (about 8 a second for the laser), then [`Session::read`].
    pub fn plan(&mut self, now: Now, size: (u32, u32)) -> Plan {
        let due = |last: Option<Instant>| {
            last.is_none_or(|t| now.at.saturating_duration_since(t) + EARLY >= EVERY)
        };
        let mut plan = Plan::default();
        if let Some(m) = self.mining.as_mut() {
            m.job = None;
            if due(m.last_scan) {
                m.last_scan = Some(now.at);
                m.job = m.search();
                plan.whole |= m.job.is_some();
            }
            if let Some(r) = m.region() {
                plan.regions.push(r);
            }
        }
        if let Some(d) = self.display_info.as_mut() {
            d.due = None;
            if due(d.last) {
                d.last = Some(now.at);
                let (x, y, w, h) = stream::region(size.0, size.1);
                let r = Rect { x, y, w, h };
                d.due = Some(r);
                plan.regions.push(r);
            }
        }
        plan
    }

    /// Read what the last [`Session::plan`] asked for. Blocking: the first
    /// search for a panel takes a few hundred ms.
    pub fn read(&mut self, pictures: &Pictures, now: Now) -> Vec<Event> {
        let mut events = Vec::new();
        if let (Some(m), Some(shared)) = (self.mining.as_mut(), self.reader.mining.as_ref()) {
            m.read(shared, self.elements, pictures, &mut events);
        }
        if let (Some(d), Some(assets)) = (
            self.display_info.as_mut(),
            self.reader.display_info.as_ref(),
        ) && let Some(r) = d.due.take()
            && let Some(corner) = pictures.region(r)
        {
            let (log, fix) = d
                .reader
                .read(&corner, &assets.bodies, d.n, now.at, now.unix_ms);
            d.n += 1;
            events.push(Event::DisplayInfo {
                log,
                fix: fix.map(Box::new),
            });
        }
        events
    }
}
