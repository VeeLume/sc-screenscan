//! Reads Star Citizen's screen and says what it shows.
//!
//! 1. Build a [`Reader`] from [`Assets`]: the game's fonts and the names it
//!    can show. `sc-screenscan-data` reads them from an install; an app with
//!    its own game data fills them itself.
//! 2. Make a [`Session`] for the [`Elements`] you want.
//! 3. Feed it pictures and handle [`Event`]s.
//!
//! With the `capture` feature (default), [`Watch`] does step 3 against the
//! game window:
//!
//! ```no_run
//! use sc_screenscan::{Assets, Elements, Event, Reader, Watch};
//!
//! # fn demo(assets: Assets) -> Result<(), sc_screenscan::Error> {
//! let reader = Reader::new(assets)?;
//! let mut watch = Watch::new(reader.session(Elements::ALL));
//! loop {
//!     for event in watch.tick() {
//!         match event {
//!             Event::Rock(rock) => println!("{:?} {:?} t", rock.rock_name, rock.mass),
//!             Event::Laser(laser) => println!("charge {:.0} %", laser.charge * 100.0),
//!             _ => {}
//!         }
//!     }
//! }
//! # }
//! ```
//!
//! Screenshots and recordings go through the same session with
//! [`Session::plan`] and [`Session::read`] ([`Pictures::frame`]), so what is
//! measured offline is what runs live.
//!
//! A single frame without any tracking: [`Reader::scan`] and
//! [`Reader::read_display_info`].
//!
//! # Adding an element
//!
//! An element is: a flag in [`Elements`], its own state in the session, the
//! rectangles it asks for in [`Session::plan`], its reads in
//! [`Session::read`] and its [`Event`] variants (the enum is
//! non-exhaustive).

mod mining;
mod reader;
mod session;
#[cfg(feature = "capture")]
mod watch;

pub use reader::{Assets, DisplayInfoAssets, Error, Reader};
pub use session::{Elements, Event, Laser, Now, Pictures, Plan, Session, Status};
#[cfg(feature = "capture")]
pub use watch::Watch;

pub use sc_screenscan_displayinfo as displayinfo;
pub use sc_screenscan_font as font;
pub use sc_screenscan_mining as mining_hud;
pub use sc_screenscan_vision as vision;

pub use mining::ArcShape;
pub use sc_screenscan_mining::{
    Basis, Ore, PanelSpot, Phases, Rock, RockEntry, RockModel, ScanReading, ScanRow, ScannerValues,
    Vocabulary,
};
pub use sc_screenscan_vision::{Frame, Rect};
