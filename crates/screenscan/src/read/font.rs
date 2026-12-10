//! The game's HUD fonts, read from the user's own install and rendered to
//! coverage bitmaps, so readers match HUD text against the glyphs the game
//! itself draws.
//!
//! The faces are commercial. They are read from the install at run time
//! (`Data/UI/fonts/Shared/fonts_en.gfx`, a Scaleform movie, through
//! sc-holotable's asset source) and live only in memory: nothing here
//! writes glyphs or outlines anywhere, and [`Fonts`] and [`Font`] are
//! deliberately not serialisable. Tests and fixtures use a toy font.
//!
//! `FontConfig.xml` beside the movie maps the aliases HUD text names its
//! font by (`$Text1Bold`) to a face (`Blender Pro Bold`): [`Fonts::face`]
//! takes either. The scan panel's text is Blender Pro Bold, the laser
//! readout Audimat Mono.
//!
//! Supported: `DefineFont3` (tag 75), the only font tag the HUD movie
//! uses: glyph outlines as SWF shape records (straight and quadratic
//! edges, 20 units per twip, 1024-twip em), the code table, and the layout
//! block (advances, kerning).

use std::collections::HashMap;
use std::path::Path;

use sc_holotable::asset::{AssetSource, FontConfig};
use sc_holotable::install::discover_primary;

use super::image::Gray;
use crate::Error;

/// Units per em in DefineFont3 outlines and layout (1024 twips x 20).
const EM: f32 = 20480.0;

/// Empty pixels around a [`Layout`]'s line box: room for antialiasing, a
/// sub-pixel phase and glyphs that overshoot the box.
const PAD: usize = 2;

/// A point on a glyph outline, in font units (y down, baseline at 0).
type Pt = (f32, f32);

#[derive(Clone, Default)]
struct Glyph {
    /// Closed polylines (curves flattened).
    contours: Vec<Vec<Pt>>,
    /// Pen advance, font units.
    advance: f32,
}

/// One face of the game's font movie.
#[derive(Clone)]
pub struct Font {
    name: String,
    bold: bool,
    italic: bool,
    ascent: f32,
    descent: f32,
    glyphs: HashMap<char, Glyph>,
    kerning: HashMap<(char, char), f32>,
}

impl std::fmt::Debug for Font {
    // never the outlines
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let weight = if self.bold { " bold" } else { "" };
        write!(f, "Font({:?}{weight}, {} glyphs)", self.name, self.glyphs.len())
    }
}

/// The faces of the game's font movie, with the aliases text names them by.
#[derive(Debug, Clone)]
pub struct Fonts {
    faces: Vec<Font>,
    /// (alias, face name), from `FontConfig.xml`.
    aliases: Vec<(String, String)>,
}

impl Fonts {
    /// From the primary install's `Data.p4k`.
    pub fn load() -> Result<Self, Error> {
        let install = discover_primary()
            .map_err(|e| Error::GameData(format!("finding the install: {e}")))?;
        Self::load_from(&install.data_p4k())
    }

    /// From the `Data.p4k` at `p4k`.
    pub fn load_from(p4k: &Path) -> Result<Self, Error> {
        let assets = AssetSource::open(p4k)
            .map_err(|e| Error::GameData(format!("opening Data.p4k: {e}")))?;
        Self::from_assets(&assets)
    }

    /// From a `Data.p4k` the caller has open: the font movie and
    /// `FontConfig.xml` are read from `assets`, nothing else.
    pub fn from_assets(assets: &AssetSource) -> Result<Self, Error> {
        let game = |what: &str, e: &dyn std::fmt::Display| Error::GameData(format!("{what}: {e}"));
        let movie = assets
            .read(FontConfig::MOVIE_PATH)
            .map_err(|e| game(FontConfig::MOVIE_PATH, &e))?;
        let config = assets
            .read(FontConfig::PATH)
            .map_err(|e| game(FontConfig::PATH, &e))?;
        Self::from_bytes(&movie, Some(&config))
    }

    /// From the movie's bytes and, for the aliases, `FontConfig.xml`'s.
    pub fn from_bytes(movie: &[u8], config: Option<&[u8]>) -> Result<Self, Error> {
        let faces =
            parse_fonts(movie).map_err(|e| Error::GameData(format!("the font movie: {e}")))?;
        let aliases = match config {
            Some(bytes) => FontConfig::parse(bytes)
                .map_err(|e| Error::GameData(format!("FontConfig.xml: {e}")))?
                .maps()
                .iter()
                .map(|m| (m.alias.clone(), m.face.clone()))
                .collect(),
            None => Vec::new(),
        };
        Ok(Self { faces, aliases })
    }

    /// The face named `name`: a face name (`Blender Pro Bold`) or an alias
    /// (`$Text1Bold`). The first of that name: see [`Fonts::faces`].
    pub fn face(&self, name: &str) -> Option<&Font> {
        self.faces(name).next()
    }

    /// Every face named `name` (a face name or an alias), in the movie's
    /// order. The movie holds two faces called `Audimat Mono`, a regular
    /// and a bold one ([`Font::bold`]).
    ///
    /// The map names some faces by family and weight (`Outfit Regular`,
    /// `Orbitron Medium`, `Barlow Condensed Bold`) where the movie names
    /// them by family alone and flags the bold one (`Outfit`, `Outfit`
    /// bold): a name no face has is looked up as the longest family it
    /// starts with, the faces of its weight first, the bold one for a
    /// bold weight. Two faces of one family and flags (`Orbitron`'s light
    /// and medium) are not told apart: the movie's first is taken.
    pub fn faces(&self, name: &str) -> impl Iterator<Item = &Font> + use<'_> {
        let face = self
            .aliases
            .iter()
            .find(|(a, _)| a == name)
            .map_or(name, |(_, f)| f.as_str())
            .to_string();
        let exact = self.faces.iter().any(|f| f.name == face);
        let family = match exact {
            true => None,
            false => self
                .faces
                .iter()
                .map(|f| f.name.as_str())
                .filter(|n| {
                    face.strip_prefix(n)
                        .is_some_and(|rest| rest.starts_with(' '))
                })
                .max_by_key(|n| n.len())
                .map(str::to_string),
        };
        let bold = ["Bold", "Heavy", "Black"]
            .iter()
            .any(|w| face.rsplit(' ').next() == Some(*w));
        let of_family = |f: &&Font| family.as_deref() == Some(f.name.as_str());
        let weighted = self.faces.iter().filter(of_family).any(|f| f.bold == bold);
        self.faces.iter().filter(move |f| match &family {
            None => f.name == face,
            Some(n) => f.name == *n && (!weighted || f.bold == bold),
        })
    }

    /// Every face's name.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.faces.iter().map(|f| f.name.as_str())
    }
}

/// How text is cased before it is drawn (HUD styles uppercase their text).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Case {
    #[default]
    AsIs,
    Upper,
    Lower,
}

/// How a string is set.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Style {
    /// Pixels per em.
    pub px: f32,
    /// Extra pixels after every glyph (the HUD letter-spaces its labels).
    pub spacing: f32,
    /// Horizontal stretch of outlines and advances.
    pub stretch: f32,
    pub case: Case,
    /// Whether the face's kerning pairs apply (some HUD text is set
    /// unkerned).
    pub kerning: bool,
}

impl Style {
    /// `px` per em, as the face is: no spacing, stretch or case change,
    /// kerned.
    pub fn new(px: f32) -> Self {
        Self {
            px,
            spacing: 0.0,
            stretch: 1.0,
            case: Case::AsIs,
            kerning: true,
        }
    }
}

/// How rendered coverage is made to look like text in a feature map: the
/// game's bloom spreads a glyph, and the ink map's ramp then cuts the glow
/// off high up, which fattens the strokes and all but closes the holes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Look {
    /// The bloom, px (Gaussian sigma).
    pub blur: f32,
    /// The cut: blurred coverage ramped from 0 at `.0` to 1 at `.1`.
    /// `None` keeps the blurred coverage.
    pub ramp: Option<(f32, f32)>,
}

impl Look {
    /// Blur alone.
    pub fn blurred(blur: f32) -> Self {
        Self { blur, ramp: None }
    }

    /// Empty pixels a rendering needs around its ink for the bloom: two
    /// sigmas, past which under a twentieth is left. No more: a template's
    /// margin is band it cannot slide over.
    pub fn margin(&self) -> usize {
        ((2.0 * self.blur).ceil() as usize).max(1)
    }

    /// `coverage` (0..1, with [`Look::margin`] around its ink) as the
    /// feature map shows it.
    pub fn apply(&self, coverage: &Gray) -> Gray {
        let g = coverage.blur(self.blur);
        match self.ramp {
            Some((lo, hi)) => g.ramp(lo, hi),
            None => g,
        }
    }
}

/// A string set on its line box.
#[derive(Debug, Clone)]
pub struct Layout {
    /// Coverage 0..1, white on black: the line box (advance x ascent +
    /// descent) with a margin around it.
    pub image: Gray,
    /// Where the first pen position and the baseline are in `image`.
    pub origin: (f32, f32),
    /// Each drawn char and its pen position, px from the origin.
    pub pens: Vec<(char, f32)>,
    /// The pen after the last char, px from the origin.
    pub advance: f32,
}

impl Font {
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The movie's bold flag for this face.
    pub fn bold(&self) -> bool {
        self.bold
    }

    /// The movie's italic flag for this face.
    pub fn italic(&self) -> bool {
        self.italic
    }

    pub fn has(&self, ch: char) -> bool {
        self.glyphs.contains_key(&ch)
    }

    /// `ch`'s pen advance in `style`, px (its spacing included); `None`
    /// for a char the face lacks.
    pub fn advance(&self, ch: char, style: &Style) -> Option<f32> {
        let g = self.glyphs.get(&ch)?;
        Some(g.advance * style.px / EM * style.stretch + style.spacing)
    }

    /// How much closer (negative) or further `b`'s pen sits after `a` than
    /// `a`'s advance says, px; 0 with the style's kerning off.
    pub fn kerning(&self, a: char, b: char, style: &Style) -> f32 {
        if !style.kerning {
            return 0.0;
        }
        self.kerning.get(&(a, b)).copied().unwrap_or(0.0) * style.px / EM * style.stretch
    }

    /// Ascent and descent in `style`, px above and below the baseline.
    pub fn line(&self, style: &Style) -> (f32, f32) {
        let s = style.px / EM;
        (self.ascent * s, self.descent * s)
    }

    /// `text` in `style`, cropped to its ink (a 1x1 black image when
    /// nothing draws). Chars the face lacks are skipped, their advance too.
    pub fn render(&self, text: &str, style: &Style) -> Gray {
        self.render_at(text, style, (0.0, 0.0))
    }

    /// [`Font::render`] with the pen `phase` px off the pixel grid
    /// ([`Font::layout`]).
    pub fn render_at(&self, text: &str, style: &Style, phase: (f32, f32)) -> Gray {
        crop_ink(&self.layout(text, style, phase).image)
    }

    /// `text` in `style` on its line box, the pen starting `phase` px
    /// (x, y; fractions of a pixel) off the pixel grid: the game places
    /// text at sub-pixel positions, and a template drawn at the wrong
    /// phase matches a thin stroke badly.
    pub fn layout(&self, text: &str, style: &Style, phase: (f32, f32)) -> Layout {
        let s = style.px / EM;
        let (ox, oy) = (PAD as f32 + phase.0, PAD as f32 + self.ascent * s + phase.1);
        let cased: String = match style.case {
            Case::AsIs => text.to_string(),
            Case::Upper => text.to_uppercase(),
            Case::Lower => text.to_lowercase(),
        };
        let mut edges: Vec<(Pt, Pt)> = Vec::new();
        let mut pens = Vec::new();
        // the pen, px from the origin
        let mut pen = 0.0f32;
        let mut prev: Option<char> = None;
        for ch in cased.chars() {
            let Some(g) = self.glyphs.get(&ch) else {
                continue;
            };
            if let Some(p) = prev {
                pen += self.kerning(p, ch, style);
            }
            let to_px = |p: Pt| (ox + pen + p.0 * s * style.stretch, oy + p.1 * s);
            for c in &g.contours {
                for k in 0..c.len() {
                    edges.push((to_px(c[k]), to_px(c[(k + 1) % c.len()])));
                }
            }
            pens.push((ch, pen));
            pen += g.advance * s * style.stretch + style.spacing;
            prev = Some(ch);
        }
        let w = pen.max(0.0).ceil() as usize + 2 * PAD + 1;
        let h = ((self.ascent + self.descent) * s).ceil() as usize + 2 * PAD + 1;
        Layout {
            image: fill(&edges, w, h),
            origin: (ox, oy),
            pens,
            advance: pen,
        }
    }
}

// ── The movie ───────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
enum FontError {
    NotSwf,
    Compressed,
    Truncated,
}

impl std::fmt::Display for FontError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FontError::NotSwf => write!(f, "not a GFX/SWF movie"),
            FontError::Compressed => write!(
                f,
                "compressed movies aren't supported (use the .gfx, not the .swf)"
            ),
            FontError::Truncated => write!(f, "font data ends early"),
        }
    }
}

struct Bits<'a> {
    b: &'a [u8],
    /// Bit position.
    pos: usize,
}

impl<'a> Bits<'a> {
    fn new(b: &'a [u8]) -> Self {
        Self { b, pos: 0 }
    }

    fn ub(&mut self, n: u32) -> Result<u32, FontError> {
        let mut v = 0u32;
        for _ in 0..n {
            let byte = *self.b.get(self.pos / 8).ok_or(FontError::Truncated)?;
            let bit = (byte >> (7 - (self.pos % 8))) & 1;
            v = (v << 1) | bit as u32;
            self.pos += 1;
        }
        Ok(v)
    }

    fn sb(&mut self, n: u32) -> Result<i32, FontError> {
        if n == 0 {
            return Ok(0);
        }
        let v = self.ub(n)?;
        let shift = 32 - n;
        Ok(((v << shift) as i32) >> shift)
    }
}

fn u8_at(b: &[u8], i: usize) -> Result<u8, FontError> {
    b.get(i).copied().ok_or(FontError::Truncated)
}

fn u16_at(b: &[u8], i: usize) -> Result<u16, FontError> {
    Ok(u16::from_le_bytes([u8_at(b, i)?, u8_at(b, i + 1)?]))
}

fn u32_at(b: &[u8], i: usize) -> Result<u32, FontError> {
    let s = b.get(i..i + 4).ok_or(FontError::Truncated)?;
    Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

/// Flatten one glyph's shape records into closed contours.
fn shape(b: &[u8]) -> Result<Vec<Vec<Pt>>, FontError> {
    let mut r = Bits::new(b);
    let fill_bits = r.ub(4)?;
    let line_bits = r.ub(4)?;
    let mut contours: Vec<Vec<Pt>> = Vec::new();
    let mut cur: Vec<Pt> = Vec::new();
    let (mut x, mut y) = (0.0f32, 0.0f32);
    loop {
        let edge = r.ub(1)?;
        if edge == 0 {
            let flags = r.ub(5)?;
            if flags == 0 {
                break;
            }
            let (new_styles, line, fill1, fill0, move_to) = (
                flags & 16 != 0,
                flags & 8 != 0,
                flags & 4 != 0,
                flags & 2 != 0,
                flags & 1 != 0,
            );
            if move_to {
                let n = r.ub(5)?;
                x = r.sb(n)? as f32;
                y = r.sb(n)? as f32;
                if cur.len() > 1 {
                    contours.push(std::mem::take(&mut cur));
                }
                cur.clear();
                cur.push((x, y));
            }
            if fill0 {
                r.ub(fill_bits)?;
            }
            if fill1 {
                r.ub(fill_bits)?;
            }
            if line {
                r.ub(line_bits)?;
            }
            if new_styles {
                // never in font glyphs
                return Err(FontError::Truncated);
            }
        } else if r.ub(1)? == 1 {
            // straight
            let n = r.ub(4)? + 2;
            let general = r.ub(1)? == 1;
            let (dx, dy) = if general {
                (r.sb(n)?, r.sb(n)?)
            } else if r.ub(1)? == 1 {
                (0, r.sb(n)?)
            } else {
                (r.sb(n)?, 0)
            };
            if cur.is_empty() {
                cur.push((x, y));
            }
            x += dx as f32;
            y += dy as f32;
            cur.push((x, y));
        } else {
            // quadratic curve
            let n = r.ub(4)? + 2;
            let (cx, cy) = (x + r.sb(n)? as f32, y + r.sb(n)? as f32);
            let (ax, ay) = (cx + r.sb(n)? as f32, cy + r.sb(n)? as f32);
            if cur.is_empty() {
                cur.push((x, y));
            }
            for k in 1..=8 {
                let t = k as f32 / 8.0;
                let u = 1.0 - t;
                cur.push((
                    u * u * x + 2.0 * u * t * cx + t * t * ax,
                    u * u * y + 2.0 * u * t * cy + t * t * ay,
                ));
            }
            x = ax;
            y = ay;
        }
    }
    if cur.len() > 1 {
        contours.push(cur);
    }
    Ok(contours)
}

fn define_font3(t: &[u8]) -> Result<Font, FontError> {
    let flags = u8_at(t, 2)?;
    let (has_layout, wide_offsets, wide_codes) =
        (flags & 0x80 != 0, flags & 0x08 != 0, flags & 0x04 != 0);
    let name_len = u8_at(t, 4)? as usize;
    let name = String::from_utf8_lossy(t.get(5..5 + name_len).ok_or(FontError::Truncated)?)
        .trim_end_matches('\0')
        .to_string();
    let mut p = 5 + name_len;
    let n = u16_at(t, p)? as usize;
    p += 2;
    let table = p;
    let off = |i: usize| -> Result<usize, FontError> {
        Ok(if wide_offsets {
            u32_at(t, table + 4 * i)? as usize
        } else {
            u16_at(t, table + 2 * i)? as usize
        })
    };
    // the entry after the last glyph offset
    let code_table = off(n)?;
    let mut shapes = Vec::with_capacity(n);
    for i in 0..n {
        let a = table + off(i)?;
        let b = table
            + if i + 1 < n {
                off(i + 1)?
            } else {
                code_table
            };
        shapes.push(shape(t.get(a..b).ok_or(FontError::Truncated)?)?);
    }
    let mut q = table + code_table;
    let mut codes = Vec::with_capacity(n);
    for _ in 0..n {
        if wide_codes {
            codes.push(u16_at(t, q)? as u32);
            q += 2;
        } else {
            codes.push(u8_at(t, q)? as u32);
            q += 1;
        }
    }
    let (mut ascent, mut descent) = (EM * 0.8, EM * 0.2);
    let mut advances = vec![0.0f32; n];
    let mut kerning = HashMap::new();
    if has_layout {
        ascent = u16_at(t, q)? as f32;
        descent = u16_at(t, q + 2)? as f32;
        // ascent, descent, leading
        q += 6;
        for a in advances.iter_mut() {
            *a = u16_at(t, q)? as i16 as f32;
            q += 2;
        }
        // bounds table: n RECTs (bit-packed, byte-aligned each)
        for _ in 0..n {
            let nbits = (u8_at(t, q)? >> 3) as usize;
            q += (5 + 4 * nbits).div_ceil(8);
        }
        let count = u16_at(t, q)? as usize;
        q += 2;
        for _ in 0..count {
            let (c1, c2) = if wide_codes {
                let v = (u16_at(t, q)? as u32, u16_at(t, q + 2)? as u32);
                q += 4;
                v
            } else {
                let v = (u8_at(t, q)? as u32, u8_at(t, q + 1)? as u32);
                q += 2;
                v
            };
            let adj = u16_at(t, q)? as i16 as f32;
            q += 2;
            if let (Some(a), Some(b)) = (char::from_u32(c1), char::from_u32(c2)) {
                kerning.insert((a, b), adj);
            }
        }
    }
    let glyphs = codes
        .into_iter()
        .zip(shapes)
        .zip(advances)
        .filter_map(|((c, contours), advance)| {
            char::from_u32(c).map(|ch| (ch, Glyph { contours, advance }))
        })
        .collect();
    Ok(Font {
        name,
        bold: flags & 0x01 != 0,
        italic: flags & 0x02 != 0,
        ascent,
        descent,
        glyphs,
        kerning,
    })
}

/// Every DefineFont3 font in a GFX (or uncompressed SWF) movie.
fn parse_fonts(movie: &[u8]) -> Result<Vec<Font>, FontError> {
    match movie.get(..3) {
        Some(b"GFX") | Some(b"FWS") => {}
        Some(b"CWS") | Some(b"CFX") | Some(b"ZWS") => return Err(FontError::Compressed),
        _ => return Err(FontError::NotSwf),
    }
    let nbits = (u8_at(movie, 8)? >> 3) as usize;
    let mut p = 8 + (5 + 4 * nbits).div_ceil(8) + 4;
    let mut fonts = Vec::new();
    while p + 2 <= movie.len() {
        let cl = u16_at(movie, p)?;
        p += 2;
        let code = cl >> 6;
        let mut len = (cl & 0x3f) as usize;
        if len == 0x3f {
            len = u32_at(movie, p)? as usize;
            p += 4;
        }
        if code == 0 {
            break;
        }
        let body = movie.get(p..p + len).ok_or(FontError::Truncated)?;
        if code == 75 {
            fonts.push(define_font3(body)?);
        }
        p += len;
    }
    Ok(fonts)
}

// ── Rendering ───────────────────────────────────────────────────────────────

/// Even-odd fill with 4x4 supersampling: coverage per pixel.
fn fill(edges: &[(Pt, Pt)], w: usize, h: usize) -> Gray {
    const SS: usize = 4;
    let mut acc = vec![0.0f32; w * h];
    let mut xs: Vec<f32> = Vec::new();
    for sy in 0..h * SS {
        let y = (sy as f32 + 0.5) / SS as f32;
        xs.clear();
        for &((x0, y0), (x1, y1)) in edges {
            if (y0 <= y && y < y1) || (y1 <= y && y < y0) {
                xs.push(x0 + (y - y0) * (x1 - x0) / (y1 - y0));
            }
        }
        xs.sort_by(|a, b| a.total_cmp(b));
        let row = sy / SS;
        for pair in xs.as_chunks::<2>().0 {
            // span [a, b) in pixels; add coverage per sub-row
            let (a, b) = (pair[0].max(0.0), pair[1].min(w as f32));
            if b <= a {
                continue;
            }
            let (ia, ib) = (a.floor() as usize, (b.ceil() as usize).min(w));
            for x in ia..ib {
                let lo = a.max(x as f32);
                let hi = b.min(x as f32 + 1.0);
                if hi > lo {
                    acc[row * w + x] += (hi - lo) / SS as f32;
                }
            }
        }
    }
    Gray {
        w,
        h,
        v: acc.into_iter().map(|v| v.min(1.0)).collect(),
    }
}

fn crop_ink(img: &Gray) -> Gray {
    let (mut x0, mut y0, mut x1, mut y1) = (img.w, img.h, 0, 0);
    for y in 0..img.h {
        for x in 0..img.w {
            if img.get(x, y) > 0.02 {
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x + 1);
                y1 = y1.max(y + 1);
            }
        }
    }
    if x1 <= x0 {
        return Gray::new(1, 1);
    }
    img.crop(x0, y0, x1 - x0, y1 - y0)
}

/// A toy face for tests: block glyphs on a 5x7 grid, nothing of the game's.
#[cfg(test)]
pub(crate) mod toy {
    use super::*;

    /// Font units per grid cell: 8 cells per em, so `px = 8` draws a cell
    /// per pixel.
    const CELL: f32 = EM / 8.0;

    const GLYPHS: [(char, [&str; 7]); 12] = [
        ('0', [".###.", "#...#", "#...#", "#...#", "#...#", "#...#", ".###."]),
        ('1', ["..#..", ".##..", "..#..", "..#..", "..#..", "..#..", ".###."]),
        ('2', [".###.", "#...#", "....#", "...#.", "..#..", ".#...", "#####"]),
        ('3', ["####.", "....#", "....#", ".###.", "....#", "....#", "####."]),
        ('4', ["#...#", "#...#", "#...#", "#####", "....#", "....#", "....#"]),
        ('5', ["#####", "#....", "#....", "####.", "....#", "....#", "####."]),
        ('7', ["#####", "....#", "...#.", "..#..", "..#..", "..#..", "..#.."]),
        ('8', [".###.", "#...#", "#...#", ".###.", "#...#", "#...#", ".###."]),
        ('.', [".....", ".....", ".....", ".....", ".....", ".##..", ".##.."]),
        ('%', ["##..#", "##.#.", "...#.", "..#..", ".#...", ".#.##", "#..##"]),
        ('A', [".###.", "#...#", "#...#", "#####", "#...#", "#...#", "#...#"]),
        ('B', ["####.", "#...#", "#...#", "####.", "#...#", "#...#", "####."]),
    ];

    /// The toy face: every glyph 6 cells wide (5 of ink, 1 of bearing),
    /// 7 cells of ascent, 1 of descent; `'.'` is narrower (4 cells).
    pub(crate) fn font() -> Font {
        let mut glyphs = HashMap::new();
        for (ch, rows) in GLYPHS {
            let mut contours = Vec::new();
            for (r, row) in rows.iter().enumerate() {
                for (c, cell) in row.chars().enumerate() {
                    if cell == '#' {
                        let (x, y) = (c as f32 * CELL, (r as f32 - 7.0) * CELL);
                        contours.push(vec![
                            (x, y),
                            (x + CELL, y),
                            (x + CELL, y + CELL),
                            (x, y + CELL),
                        ]);
                    }
                }
            }
            let advance = if ch == '.' { 4.0 } else { 6.0 } * CELL;
            glyphs.insert(ch, Glyph { contours, advance });
        }
        let lower = glyphs[&'A'].clone();
        glyphs.insert('a', lower);
        Font {
            name: "Toy".into(),
            bold: false,
            italic: false,
            ascent: 7.0 * CELL,
            descent: CELL,
            glyphs,
            kerning: HashMap::from([(('A', 'B'), -CELL)]),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_look_spreads_ink_and_a_ramp_fattens_it() {
        let mut dot = Gray::new(9, 9);
        dot.v[4 * 9 + 4] = 1.0;
        let soft = Look::blurred(1.0);
        assert_eq!(soft.margin(), 2);
        let g = soft.apply(&dot);
        assert!(g.get(4, 4) < 1.0 && g.get(5, 4) > 0.0 && g.get(5, 4) < g.get(4, 4));
        let fat = Look {
            blur: 1.0,
            ramp: Some((0.01, 0.05)),
        }
        .apply(&dot);
        // what the blur left faint, the ramp saturates
        assert_eq!(fat.get(5, 4), 1.0);
        assert_eq!(fat.get(0, 0), 0.0);
        // no blur, no ramp: the coverage itself
        assert_eq!(Look::blurred(0.0).apply(&dot).v, dot.v);
    }

    #[test]
    fn a_face_the_movie_names_by_family_is_found_by_its_weight() {
        let face = |name: &str, bold: bool| Font {
            name: name.into(),
            bold,
            ..toy::font()
        };
        let fonts = Fonts {
            faces: vec![
                face("Outfit", false),
                face("Outfit", true),
                face("Barlow Condensed", false),
                face("Barlow Condensed SemiBold", false),
                face("Blender Pro Bold", true),
            ],
            aliases: vec![("$OutfitBold".into(), "Outfit Bold".into())],
        };
        let found = |n: &str| -> Vec<(String, bool)> {
            fonts.faces(n).map(|f| (f.name.clone(), f.bold)).collect()
        };
        assert_eq!(found("Outfit Regular"), [("Outfit".to_string(), false)]);
        assert_eq!(found("$OutfitBold"), [("Outfit".to_string(), true)]);
        // no bold face of the family: the family's
        assert_eq!(
            found("Barlow Condensed Bold"),
            [("Barlow Condensed".to_string(), false)]
        );
        assert_eq!(
            found("Barlow Condensed SemiBold"),
            [("Barlow Condensed SemiBold".to_string(), false)]
        );
        // an exact name stays exact, a name of no family finds nothing
        assert_eq!(
            found("Blender Pro Bold"),
            [("Blender Pro Bold".to_string(), true)]
        );
        assert!(found("Blender Pro Book").is_empty());
        assert!(found("Orbitron Medium").is_empty());
    }

    #[test]
    fn bits_read_signed_values() {
        let mut b = Bits::new(&[0b1110_0000]);
        assert_eq!(b.sb(3).unwrap(), -1);
        let mut b = Bits::new(&[0b0110_0000]);
        assert_eq!(b.sb(3).unwrap(), 3);
    }

    #[test]
    fn a_square_fills_whole() {
        let edges = [
            ((1.0, 1.0), (3.0, 1.0)),
            ((3.0, 1.0), (3.0, 3.0)),
            ((3.0, 3.0), (1.0, 3.0)),
            ((1.0, 3.0), (1.0, 1.0)),
        ];
        let g = fill(&edges, 4, 4);
        assert!((g.get(1, 1) - 1.0).abs() < 1e-4 && (g.get(2, 2) - 1.0).abs() < 1e-4);
        assert_eq!(g.get(0, 0), 0.0);
    }

    #[test]
    fn other_files_are_refused() {
        assert_eq!(parse_fonts(b"PNG....").unwrap_err(), FontError::NotSwf);
        assert_eq!(parse_fonts(b"CFX....").unwrap_err(), FontError::Compressed);
        assert!(matches!(
            Fonts::from_bytes(b"nope", None),
            Err(Error::GameData(_))
        ));
    }

    #[test]
    fn a_string_renders_at_its_size_spacing_stretch_and_case() {
        let f = toy::font();
        // a cell per pixel: 5x7 of ink
        let one = f.render("1", &Style::new(8.0));
        assert_eq!((one.w, one.h), (3, 7));
        let a = f.render("A", &Style::new(8.0));
        assert_eq!((a.w, a.h), (5, 7));
        assert_eq!(a.get(0, 0), 0.0);
        assert!((a.get(2, 0) - 1.0).abs() < 1e-4);
        // twice the size
        assert_eq!(f.render("A", &Style::new(16.0)).w, 10);
        // two glyphs: 6 px of advance between their inks
        assert_eq!(f.render("AA", &Style::new(8.0)).w, 11);
        // letter spacing adds after each glyph
        let spaced = Style {
            spacing: 3.0,
            ..Style::new(8.0)
        };
        assert_eq!(f.render("AA", &spaced).w, 14);
        assert_eq!(f.advance('A', &spaced), Some(9.0));
        // stretch widens ink and advance alike
        let wide = Style {
            stretch: 1.5,
            ..Style::new(8.0)
        };
        assert_eq!(f.render("AA", &wide).w, 17);
        // the pair kerns a cell closer, unless kerning is off
        assert_eq!(f.render("AB", &Style::new(8.0)).w, 10);
        let unkerned = Style {
            kerning: false,
            ..Style::new(8.0)
        };
        assert_eq!(f.render("AB", &unkerned).w, 11);
        // case: the face has no 'b', and 'a' only by the toy's alias
        let upper = Style {
            case: Case::Upper,
            ..Style::new(8.0)
        };
        assert_eq!(f.render("ab", &upper).v, f.render("AB", &Style::new(8.0)).v);
        // chars the face lacks are skipped
        assert_eq!(f.render("A?A", &Style::new(8.0)).w, 11);
        assert_eq!(f.render("?", &Style::new(8.0)).w, 1);
    }

    #[test]
    fn a_layout_says_where_its_glyphs_are() {
        let f = toy::font();
        let l = f.layout("1.7", &Style::new(8.0), (0.0, 0.0));
        assert_eq!(
            l.pens,
            vec![('1', 0.0), ('.', 6.0), ('7', 10.0)]
        );
        assert_eq!(l.advance, 16.0);
        // the baseline is 7 px under the top of the line box
        assert_eq!(l.origin, (PAD as f32, PAD as f32 + 7.0));
        let (ox, oy) = (l.origin.0 as usize, l.origin.1 as usize);
        // the '7''s top bar sits on the box's first row, from its pen
        assert!((l.image.get(ox + 10, oy - 7) - 1.0).abs() < 1e-4);
        assert_eq!(l.image.get(ox + 10, oy - 8), 0.0);
        // half a pixel right: the bar's first pixel is half covered
        let half = f.layout("7", &Style::new(8.0), (0.5, 0.0));
        assert!((half.image.get(ox, oy - 7) - 0.5).abs() < 1e-4);
        assert!((half.image.get(ox + 5, oy - 7) - 0.5).abs() < 1e-4);
    }

    /// Against the user's install: `SCREENSCAN_P4K` names its `Data.p4k`.
    /// Only names and sizes are printed, never glyphs.
    #[test]
    #[ignore = "needs the game install: set SCREENSCAN_P4K"]
    fn the_install_has_the_hud_faces() {
        let p4k = std::env::var_os("SCREENSCAN_P4K").expect("set SCREENSCAN_P4K");
        let fonts = Fonts::load_from(Path::new(&p4k)).unwrap();
        let bold = fonts.face("Blender Pro Bold").expect("Blender Pro Bold");
        assert_eq!(fonts.face("$Text1Bold").map(Font::name), Some("Blender Pro Bold"));
        for c in "0123456789.%ABCDEFGHIJKLMNOPQRSTUVWXYZ()".chars() {
            assert!(bold.has(c), "missing {c:?}");
        }
        let g = bold.render("6393", &Style::new(17.0));
        assert!(g.w > 20 && g.h > 8, "{g:?}");
        // the laser readout's face has one advance for every digit
        let mono = fonts.face("Audimat Mono").expect("Audimat Mono");
        let st = Style::new(20.0);
        let adv: Vec<f32> = "0123456789".chars().filter_map(|c| mono.advance(c, &st)).collect();
        assert_eq!(adv.len(), 10);
        assert!(adv.iter().all(|a| (a - adv[0]).abs() < 1e-3), "{adv:?}");
        for f in fonts.faces("Audimat Mono") {
            eprintln!("{f:?} italic {}", f.italic());
        }
        eprintln!("{} faces", fonts.names().count());
    }
}
