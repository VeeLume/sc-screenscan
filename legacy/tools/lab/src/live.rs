//! Sessions: over a frame sequence (replayable, the same every run) and over
//! the game window.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use sc_screenscan::{Elements, Event, Frame, Now, Pictures, Session, Watch};

use crate::Bench;
use crate::report::Times;
use crate::scan::images;

/// A session's frame rate.
const FPS: u32 = 8;
/// Videos are scaled to the reference size.
const VIDEO: (u32, u32) = (2560, 1440);
/// A screenshot in a folder is held this many ticks.
const HOLD: u32 = 32;

fn session(cx: &Bench, elements: Elements) -> Session {
    let mut s = cx.reader.session(elements);
    s.set_model(Some(Arc::new(cx.data.rocks(cx.loadout.clone()))));
    s
}

/// One line per event worth reading; laser reads only when they change.
fn print(at: &str, events: &[Event], laser: &mut Option<(u32, Option<u8>)>) {
    for e in events {
        match e {
            Event::ScanRead { .. } => {}
            Event::Rock(r) => println!(
                "{at} rock {} {:?} t, R {:?} % I {:?}, {} rows",
                r.rock_name.as_deref().unwrap_or("?"),
                r.mass,
                r.resistance,
                r.instability,
                r.rows.len()
            ),
            Event::RockGone => println!("{at} rock gone"),
            Event::Status(s) => println!("{at} {s:?}"),
            Event::Arc(Some(a)) => println!("{at} arc traced, scale {:.3}", a.scale),
            Event::Arc(None) => println!("{at} arc lost"),
            Event::Laser(l) => {
                let now = ((l.charge * 100.0).round() as u32, l.throttle);
                if *laser != Some(now) {
                    *laser = Some(now);
                    println!("{at} charge {} % throttle {:?}", now.0, now.1);
                }
            }
            Event::DisplayInfo { log, .. } => println!(
                "{at} display info: {} {} {:?}",
                log.outcome,
                log.body.as_deref().unwrap_or("-"),
                log.cam
            ),
            other => println!("{at} {other:?}"),
        }
    }
}

/// Feed `source` through a session at [`FPS`], with time from the frame
/// number, so two runs schedule alike.
pub fn run(cx: &Bench, source: &Path, elements: Elements) -> Result<()> {
    let mut session = session(cx, elements);
    let start = Now::now();
    let mut times = Times::default();
    let mut laser = None;
    let mut tick = 0u32;
    let mut step = |frame: &dyn Fn() -> Option<Frame>, size: (u32, u32)| {
        let now = start.after(Duration::from_secs(1) / FPS * tick);
        let plan = session.plan(now, size);
        if !plan.is_empty()
            && let Some(frame) = frame()
        {
            let t = std::time::Instant::now();
            let events = session.read(&Pictures::frame(frame), now);
            times.add(
                if plan.whole { "tick with scan" } else { "tick" },
                t.elapsed().as_secs_f32() * 1000.0,
            );
            let at = format!("{:>7.2}s", f64::from(tick) / f64::from(FPS));
            print(&at, &events, &mut laser);
        }
        tick += 1;
    };
    if source.is_dir() {
        for path in images(&[source.to_path_buf()])? {
            println!("-- {}", path.display());
            let frame = Frame::open(&path)?;
            let size = (frame.width(), frame.height());
            for _ in 0..HOLD {
                step(&|| Some(frame.clone()), size);
            }
        }
    } else {
        let (w, h) = VIDEO;
        let mut ffmpeg = Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(source)
            .args([
                "-vf",
                &format!("fps={FPS},scale={w}:{h}"),
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgba",
                "-",
            ])
            .stdout(Stdio::piped())
            .spawn()
            .context("starting ffmpeg (needed for videos)")?;
        let mut pipe = ffmpeg.stdout.take().context("ffmpeg output")?;
        let mut buf = vec![0u8; (w * h * 4) as usize];
        while pipe.read_exact(&mut buf).is_ok() {
            step(&|| Frame::from_rgba(w, h, buf.clone()), VIDEO);
        }
        let status = ffmpeg.wait()?;
        anyhow::ensure!(status.success(), "ffmpeg failed: {status}");
    }
    times.print();
    Ok(())
}

/// The game window until interrupted.
pub fn live(cx: &Bench, elements: Elements, record: Option<&Path>) -> Result<()> {
    if let Some(dir) = record {
        std::fs::create_dir_all(dir)?;
        println!("keeping unconfirmed scans in {}", dir.display());
    }
    let mut watch = Watch::new(session(cx, elements));
    let start = std::time::Instant::now();
    let mut laser = None;
    let mut problem: Option<String> = None;
    let mut kept = None;
    loop {
        let events = watch.tick();
        let now = watch.problem().map(str::to_string);
        if now != problem {
            println!("{}", now.as_deref().unwrap_or("capturing"));
            problem = now;
        }
        let at = format!("{:>7.2}s", start.elapsed().as_secs_f64());
        print(&at, &events, &mut laser);
        let Some(dir) = record else { continue };
        for e in &events {
            if let Event::ScanRead {
                reading,
                accepted: false,
                ..
            } = e
                && reading.panel.is_some()
            {
                let json = serde_json::to_string(reading.as_ref())?;
                if kept.as_ref() != Some(&json) {
                    let n = Now::now().unix_ms;
                    std::fs::write(dir.join(format!("{n}.json")), &json)?;
                    if let Some(frame) = &watch.pictures().whole {
                        std::fs::write(dir.join(format!("{n}.png")), frame.to_png())?;
                    }
                    kept = Some(json);
                }
            }
        }
    }
}
