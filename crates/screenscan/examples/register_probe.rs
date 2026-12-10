//! Measures `read::register` on the labelled mining screenshots and on a
//! Starlume frame recording.
//!
//! ```text
//! cargo run --release -p sc-screenscan --example register_probe -- shots \
//!   [--only 06-05-23] [--out <scratch dir>] [--dump fits.jsonl]
//! cargo run --release -p sc-screenscan --example register_probe -- rec \
//!   --rec <recording dir> [--limit 200] [--out <scratch dir>]
//! ```
//! Both locate the HUD with the 65° stand-in and the data's eye, or with
//! `--player` the install profile's FOV and the ship's measured eye
//! correction; `--fov <degrees>` and `--eye-correction <metres>` override
//! either. The median registered scale says how well that view sizes the
//! HUD (`sc_screenscan::EYE_CORRECTIONS`).
//! `shots`: every screenshot is registered from scratch (the wide search);
//! where `truth.json` has a `mass_label_box` the registered `MASS:` label
//! is compared with it. `rec`: the recording's whole frames in play order,
//! each tracked from the one before, searched wide when the track is lost.
//!
//! `--out` saves the frames with the registered labels marked (green:
//! agreeing, red: not), the scan panel's elements (blue) and the
//! hand-labelled boxes (yellow): screenshot pixels and lines only, nothing
//! rendered from the game's fonts.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Instant;

use anyhow::{Context, Result, anyhow};
use image::{Rgba, RgbaImage};
use sc_screenscan::read::font::Fonts;
use sc_screenscan::read::image::{Frame, Pose};
use sc_screenscan::read::register::{Labels, Model, Registration, register_as, texts_from};
use sc_screenscan::{Body, EyeFrom, Hud, Located, Mining, View};

struct Args {
    mode: String,
    p4k: PathBuf,
    shots: PathBuf,
    rec: Option<PathBuf>,
    cache: PathBuf,
    ship: String,
    player: bool,
    fov: Option<f32>,
    eye_correction: Option<f32>,
    only: Option<String>,
    out: Option<PathBuf>,
    dump: Option<PathBuf>,
    limit: usize,
    model: Model,
    cold: bool,
}

fn args() -> Result<Args> {
    let env = |k: &str, d: &str| PathBuf::from(std::env::var(k).unwrap_or_else(|_| d.into()));
    let mut it = std::env::args().skip(1);
    let mut a = Args {
        mode: it.next().ok_or_else(|| anyhow!("shots or rec"))?,
        p4k: env("SCREENSCAN_P4K", r"C:\Games\StarCitizen\LIVE\Data.p4k"),
        shots: env("SCREENSCAN_SHOTS", r"D:\Recordings\Gaming"),
        rec: None,
        cache: std::env::var_os("LOCALAPPDATA")
            .map_or_else(std::env::temp_dir, PathBuf::from)
            .join("sc-screenscan"),
        ship: "DRAK_Golem".into(),
        player: false,
        fov: None,
        eye_correction: None,
        only: None,
        out: None,
        dump: None,
        limit: usize::MAX,
        model: Model::Homography,
        cold: false,
    };
    while let Some(flag) = it.next() {
        let mut value = || it.next().ok_or_else(|| anyhow!("{flag} needs a value"));
        match flag.as_str() {
            "--p4k" => a.p4k = value()?.into(),
            "--shots" => a.shots = value()?.into(),
            "--rec" => a.rec = Some(value()?.into()),
            "--cache" => a.cache = value()?.into(),
            "--ship" => a.ship = value()?,
            "--fov" => a.fov = Some(value()?.parse()?),
            "--eye-correction" => a.eye_correction = Some(value()?.parse()?),
            "--only" => a.only = Some(value()?),
            "--out" => a.out = Some(value()?.into()),
            "--dump" => a.dump = Some(value()?.into()),
            "--limit" => a.limit = value()?.parse()?,
            "--cold" => a.cold = true,
            "--player" => a.player = true,
            "--model" => {
                a.model = match value()?.as_str() {
                    "sim" => Model::Similarity,
                    "aff" => Model::Affine,
                    "hom" => Model::Homography,
                    o => return Err(anyhow!("--model {o}: sim, aff or hom")),
                }
            }
            other => return Err(anyhow!("unknown argument {other}")),
        }
    }
    Ok(a)
}

/// What a frame size is registered with.
struct Kit<'h> {
    located: Located<'h>,
    labels: Labels,
}

struct Probe<'h> {
    hud: &'h Hud,
    fonts: Fonts,
    texts: HashMap<String, String>,
    /// The view at 1x1 px: the FOV and eye every size shares.
    view: View,
    kits: HashMap<(u32, u32), Kit<'h>>,
}

impl<'h> Probe<'h> {
    fn kit(&mut self, w: u32, h: u32) -> &Kit<'h> {
        let (hud, view) = (self.hud, &self.view);
        let (fonts, texts) = (&self.fonts, &self.texts);
        self.kits.entry((w, h)).or_insert_with(|| {
            let located = hud.locate(&View {
                viewport: [w as f32, h as f32],
                ..view.clone()
            });
            let labels = Labels::prepare(&located, fonts, texts);
            Kit { located, labels }
        })
    }
}

fn line(img: &mut RgbaImage, a: [f32; 2], b: [f32; 2], c: [u8; 3]) {
    let n = (a[0] - b[0]).abs().max((a[1] - b[1]).abs()).ceil().max(1.0) as usize;
    for i in 0..=n {
        let t = i as f32 / n as f32;
        let (x, y) = (a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t);
        if x >= 0.0 && y >= 0.0 && (x as u32) < img.width() && (y as u32) < img.height() {
            img.put_pixel(x as u32, y as u32, Rgba([c[0], c[1], c[2], 255]));
        }
    }
}

fn quad(img: &mut RgbaImage, pose: &Pose, rect: [f32; 4], c: [u8; 3]) {
    let [x, y, w, h] = rect;
    let p = [(x, y), (x + w, y), (x + w, y + h), (x, y + h)].map(|(u, v)| {
        let (a, b) = pose.to_screen(u, v);
        [a, b]
    });
    for i in 0..4 {
        line(img, p[i], p[(i + 1) % 4], c);
    }
}

/// The frame with the registration drawn on it.
fn overlay(img: &RgbaImage, kit: &Kit, reg: &Registration, truth: &[[f32; 4]]) -> RgbaImage {
    let mut out = img.clone();
    // every scan panel element, through `place`
    for on in kit.located.iter() {
        if on.element.canvas != "HUD_Base_MiningScanResultsComponent" || !on.element.active {
            continue;
        }
        let rect = on.line(4.0).unwrap_or(on.rect);
        // the pose's grid starts at the element's own rect
        let (dx, dy) = (rect.x - on.rect.x, rect.y - on.rect.y);
        if rect.w > 1.0 && rect.h > 1.0 && rect.h < 80.0 {
            quad(
                &mut out,
                &reg.place(on),
                [dx, dy, rect.w, rect.h],
                [60, 140, 255],
            );
        }
    }
    for f in &reg.fits {
        let (s, a) = reg.local(f.nominal);
        let pose = Pose {
            x: f.found[0],
            y: f.found[1],
            scale: s,
            angle: a,
        };
        let c = if f.inlier { [0, 255, 0] } else { [255, 0, 0] };
        if f.inlier || f.score() >= 0.45 {
            quad(&mut out, &pose, [-12.0, -8.0, 24.0, 16.0], c);
        }
    }
    for b in truth {
        let p = Pose::at(0.0, 0.0);
        quad(
            &mut out,
            &p,
            [b[0], b[1], b[2] - b[0], b[3] - b[1]],
            [255, 255, 0],
        );
    }
    out
}

fn boxes(v: &serde_json::Value, k: &str) -> Option<[f32; 4]> {
    let b: Vec<f32> = v[k]
        .as_array()?
        .iter()
        .filter_map(|n| n.as_f64().map(|n| n as f32))
        .collect();
    (b.len() == 4).then(|| [b[0], b[1], b[2], b[3]])
}

/// One line of the fits dump.
fn dump_line(key: &str, labels: &Labels, reg: &Registration) -> String {
    let fits: Vec<String> = reg
        .fits
        .iter()
        .map(|f| {
            format!(
                "{{\"key\":\"{}\",\"n\":[{:.2},{:.2}],\"f\":[{:.2},{:.2}],\"ink\":{:.3},\"shadow\":{:.3},\"res\":{:.2},\"in\":{}}}",
                labels.key(f.label),
                f.nominal[0],
                f.nominal[1],
                f.found[0],
                f.found[1],
                f.ink,
                f.shadow,
                f.residual,
                f.inlier
            )
        })
        .collect();
    format!("{{\"frame\":\"{key}\",\"fits\":[{}]}}", fits.join(","))
}

fn summary(reg: &Registration, at: [f32; 2]) -> String {
    let (s, a) = reg.local(at);
    let p = reg.point(at);
    format!(
        "{:?} in {:>2} conf {:>5.2} rms {:.2} scale {:.3} tilt {:+.1} shift ({:+.0}, {:+.0})",
        reg.model,
        reg.inliers(),
        reg.confidence,
        reg.rms(),
        s,
        a,
        p[0] - at[0],
        p[1] - at[1]
    )
}

fn shots(a: &Args, probe: &mut Probe) -> Result<()> {
    let truth: serde_json::Value = serde_json::from_slice(
        &std::fs::read(a.shots.join("starlume-ocr").join("truth.json")).context("truth.json")?,
    )?;
    let mut dump = String::new();
    let (mut wide_ms, mut n) = (0.0f32, 0u32);
    let mut errs: Vec<(String, [f32; 2])> = Vec::new();
    let mut panels: Vec<(String, [f32; 2])> = Vec::new();
    // the registered scale at the MASS: label: 1 where the view is right
    let mut scales: Vec<f32> = Vec::new();
    for (key, v) in truth
        .as_object()
        .ok_or_else(|| anyhow!("truth.json: not an object"))?
    {
        if a.only.as_ref().is_some_and(|o| !key.contains(o.as_str())) {
            continue;
        }
        let shot = std::fs::read_dir(&a.shots)?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .find(|p| {
                p.extension().is_some_and(|e| e == "png")
                    && p.file_name()
                        .is_some_and(|n| n.to_string_lossy().contains(key.as_str()))
            })
            .ok_or_else(|| anyhow!("{key}: no screenshot"))?;
        let img = image::open(&shot)?.to_rgba8();
        let kit = probe.kit(img.width(), img.height());
        let frame = Frame::rgba(img.as_raw(), img.width() as usize, img.height() as usize)
            .ok_or_else(|| anyhow!("{key}: bad frame"))?;
        let t = Instant::now();
        let reg = register_as(&frame, &kit.labels, None, a.model);
        let ms = t.elapsed().as_secs_f32() * 1e3;
        wide_ms += ms;
        n += 1;
        let what = format!(
            "{} {} {}",
            v["mode"].as_str().unwrap_or("-"),
            v["state"].as_str().unwrap_or("-"),
            v["conditions"]
                .as_array()
                .map(|c| c
                    .iter()
                    .filter_map(|s| s.as_str())
                    .collect::<Vec<_>>()
                    .join(", "))
                .unwrap_or_default()
        );
        let mass = kit.located.find(Mining::MassLabel);
        let Some(reg) = reg else {
            println!("{key}  NOT FOUND  {ms:.0} ms  [{what}]");
            continue;
        };
        let at = mass.map_or([0.0; 2], |m| [m.rect.x, m.rect.y]);
        let mut line = format!("{key}  {}  {ms:.0} ms", summary(&reg, at));
        scales.push(reg.local(at).0);
        let mut drawn = Vec::new();
        if let Some(b) = boxes(v, "mass_label_box") {
            drawn.push(b);
            // the MASS: label's rendering against its hand-drawn box
            let fit = reg
                .fits
                .iter()
                .find(|f| kit.labels.key(f.label) == "@hud_mining_scanning_depositmass");
            if let (Some(on), Some(f)) = (mass, fit) {
                let pose = reg.place(on);
                let (px, py) = pose.to_screen(f.nominal[0] - on.rect.x, f.nominal[1] - on.rect.y);
                let (cx, cy) = ((b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0);
                line += &format!("  MASS: ({:+.1}, {:+.1}) from its box", px - cx, py - cy);
                errs.push((key.clone(), [px - cx, py - cy]));
            }
        }
        if let Some(b) = boxes(v, "panel_box") {
            drawn.push(b);
            // the hand-drawn panel's corner from where the MASS: element is
            // put: a fixed offset if the registration is right
            let (p, (s, _)) = (reg.point(at), reg.local(at));
            panels.push((key.clone(), [(b[0] - p[0]) / s, (b[1] - p[1]) / s]));
        }
        println!("{line}  [{what}]");
        dump += &dump_line(key, &kit.labels, &reg);
        dump.push('\n');
        if let Some(dir) = &a.out {
            std::fs::create_dir_all(dir)?;
            overlay(&img, kit, &reg, &drawn).save(dir.join(format!("{key}.png")))?;
        }
    }
    if let Some(f) = &a.dump {
        std::fs::write(f, dump)?;
    }
    println!(
        "
{n} shots, wide search {:.0} ms/shot",
        wide_ms / n.max(1) as f32
    );
    scales.sort_by(|a, b| a.total_cmp(b));
    if let (Some(lo), Some(hi)) = (scales.first(), scales.last()) {
        println!(
            "  scale: {lo:.3} .. {hi:.3}, median {:.3} (n {})",
            scales[scales.len() / 2],
            scales.len()
        );
    }
    // a hand-drawn box has its own idea of an edge: what counts is how
    // far a shot is from what the shots agree on
    for (what, v) in [
        ("MASS: label against its box", &errs),
        ("panel box corner from the MASS: element", &panels),
    ] {
        if v.is_empty() {
            continue;
        }
        let median = [0, 1].map(|k| {
            let mut c: Vec<f32> = v.iter().map(|e| e.1[k]).collect();
            c.sort_by(|a, b| a.total_cmp(b));
            c[c.len() / 2]
        });
        let mut off: Vec<(f32, &str)> = v
            .iter()
            .map(|e| ((e.1[0] - median[0]).hypot(e.1[1] - median[1]), e.0.as_str()))
            .collect();
        off.sort_by(|a, b| a.0.total_cmp(&b.0));
        println!(
            "{what}, {} shots: median offset ({:+.1}, {:+.1}) px; from it: median {:.1}, p90 {:.1}, worst {:.1} px ({})",
            off.len(),
            median[0],
            median[1],
            off[off.len() / 2].0,
            off[off.len() * 9 / 10].0,
            off[off.len() - 1].0,
            off[off.len() - 1].1
        );
    }
    Ok(())
}

fn rec(a: &Args, probe: &mut Probe) -> Result<()> {
    let dir = a
        .rec
        .as_ref()
        .ok_or_else(|| anyhow!("--rec <recording dir>"))?;
    let reads = std::fs::read_to_string(dir.join("reads.jsonl")).context("reads.jsonl")?;
    let mut dump = String::new();
    let mut hint: Option<Registration> = None;
    let (mut frames, mut tracked, mut searched, mut found) = (0u32, 0u32, 0u32, 0u32);
    let (mut track_ms, mut wide_ms, mut lost_ms) = (Vec::new(), Vec::new(), Vec::new());
    let mut size = (0, 0);
    let mut seen: [Vec<f32>; 4] = Default::default();
    for l in reads.lines() {
        let v: serde_json::Value = serde_json::from_str(l)?;
        let (Some(name), Some("scan")) = (v["frame"].as_str(), v["kind"].as_str()) else {
            continue;
        };
        if a.only.as_ref().is_some_and(|o| !name.contains(o.as_str())) {
            continue;
        }
        if frames as usize >= a.limit {
            break;
        }
        let img = image::open(dir.join(name))?.to_rgba8();
        if img.width() < 1000 {
            continue;
        }
        if (img.width(), img.height()) != size {
            // another window size: another prediction, the hint is void
            size = (img.width(), img.height());
            hint = None;
        }
        let kit = probe.kit(img.width(), img.height());
        let frame = Frame::rgba(img.as_raw(), img.width() as usize, img.height() as usize)
            .ok_or_else(|| anyhow!("{name}: bad frame"))?;
        frames += 1;
        let mut how = "wide";
        let mut reg = None;
        if let (Some(h), false) = (&hint, a.cold) {
            let t = Instant::now();
            reg = register_as(&frame, &kit.labels, Some(h), a.model);
            let ms = t.elapsed().as_secs_f32() * 1e3;
            if reg.is_some() {
                how = "track";
                tracked += 1;
                track_ms.push(ms);
            } else {
                lost_ms.push(ms);
            }
        }
        if reg.is_none() {
            let t = Instant::now();
            reg = register_as(&frame, &kit.labels, None, a.model);
            wide_ms.push(t.elapsed().as_secs_f32() * 1e3);
            searched += 1;
        }
        let mass = kit.located.find(Mining::MassLabel);
        let at = mass.map_or([0.0; 2], |m| [m.rect.x, m.rect.y]);
        let panel = &v["reading"]["panel"];
        let other = if panel.is_object() {
            format!(
                "other reader ({:.0}, {:.0}) x{:.3}",
                panel["x"].as_f64().unwrap_or(0.0),
                panel["y"].as_f64().unwrap_or(0.0),
                panel["scale"].as_f64().unwrap_or(0.0)
            )
        } else {
            "other reader: no panel".into()
        };
        match &reg {
            Some(r) => {
                found += 1;
                let p = r.point(at);
                let (s, tilt) = r.local(at);
                for (v, x) in seen.iter_mut().zip([s, tilt, p[0] - at[0], p[1] - at[1]]) {
                    v.push(x);
                }
                println!(
                    "{name} {how:<5} {}  at ({:.0}, {:.0})  {other}",
                    summary(r, at),
                    p[0],
                    p[1]
                );
                dump += &dump_line(name, &kit.labels, r);
                dump.push('\n');
                if let Some(out) = &a.out {
                    std::fs::create_dir_all(out)?;
                    overlay(&img, kit, r, &[]).save(out.join(name))?;
                }
            }
            None => println!("{name} NOT FOUND  {other}"),
        }
        hint = reg;
    }
    if let Some(f) = &a.dump {
        std::fs::write(f, dump)?;
    }
    let stat = |v: &mut Vec<f32>| {
        v.sort_by(|a, b| a.total_cmp(b));
        if v.is_empty() {
            "-".to_string()
        } else {
            format!(
                "median {:.1} ms, p95 {:.1} ms, max {:.1} ms (n {})",
                v[v.len() / 2],
                v[v.len() * 95 / 100],
                v[v.len() - 1],
                v.len()
            )
        }
    };
    println!(
        "\n{frames} whole frames: {found} registered ({:.1} %), {tracked} by tracking, {searched} wide searches",
        100.0 * found as f32 / frames.max(1) as f32
    );
    println!("  track: {}", stat(&mut track_ms));
    println!("  track lost: {}", stat(&mut lost_ms));
    println!("  wide:  {}", stat(&mut wide_ms));
    for (what, v) in ["scale", "tilt (deg)", "shift x (px)", "shift y (px)"]
        .iter()
        .zip(seen.iter_mut())
    {
        v.sort_by(|a, b| a.total_cmp(b));
        if let (Some(lo), Some(hi)) = (v.first(), v.last()) {
            println!("  {what}: {lo:.3} .. {hi:.3}, median {:.3}", v[v.len() / 2]);
        }
    }
    Ok(())
}

fn main() -> Result<()> {
    let a = args()?;
    let hud = Hud::cook(&a.ship, &a.cache)?;
    let t = Instant::now();
    let fonts = Fonts::load_from(&a.p4k)?;
    let keys: Vec<&str> = hud
        .cards
        .iter()
        .flat_map(|c| &c.elements)
        .filter_map(|e| e.key.as_deref())
        .collect();
    let texts = texts_from(&a.p4k, keys)?;
    eprintln!(
        "{} ({}), fonts and {} texts in {:.0} ms",
        hud.ship,
        hud.build,
        texts.len(),
        t.elapsed().as_secs_f32() * 1e3
    );
    // the 65° stand-in the scan reader is tuned to, or the profile's
    let mut view = if a.player {
        hud.player_view(Body::Female, [1.0; 2])?
    } else {
        View {
            eye: EyeFrom::Body(Body::Female),
            seat: None,
            vertical_fov: 65.0,
            viewport: [1.0; 2],
            eye_correction: 0.0,
        }
    };
    view.vertical_fov = a.fov.unwrap_or(view.vertical_fov);
    view.eye_correction = a.eye_correction.unwrap_or(view.eye_correction);
    eprintln!(
        "FOV {:.2}, eye correction {:+.4} m",
        view.vertical_fov, view.eye_correction
    );
    let mut probe = Probe {
        hud: &hud,
        fonts,
        texts,
        view,
        kits: HashMap::new(),
    };
    match a.mode.as_str() {
        "shots" => shots(&a, &mut probe),
        "rec" => rec(&a, &mut probe),
        o => Err(anyhow!("{o}: shots or rec")),
    }
}
