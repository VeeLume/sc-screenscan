//! The workbench for sc-screenscan.
//!
//! ```text
//! lab outline <image> --ship DRAK_Golem --fov 60 --eye 0,6.61,0.30 [--out x.png]
//! ```
//!
//! Build it with `--release`: the first cook of a build parses the game data.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use image::{Rgba, RgbaImage};
use sc_screenscan::{Body, EyeFrom, Hud, OnScreen, Place, View};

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
        /// The rendered vertical FOV, degrees.
        #[arg(long)]
        fov: f32,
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
            fov,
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
            outline(&cache, &image, &ship, fov, eye, out, all)
        }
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
    fov: f32,
    eye: EyeFrom,
    out: Option<PathBuf>,
    all: bool,
) -> Result<()> {
    let mut img = image::open(image)
        .with_context(|| format!("reading {}", image.display()))?
        .to_rgba8();
    let hud = Hud::cook(ship, cache)?;
    let view = View {
        eye,
        seat: None,
        vertical_fov: fov,
        viewport: [img.width() as f32, img.height() as f32],
    };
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
        if let Some(key) = &p.element.key {
            let r = p.rect;
            println!(
                "  {:<44} {:<40} centre ({:.1}, {:.1}) size {:.1}x{:.1}{}",
                p.element.canvas,
                key,
                r.x + r.w / 2.0,
                r.y + r.h / 2.0,
                r.w,
                r.h,
                if p.element.active { "" } else { "  (inactive)" }
            );
        }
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

fn draw(img: &mut RgbaImage, p: &OnScreen) {
    let c = colour(p);
    let r = p.rect;
    match p.element.place {
        Place::Point(_) => {
            let (cx, cy) = (r.x.round() as i64, r.y.round() as i64);
            for d in -6..=6 {
                put(img, cx + d, cy, c);
                put(img, cx, cy + d, c);
            }
        }
        Place::Rect(_) => {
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
