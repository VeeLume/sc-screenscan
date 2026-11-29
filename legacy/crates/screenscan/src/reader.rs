//! The reader: everything built once from the game's files.

use std::sync::Arc;

use sc_screenscan_displayinfo::{Body, Outcome, read, stream};
use sc_screenscan_mining::{
    NAME_FONT, NameSet, Phases, RockModel, ScanReading, Search, Vocabulary, load_scan_data,
    read_scan_timed, readout_font,
};
use sc_screenscan_vision::Frame;

use crate::session::{Elements, Session};

/// What the readers need from the game, as plain data.
#[derive(Debug, Clone, Default)]
pub struct Assets {
    /// `Data/UI/fonts/Shared/fonts_en.gfx`, for the mining HUD.
    pub hud_fonts: Option<Vec<u8>>,
    /// The names the scan panel can show, for the mining HUD.
    pub vocabulary: Option<Vocabulary>,
    /// For the `r_DisplayInfo` overlay.
    pub display_info: Option<DisplayInfoAssets>,
    /// A retrained `scan.bin` to use instead of the shipped one, if the file
    /// exists.
    pub scan_bin: Option<std::path::PathBuf>,
}

/// What the `r_DisplayInfo` reader needs.
#[derive(Debug, Clone)]
pub struct DisplayInfoAssets {
    /// `Engine/Fonts/VeraMono.ttf`.
    pub font: Vec<u8>,
    /// Planets and moons; empty, the printed radius is taken as read.
    pub bodies: Vec<Body>,
}

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("the HUD reader's data: {0}")]
    ScanData(String),
    #[error("the game's HUD fonts: {0}")]
    HudFont(String),
    #[error("the overlay font: {0}")]
    OverlayFont(String),
}

pub(crate) struct Mining {
    pub names: NameSet,
    /// `None` when the movie has no throttle face; the charge still reads.
    pub throttle_font: Option<sc_screenscan_font::Font>,
}

/// Built once, shared by sessions. Cheap to clone.
#[derive(Clone)]
pub struct Reader {
    pub(crate) mining: Option<Arc<Mining>>,
    pub(crate) display_info: Option<Arc<DisplayInfoAssets>>,
}

impl Reader {
    /// Renders the templates (a few hundred ms). An element whose assets are
    /// absent reads nothing.
    pub fn new(assets: Assets) -> Result<Self, Error> {
        let mining = match (&assets.hud_fonts, &assets.vocabulary) {
            (Some(movie), Some(vocabulary)) => {
                load_scan_data(assets.scan_bin.as_deref()).map_err(Error::ScanData)?;
                let font = sc_screenscan_font::find_font(movie, NAME_FONT)
                    .map_err(|e| Error::HudFont(e.to_string()))?;
                Some(Arc::new(Mining {
                    names: NameSet::build(&font, vocabulary),
                    throttle_font: readout_font(movie),
                }))
            }
            _ => None,
        };
        let display_info = match assets.display_info {
            Some(d) => {
                // fail here, not on the first read
                stream::matcher(&d.font).map_err(Error::OverlayFont)?;
                Some(Arc::new(d))
            }
            None => None,
        };
        Ok(Self {
            mining,
            display_info,
        })
    }

    /// A session reading `elements`.
    pub fn session(&self, elements: Elements) -> Session {
        Session::new(self.clone(), elements)
    }

    /// The SCAN RESULTS panel in one frame, looked for as `search` says.
    /// `None` without mining assets. Blocking.
    pub fn scan(
        &self,
        frame: &Frame,
        model: Option<&dyn RockModel>,
        search: Search,
    ) -> Option<(ScanReading, Phases)> {
        let m = self.mining.as_ref()?;
        Some(read_scan_timed(frame, &m.names, model, search))
    }

    /// The names the scan panel is read against.
    pub fn names(&self) -> Option<&NameSet> {
        self.mining.as_ref().map(|m| &m.names)
    }

    /// The overlay in one picture of its corner
    /// ([`displayinfo::region`](sc_screenscan_displayinfo::region)), without
    /// anything learned from earlier reads. `None` without its assets.
    pub fn read_display_info(&self, corner: &Frame) -> Option<Outcome> {
        let d = self.display_info.as_ref()?;
        let m = stream::matcher(&d.font).ok()?;
        Some(m.read(&read::luminance(corner), 0.0, &d.bodies))
    }
}
