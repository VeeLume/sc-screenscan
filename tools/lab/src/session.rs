//! What a run of the scan reader needs, loaded once: the cooked HUD, the
//! install's fonts and texts, and the names the panel can show.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result, anyhow};
use image::RgbaImage;
use sc_screenscan::read::font::Fonts;
use sc_screenscan::read::image::Frame;
use sc_screenscan::read::register::texts_from;
use sc_screenscan::read::scan::{Names, ScanReader, keys};
use sc_screenscan::{Body, EyeFrom, Hud, View};

/// The row that is no ore, as the game's English spells it. The data
/// binds a row's name to a runtime variable, so no record of the HUD
/// names its key: it comes from the caller, here the workbench.
pub const INERT: &str = "INERT MATERIALS";

/// Where the game data and the names come from.
#[derive(clap::Args, Clone)]
pub struct Source {
    /// The vehicle's record name.
    #[arg(long, default_value = "DRAK_Golem")]
    pub ship: String,
    #[command(flatten)]
    pub view: ViewArgs,
    /// The install's Data.p4k (fonts and texts); default: SCREENSCAN_P4K.
    #[arg(long)]
    pub p4k: Option<PathBuf>,
    /// The names a rock or a row can show: a file of `id<TAB>name` lines.
    #[arg(long)]
    pub names: PathBuf,
}

pub struct Session {
    pub hud: Hud,
    fonts: Fonts,
    texts: HashMap<String, String>,
    pub names: Names,
    /// The names file's id → name (upper case, as the panel shows it).
    pub ids: BTreeMap<String, String>,
    view: ViewArgs,
}

/// The view the HUD is located with.
#[derive(clap::Args, Clone, Copy)]
pub struct ViewArgs {
    /// The install profile's view: its FOV as the pilot seat renders it,
    /// the eye moved by the ship's measured correction. Default: the 65°
    /// stand-in the scan reader is tuned to, with the data's eye.
    #[arg(long)]
    pub player: bool,
    /// The rendered vertical FOV, degrees. The registration absorbs a
    /// wrong one.
    #[arg(long)]
    pub fov: Option<f32>,
    /// Metres the data's eye is moved along the view (negative: back).
    #[arg(long, allow_hyphen_values = true)]
    pub eye_correction: Option<f32>,
}

/// The FOV the scan reader's thresholds were fitted at (the Golem, 1440p):
/// a stand-in for the profile's 63.09° and the eye's measured correction,
/// which size the HUD the same but read worse until the reader is retuned
/// (`sc_screenscan::EYE_CORRECTIONS`).
pub const STAND_IN_FOV: f32 = 65.0;

impl ViewArgs {
    /// The pilot seat's view of a female body on a `viewport` px screen.
    pub fn view(&self, hud: &Hud, viewport: [f32; 2]) -> Result<View> {
        let mut view = if self.player {
            hud.player_view(Body::Female, viewport)?
        } else {
            View {
                eye: EyeFrom::Body(Body::Female),
                seat: None,
                vertical_fov: STAND_IN_FOV,
                viewport,
                eye_correction: 0.0,
            }
        };
        if let Some(f) = self.fov {
            view.vertical_fov = f;
        }
        if let Some(c) = self.eye_correction {
            view.eye_correction = c;
        }
        Ok(view)
    }
}

impl Session {
    pub fn load(cache: &Path, src: &Source) -> Result<Self> {
        let p4k = src
            .p4k
            .clone()
            .or_else(|| std::env::var_os("SCREENSCAN_P4K").map(PathBuf::from))
            .ok_or_else(|| anyhow!("--p4k or SCREENSCAN_P4K: the install's Data.p4k"))?;
        let ids: BTreeMap<String, String> = std::fs::read_to_string(&src.names)
            .with_context(|| format!("reading {}", src.names.display()))?
            .lines()
            .filter_map(|l| l.split_once('\t'))
            .map(|(id, n)| (id.trim().to_string(), n.trim().to_uppercase()))
            .filter(|(_, n)| !n.is_empty())
            .collect();
        let mut list: Vec<String> = ids.values().cloned().collect();
        list.sort();
        list.dedup();
        let hud = Hud::cook(&src.ship, cache)?;
        let t = Instant::now();
        let fonts = Fonts::load_from(&p4k)?;
        let texts = texts_from(&p4k, keys(&hud))?;
        eprintln!(
            "{} ({}): fonts and {} texts in {:.0} ms, {} names",
            hud.ship,
            hud.build,
            texts.len(),
            t.elapsed().as_secs_f32() * 1e3,
            list.len()
        );
        Ok(Self {
            hud,
            fonts,
            texts,
            names: Names {
                rocks: list.clone(),
                rows: list,
                inert: Some(INERT.to_string()),
            },
            ids,
            view: src.view,
        })
    }

    /// The reader for frames of this size.
    pub fn reader(&self, width: u32, height: u32) -> Result<ScanReader<'_>> {
        let view = self.view.view(&self.hud, [width as f32, height as f32])?;
        let t = Instant::now();
        let reader = ScanReader::new(&self.hud, &view, &self.fonts, &self.texts, &self.names)?;
        eprintln!(
            "reader for {width}x{height} prepared in {:.0} ms (FOV {:.2}, eye correction {:+.3} m)",
            t.elapsed().as_secs_f32() * 1e3,
            view.vertical_fov,
            view.eye_correction
        );
        Ok(reader)
    }
}

/// The readers of a run, one per frame size met.
pub struct Readers<'s> {
    session: &'s Session,
    by_size: HashMap<(u32, u32), ScanReader<'s>>,
}

impl<'s> Readers<'s> {
    pub fn new(session: &'s Session) -> Self {
        Self {
            session,
            by_size: HashMap::new(),
        }
    }

    pub fn of(&mut self, img: &RgbaImage) -> Result<&ScanReader<'s>> {
        let size = (img.width(), img.height());
        if !self.by_size.contains_key(&size) {
            let reader = self.session.reader(size.0, size.1)?;
            self.by_size.insert(size, reader);
        }
        Ok(&self.by_size[&size])
    }
}

pub fn frame(img: &RgbaImage) -> Result<Frame<'_>> {
    Frame::rgba(img.as_raw(), img.width() as usize, img.height() as usize)
        .ok_or_else(|| anyhow!("bad frame"))
}

/// Median, 95th percentile and count of a list of ms.
pub fn times(v: &mut [f32]) -> String {
    v.sort_by(f32::total_cmp);
    match v.len() {
        0 => "-".into(),
        n => format!(
            "median {:.1} ms, p95 {:.1} ms, max {:.1} ms (n {n})",
            v[n / 2],
            v[n * 95 / 100],
            v[n - 1]
        ),
    }
}
