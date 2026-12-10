//! Outline and label the HUD elements `locate` places, on screenshots or
//! on the live game window.
//!
//! ```text
//! cargo run --release --example annotate -- shot <image>... --ship DRAK_Golem --fov 60
//! cargo run --release --example annotate -- live --ship DRAK_Golem --fov 60
//! ```
//!
//! Boxes: white for fixed texts (what a reader finds its way by), yellow
//! for texts the game fills in (what it reads), a colour per component for
//! the rest (`--all`). Each label is the widget's name in its canvas and,
//! for a text, its font size on screen; a list's later rows carry their
//! number. A text whose width its content decides is drawn 6 em wide.
//! `--list` prints each element's rect and how its text sits in it, to
//! measure a shot against.
//!
//! `live` shows the annotated game in a window (put it on another screen):
//! `S` saves the frame as a PNG, `Esc` quits. The first cook of a build
//! parses the game data: a minute or two, then cached.

mod capture;
mod overlay;

use std::path::{Path, PathBuf};
use std::time::Instant;

use ab_glyph::FontVec;
use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand};
use image::RgbaImage;
use minifb::{Key, KeyRepeat, ScaleMode, Window, WindowOptions};
use sc_screenscan::{Body, EyeFrom, Hud, OnScreen, View};

use overlay::Overlay;

#[derive(Parser)]
#[command(
    name = "annotate",
    about = "Outline and label the HUD elements sc-screenscan locates"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Annotate screenshots, each written next to it as `<name>.annotated.png`.
    Shot {
        #[arg(required = true)]
        images: Vec<PathBuf>,
        /// Write the annotated images here instead.
        #[arg(long)]
        out_dir: Option<PathBuf>,
        #[command(flatten)]
        view: ViewArgs,
    },
    /// Annotate the running game's window, live.
    Live {
        /// Where `S` saves frames; default: the current directory.
        #[arg(long)]
        out_dir: Option<PathBuf>,
        #[command(flatten)]
        view: ViewArgs,
    },
}

#[derive(Args)]
struct ViewArgs {
    /// The vehicle's record name.
    #[arg(long, default_value = "DRAK_Golem")]
    ship: String,
    /// The rendered vertical FOV, degrees; default: the install
    /// profile's, as the pilot seat renders it.
    #[arg(long)]
    fov: Option<f32>,
    /// Metres the data's eye is moved along the view (negative: back);
    /// default: the ship's measured correction
    /// (`sc_screenscan::EYE_CORRECTIONS`).
    #[arg(long, allow_hyphen_values = true)]
    eye_correction: Option<f32>,
    /// The player's body, for the data's eye.
    #[arg(long, value_enum, default_value = "female")]
    body: BodyArg,
    /// A measured eye instead, ship frame, metres: x,y,z (r_DisplayInfo's
    /// Pos in the ship's zone).
    #[arg(long, value_delimiter = ',', allow_hyphen_values = true)]
    eye: Vec<f32>,
    /// Every widget, containers and inactive ones included, labelled with
    /// its kind; default: active texts.
    #[arg(long)]
    all: bool,
    /// Print every annotated element: where it is placed and how its text
    /// sits in that, tab-separated.
    #[arg(long)]
    list: bool,
    /// The labels' font (a TrueType file).
    #[arg(long, default_value = r"C:\Windows\Fonts\consola.ttf")]
    font: PathBuf,
    /// Where cooked game data is cached.
    #[arg(long)]
    cache: Option<PathBuf>,
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum BodyArg {
    Female,
    Male,
}

/// What a run annotates with: the cooked HUD, the view, the font.
struct Setup {
    hud: Hud,
    eye: EyeFrom,
    fov: f32,
    eye_correction: f32,
    all: bool,
    list: bool,
    font: FontVec,
}

impl Setup {
    fn new(args: &ViewArgs) -> Result<Self> {
        let eye = match (&args.eye[..], args.body) {
            ([x, y, z], _) => EyeFrom::Measured([*x, *y, *z]),
            ([], BodyArg::Female) => EyeFrom::Body(Body::Female),
            ([], BodyArg::Male) => EyeFrom::Body(Body::Male),
            _ => bail!("--eye takes x,y,z"),
        };
        let bytes = std::fs::read(&args.font)
            .with_context(|| format!("reading the font {}", args.font.display()))?;
        let font = FontVec::try_from_vec(bytes).context("not a TrueType font")?;
        let cache = args.cache.clone().unwrap_or_else(default_cache);
        let started = Instant::now();
        let hud = Hud::cook(&args.ship, &cache)?;
        println!(
            "{} ({}): {} cards, {} seats, ready in {:.1?}",
            hud.ship,
            hud.build,
            hud.cards.len(),
            hud.seats.len(),
            started.elapsed()
        );
        let fov = match args.fov {
            Some(f) => f,
            None => hud.player_fov(None)?,
        };
        Ok(Self {
            hud,
            eye,
            fov,
            eye_correction: args
                .eye_correction
                .unwrap_or_else(|| sc_screenscan::eye_correction(&args.ship)),
            all: args.all,
            list: args.list,
            font,
        })
    }

    /// The annotation for a `w`×`h` screen.
    fn overlay(&self, w: u32, h: u32) -> Result<Overlay> {
        let view = View {
            eye: self.eye,
            seat: None,
            vertical_fov: self.fov,
            viewport: [w as f32, h as f32],
            eye_correction: self.eye_correction,
        };
        let Some(at) = self.hud.eye(&view) else {
            bail!(
                "{}: no pilot seat with an eye for {:?}",
                self.hud.ship,
                self.eye
            );
        };
        let placed: Vec<OnScreen> = self
            .hud
            .locate(&view)
            .into_iter()
            .filter(|p| {
                self.all
                    || (p.element.active && matches!(p.element.kind.as_str(), "Text" | "TextField"))
            })
            .collect();
        println!(
            "{w}x{h} at FOV {}: eye ({:.3}, {:.3}, {:.3}), {} elements",
            self.fov,
            at[0],
            at[1],
            at[2],
            placed.len()
        );
        if self.list {
            list(&placed);
        }
        Ok(Overlay::draw(&placed, w, h, &self.font, self.all))
    }
}

/// One line per element: its screen rect, its font size on screen, how
/// its text sits in the rect and which axes grow with the text.
fn list(placed: &[OnScreen]) {
    println!("canvas	path	row	x	y	w	h	px	h_align	v_align	auto	key");
    for p in placed {
        let (e, r) = (p.element, p.rect);
        let text = e.text.as_ref().map_or(String::from("			"), |t| {
            format!(
                "{}	{:?}	{:?}	{}{}",
                t.px.map_or(String::new(), |v| format!("{:.2}", v * p.scale[1])),
                t.h_align,
                t.v_align,
                if t.auto_size[0] { "x" } else { "-" },
                if t.auto_size[1] { "y" } else { "-" },
            )
        });
        println!(
            "{}	{}	{}	{:.2}	{:.2}	{:.2}	{:.2}	{text}	{}",
            e.canvas,
            e.path,
            p.row,
            r.x,
            r.y,
            r.w,
            r.h,
            e.key.as_deref().unwrap_or_default()
        );
    }
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Command::Shot {
            images,
            out_dir,
            view,
        } => shot(&Setup::new(&view)?, &images, out_dir.as_deref()),
        Command::Live { out_dir, view } => live(
            &Setup::new(&view)?,
            &out_dir.unwrap_or_else(|| PathBuf::from(".")),
        ),
    }
}

fn default_cache() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map_or_else(std::env::temp_dir, PathBuf::from)
        .join("sc-screenscan")
}

fn shot(setup: &Setup, images: &[PathBuf], out_dir: Option<&Path>) -> Result<()> {
    let mut overlay: Option<Overlay> = None;
    for path in images {
        let mut img = image::open(path)
            .with_context(|| format!("reading {}", path.display()))?
            .to_rgba8();
        let size = img.dimensions();
        if overlay.as_ref().is_none_or(|o| o.size != size) {
            overlay = Some(setup.overlay(size.0, size.1)?);
        }
        overlay.as_ref().expect("drawn above").apply(&mut img);
        let name = format!(
            "{}.annotated.png",
            path.file_stem().unwrap_or_default().to_string_lossy()
        );
        let out = match out_dir {
            Some(dir) => dir.join(name),
            None => path.with_file_name(name),
        };
        img.save(&out)
            .with_context(|| format!("writing {}", out.display()))?;
        println!("wrote {}", out.display());
    }
    Ok(())
}

fn live(setup: &Setup, out_dir: &Path) -> Result<()> {
    let mut session = capture::Session::open()?;
    let first = session.frame()?;
    let (w, h) = first.dimensions();
    let mut window = Window::new(
        "sc-screenscan annotate (S: save, Esc: quit)",
        (w / 2) as usize,
        (h / 2) as usize,
        WindowOptions {
            resize: true,
            scale_mode: ScaleMode::AspectRatioStretch,
            ..WindowOptions::default()
        },
    )?;
    let mut overlay: Option<Overlay> = None;
    let mut buffer: Vec<u32> = Vec::new();
    let mut frame = first;
    let (mut frames, mut since) = (0u32, Instant::now());
    while window.is_open() && !window.is_key_down(Key::Escape) {
        let size = frame.dimensions();
        if overlay.as_ref().is_none_or(|o| o.size != size) {
            overlay = Some(setup.overlay(size.0, size.1)?);
        }
        overlay.as_ref().expect("drawn above").apply(&mut frame);
        if window.is_key_pressed(Key::S, KeyRepeat::No) {
            save(&frame, out_dir)?;
        }
        buffer.clear();
        buffer.extend(
            frame
                .pixels()
                .map(|p| (p[0] as u32) << 16 | (p[1] as u32) << 8 | p[2] as u32),
        );
        window.update_with_buffer(&buffer, size.0 as usize, size.1 as usize)?;
        frames += 1;
        if since.elapsed().as_secs_f32() >= 1.0 {
            window.set_title(&format!(
                "sc-screenscan annotate: {} {} fps (S: save, Esc: quit)",
                setup.hud.ship,
                (frames as f32 / since.elapsed().as_secs_f32()).round()
            ));
            (frames, since) = (0, Instant::now());
        }
        frame = session.frame()?;
    }
    Ok(())
}

fn save(frame: &RgbaImage, dir: &Path) -> Result<()> {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let out = dir.join(format!("annotate-{stamp}.png"));
    frame
        .save(&out)
        .with_context(|| format!("writing {}", out.display()))?;
    println!("saved {}", out.display());
    Ok(())
}
