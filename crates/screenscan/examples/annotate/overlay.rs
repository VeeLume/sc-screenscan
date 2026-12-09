//! The annotation drawn once per screen size and laid over every frame:
//! each placed element's box and a label naming it.

use ab_glyph::{Font, FontVec, PxScale, ScaleFont, point};
use image::RgbaImage;
use sc_screenscan::{OnScreen, ScreenRect};

/// A fixed text: what the reader finds its way by.
const FIXED: [u8; 3] = [255, 255, 255];
/// A text whose value the game fills in: what the reader reads.
const VALUE: [u8; 3] = [255, 214, 64];
const LABEL_BG: [u8; 4] = [0, 0, 0, 190];
/// An inactive widget's alpha (`--all`).
const DIM: u8 = 110;
/// The width drawn for a text whose width its content decides, em.
const NOMINAL_EMS: f32 = 6.0;

/// The box drawn for an element: a text of undecided size at one em by
/// [`NOMINAL_EMS`]; `None` for a bare point.
fn shape(p: &OnScreen) -> Option<ScreenRect> {
    let r = p.line(NOMINAL_EMS).unwrap_or(p.rect);
    (r.w > 0.0 || r.h > 0.0).then_some(r)
}

/// The pixels the annotation covers, as straight-alpha RGBA, ready to be
/// blended over a frame of the size it was drawn for.
pub struct Overlay {
    pub size: (u32, u32),
    pixels: Vec<(u32, [u8; 4])>,
}

impl Overlay {
    /// Boxes and labels for `placed` on a `w`×`h` screen. `kind`: the
    /// widget kind after each label.
    pub fn draw(placed: &[OnScreen], w: u32, h: u32, font: &FontVec, kind: bool) -> Self {
        let mut layer = RgbaImage::new(w, h);
        // the label size follows the screen: 14 px at 1440p
        let px = (h as f32 / 1440.0 * 14.0).max(11.0);
        let mut taken: Vec<[f32; 4]> = Vec::new();
        // boxes first, so no box line crosses a label
        for p in placed {
            outline(&mut layer, p, colour(p));
        }
        for p in placed {
            // a text says its font size on screen; a list's later rows
            // only their number
            let size = p.element.text.as_ref().and_then(|t| t.px);
            let size = size.map_or(String::new(), |v| format!(" {:.0}px", v * p.scale[1]));
            let text = match (p.row, kind) {
                (0, true) => format!("{}{size} [{}]", name(&p.element.path), p.element.kind),
                (0, false) => format!("{}{size}", name(&p.element.path)),
                (row, _) => format!("#{}", row + 1),
            };
            let c = colour(p);
            let (tw, th) = measure(font, px, &text);
            let at = place_label(p, tw + 4.0, th + 2.0, (w as f32, h as f32), &taken);
            taken.push([at[0], at[1], tw + 4.0, th + 2.0]);
            fill(
                &mut layer,
                at,
                tw + 4.0,
                th + 2.0,
                [LABEL_BG[0], LABEL_BG[1], LABEL_BG[2], LABEL_BG[3].min(c[3])],
            );
            text_at(&mut layer, font, px, at[0] + 2.0, at[1] + 1.0, &text, c);
        }
        let pixels = layer
            .pixels()
            .enumerate()
            .filter(|(_, p)| p[3] > 0)
            .map(|(i, p)| (i as u32, p.0))
            .collect();
        Self {
            size: (w, h),
            pixels,
        }
    }

    /// Blend over `frame` (the size drawn for).
    pub fn apply(&self, frame: &mut RgbaImage) {
        let buf: &mut [u8] = frame;
        for &(i, c) in &self.pixels {
            let o = i as usize * 4;
            let a = c[3] as u32;
            for k in 0..3 {
                buf[o + k] = ((c[k] as u32 * a + buf[o + k] as u32 * (255 - a)) / 255) as u8;
            }
        }
    }
}

/// What a box is called: its path's last named step.
fn name(path: &str) -> &str {
    path.rsplit('/')
        .find(|s| !s.is_empty() && *s != "<unnamed>")
        .unwrap_or(path)
}

/// Texts by role, other widgets by the component they belong to; inactive
/// ones dim.
fn colour(p: &OnScreen) -> [u8; 4] {
    let a = if p.element.active { 255 } else { DIM };
    let text = matches!(p.element.kind.as_str(), "Text" | "TextField");
    let [r, g, b] = if text && p.element.key.is_some() {
        FIXED
    } else if text {
        VALUE
    } else {
        let h = p
            .element
            .canvas
            .bytes()
            .fold(2166136261u32, |h, b| (h ^ b as u32).wrapping_mul(16777619));
        [
            (h & 0xff) as u8 | 0x60,
            ((h >> 8) & 0xff) as u8 | 0x60,
            ((h >> 16) & 0xff) as u8 | 0x60,
        ]
    };
    [r, g, b, a]
}

/// The label's top-left: above the box, else below it, else stacked
/// higher, the first that overlaps no earlier label and stays on screen.
fn place_label(p: &OnScreen, w: f32, h: f32, screen: (f32, f32), taken: &[[f32; 4]]) -> [f32; 2] {
    let (x, top, bottom) = match shape(p) {
        // a point's label sits to the right of its cross
        None => (p.rect.x + 8.0, p.rect.y - h / 2.0, p.rect.y - h / 2.0),
        Some(r) => (r.x, r.y - h - 1.0, r.y + r.h + 1.0),
    };
    let x = x.clamp(0.0, (screen.0 - w).max(0.0));
    let mut tries = vec![[x, top], [x, bottom]];
    tries.extend((1..6).map(|k| [x, top - k as f32 * h]));
    tries.extend((1..6).map(|k| [x, bottom + k as f32 * h]));
    let free = |a: &[f32; 2]| {
        a[1] >= 0.0
            && a[1] + h <= screen.1
            && taken.iter().all(|t| {
                a[0] + w <= t[0] || t[0] + t[2] <= a[0] || a[1] + h <= t[1] || t[1] + t[3] <= a[1]
            })
    };
    tries
        .iter()
        .copied()
        .find(free)
        .unwrap_or([x, top.clamp(0.0, (screen.1 - h).max(0.0))])
}

fn outline(layer: &mut RgbaImage, p: &OnScreen, c: [u8; 4]) {
    match shape(p) {
        None => {
            let (cx, cy) = (p.rect.x.round() as i64, p.rect.y.round() as i64);
            for d in -6..=6 {
                put(layer, cx + d, cy, c);
                put(layer, cx, cy + d, c);
            }
        }
        Some(r) => {
            let (x0, y0) = (r.x.round() as i64, r.y.round() as i64);
            let (x1, y1) = ((r.x + r.w).round() as i64, (r.y + r.h).round() as i64);
            for x in x0..=x1 {
                put(layer, x, y0, c);
                put(layer, x, y1, c);
            }
            for y in y0..=y1 {
                put(layer, x0, y, c);
                put(layer, x1, y, c);
            }
        }
    }
}

fn fill(layer: &mut RgbaImage, at: [f32; 2], w: f32, h: f32, c: [u8; 4]) {
    let (x0, y0) = (at[0].round() as i64, at[1].round() as i64);
    for y in y0..y0 + h.round() as i64 {
        for x in x0..x0 + w.round() as i64 {
            put(layer, x, y, c);
        }
    }
}

fn measure(font: &FontVec, px: f32, text: &str) -> (f32, f32) {
    let f = font.as_scaled(PxScale::from(px));
    let w = text.chars().map(|ch| f.h_advance(f.glyph_id(ch))).sum();
    (w, f.ascent() - f.descent())
}

fn text_at(layer: &mut RgbaImage, font: &FontVec, px: f32, x: f32, y: f32, text: &str, c: [u8; 4]) {
    let f = font.as_scaled(PxScale::from(px));
    let mut pen = x;
    for ch in text.chars() {
        let id = f.glyph_id(ch);
        let glyph = id.with_scale_and_position(px, point(pen, y + f.ascent()));
        pen += f.h_advance(id);
        let Some(outlined) = font.outline_glyph(glyph) else {
            continue;
        };
        let b = outlined.px_bounds();
        outlined.draw(|gx, gy, cover| {
            let a = (cover.clamp(0.0, 1.0) * c[3] as f32) as u8;
            if a > 0 {
                put(
                    layer,
                    b.min.x as i64 + gx as i64,
                    b.min.y as i64 + gy as i64,
                    [c[0], c[1], c[2], a],
                );
            }
        });
    }
}

/// `c` over the layer's pixel (straight alpha).
fn put(layer: &mut RgbaImage, x: i64, y: i64, c: [u8; 4]) {
    if x < 0 || y < 0 || x >= layer.width() as i64 || y >= layer.height() as i64 {
        return;
    }
    let d = layer.get_pixel_mut(x as u32, y as u32);
    let (sa, da) = (c[3] as f32 / 255.0, d[3] as f32 / 255.0);
    let oa = sa + da * (1.0 - sa);
    if oa <= 0.0 {
        return;
    }
    for k in 0..3 {
        d[k] = ((c[k] as f32 * sa + d[k] as f32 * da * (1.0 - sa)) / oa).round() as u8;
    }
    d[3] = (oa * 255.0).round() as u8;
}
