//! A session driven by the game window.

use std::time::{Duration, Instant};

use sc_screenscan_capture::{CaptureError, Session as Capture};
use sc_screenscan_vision::{Frame, Rect};

use crate::session::{Event, Now, Pictures, Session};

/// The time between reads: 8 a second, what the laser needs.
const TICK: Duration = Duration::from_millis(125);
/// How long to wait before looking for the game window again.
const RETRY: Duration = Duration::from_secs(5);

/// Captures the game window as the session asks and reads it. The capture is
/// opened on first use and reopened when the window goes and comes back.
pub struct Watch {
    session: Session,
    capture: Option<Capture>,
    looked: Option<Instant>,
    next: Option<Instant>,
    problem: Option<String>,
    pictures: Pictures,
}

impl Watch {
    pub fn new(session: Session) -> Self {
        Self {
            session,
            capture: None,
            looked: None,
            next: None,
            problem: None,
            pictures: Pictures::default(),
        }
    }

    /// What the last tick that captured read: to keep a frame whose reading
    /// didn't confirm.
    pub fn pictures(&self) -> &Pictures {
        &self.pictures
    }

    /// The session, to set its model or clear it.
    pub fn session_mut(&mut self) -> &mut Session {
        &mut self.session
    }

    /// Why the last tick saw nothing: no game window, or the capture lost.
    pub fn problem(&self) -> Option<&str> {
        self.problem.as_deref()
    }

    /// Close the capture (the app isn't reading for now). The next
    /// [`Watch::tick`] opens it again.
    pub fn pause(&mut self) {
        self.capture = None;
        self.looked = None;
        self.session.wake();
    }

    /// Wait for the next tick, capture what the session wants and read it.
    /// Blocking: run it on its own thread.
    pub fn tick(&mut self) -> Vec<Event> {
        if let Some(next) = self.next {
            std::thread::sleep(next.saturating_duration_since(Instant::now()));
        }
        // From the tick's start, not its end: a long read doesn't pile up.
        self.next = Some(Instant::now() + TICK);
        if self.capture.is_none() {
            if self.looked.is_some_and(|t| t.elapsed() < RETRY) {
                return Vec::new();
            }
            self.looked = Some(Instant::now());
            match Capture::open() {
                Ok(c) => self.capture = Some(c),
                Err(e) => {
                    self.problem = Some(e.to_string());
                    return Vec::new();
                }
            }
        }
        let Some(capture) = self.capture.as_mut() else {
            return Vec::new();
        };
        let now = Now::now();
        match grab(capture, &mut self.session, now) {
            Ok(pictures) => {
                self.problem = None;
                let events = self.session.read(&pictures, now);
                self.pictures = pictures;
                events
            }
            Err(e) => {
                // closed or minimised: look again later
                self.problem = Some(e.to_string());
                self.capture = None;
                Vec::new()
            }
        }
    }
}

fn grab(capture: &mut Capture, session: &mut Session, now: Now) -> Result<Pictures, CaptureError> {
    let size = capture.newest_size()?;
    let plan = session.plan(now, size);
    if plan.whole {
        return Ok(Pictures::frame(Frame(capture.frame()?)));
    }
    let mut pictures = Pictures::default();
    for r in plan.regions {
        let g = capture.region(r.x, r.y, r.w, r.h)?;
        pictures.regions.push((
            Rect {
                x: r.x,
                y: r.y,
                w: r.w,
                h: r.h,
            },
            Frame(g.image),
        ));
    }
    Ok(pictures)
}
