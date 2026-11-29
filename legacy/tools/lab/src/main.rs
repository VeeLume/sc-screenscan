//! The workbench for sc-screenscan.
//!
//! ```text
//! lab data                                   read the install, fill the cache
//! lab scan <png|dir>... [--truth truth.json] the scan panel on screenshots
//! lab replay <recording dir>                 a recorded run, read again
//! lab diff <a.jsonl> <b.jsonl>               two outputs: readings and times
//! lab run <video|dir> [--elements ...]       a session over a frame sequence
//! lab live [--record dir]                    a session over the game window
//! lab features <png> --out <dir>             what the readers see
//! ```
//!
//! Build it with `--release`: timings mean nothing otherwise.

mod live;
mod replay;
mod report;
mod scan;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use sc_screenscan::{Elements, Reader};
use sc_screenscan_data::{GameData, Loadout};

#[derive(Parser)]
#[command(name = "sc-screenscan-lab", about = "Test and measure sc-screenscan")]
struct Cli {
    /// Where the cooked game data is cached.
    #[arg(long, global = true)]
    cache: Option<PathBuf>,
    /// A retrained scan.bin to read with instead of the shipped one.
    #[arg(long, global = true)]
    scan_bin: Option<PathBuf>,
    /// A loadout (JSON) for the rock check: with it, beam-on values are
    /// recognised.
    #[arg(long, global = true)]
    loadout: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Read the game data and print what the readers get.
    Data,
    /// Read the scan panel on screenshots.
    Scan {
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        /// Known values to score against (Starlume's truth.json layout).
        #[arg(long)]
        truth: Option<PathBuf>,
        /// One JSON line per screenshot.
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Read a recording again: a Starlume mining recording (reads.jsonl) or
    /// an overlay session (grabs.jsonl).
    Replay {
        dir: PathBuf,
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Compare two output files line by line.
    Diff { a: PathBuf, b: PathBuf },
    /// Run a session over a video or a folder of frames, 8 a second, and
    /// print its events.
    Run {
        source: PathBuf,
        /// Any of scan, laser, display-info.
        #[arg(long, value_delimiter = ',', default_value = "scan,laser")]
        elements: Vec<Element>,
    },
    /// Run a session on the game window.
    Live {
        #[arg(long, value_delimiter = ',', default_value = "scan,laser,display-info")]
        elements: Vec<Element>,
        /// Keep every frame whose scan reading didn't confirm.
        #[arg(long)]
        record: Option<PathBuf>,
    },
    /// Write a screenshot's feature images and the panel crop.
    Features {
        image: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum Element {
    Scan,
    Laser,
    DisplayInfo,
}

fn elements(list: &[Element]) -> Elements {
    list.iter().fold(Elements::NONE, |all, e| {
        all | match e {
            Element::Scan => Elements::MINING_SCAN,
            Element::Laser => Elements::MINING_LASER,
            Element::DisplayInfo => Elements::DISPLAY_INFO,
        }
    })
}

/// The game data and a reader built from it.
pub struct Bench {
    pub data: GameData,
    pub reader: Reader,
    pub loadout: Option<Loadout>,
}

fn bench(
    cli_cache: Option<&Path>,
    scan_bin: Option<PathBuf>,
    loadout: Option<&Path>,
) -> Result<Bench> {
    let cache = cli_cache.map_or_else(sc_screenscan_data::default_cache, Path::to_path_buf);
    let data = GameData::load_primary(&cache)?;
    let mut assets = data.assets();
    assets.scan_bin = scan_bin;
    let reader = Reader::new(assets)?;
    let loadout = loadout
        .map(|p| -> Result<Loadout> {
            let bytes = std::fs::read(p).with_context(|| format!("reading {}", p.display()))?;
            Ok(serde_json::from_slice(&bytes)?)
        })
        .transpose()?;
    Ok(Bench {
        data,
        reader,
        loadout,
    })
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    if let Command::Diff { a, b } = &cli.command {
        return report::diff(a, b);
    }
    let cx = bench(cli.cache.as_deref(), cli.scan_bin, cli.loadout.as_deref())?;
    match cli.command {
        Command::Data => {
            let d = &cx.data;
            println!(
                "ores {} | bodies {} | lasers {} | modules {} | gadgets {}",
                d.vocabulary.ores.len(),
                d.bodies.len(),
                d.mining.lasers.len(),
                d.mining.modules.len(),
                d.mining.gadgets.len()
            );
            println!(
                "inert {:?} | difficulties {:?}",
                d.vocabulary.inert, d.vocabulary.difficulties
            );
            for o in &d.vocabulary.ores {
                println!("  {}  {}", o.id, o.name);
            }
            Ok(())
        }
        Command::Scan { paths, truth, out } => {
            scan::run(&cx, &paths, truth.as_deref(), out.as_deref())
        }
        Command::Replay { dir, out } => replay::run(&cx, &dir, out.as_deref()),
        Command::Run {
            source,
            elements: e,
        } => live::run(&cx, &source, elements(&e)),
        Command::Live {
            elements: e,
            record,
        } => live::live(&cx, elements(&e), record.as_deref()),
        Command::Features { image, out } => scan::features(&cx, &image, &out),
        Command::Diff { .. } => unreachable!("handled above"),
    }
}
