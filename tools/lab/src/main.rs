//! The workbench for sc-screenscan.
//!
//! ```text
//! lab outline <image> --ship DRAK_Golem [--player] [--fov 60] [--eye 0,6.61,0.30] [--out x.png]
//! lab read <dir or image> --names elements.tsv [--truth truth.json] [--out dir] [-v]
//! lab replay <recording dir> --names elements.tsv [--truth labels.json] [--dump sights.jsonl] [-v]
//! lab replay <recording dir> --names elements.tsv --sights sights.jsonl [--set tracker.settle=0.5]
//! lab robust --names elements.tsv [--shots dir --truth truth.json] [--recording dir --recording-truth labels.json] [--only a,b] [--diff a,b]
//! ```
//! `read` and `replay` take the fonts and texts from the install whose
//! `Data.p4k` is `--p4k` or `SCREENSCAN_P4K`. `--out` saves crops of the
//! screenshots only, never anything rendered from the fonts.
//!
//! Build it with `--release`: the first cook of a build parses the game data.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use image::{Rgba, RgbaImage};
use sc_screenscan::{Body, EyeFrom, Hud, OnScreen, View};

mod read;
mod replay;
mod robust;
mod session;
mod synth;

#[derive(Parser)]
#[command(
    name = "lab",
    about = "Run sc-screenscan's layers and show what they see"
)]
struct Cli {
    /// Where cooked game data is cached.
    #[arg(long, global = true)]
    cache: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Outline the HUD elements the data places, over a screenshot.
    Outline {
        image: PathBuf,
        /// The vehicle's record name.
        #[arg(long, default_value = "DRAK_Golem")]
        ship: String,
        #[command(flatten)]
        view: session::ViewArgs,
        /// A measured eye in the ship's frame, metres: x,y,z (r_DisplayInfo's
        /// Pos in the ship's zone). Without it the data's eye for --body.
        #[arg(long, value_delimiter = ',', allow_hyphen_values = true)]
        eye: Vec<f32>,
        /// The player's body, for the data's eye.
        #[arg(long, value_enum, default_value = "female")]
        body: BodyArg,
        /// The outlined image (PNG); default: next to the input.
        #[arg(long)]
        out: Option<PathBuf>,
        /// Every widget, containers and inactive ones included; default:
        /// active texts only.
        #[arg(long)]
        all: bool,
    },
    /// Read the mining scan panel on screenshots; with --truth, score it.
    Read {
        /// A screenshot, or a folder of them.
        path: PathBuf,
        #[command(flatten)]
        source: session::Source,
        /// Hand-labelled values per screenshot (`truth.json`): entries of
        /// mode `mining` and state `scanned` are scored.
        #[arg(long)]
        truth: Option<PathBuf>,
        /// Only the screenshots whose name holds this.
        #[arg(long)]
        only: Option<String>,
        /// Where the bands of misread shots are saved (screenshot crops).
        #[arg(long)]
        out: Option<PathBuf>,
        /// Every field's read with its score and margin, tab-separated.
        #[arg(long)]
        tsv: Option<PathBuf>,
        /// Every shot and every field, not only the misread ones.
        #[arg(short, long)]
        verbose: bool,
    },
    /// Run a recording's whole frames through the session pipeline, in
    /// play order: what each rock visit settled on, when, and every flip.
    Replay {
        dir: PathBuf,
        #[command(flatten)]
        source: session::Source,
        /// Stop after this many whole frames.
        #[arg(long, default_value_t = usize::MAX)]
        limit: usize,
        /// Hand labels of the recording (`visits` and `frames`): the raw
        /// reads and the settled values are scored against them.
        #[arg(long)]
        truth: Option<PathBuf>,
        /// Keep every frame's sight here (JSON lines), for --sights.
        #[arg(long)]
        dump: Option<PathBuf>,
        /// Replay sights kept by --dump instead of reading the frames.
        #[arg(long)]
        sights: Option<PathBuf>,
        /// A threshold of the pipeline, `key=value`: `tracker.settle=0.5`,
        /// `gone_after_ms=2000`.
        #[arg(long)]
        set: Vec<String>,
        /// Also print the agreement with the recorded reads (`reads.jsonl`).
        #[arg(long)]
        recorded: bool,
        /// With --sights and --truth: also start the follower afresh at
        /// every labelled frame, and count what settles wrong from there.
        #[arg(long)]
        starts: bool,
        /// A line per frame.
        #[arg(short, long)]
        verbose: bool,
    },
    /// Both scorings under a set of views a hair apart, one table: how
    /// much the reads depend on the view's exact pixels.
    Robust {
        /// The labelled screenshots (`lab read`'s folder) ...
        #[arg(long)]
        shots: Option<PathBuf>,
        /// ... and their truth.
        #[arg(long)]
        truth: Option<PathBuf>,
        /// A labelled recording (`lab replay`'s folder) ...
        #[arg(long)]
        recording: Option<PathBuf>,
        /// ... and its labels.
        #[arg(long)]
        recording_truth: Option<PathBuf>,
        #[command(flatten)]
        source: session::Source,
        /// Only these variants (by name, comma-separated).
        #[arg(long, value_delimiter = ',')]
        only: Vec<String>,
        /// Two variants: trace the screenshot fields one reads right and
        /// the other not.
        #[arg(long, value_delimiter = ',')]
        diff: Vec<String>,
        /// Stop the recording after this many whole frames.
        #[arg(long, default_value_t = usize::MAX)]
        limit: usize,
    },
    /// Draw ships' scan panels as the game would, at screen sizes and FOVs,
    /// with known values; read and score them. With --validate: the Golem's
    /// labelled frames drawn again and read beside the real ones.
    Synth {
        /// Vehicle record names, comma-separated.
        #[arg(
            long,
            value_delimiter = ',',
            default_value = "DRAK_Golem,GAMA_Hyun,MISC_Prospector,ARGO_MOLE,GRIN_ROC"
        )]
        ships: Vec<String>,
        /// Screen sizes, WxH, comma-separated.
        #[arg(
            long,
            value_delimiter = ',',
            default_value = "1920x1080,2560x1440,3440x1440,3840x2160,1280x720,1920x1200"
        )]
        sizes: Vec<String>,
        /// Vertical FOVs the player sets, degrees (the seat may render more).
        #[arg(long, value_delimiter = ',', default_value = "55,63.09,74")]
        fovs: Vec<f32>,
        /// Frames per ship, size and FOV.
        #[arg(long, default_value_t = 8)]
        frames: usize,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        /// The names a rock or a row can show.
        #[arg(long)]
        names: PathBuf,
        /// The install's Data.p4k; default: SCREENSCAN_P4K.
        #[arg(long)]
        p4k: Option<PathBuf>,
        /// A Golem recording: its frames give real backgrounds (and with
        /// --validate and --recording-truth, frames to draw again).
        #[arg(long)]
        recording: Option<PathBuf>,
        #[arg(long)]
        recording_truth: Option<PathBuf>,
        /// The labelled Golem screenshots, likewise, and their truth.
        #[arg(long)]
        shots: Option<PathBuf>,
        #[arg(long)]
        truth: Option<PathBuf>,
        /// Measure the drawn panel against the real one first.
        #[arg(long)]
        validate: bool,
        /// The FOV the reader is made for; default: the one drawn.
        #[arg(long)]
        reader_fov: Option<f32>,
        /// How frames are finished, `key=value` (`blur=0.3..0.8`, `bloom=0.4`).
        #[arg(long)]
        set: Vec<String>,
        /// Backgrounds in turn: real, dark, mid, bright.
        #[arg(long, value_delimiter = ',')]
        grounds: Vec<String>,
        /// Keep the drawn frames here (PNG), for a look.
        #[arg(long)]
        dump: Option<PathBuf>,
        #[arg(short, long)]
        verbose: bool,
    },
    /// Cook ships' HUDs (one DataCore parse for all) and print how their
    /// scan panels differ.
    Cook {
        /// Vehicle record names, comma-separated.
        #[arg(long, value_delimiter = ',', required = true)]
        ships: Vec<String>,
    },
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum BodyArg {
    Female,
    Male,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let cache = cli.cache.unwrap_or_else(default_cache);
    match cli.command {
        Command::Outline {
            image,
            ship,
            view,
            eye,
            body,
            out,
            all,
        } => {
            let eye = match (&eye[..], body) {
                ([x, y, z], _) => EyeFrom::Measured([*x, *y, *z]),
                ([], BodyArg::Female) => EyeFrom::Body(Body::Female),
                ([], BodyArg::Male) => EyeFrom::Body(Body::Male),
                _ => bail!("--eye takes x,y,z"),
            };
            outline(&cache, &image, &ship, view, eye, out, all)
        }
        Command::Read {
            path,
            source,
            truth,
            only,
            out,
            tsv,
            verbose,
        } => read::run(
            &session::Session::load(&cache, &source)?,
            &read::Args {
                path: &path,
                truth: truth.as_deref(),
                only: only.as_deref(),
                out: out.as_deref(),
                tsv: tsv.as_deref(),
                verbose,
            },
        ),
        Command::Replay {
            dir,
            source,
            limit,
            truth,
            dump,
            sights,
            set,
            recorded,
            starts,
            verbose,
        } => replay::run(
            &cache,
            &source,
            &replay::Args {
                dir: &dir,
                limit,
                verbose,
                truth: truth.as_deref(),
                dump: dump.as_deref(),
                sights: sights.as_deref(),
                set: &set,
                recorded,
                starts,
            },
        ),
        Command::Robust {
            shots,
            truth,
            recording,
            recording_truth,
            source,
            only,
            diff,
            limit,
        } => robust::run(
            &session::Session::load(&cache, &source)?,
            &robust::Args {
                shots: shots.as_deref(),
                truth: truth.as_deref(),
                recording: recording.as_deref(),
                recording_truth: recording_truth.as_deref(),
                only: &only,
                diff: &diff,
                limit,
            },
        ),
        Command::Cook { ships } => synth::layouts(&cache, &ships).map(|_| ()),
        Command::Synth {
            ships,
            sizes,
            fovs,
            frames,
            seed,
            names,
            p4k,
            recording,
            recording_truth,
            shots,
            truth,
            validate,
            reader_fov,
            set,
            grounds,
            dump,
            verbose,
        } => synth::run(
            &cache,
            &synth::Args {
                ships: &ships,
                sizes: &sizes,
                fovs: &fovs,
                frames,
                seed,
                names: &names,
                p4k: p4k.as_deref(),
                recording: recording.as_deref(),
                shots: shots.as_deref(),
                truth: truth.as_deref(),
                recording_truth: recording_truth.as_deref(),
                validate,
                reader_fov,
                set: &set,
                grounds: &grounds,
                dump: dump.as_deref(),
                verbose,
            },
        ),
    }
}

fn default_cache() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map_or_else(std::env::temp_dir, PathBuf::from)
        .join("sc-screenscan")
}

fn outline(
    cache: &Path,
    image: &Path,
    ship: &str,
    view: session::ViewArgs,
    eye: EyeFrom,
    out: Option<PathBuf>,
    all: bool,
) -> Result<()> {
    let mut img = image::open(image)
        .with_context(|| format!("reading {}", image.display()))?
        .to_rgba8();
    let hud = Hud::cook(ship, cache)?;
    let viewport = [img.width() as f32, img.height() as f32];
    let view = View {
        eye,
        ..view.view(&hud, viewport)?
    };
    println!(
        "FOV {:.2}, eye correction {:+.4} m",
        view.vertical_fov, view.eye_correction
    );
    let Some(seat) = hud.seat(None) else {
        bail!("{ship}: no pilot seat among {} seats", hud.seats.len());
    };
    let Some(at) = hud.eye(&view) else {
        bail!("{ship}: no eye for {eye:?} in {}", seat.port);
    };
    println!(
        "looking along {} from ({:.3}, {:.3}, {:.3}) [{eye:?}]",
        seat.port, at[0], at[1], at[2]
    );
    let placed: Vec<OnScreen> = hud
        .locate(&view)
        .into_iter()
        .filter(|p| {
            all || (p.element.active && matches!(p.element.kind.as_str(), "Text" | "TextField"))
        })
        .collect();
    println!(
        "{} ({}): {} cards, {} elements placed",
        hud.ship,
        hud.build,
        hud.cards.len(),
        placed.len()
    );
    for card in &hud.cards {
        println!(
            "  card {} on {}: {} elements",
            card.canvas,
            card.root,
            card.elements.len()
        );
    }
    for p in &placed {
        draw(&mut img, p);
        let e = p.element;
        // fixed texts by their key, the rest by their name and row
        let what = match (&e.key, e.repeat) {
            (Some(key), _) => key.clone(),
            (None, Some(_)) => format!("{} #{}", leaf(&e.path), p.row + 1),
            (None, None) => leaf(&e.path).to_string(),
        };
        let style = e.text.as_ref().map_or(String::new(), |t| {
            format!(
                "  {} {}",
                t.font.as_deref().unwrap_or("?"),
                t.px.map_or("?".into(), |v| format!("{:.1}px", v * p.scale[1]))
            )
        });
        let r = p.line(NOMINAL_EMS).unwrap_or(p.rect);
        println!(
            "  {:<44} {:<40} at ({:.1}, {:.1}) size {:.1}x{:.1}{style}{}",
            e.canvas,
            what,
            r.x,
            r.y,
            r.w,
            r.h,
            if e.active { "" } else { "  (inactive)" }
        );
    }
    let out = out.unwrap_or_else(|| image.with_extension("outline.png"));
    img.save(&out)
        .with_context(|| format!("writing {}", out.display()))?;
    println!("wrote {}", out.display());
    Ok(())
}

/// A colour per canvas, so each component reads apart; inactive widgets dim.
fn colour(p: &OnScreen) -> Rgba<u8> {
    let h = p
        .element
        .canvas
        .bytes()
        .fold(2166136261u32, |h, b| (h ^ b as u32).wrapping_mul(16777619));
    let c = [
        (h & 0xff) as u8 | 0x60,
        ((h >> 8) & 0xff) as u8 | 0x60,
        ((h >> 16) & 0xff) as u8 | 0x60,
    ];
    let a = if p.element.active { 255 } else { 110 };
    let text = p.element.key.is_some();
    // fixed texts in white: they are what the reader locates by
    if text {
        Rgba([255, 255, 255, a])
    } else {
        Rgba([c[0], c[1], c[2], a])
    }
}

/// The width drawn for a text whose width its content decides, em.
const NOMINAL_EMS: f32 = 6.0;

/// A path's last step.
fn leaf(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn draw(img: &mut RgbaImage, p: &OnScreen) {
    let c = colour(p);
    // a text of undecided size: one em by the nominal width
    let r = p.line(NOMINAL_EMS).unwrap_or(p.rect);
    match r.w > 0.0 || r.h > 0.0 {
        false => {
            let (cx, cy) = (r.x.round() as i64, r.y.round() as i64);
            for d in -6..=6 {
                put(img, cx + d, cy, c);
                put(img, cx, cy + d, c);
            }
        }
        true => {
            let (x0, y0) = (r.x.round() as i64, r.y.round() as i64);
            let (x1, y1) = ((r.x + r.w).round() as i64, (r.y + r.h).round() as i64);
            for x in x0..=x1 {
                put(img, x, y0, c);
                put(img, x, y1, c);
            }
            for y in y0..=y1 {
                put(img, x0, y, c);
                put(img, x1, y, c);
            }
        }
    }
}

fn put(img: &mut RgbaImage, x: i64, y: i64, c: Rgba<u8>) {
    if x < 0 || y < 0 || x >= img.width() as i64 || y >= img.height() as i64 {
        return;
    }
    let px = img.get_pixel_mut(x as u32, y as u32);
    let a = c[3] as u32;
    for k in 0..3 {
        px[k] = ((c[k] as u32 * a + px[k] as u32 * (255 - a)) / 255) as u8;
    }
}
