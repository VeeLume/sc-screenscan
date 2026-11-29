//! Recorded runs read again, and compared with what was read then.

use std::io::BufRead;
use std::path::Path;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use sc_screenscan::displayinfo::{GrabLog, Reader as DisplayInfo};
use sc_screenscan::mining_hud::{
    Arc, Search, THROTTLE_REF_PX, ThrottleReader, read_scan_timed, readout_font,
};
use sc_screenscan::{Frame, PanelSpot};
use sc_screenscan_data::Loadout;
use serde_json::{Value, json};

use crate::Bench;
use crate::report::{Out, Times, differing, same};

pub fn run(cx: &Bench, dir: &Path, out: Option<&Path>) -> Result<()> {
    if dir.join("reads.jsonl").is_file() {
        return mining(cx, dir, out);
    }
    for d in [dir.to_path_buf(), dir.join("screens")] {
        if d.join("grabs.jsonl").is_file() {
            return display_info(cx, &d, out);
        }
    }
    bail!("{}: neither reads.jsonl nor grabs.jsonl", dir.display())
}

fn lines(path: &Path) -> Result<impl Iterator<Item = Value>> {
    let file = std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    Ok(std::io::BufReader::new(file)
        .lines()
        .map_while(std::result::Result::ok)
        .filter_map(|l| serde_json::from_str(&l).ok()))
}

/// A Starlume mining recording: every scan frame read again with the same
/// search and loadout, every arc region against the arc traced on the scan
/// frame before it. Single-frame reads, not the session: the recording holds
/// what that run asked for.
fn mining(cx: &Bench, dir: &Path, out: Option<&Path>) -> Result<()> {
    let names = cx.reader.names().context("no mining assets")?;
    let throttle_font = readout_font(&cx.data.hud_fonts);
    let mut out = Out::new(out)?;
    let mut times = Times::default();
    let (mut scans, mut scans_same, mut arcs, mut arcs_same) = (0, 0, 0, 0);
    let mut fields = std::collections::BTreeMap::<String, u32>::new();
    // The arcs traced so far, newest last, each with its throttle reader.
    let mut traced: Vec<(Arc, Option<ThrottleReader>)> = Vec::new();

    for rec in lines(&dir.join("reads.jsonl"))? {
        let Some(file) = rec["frame"].as_str() else {
            continue;
        };
        match rec["kind"].as_str() {
            Some("scan") => {
                let search = match rec["search"].as_str() {
                    Some("near") => {
                        match serde_json::from_value::<PanelSpot>(rec["hint"].clone()) {
                            Ok(h) => Search::Near(h),
                            Err(_) => continue,
                        }
                    }
                    Some("upright") => Search::Upright,
                    _ => Search::Full,
                };
                let loadout: Option<Loadout> = serde_json::from_value(rec["loadout"].clone())
                    .ok()
                    .or_else(|| cx.loadout.clone());
                let model = cx.data.rocks(loadout);
                let frame = Frame::open(&dir.join(file))?;
                let (reading, ph) = read_scan_timed(&frame, names, Some(&model), search);
                times.add("scan total", ph.total_ms);
                times.add("scan features", ph.features_ms);
                times.add("scan vote", ph.vote_ms);
                times.add("scan refine", ph.refine_ms);
                times.add("scan tilt/crop", ph.tilt_ms);
                times.add("scan digits", ph.digits_ms);
                times.add("scan names", ph.names_ms);
                let now = serde_json::to_value(&reading)?;
                scans += 1;
                if same(&now, &rec["reading"]) {
                    scans_same += 1;
                } else {
                    for f in differing(&rec["reading"], &now) {
                        *fields.entry(f).or_default() += 1;
                    }
                }
                // the arc, as a session traces it: on an upright panel
                if let Some(spot) = reading.panel.filter(|s| s.angle == 0.0) {
                    let t = Instant::now();
                    let arc = Arc::locate(&frame, &spot);
                    times.add("arc trace", t.elapsed().as_secs_f32() * 1000.0);
                    if let Some(a) = arc {
                        let reader = throttle_font
                            .as_ref()
                            .and_then(|f| ThrottleReader::new(f, THROTTLE_REF_PX * a.scale()));
                        traced.push((a, reader));
                    }
                }
                out.line(file, now, json!({ "scan total": ph.total_ms }))?;
            }
            Some("arc") => {
                let r: Vec<i32> = rec["region"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v.as_i64())
                    .map(|v| v as i32)
                    .collect();
                if r.len() < 4 {
                    continue;
                }
                let at = |a: &Arc| {
                    let b = a.bounds();
                    [b.x as i32, b.y as i32, b.w as i32, b.h as i32] == r[..4]
                };
                let Some((a, throttle)) =
                    traced.iter().rev().find(|(a, _)| at(a)).or(traced.last())
                else {
                    continue;
                };
                let local = a.translated(-r[0], -r[1]);
                let frame = Frame::open(&dir.join(file))?;
                let t = Instant::now();
                let c = local.charge(&frame);
                let th = throttle
                    .as_ref()
                    .and_then(|tr| tr.read(&frame, local.readout(c.shift)));
                let ms = t.elapsed().as_secs_f32() * 1000.0;
                times.add("arc read", ms);
                let value = th.map(|t| t.value);
                arcs += 1;
                arcs_same += u32::from(
                    (c.share - rec["charge"].as_f64().unwrap_or(-1.0) as f32).abs() < 1e-4
                        && value.map(u64::from) == rec["throttle_raw"]["value"].as_u64(),
                );
                out.line(
                    file,
                    json!({ "charge": c.share, "throttle": value }),
                    json!({ "arc read": ms }),
                )?;
            }
            _ => {}
        }
    }
    times.print();
    println!("scan reads as recorded: {scans_same} of {scans}");
    for (f, n) in fields {
        println!("  differs in {f}: {n}");
    }
    println!("arc reads as recorded: {arcs_same} of {arcs}");
    Ok(())
}

/// An overlay session: every grab through one reader, which learns as the
/// live run did.
fn display_info(cx: &Bench, dir: &Path, out: Option<&Path>) -> Result<()> {
    let mut reader = DisplayInfo::new(&cx.data.overlay_font).map_err(anyhow::Error::msg)?;
    let mut out = Out::new(out)?;
    let mut times = Times::default();
    let (mut n, mut as_recorded, mut accepted) = (0, 0, 0);
    for rec in lines(&dir.join("grabs.jsonl"))? {
        let Ok(then) = serde_json::from_value::<GrabLog>(rec) else {
            continue;
        };
        let file = format!("grab-{:05}.png", then.n);
        let Ok(frame) = Frame::open(&dir.join(&file)) else {
            continue;
        };
        let t = Instant::now();
        let (now, _) = reader.read(&frame, &cx.data.bodies, then.n, t, then.unix_ms);
        let ms = t.elapsed().as_secs_f32() * 1000.0;
        times.add("read", ms);
        n += 1;
        accepted += u32::from(now.outcome == "accepted");
        as_recorded +=
            u32::from(now.outcome == then.outcome && now.cam == then.cam && now.body == then.body);
        out.line(&file, serde_json::to_value(&now)?, json!({ "read": ms }))?;
    }
    times.print();
    println!("accepted: {accepted} of {n}");
    println!("same outcome, position and body as recorded: {as_recorded} of {n}");
    Ok(())
}
