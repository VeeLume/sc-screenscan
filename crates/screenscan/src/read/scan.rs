//! The mining scan panel, read: the rock's name, mass, resistance,
//! instability and difficulty, and the composition rows.
//!
//! Everything about *where* and *how* comes from the data: [`Hud::locate`]
//! gives each element's rect, its [`TextStyle`] the face, the size, the
//! alignment (so where in the rect a value starts or ends), its [`Bound`]
//! the number's shape or the texts a choice picks from. A frame's
//! [`Registration`] puts each element's pixel grid on the frame; the
//! element is cut upright at the size locate predicts and read by
//! [`glyph`](super::glyph) (numbers) or [`words`](super::words) (names).
//!
//! What the data does not say is the reading [`Policy`]: how the game's
//! bloom looks, which fields are read again on their unclipped colour
//! channels, what counts as a sure read. And a few facts about the panel
//! that no record holds, each marked **Gap** where it is declared: how
//! many digits a value can have, the colour of a field's text, the
//! vertical squeeze of the difficulty's text.
//!
//! The names a rock or a row can show are the caller's ([`Names`]): the
//! library knows no ore list.
//!
//! ```no_run
//! # use sc_screenscan::read::{font::Fonts, image::Frame, register::texts_from};
//! # use sc_screenscan::read::scan::{Names, ScanReader, keys};
//! # fn f(hud: &sc_screenscan::Hud, view: &sc_screenscan::View, p4k: &std::path::Path,
//! #      names: &Names, frames: &[Frame]) -> Result<(), sc_screenscan::Error> {
//! let fonts = Fonts::load_from(p4k)?;
//! let texts = texts_from(p4k, keys(hud))?;
//! let reader = ScanReader::new(hud, view, &fonts, &texts, names)?;
//! let mut hint = None;
//! for frame in frames {
//!     let read = reader.read(frame, hint.as_ref());
//!     // ... read.mass, read.rows ...
//!     hint = read.registration;
//! }
//! # Ok(()) }
//! ```

use std::collections::HashMap;

use super::font::{Case, Font, Fonts, Look, Style};
use super::glyph::{GlyphSet, Grammar, Line, Params, Witness, decide};
use super::image::{
    Channel, ClearParams, Features, Frame, Gray, InkParams, clear_view_against, plain_view,
};
use super::register::{Labels, Registration, register};
use super::words::{Fit, Hang, Vocabulary};
use crate::Error;
use crate::locate::{Hud, OnScreen, Place, View};
use crate::spec::{self, Bound, ElementId, HAlign, Mining, NumberFormat, TextStyle, VAlign};

/// One value read off the screen.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Read<T> {
    pub value: T,
    /// How well the text matched what it was read as, up to 1: a number's
    /// weakest glyph, a name's rendering.
    pub score: f32,
    /// How clearly it is this and nothing else it could be, as a share of
    /// the most the two shapes allow (1: the rendering itself, 0: a
    /// toss-up): a number's least clear glyph, a name against the other
    /// names.
    pub margin: f32,
    /// Whether score and margin both pass the [`Policy`]'s thresholds. A
    /// read that is not sure is a candidate for the cross-checks, not a
    /// value to show.
    pub sure: bool,
}

impl<T> Read<T> {
    fn map<U>(self, f: impl FnOnce(T) -> Option<U>) -> Option<Read<U>> {
        Some(Read {
            value: f(self.value)?,
            score: self.score,
            margin: self.margin,
            sure: self.sure,
        })
    }
}

/// What the panel shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelState {
    /// The HUD was not found in the frame, or it shows no scan: the bare
    /// header the mining HUD keeps without a target included.
    NoPanel,
    /// The title reads `SCANNING`: no values yet.
    Scanning,
    /// The title reads `SCAN RESULTS` over the value labels.
    Scanned,
}

/// One composition row. A part covered by glare or a world marker is
/// `None`; the row is still there.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    /// The share of the rock, percent, two decimals.
    pub percent: Option<Read<f32>>,
    /// One of [`Names::rows`] (or [`Names::inert`]), as the caller spells
    /// it.
    pub name: Option<Read<String>>,
    /// 0..=1000.
    pub quality: Option<Read<u16>>,
}

/// One frame's scan panel. A field is `None` when nothing legible stands
/// where it is.
#[derive(Debug, Clone)]
pub struct ScanRead {
    pub state: PanelState,
    /// Where the HUD is in the frame: the hint for the next frame's
    /// [`ScanReader::read`], and the map a caller places its own overlay
    /// with ([`Registration::place`]). `None`: not found.
    pub registration: Option<Registration>,
    /// One of [`Names::rocks`], as the caller spells it.
    pub rock: Option<Read<String>>,
    /// A whole number, or one with two decimals.
    pub mass: Option<Read<f32>>,
    /// Percent, 0..=100.
    pub resistance: Option<Read<u8>>,
    /// Two decimals.
    pub instability: Option<Read<f32>>,
    /// One of the texts the data's choice picks from, as the install's
    /// localisation spells it (`Easy`, `Impossible`).
    pub difficulty: Option<Read<String>>,
    /// The composition, top to bottom.
    pub rows: Vec<Row>,
}

impl ScanRead {
    fn empty(registration: Option<Registration>) -> Self {
        Self {
            state: PanelState::NoPanel,
            registration,
            rock: None,
            mass: None,
            resistance: None,
            instability: None,
            difficulty: None,
            rows: Vec::new(),
        }
    }

    /// The same reads, none of them sure.
    fn unsure(mut self) -> Self {
        fn off<T>(r: &mut Option<Read<T>>) {
            if let Some(r) = r {
                r.sure = false;
            }
        }
        off(&mut self.rock);
        off(&mut self.mass);
        off(&mut self.resistance);
        off(&mut self.instability);
        off(&mut self.difficulty);
        for row in &mut self.rows {
            off(&mut row.percent);
            off(&mut row.name);
            off(&mut row.quality);
        }
        self
    }
}

/// Whether `reg` is one at least `labels` labels agree on, within `rms` px
/// ([`Policy::sure_registration`]).
fn reg_holds(reg: Option<&Registration>, labels: usize, rms: f32) -> bool {
    reg.is_some_and(|r| r.inliers() >= labels && r.rms() <= rms)
}

/// The names the panel can show: the game's localisation has them, but
/// which records are ores is the caller's knowledge.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Names {
    /// What a rock can be called (the line under the title).
    pub rocks: Vec<String>,
    /// What a composition row can be called.
    pub rows: Vec<String>,
    /// The row that is no ore (`INERT MATERIALS`): the list's last row
    /// once a scan is complete, so nothing under it is read as a row.
    /// `None`: rows end where nothing legible follows.
    pub inert: Option<String>,
}

/// How the panel is read where the data has no say. [`Default`] is what
/// read the labelled Golem screenshots at 2560x1440 best.
#[derive(Debug, Clone, PartialEq)]
pub struct Policy {
    /// How a band's ink is cut: against the local background, so text
    /// stands out over snow as over space.
    pub ink: InkParams,
    /// The matcher's tolerances for a line of digits.
    pub glyph: Params,
    /// How the ink map shows digits, and the sub-pixel phases they are
    /// rendered at for the first read.
    pub digit_look: Look,
    pub digit_phases: usize,
    /// How a clear view shows them, and the finer phases of the second
    /// look.
    pub clear_look: Look,
    pub clear_phases: usize,
    /// What makes a clear view ([`clear_view`]). Its `channels` is for
    /// coloured text; near-white text takes [`Policy::white_channels`].
    pub clear: ClearParams,
    /// The unclipped channels a view of near-white text needs: two, whose
    /// difference drops the rock behind it; one alone is a worse witness
    /// than the ink.
    pub white_channels: usize,
    /// How the ink's whole range ([`plain_view`]) shows digits: the view
    /// near-white text is read again on, since every channel clips on it.
    pub plain_look: Look,
    /// A view counts when its weakest digit scores this: a view that
    /// shows the text matches its glyphs well.
    pub clear_floor: f32,
    /// Where else a number's band is cut for its views, band px (right,
    /// down) from where the registration puts it: a digit is decided by
    /// the views of every cut, so that it does not turn on how the band
    /// happens to fall on the frame's pixels.
    pub cuts: Vec<[f32; 2]>,
    /// How far a number's first pen (text set from the left) or last
    /// advance (from the right) may be from where the data's alignment
    /// puts it, px. Without the pin a number that lost a digit to glare
    /// reads as a shorter one, and reads well.
    pub pin_tol: f32,
    /// How names are drawn on the ink map, their phases, and the sizes
    /// around the predicted one they are tried at.
    pub word_look: Look,
    pub word_phases: usize,
    pub word_sizes: [f32; 3],
    /// The least score a name is taken at: a row's (strict: what follows
    /// the list must not read as a row), the rock's, the difficulty's.
    pub min_row_name: f32,
    pub min_rock: f32,
    pub min_difficulty: f32,
    /// The least score the title and a value's label count as shown at.
    pub min_label: f32,
    /// **Gap.** The least score a number counts as read at: under it the
    /// band holds glare or a marker, and the best-fitting digits are no
    /// reading.
    pub min_number: f32,
    /// The difficulty stands on a coloured bar: its ink is taken on the
    /// dimmest channel (the bar dark, the text still white; a red bar
    /// clips the brightest) against an opening this wide: wider than a
    /// stroke, lower than the bar.
    pub difficulty_open: usize,
    /// **Gap.** The difficulty's text is drawn lower than its font size
    /// says, at this share of the height; the data gives it the size of
    /// the values beside it.
    pub difficulty_squeeze: f32,
    /// Empty band kept around where the data puts a text, px (x, y): what
    /// the registration and the layout may be off by.
    pub pad: [f32; 2],
    /// A number is sure at this score and margin, when two views of its
    /// band read every digit alike; a name at its own pair.
    pub sure_digits: [f32; 2],
    pub sure_words: [f32; 2],
    /// The margin a number read by the ink and its whole range
    /// ([`plain_view`]) is sure at. The two are one set of pixels seen
    /// twice, so they agree on a near-white digit's look-alike (`1` and
    /// `4`, `0` and `6`) more readily than two colour channels do: of such
    /// reads under a view a few mm or a degree off, look-alikes came with
    /// margins up to 0.28.
    pub sure_plain: f32,
    /// No read is sure on a registration fewer labels agree on than this,
    /// or one they sit farther from than this rms, px. A map made of a
    /// few labels on one side of the HUD (a tilted HUD seen from aside
    /// fits a similarity there) can be off by ten px at the panel, and
    /// there the layout cuts a value's last digit off as cleanly as a
    /// digit's own end: `742` read as a sure `74`.
    pub sure_registration: (usize, f32),
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            ink: InkParams {
                lo: 0.3,
                hi: 1.0,
                open: 21,
                ..InkParams::default()
            },
            glyph: Params::default(),
            digit_look: Look {
                blur: 0.8,
                ramp: Some((0.1, 0.4)),
            },
            digit_phases: 2,
            clear_look: Look::blurred(0.55),
            clear_phases: 3,
            clear: ClearParams::default(),
            white_channels: 2,
            plain_look: Look::blurred(0.8),
            clear_floor: 0.6,
            cuts: vec![[0.5, 0.5]],
            pin_tol: 4.0,
            word_look: Look {
                blur: 0.8,
                ramp: Some((0.1, 0.4)),
            },
            word_phases: 2,
            word_sizes: [1.0, 0.97, 1.03],
            min_row_name: 0.5,
            min_rock: 0.35,
            min_difficulty: 0.35,
            min_label: 0.45,
            min_number: 0.4,
            difficulty_open: 11,
            difficulty_squeeze: 0.82,
            pad: [6.0, 3.0],
            sure_digits: [0.75, 0.25],
            sure_words: [0.6, 0.08],
            sure_plain: 0.3,
            sure_registration: (9, 1.0),
        }
    }
}

/// **Gap.** What a number can be, where no record says: the data gives a
/// value's decimals and its suffix, not its range.
#[derive(Debug, Clone, Copy)]
struct Domain {
    /// The most digits before the point: of a whole number, and of one
    /// with decimals.
    digits: [usize; 2],
    /// The one value with a digit more (`100` percent, quality `1000`).
    top: Option<u32>,
    /// Whether the text is near white (the values) or coloured (the rows'
    /// orange): which clear view it is read again on. The data now names
    /// the colours ([`TextStyle::color`], [`Element::fill`](crate::Element)):
    /// `Bright` for the mass, the style's `Base` for the rows' share and
    /// quality, and for resistance and instability a switch that turns
    /// them green or `Critical` red while the laser modifies them. Not
    /// read from there yet.
    white: bool,
}

const MASS: Domain = Domain {
    digits: [6, 4],
    top: None,
    white: true,
};
const RESISTANCE: Domain = Domain {
    digits: [2, 2],
    top: Some(100),
    white: true,
};
const INSTABILITY: Domain = Domain {
    digits: [4, 4],
    top: None,
    white: true,
};
const PERCENT: Domain = Domain {
    digits: [2, 2],
    top: Some(100),
    white: false,
};
const QUALITY: Domain = Domain {
    digits: [3, 3],
    top: Some(1000),
    white: false,
};

/// The localisation keys whose texts [`ScanReader::new`] wants, for
/// [`texts_from`](super::register::texts_from): every fixed text of the
/// HUD (the registration's labels) and what the scan panel's values are
/// made of (the percent sign, the difficulties).
pub fn keys(hud: &Hud) -> Vec<&str> {
    fn of<'a>(b: &'a Bound, out: &mut Vec<&'a str>) {
        match b {
            Bound::Key(k) => out.push(k),
            Bound::Join { parts, .. } | Bound::Choice { options: parts, .. } => {
                parts.iter().for_each(|p| of(p, out))
            }
            Bound::Case { input, .. } => of(input, out),
            _ => {}
        }
    }
    let mut out = Vec::new();
    for e in hud.cards.iter().flat_map(|c| &c.elements) {
        out.extend(e.key.as_deref());
        if let Some(b) = &e.bound {
            of(b, &mut out);
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// A key's text, with or without the `@` the data spells keys with.
fn text<'t>(texts: &'t HashMap<String, String>, key: &str) -> Option<&'t str> {
    texts
        .get(key)
        .or_else(|| texts.get(key.trim_start_matches('@')))
        .map(String::as_str)
}

/// The shapes a bound number can take: (decimals, the suffix's key) per
/// format a choice picks from. Formats that are no plain number (SI
/// units, clocks) are left out.
fn shapes(b: &Bound) -> Vec<(usize, Option<&str>)> {
    match b {
        Bound::Number { format, .. } => match format {
            NumberFormat::Decimal { places, .. } => vec![(*places as usize, None)],
            NumberFormat::Integer { .. } => vec![(0, None)],
            _ => Vec::new(),
        },
        Bound::Join { parts, .. } => {
            let suffix = b.suffix();
            parts
                .iter()
                .flat_map(shapes)
                .map(|(d, s)| (d, s.or(suffix)))
                .collect()
        }
        Bound::Choice { options, .. } => options.iter().flat_map(shapes).collect(),
        Bound::Case { input, .. } => shapes(input),
        _ => Vec::new(),
    }
}

/// The grammars of a number of `shapes` in `domain`, each with its suffix
/// char; the domain's top value as a literal of each shape.
fn grammars(shapes: &[(usize, Option<char>)], domain: &Domain) -> Vec<Grammar> {
    let mut out: Vec<Grammar> = Vec::new();
    let mut add = |g: Grammar| {
        if !out.contains(&g) {
            out.push(g);
        }
    };
    for &(decimals, suffix) in shapes {
        let digits = domain.digits[usize::from(decimals > 0)];
        add(Grammar::number((1, digits), decimals, suffix));
        if let Some(top) = domain.top {
            let mut text = format!("{:.*}", decimals, top as f32);
            text.extend(suffix);
            add(Grammar::literal(&text));
        }
    }
    out
}

/// The number a read text says, its suffix dropped.
fn number(text: &str) -> Option<f32> {
    text.trim_end_matches(|c: char| !c.is_ascii_digit())
        .parse()
        .ok()
}

/// Where the data puts a text's line in its element: local px from the
/// rect's top-left.
#[derive(Debug, Clone, Copy, PartialEq)]
struct LineBox {
    /// The point the text hangs from, and the share of its advance left
    /// of it: 0 for text set from the left, 1 from the right.
    x: f32,
    share: f32,
    /// The line's top.
    top: f32,
}

/// The line of a text `line` px high in `on`: the alignment in the rect,
/// or the pivot of an element whose size the content decides.
fn line_box(on: &OnScreen, style: &TextStyle, line: f32) -> LineBox {
    let r = on.rect;
    let (free, pivot) = match on.element.place {
        Place::Anchored { pivot, size, .. } => ([size[0].is_none(), size[1].is_none()], pivot),
        Place::Rect(_) => ([false; 2], [0.0; 2]),
    };
    let (x, share) = match (free[0], style.h_align) {
        (true, _) => (0.0, pivot[0]),
        (_, HAlign::Left | HAlign::Justify) => (0.0, 0.0),
        (_, HAlign::Center) => (r.w / 2.0, 0.5),
        (_, HAlign::Right) => (r.w, 1.0),
    };
    let top = match (free[1], style.v_align) {
        (true, _) => -pivot[1] * line,
        (_, VAlign::Top) => 0.0,
        (_, VAlign::Center) => (r.h - line) / 2.0,
        (_, VAlign::Bottom) => r.h - line,
    };
    LineBox { x, share, top }
}

/// How far the ink of `texts` reaches above and below the baseline, px.
fn ink_rows<'t>(font: &Font, texts: impl IntoIterator<Item = &'t str>, style: &Style) -> [f32; 2] {
    let mut reach = [0.0f32; 2];
    for text in texts {
        let l = font.layout(text, style, (0.0, 0.0));
        let inked = |y: &usize| (0..l.image.w).any(|x| l.image.get(x, *y) > 0.1);
        let mut rows = (0..l.image.h).filter(inked);
        if let Some(first) = rows.next() {
            let last = rows.next_back().unwrap_or(first);
            reach[0] = reach[0].max(l.origin.1 - first as f32);
            reach[1] = reach[1].max(last as f32 + 1.0 - l.origin.1);
        }
    }
    reach
}

/// The band a text at most `advance` px long is read in: the rows its ink
/// can reach (`reach` above and below the `baseline`) and its columns,
/// with `pad` around, whole px; local (x, y, w, h). And where in the band
/// the text's hanging point and its baseline are.
fn band(
    at: &LineBox,
    baseline: f32,
    advance: f32,
    reach: [f32; 2],
    pad: [f32; 2],
) -> ([f32; 4], [f32; 2]) {
    let x = (at.x - at.share * advance - pad[0]).floor();
    let y = (baseline - reach[0] - pad[1]).floor();
    let w = (advance + 2.0 * pad[0]).ceil() + 1.0;
    let h = (reach[0] + reach[1] + 2.0 * pad[1]).ceil() + 1.0;
    ([x, y, w, h], [at.x - x, baseline - y])
}

/// How an element's text is set on its nominal pixel grid.
fn style_of(on: &OnScreen, style: &TextStyle) -> Option<Style> {
    let px = style.px?;
    (on.scale[1] > 0.0).then(|| Style {
        px: px * on.scale[1],
        spacing: style.letter_spacing * on.scale[0],
        stretch: on.scale[0] / on.scale[1],
        case: match style.case {
            spec::Case::Upper => Case::Upper,
            spec::Case::Lower => Case::Lower,
            _ => Case::AsIs,
        },
        kerning: style.kerning,
    })
}

/// A style to the tenth of a pixel and the hundredth of stretch: rows a
/// few px apart are predicted a hair apart in size, and share their
/// templates.
fn rounded(mut s: Style) -> Style {
    s.px = (s.px * 10.0).round() / 10.0;
    s.stretch = (s.stretch * 100.0).round() / 100.0;
    s.spacing = (s.spacing * 10.0).round() / 10.0;
    s
}

/// A field's templates: the digits as the ink shows them, as a clear
/// view does, and as the ink's whole range does.
struct Digits {
    style: Style,
    chars: String,
    first: [GlyphSet; 1],
    clear: [GlyphSet; 1],
    plain: [GlyphSet; 1],
}

struct Words {
    style: Style,
    /// Whether these are a row's names (the difficulty and the rock share
    /// no list with them).
    list: usize,
    vocabulary: Vocabulary,
}

/// A band as [`ScanReader::ink`] cuts it.
struct Inked {
    /// Text of any colour, 0..1.
    ink: Gray,
    /// What the ink is the upper part of: how far each pixel stands from
    /// its background towards saturation, 0..1.
    level: Gray,
    /// The band's red, green and blue, 0..255.
    rgb: [Gray; 3],
    /// Each channel's background, an opening over the ink's width, taken
    /// with the context around the band.
    bg: [Gray; 3],
}

/// A number on the panel.
struct NumberField<'h> {
    on: OnScreen<'h>,
    band: [f32; 4],
    /// Where the data hangs the text in the band, and its baseline.
    home: [f32; 2],
    /// The font size its templates are set at, px.
    px: f32,
    grammars: Vec<Grammar>,
    chars: String,
    /// Index into [`ScanReader::digits`].
    digits: usize,
    white: bool,
}

/// A text of a closed list on the panel.
struct WordField<'h> {
    on: OnScreen<'h>,
    band: [f32; 4],
    home: [f32; 2],
    px: f32,
    /// Where the data's alignment hangs the word in the band.
    hang: Hang,
    /// Index into [`ScanReader::words`].
    words: usize,
    /// The ink's opening when it is not the policy's, on the dimmest
    /// channel: text on a bar.
    open: Option<usize>,
}

struct RowFields<'h> {
    percent: NumberField<'h>,
    name: WordField<'h>,
    quality: NumberField<'h>,
}

/// A band on the frame: where its first sample is, and the steps to the
/// next sample along a row and to the next row, frame px. The card is a
/// plane seen at an angle, so the two steps differ in length and are not
/// square to each other: a similarity would leave the text a percent or
/// two off its templates' proportions.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Grid {
    pub origin: [f32; 2],
    pub right: [f32; 2],
    pub down: [f32; 2],
}

impl Grid {
    /// The grid of `band` (local to `on`'s rect) by the card's map around
    /// the band's middle, moved with `on`'s component where that sits off
    /// the card's map.
    fn of(reg: &Registration, on: &OnScreen, band: [f32; 4]) -> Self {
        let r = on.rect;
        // what `place` adds to the card's map for this element
        let middle = [r.x + r.w / 2.0, r.y + r.h / 2.0];
        let (px, py) = reg.place(on).to_screen(r.w / 2.0, r.h / 2.0);
        let by_card = reg.point(middle);
        let shift = [px - by_card[0], py - by_card[1]];
        const D: f32 = 8.0;
        let c = [r.x + band[0] + band[2] / 2.0, r.y + band[1] + band[3] / 2.0];
        let at = reg.point(c);
        let step = |d: [f32; 2]| {
            let (a, b) = (
                reg.point([c[0] - d[0], c[1] - d[1]]),
                reg.point([c[0] + d[0], c[1] + d[1]]),
            );
            [(b[0] - a[0]) / (2.0 * D), (b[1] - a[1]) / (2.0 * D)]
        };
        let (right, down) = (step([D, 0.0]), step([0.0, D]));
        let (hw, hh) = (band[2] / 2.0, band[3] / 2.0);
        Self {
            origin: [
                at[0] + shift[0] - hw * right[0] - hh * down[0],
                at[1] + shift[1] - hw * right[1] - hh * down[1],
            ],
            right,
            down,
        }
    }

    /// The grid `m` samples further out on every side.
    fn grown(&self, m: f32) -> Self {
        Self {
            origin: [
                self.origin[0] - m * (self.right[0] + self.down[0]),
                self.origin[1] - m * (self.right[1] + self.down[1]),
            ],
            ..*self
        }
    }
}

/// One field as it was read, for a workbench: where its band is and what
/// stood there, legible or not.
#[doc(hidden)]
#[derive(Debug, Clone)]
pub struct Trace {
    pub field: &'static str,
    pub row: Option<usize>,
    /// Its band on the frame and the band's size, samples.
    pub grid: Grid,
    pub size: (usize, usize),
    pub text: Option<String>,
    pub score: f32,
    pub margin: f32,
    /// What was heard beside the ink: `c` a clear view of the colour
    /// channels, `p` the ink's whole range, `1` nothing.
    pub by: char,
    /// Where it stands in the band: a number's pens' span, a name's
    /// rendering's left; and a number's baseline, a name's rendering's
    /// top.
    pub at: (f32, f32),
    pub y: f32,
    /// Where the data hangs the text in the band, and its baseline.
    pub home: [f32; 2],
    /// The font size its templates are set at, px.
    pub px: f32,
}

/// The scan panel's reader for one ship and view: everything rendered
/// once, then [`ScanReader::read`] per frame.
pub struct ScanReader<'h> {
    policy: Policy,
    viewport: [f32; 2],
    labels: Labels,
    digits: Vec<Digits>,
    words: Vec<Words>,
    /// Its list: `SCAN RESULTS`, then `SCANNING`.
    title: WordField<'h>,
    /// The labels of the values under it, each a list of one.
    labels_under: Vec<WordField<'h>>,
    rock: WordField<'h>,
    mass: NumberField<'h>,
    resistance: NumberField<'h>,
    instability: NumberField<'h>,
    difficulty: Option<WordField<'h>>,
    rows: Vec<RowFields<'h>>,
    names: Names,
}

/// Lists of [`Words`], so two fields of one style share a vocabulary only
/// when they show the same names.
const TITLES: usize = 0;
const ROCKS: usize = 1;
const DIFFICULTIES: usize = 2;
const ROW_NAMES: usize = 3;
/// And one list per label under the title, from here on.
const LABELS: usize = 4;

/// What [`ScanReader::new`] builds the fields with.
struct Build<'a, 'h> {
    hud: &'h Hud,
    fonts: &'a Fonts,
    texts: &'a HashMap<String, String>,
    policy: &'a Policy,
    digits: Vec<Digits>,
    words: Vec<Words>,
}

impl<'a, 'h> Build<'a, 'h> {
    fn missing(&self, what: &str) -> Error {
        Error::NoHud(format!("{}: the scan panel's {what}", self.hud.ship))
    }

    /// The element's face and how it is set.
    fn face(&self, on: &OnScreen<'h>) -> Result<(&'a Font, &'h TextStyle, Style), Error> {
        let path = &on.element.path;
        let style = on
            .element
            .text
            .as_ref()
            .ok_or_else(|| self.missing(&format!("{path} is no text")))?;
        let set = style_of(on, style).ok_or_else(|| self.missing(&format!("{path}'s size")))?;
        // of two faces of a name the regular one draws the HUD
        let fonts = self.fonts;
        let font = style
            .font
            .as_deref()
            .and_then(|f| fonts.faces(f).find(|f| !f.bold()).or_else(|| fonts.face(f)))
            .ok_or_else(|| self.missing(&format!("{path}'s font")))?;
        Ok((font, style, rounded(set)))
    }

    fn number(&mut self, on: &OnScreen<'h>, domain: &Domain) -> Result<NumberField<'h>, Error> {
        let (font, style, set) = self.face(on)?;
        let bound = on.element.bound.as_ref();
        let shapes: Vec<(usize, Option<char>)> = bound
            .map(shapes)
            .unwrap_or_default()
            .into_iter()
            // a suffix the install has no text for is read as a percent
            // sign: the only one the panel has
            .map(|(d, key)| {
                let suffix = key.map(|k| text(self.texts, k).and_then(|t| t.chars().next()));
                (d, suffix.map(|c| c.unwrap_or('%')))
            })
            .collect();
        if shapes.is_empty() {
            return Err(self.missing(&format!("{}'s number format", on.element.path)));
        }
        let mut grammars = grammars(&shapes, domain);
        let mut chars = String::from("0123456789");
        for c in grammars
            .iter()
            .flat_map(|g| g.chars().chars().collect::<Vec<_>>())
        {
            if !chars.contains(c) {
                chars.push(c);
            }
        }
        let digits = match self
            .digits
            .iter()
            .position(|d| d.style == set && d.chars == chars)
        {
            Some(i) => i,
            None => {
                let p = self.policy;
                self.digits.push(Digits {
                    style: set,
                    chars: chars.clone(),
                    first: [GlyphSet::render(
                        font,
                        &chars,
                        &set,
                        &p.digit_look,
                        p.digit_phases,
                    )],
                    clear: [GlyphSet::render(
                        font,
                        &chars,
                        &set,
                        &p.clear_look,
                        p.clear_phases,
                    )],
                    plain: [GlyphSet::render(
                        font,
                        &chars,
                        &set,
                        &p.plain_look,
                        p.clear_phases,
                    )],
                });
                self.digits.len() - 1
            }
        };
        // the longest text a grammar allows
        let widest = chars
            .chars()
            .filter(char::is_ascii_digit)
            .filter_map(|c| font.advance(c, &set))
            .fold(0.0, f32::max);
        let advance = grammars
            .iter()
            .map(|g| {
                g.slots
                    .iter()
                    .map(|s| {
                        let w = s
                            .chars
                            .chars()
                            .filter_map(|c| font.advance(c, &set))
                            .fold(0.0, f32::max);
                        s.max as f32 * if s.chars.len() > 1 { widest } else { w }
                    })
                    .sum::<f32>()
            })
            .fold(0.0, f32::max);
        let (asc, desc) = font.line(&set);
        let at = line_box(on, style, asc + desc);
        let reach = ink_rows(font, [chars.as_str()], &set);
        let (band, home) = band(&at, at.top + asc, advance, reach, self.policy.pad);
        let x = home[0];
        let tol = self.policy.pin_tol;
        if tol > 0.0 {
            grammars = grammars
                .into_iter()
                .map(|g| {
                    if at.share == 0.0 {
                        g.starting(x, tol)
                    } else if at.share == 1.0 {
                        g.ending(x, tol)
                    } else {
                        g
                    }
                })
                .collect();
        }
        Ok(NumberField {
            on: *on,
            band,
            home,
            px: set.px,
            grammars,
            chars,
            digits,
            white: domain.white,
        })
    }

    /// `squeeze`: the share of its height the text is drawn at (1: as the
    /// data says). `width`: the band's, where the data clips the text;
    /// else the longest word's.
    fn word(
        &mut self,
        on: &OnScreen<'h>,
        list: usize,
        words: &[&str],
        squeeze: f32,
        width: Option<f32>,
        open: Option<usize>,
    ) -> Result<WordField<'h>, Error> {
        let (font, style, set) = self.face(on)?;
        let set = rounded(Style {
            px: set.px * squeeze,
            stretch: set.stretch / squeeze,
            ..set
        });
        let p = self.policy;
        let index = match self
            .words
            .iter()
            .position(|w| w.style == set && w.list == list)
        {
            Some(i) => i,
            None => {
                let styles = p.word_sizes.map(|s| Style {
                    px: set.px * s,
                    ..set
                });
                self.words.push(Words {
                    style: set,
                    list,
                    vocabulary: Vocabulary::render(
                        font,
                        &styles,
                        &p.word_look,
                        p.word_phases,
                        words,
                    ),
                });
                self.words.len() - 1
            }
        };
        let advance = width.unwrap_or_else(|| {
            words
                .iter()
                .map(|w| font.layout(w, &set, (0.0, 0.0)).advance)
                .fold(0.0, f32::max)
        });
        let (asc, desc) = font.line(&set);
        let at = line_box(on, style, asc + desc);
        let reach = ink_rows(font, words.iter().copied(), &set);
        let (band, home) = band(&at, at.top + asc, advance, reach, p.pad);
        Ok(WordField {
            on: *on,
            band,
            home,
            px: set.px,
            hang: Hang {
                x: home[0],
                share: at.share,
                tol: p.pin_tol,
            },
            words: index,
            open,
        })
    }
}

impl<'h> ScanReader<'h> {
    /// The reader of `hud`'s scan panel as `view` sees it, with the
    /// default [`Policy`]. `texts`: the install's texts of [`keys`];
    /// `names`: what a rock and a row can be called. Renders every
    /// template: tens of ms, once.
    pub fn new(
        hud: &'h Hud,
        view: &View,
        fonts: &Fonts,
        texts: &HashMap<String, String>,
        names: &Names,
    ) -> Result<Self, Error> {
        Self::with(hud, view, fonts, texts, names, Policy::default())
    }

    /// [`ScanReader::new`] with another policy.
    pub fn with(
        hud: &'h Hud,
        view: &View,
        fonts: &Fonts,
        texts: &HashMap<String, String>,
        names: &Names,
        policy: Policy,
    ) -> Result<Self, Error> {
        // another seat's copy of the panel is not the one read
        let located = hud.locate(view).seat_copy(Mining::Mass, view.viewport);
        let mut b = Build {
            hud,
            fonts,
            texts,
            policy: &policy,
            digits: Vec::new(),
            words: Vec::new(),
        };
        let find = |id: Mining| {
            located
                .find(id)
                .copied()
                .ok_or_else(|| Error::NoHud(format!("{}: no {id:?} on screen", hud.ship)))
        };
        let label = |on: &OnScreen| on.element.key.as_deref().and_then(|k| text(texts, k));

        let (results, scanning) = (find(Mining::ScanTitle)?, find(Mining::ScanningTitle)?);
        let titles = [label(&results), label(&scanning)];
        let [Some(results_text), Some(scanning_text)] = titles else {
            return Err(b.missing("titles' texts"));
        };
        let title = b.word(
            &results,
            TITLES,
            &[results_text, scanning_text],
            1.0,
            None,
            None,
        )?;
        let mut labels_under = Vec::new();
        for (i, id) in [
            Mining::MassLabel,
            Mining::ResistanceLabel,
            Mining::InstabilityLabel,
            Mining::CompositionLabel,
        ]
        .into_iter()
        .enumerate()
        {
            // a label the install has no text for is not looked for
            if let Some(on) = located.find(id).copied()
                && let Some(text) = label(&on)
            {
                labels_under.push(b.word(&on, LABELS + i, &[text], 1.0, None, None)?);
            }
        }

        let rocks: Vec<&str> = names.rocks.iter().map(String::as_str).collect();
        let rock = b.word(&find(Mining::RockName)?, ROCKS, &rocks, 1.0, None, None)?;
        let mass = b.number(&find(Mining::Mass)?, &MASS)?;
        let resistance = b.number(&find(Mining::Resistance)?, &RESISTANCE)?;
        let instability = b.number(&find(Mining::Instability)?, &INSTABILITY)?;

        // the choice's texts, each once; an install without them reads no
        // difficulty
        let difficulty_on = find(Mining::Difficulty)?;
        let mut choices: Vec<&str> = Vec::new();
        for option in difficulty_on
            .element
            .bound
            .as_ref()
            .map_or(&[][..], |b| b.options())
        {
            if let Bound::Key(k) = option
                && let Some(t) = text(texts, k)
                && !choices.contains(&t)
            {
                choices.push(t);
            }
        }
        let difficulty = match choices.is_empty() {
            true => None,
            false => Some(b.word(
                &difficulty_on,
                DIFFICULTIES,
                &choices,
                policy.difficulty_squeeze,
                None,
                Some(policy.difficulty_open),
            )?),
        };

        let row_names: Vec<&str> = names
            .rows
            .iter()
            .chain(&names.inert)
            .map(String::as_str)
            .collect();
        // a row's name is clipped by the container it scrolls in
        let name_id = Mining::CompositionName.id();
        let clip = name_id.path.rsplit_once('/').map(|(parent, _)| ElementId {
            canvas: name_id.canvas,
            path: parent,
        });
        let mut rows = Vec::new();
        let amounts: Vec<OnScreen> = located.rows(Mining::CompositionAmount).copied().collect();
        for amount in &amounts {
            let part = |id: Mining| located.rows(id).find(|p| p.row == amount.row).copied();
            let (Some(name), Some(quality)) = (
                part(Mining::CompositionName),
                part(Mining::CompositionQuality),
            ) else {
                continue;
            };
            let width = clip
                .and_then(|id| located.rows(id).find(|p| p.row == amount.row))
                .map(|c| c.rect.x + c.rect.w - name.rect.x)
                .filter(|w| *w > 0.0);
            rows.push(RowFields {
                percent: b.number(amount, &PERCENT)?,
                name: b.word(&name, ROW_NAMES, &row_names, 1.0, width, None)?,
                quality: b.number(&quality, &QUALITY)?,
            });
        }
        let (digits, words) = (b.digits, b.words);
        Ok(Self {
            viewport: view.viewport,
            labels: Labels::prepare(&located, fonts, texts),
            digits,
            words,
            title,
            labels_under,
            rock,
            mass,
            resistance,
            instability,
            difficulty,
            rows,
            names: names.clone(),
            policy,
        })
    }

    /// The panel in `frame` (of the view's size). `hint`: the
    /// [`ScanRead::registration`] of the frame before, which makes
    /// finding the HUD a matter of a few ms; without it the whole frame
    /// is searched. A hint the HUD has moved too far from finds nothing:
    /// the next frame, without a hint, searches again.
    pub fn read(&self, frame: &Frame, hint: Option<&Registration>) -> ScanRead {
        self.read_traced(frame, hint, None)
    }

    /// [`ScanReader::read`], noting every field looked at.
    #[doc(hidden)]
    pub fn read_traced(
        &self,
        frame: &Frame,
        hint: Option<&Registration>,
        mut trace: Option<&mut Vec<Trace>>,
    ) -> ScanRead {
        let size = [frame.width() as f32, frame.height() as f32];
        if size != self.viewport {
            return ScanRead::empty(None);
        }
        let Some(reg) = register(frame, &self.labels, hint) else {
            return ScanRead::empty(None);
        };
        let p = &self.policy;
        macro_rules! on {
            ($field:literal, $row:expr) => {
                Note {
                    trace: trace.as_deref_mut(),
                    field: $field,
                    row: $row,
                }
            };
        }
        // The state: the title, and for a scan the values' labels under
        // it. The header alone stays lit without a target, so a title
        // needs a label; the sun washes out a text or two, so two labels
        // do without the title.
        let title = self.word(
            frame,
            &reg,
            &self.title,
            Fit::Band,
            p.min_label,
            on!("title", None),
        );
        let scanning = title.is_some_and(|t| t.value != 0);
        let need = if title.is_some() { 1 } else { 2 };
        let mut shown = 0;
        for label in &self.labels_under {
            if scanning || shown == need {
                break;
            }
            let found = self.word(
                frame,
                &reg,
                label,
                Fit::Window,
                p.min_label,
                on!("label", None),
            );
            shown += usize::from(found.is_some());
        }
        let state = match (scanning, shown == need) {
            (true, _) => PanelState::Scanning,
            (_, true) => PanelState::Scanned,
            _ => PanelState::NoPanel,
        };
        if state != PanelState::Scanned {
            return ScanRead {
                state,
                ..ScanRead::empty(Some(reg))
            };
        }
        // a list's word as the caller spelt it
        let spelt = |f: &WordField, r: Option<Read<usize>>| {
            let words = &self.words[f.words].vocabulary;
            r.and_then(|r| r.map(|i| Some(words.text(i).to_string())))
        };
        let rock = self.word(
            frame,
            &reg,
            &self.rock,
            Fit::Band,
            p.min_rock,
            on!("rock", None),
        );
        let rock = spelt(&self.rock, rock);
        let mass = self
            .number(frame, &reg, &self.mass, on!("mass", None))
            .and_then(|r| r.map(|t| number(&t)));
        let resistance = self
            .number(frame, &reg, &self.resistance, on!("resistance", None))
            .and_then(|r| r.map(|t| number(&t).map(|v| v as u8)));
        let instability = self
            .number(frame, &reg, &self.instability, on!("instability", None))
            .and_then(|r| r.map(|t| number(&t)));
        let difficulty = self.difficulty.as_ref().and_then(|f| {
            let r = self.word(
                frame,
                &reg,
                f,
                Fit::Band,
                p.min_difficulty,
                on!("difficulty", None),
            );
            spelt(f, r)
        });
        let mut rows: Vec<Row> = Vec::new();
        for (i, f) in self.rows.iter().enumerate() {
            let percent = self
                .number(frame, &reg, &f.percent, on!("percent", Some(i)))
                .and_then(|r| r.map(|t| number(&t)));
            let found = self.word(
                frame,
                &reg,
                &f.name,
                Fit::Band,
                p.min_row_name,
                on!("name", Some(i)),
            );
            let name = spelt(&f.name, found);
            // a row has a share and a name; what follows the list has
            // neither (one of them may be under a world marker)
            if percent.is_none() && name.is_none() {
                break;
            }
            let quality = self
                .number(frame, &reg, &f.quality, on!("quality", Some(i)))
                .and_then(|r| r.map(|t| number(&t).map(|v| v as u16)));
            let last =
                !rows.is_empty() && name.as_ref().map(|n| &n.value) == self.names.inert.as_ref();
            rows.push(Row {
                percent,
                name,
                quality,
            });
            if last {
                break;
            }
        }
        let read = ScanRead {
            state,
            registration: Some(reg),
            rock,
            mass,
            resistance,
            instability,
            difficulty,
            rows,
        };
        let (labels, rms) = p.sure_registration;
        if reg_holds(read.registration.as_ref(), labels, rms) {
            read
        } else {
            read.unsure()
        }
    }

    /// The band's ink, cut with the context its opening needs around it,
    /// on each colour channel against that channel's own background
    /// ([`Features::ink_of`]): what shows white text over a bright sky.
    fn ink(&self, frame: &Frame, grid: &Grid, (w, h): (usize, usize)) -> Inked {
        let p = &self.policy.ink;
        let m = p.open / 2;
        let around = (w + 2 * m, h + 2 * m);
        let wide = grid.grown(m as f32);
        let rgb =
            [Channel::Red, Channel::Green, Channel::Blue].map(|c| cut(frame, &wide, around, c));
        let bg = rgb
            .each_ref()
            .map(|c| Features::background(c, p.open).crop(m, m, w, h));
        let rgb = rgb.map(|c| c.crop(m, m, w, h));
        self.inked(rgb, bg)
    }

    /// The band `grid` cuts, against the backgrounds of a band of the same
    /// size a fraction of a pixel aside ([`ScanReader::ink`]'s): no context
    /// is cut for them.
    fn ink_aside(&self, frame: &Frame, grid: &Grid, size: (usize, usize), bg: &[Gray; 3]) -> Inked {
        let rgb = [Channel::Red, Channel::Green, Channel::Blue].map(|c| cut(frame, grid, size, c));
        self.inked(rgb, bg.clone())
    }

    /// The ink of the channels `rgb` over their backgrounds `bg`: on each
    /// channel against its own, the most of the three.
    fn inked(&self, rgb: [Gray; 3], bg: [Gray; 3]) -> Inked {
        let p = &self.policy.ink;
        // the whole way from the background to saturation; the ink is its
        // upper part
        let whole = InkParams {
            lo: 0.0,
            hi: 1.0,
            ..*p
        };
        let mut level = Features::ink_against(&rgb[0], &bg[0], &whole);
        for k in 1..3 {
            let other = Features::ink_against(&rgb[k], &bg[k], &whole);
            for (l, o) in level.v.iter_mut().zip(&other.v) {
                *l = l.max(*o);
            }
        }
        Inked {
            ink: level.ramp(p.lo, p.hi),
            level,
            rgb,
            bg,
        }
    }

    /// The field's text: read on the ink under its grammars, then decided
    /// by the ink and a second view of the band together
    /// ([`decide`]): a clear view of its colour channels where it has
    /// one, else the ink's whole range; both again on the band cut at
    /// [`Policy::cuts`].
    fn number(
        &self,
        frame: &Frame,
        reg: &Registration,
        f: &NumberField,
        note: Note,
    ) -> Option<Read<String>> {
        let p = &self.policy;
        let (grid, size) = (Grid::of(reg, &f.on, f.band), f.size());
        let Inked {
            ink,
            level,
            rgb,
            bg,
        } = self.ink(frame, &grid, size);
        let sets = &self.digits[f.digits];
        let first = Line::new(&ink, &sets.first[0], &f.chars, &p.glyph).read_any(&f.grammars);
        let Some((gi, first)) = first else {
            note.none(grid, f);
            return None;
        };
        // clutter beside the value is no digit of it
        let (first, strangers) = first.trimmed(&f.grammars[gi], p.glyph.stranger);
        // where the text is, a pixel around: a neighbour's text is not
        // this text's colour
        let (x0, x1) = first.span();
        let cols = (x0 - 1.0).max(0.0) as usize..(x1 + 2.0) as usize;
        let how = ClearParams {
            channels: if f.white {
                p.white_channels
            } else {
                p.clear.channels
            },
            ..p.clear
        };
        // the second view: other pixels' word where a channel is
        // unclipped, else the same ink with its holes kept
        // the ink's backgrounds where the openings agree: cut with the
        // band's context, and shared by the cuts aside
        let clear_bg = if how.open == p.ink.open {
            bg.clone()
        } else {
            rgb.each_ref().map(|c| Features::background(c, how.open))
        };
        let clear = clear_view_against(channels(&rgb), channels(&clear_bg), &ink, cols.clone(), &how);
        let second = match &clear {
            Some(view) => Some((view.clone(), &sets.clear[..], 'c')),
            None => plain_view(&level, &ink, cols.clone(), &p.clear)
                .map(|v| (v, &sets.plain[..], 'p')),
        };
        // Both views again on the band cut a fraction of a pixel aside.
        // Two digits that differ by a hole or a gap a pixel wide (8 and 9,
        // 6 and 0) are told apart by hundredths of a score, and which one
        // leads on a view turns on how the band falls on the frame's
        // pixels: a view whose registration moved by a hundredth of a
        // pixel read the other digit, and as surely. A digit is what the
        // views of every cut make of it together, and a read is sure only
        // where all of them agree.
        let mut aside: Vec<(Gray, &[GlyphSet], (f32, f32))> = Vec::new();
        for &[sx, sy] in &p.cuts {
            let moved = Grid {
                origin: [0, 1].map(|k| grid.origin[k] + sx * grid.right[k] + sy * grid.down[k]),
                ..grid
            };
            let Inked { ink, level, rgb, .. } = self.ink_aside(frame, &moved, size, &bg);
            let view = match &clear {
                Some(_) => {
                    clear_view_against(channels(&rgb), channels(&clear_bg), &ink, cols.clone(), &how)
                }
                    .map(|v| (v, &sets.clear[..])),
                None => plain_view(&level, &ink, cols.clone(), &p.clear).map(|v| (v, &sets.plain[..])),
            };
            aside.push((ink, &sets.first[..], (sx, sy)));
            aside.extend(view.map(|(v, s)| (v, s, (sx, sy))));
        }
        let mut witnesses = vec![Witness {
            band: &ink,
            sets: &sets.first[..],
            shift: (0.0, 0.0),
        }];
        if let Some((band, sets, _)) = &second {
            witnesses.push(Witness {
                band,
                sets,
                shift: (0.0, 0.0),
            });
        }
        witnesses.extend(aside.iter().map(|(band, sets, shift)| Witness {
            band,
            sets,
            shift: *shift,
        }));
        let verdict = decide(&first, &f.grammars[gi], &witnesses, &p.glyph, p.clear_floor);
        let by = match (&verdict, &second) {
            (Some(v), Some((.., by))) if v.heard[1] => *by,
            _ => '1',
        };
        // sure takes every view of every cut reading every glyph alike, and
        // a line nothing was cut off
        let agreed = strangers == 0
            && verdict
                .as_ref()
                .is_some_and(|v| v.unanimous && v.heard.iter().all(|h| *h) && v.heard.len() > 1);
        // a literal (quality 1000, 100%) is as sure as its glyphs are clear
        // of the digits that could stand there: on small text a three-digit
        // value with a stray mark beside it reads as the literal, and well
        let rival = f.grammars[gi].is_literal().then(|| {
            let freed = f.grammars[gi].freed();
            decide(&first, &freed, &witnesses, &p.glyph, p.clear_floor)
        });
        let line = verdict.map_or(first, |v| v.line);
        let (score, mut margin) = (line.score(), line.margin());
        if let Some(rival) = rival {
            margin = match rival {
                Some(r) if r.line.text == line.text => margin.min(r.line.margin()),
                _ => 0.0,
            };
        }
        let y = line.glyphs.first().map_or(0.0, |g| g.y);
        note.add(grid, f, Some(&line.text), score, margin, by, line.span(), y);
        if score < p.min_number {
            return None;
        }
        Some(Read {
            value: line.text,
            score,
            margin,
            sure: agreed
                && score >= p.sure_digits[0]
                && margin >= if by == 'p' { p.sure_plain } else { p.sure_digits[1] },
        })
    }

    /// The index of the field's list that stands in it, when it scores
    /// `min`.
    fn word(
        &self,
        frame: &Frame,
        reg: &Registration,
        f: &WordField,
        fit: Fit,
        min: f32,
        note: Note,
    ) -> Option<Read<usize>> {
        let p = &self.policy;
        let (grid, size) = (Grid::of(reg, &f.on, f.band), f.size());
        let ink = match f.open {
            None => self.ink(frame, &grid, size).ink,
            Some(open) => {
                let [r, g, b] = [Channel::Red, Channel::Green, Channel::Blue]
                    .map(|c| cut(frame, &grid, size, c));
                let mut dim = r;
                for (v, (g, b)) in dim.v.iter_mut().zip(g.v.iter().zip(&b.v)) {
                    *v = v.min(*g).min(*b);
                }
                Features::ink(&dim, &InkParams { open, ..p.ink })
            }
        };
        let words = &self.words[f.words].vocabulary;
        let m = words.best_hung(&ink, fit, &f.hang);
        let Some(m) = m else {
            note.none(grid, f);
            return None;
        };
        let text = (m.score >= min).then(|| words.text(m.index));
        let at = (m.x as f32, m.x as f32);
        note.add(grid, f, text, m.score, m.margin, '1', at, m.y as f32);
        text.map(|_| Read {
            value: m.index,
            score: m.score,
            margin: m.margin,
            sure: m.score >= p.sure_words[0] && m.margin >= p.sure_words[1],
        })
    }
}

/// Where a field's [`Trace`] goes, when one is kept.
struct Note<'t> {
    trace: Option<&'t mut Vec<Trace>>,
    field: &'static str,
    row: Option<usize>,
}

impl Note<'_> {
    #[allow(clippy::too_many_arguments)]
    fn add(
        self,
        grid: Grid,
        field: &impl Field,
        text: Option<&str>,
        score: f32,
        margin: f32,
        by: char,
        at: (f32, f32),
        y: f32,
    ) {
        if let Some(t) = self.trace {
            t.push(Trace {
                field: self.field,
                row: self.row,
                grid,
                size: field.size(),
                home: field.home(),
                px: field.px(),
                text: text.map(str::to_string),
                score,
                margin,
                by,
                at,
                y,
            });
        }
    }

    fn none(self, grid: Grid, field: &impl Field) {
        self.add(grid, field, None, 0.0, 0.0, '1', (0.0, 0.0), 0.0);
    }
}

/// A field's band and where the data hangs its text in it.
trait Field {
    fn band(&self) -> [f32; 4];
    fn home(&self) -> [f32; 2];
    /// The font size its templates are set at, px.
    fn px(&self) -> f32;

    /// The band's size, samples.
    fn size(&self) -> (usize, usize) {
        let [_, _, w, h] = self.band();
        (w as usize, h as usize)
    }
}

impl Field for NumberField<'_> {
    fn band(&self) -> [f32; 4] {
        self.band
    }

    fn home(&self) -> [f32; 2] {
        self.home
    }

    fn px(&self) -> f32 {
        self.px
    }
}

impl Field for WordField<'_> {
    fn band(&self) -> [f32; 4] {
        self.band
    }

    fn home(&self) -> [f32; 2] {
        self.home
    }

    fn px(&self) -> f32 {
        self.px
    }
}

/// The three channels of a band, borrowed.
fn channels(rgb: &[Gray; 3]) -> [&Gray; 3] {
    rgb.each_ref()
}

/// The frame on a band's grid.
fn cut(frame: &Frame, grid: &Grid, size: (usize, usize), channel: Channel) -> Gray {
    frame.patch_along(grid.origin, grid.right, grid.down, size, channel)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_registration_few_labels_hold_leaves_no_read_sure() {
        let sure = |v: f32| {
            Some(Read {
                value: v,
                score: 0.9,
                margin: 0.5,
                sure: true,
            })
        };
        let word = |w: &str| {
            Some(Read {
                value: w.to_string(),
                score: 0.9,
                margin: 0.5,
                sure: true,
            })
        };
        let read = ScanRead {
            state: PanelState::Scanned,
            rock: word("ROCK"),
            mass: sure(2423.0),
            resistance: sure(36.0).map(|r| r.map(|v| Some(v as u8)).unwrap()),
            instability: sure(1.5),
            difficulty: word("EASY"),
            rows: vec![Row {
                percent: sure(9.56),
                name: word("COPPER (ORE)"),
                quality: sure(742.0).map(|r| r.map(|v| Some(v as u16)).unwrap()),
            }],
            ..ScanRead::empty(None)
        };
        assert!(!reg_holds(None, 0, f32::INFINITY));
        let read = read.unsure();
        let flags = [
            read.rock.as_ref().map(|r| r.sure),
            read.mass.as_ref().map(|r| r.sure),
            read.resistance.as_ref().map(|r| r.sure),
            read.instability.as_ref().map(|r| r.sure),
            read.difficulty.as_ref().map(|r| r.sure),
            read.rows[0].percent.as_ref().map(|r| r.sure),
            read.rows[0].name.as_ref().map(|r| r.sure),
            read.rows[0].quality.as_ref().map(|r| r.sure),
        ];
        assert_eq!(flags, [Some(false); 8]);
        // the values themselves stay
        assert_eq!(read.mass.map(|r| r.value), Some(2423.0));
    }

    #[test]
    fn a_number_is_parsed_without_its_unit() {
        assert_eq!(number("44%"), Some(44.0));
        assert_eq!(number("9.78%"), Some(9.78));
        assert_eq!(number("1536"), Some(1536.0));
        assert_eq!(number("%"), None);
    }

    #[test]
    fn a_domain_caps_the_digits_and_adds_its_top_value() {
        // a percent row: two digits before the point, or the full 100.00%
        let g = grammars(&[(2, Some('%'))], &PERCENT);
        assert_eq!(
            g,
            vec![
                Grammar::number((1, 2), 2, Some('%')),
                Grammar::literal("100.00%")
            ]
        );
        // mass: whole (up to six digits) or with two decimals (up to four)
        let g = grammars(&[(2, None), (0, None)], &MASS);
        assert_eq!(
            g,
            vec![
                Grammar::number((1, 4), 2, None),
                Grammar::number((1, 6), 0, None)
            ]
        );
        // the same shape twice is one grammar
        assert_eq!(grammars(&[(0, None), (0, None)], &QUALITY).len(), 2);
    }

    #[test]
    fn a_band_holds_the_text_and_says_where_it_hangs() {
        // set from the left at x 0, baseline 14, 50 px long
        let left = LineBox {
            x: 0.0,
            share: 0.0,
            top: 0.0,
        };
        let (b, home) = band(&left, 14.0, 50.0, [12.0, 3.0], [6.0, 3.0]);
        assert_eq!(b, [-6.0, -1.0, 63.0, 22.0]);
        assert_eq!(home, [6.0, 15.0]);
        // set from the right: the band lies left of the hanging point
        let right = LineBox {
            x: 0.0,
            share: 1.0,
            top: 0.0,
        };
        let (b, home) = band(&right, 14.0, 50.0, [12.0, 3.0], [6.0, 3.0]);
        assert_eq!(b[0], -56.0);
        assert_eq!(home[0], 56.0);
    }

    #[test]
    fn a_read_keeps_its_scores_when_its_value_is_mapped() {
        let r = Read {
            value: "44%",
            score: 0.9,
            margin: 0.5,
            sure: true,
        };
        let n = r.map(number).unwrap();
        assert_eq!((n.value, n.score, n.margin, n.sure), (44.0, 0.9, 0.5, true));
        let r = Read {
            value: "%",
            score: 0.9,
            margin: 0.5,
            sure: true,
        };
        assert!(r.map(number).is_none());
    }

    /// Against the user's install and one screenshot of a scanned rock:
    /// `SCREENSCAN_P4K` names the `Data.p4k`, `SCREENSCAN_SHOT` the image
    /// (`SCREENSCAN_SHIP`, default `DRAK_Golem`; `SCREENSCAN_FOV`, default
    /// 65; `SCREENSCAN_CACHE` for the cooked data, default the temp dir).
    #[test]
    #[ignore = "needs the game install and a screenshot: set SCREENSCAN_P4K and SCREENSCAN_SHOT"]
    fn a_scanned_panel_is_read_and_tracked() {
        use crate::read::register::texts_from;
        use crate::{Body, EyeFrom};
        use std::path::PathBuf;

        let var = |k: &str| std::env::var(k).ok();
        let p4k = PathBuf::from(var("SCREENSCAN_P4K").expect("set SCREENSCAN_P4K"));
        let shot = var("SCREENSCAN_SHOT").expect("set SCREENSCAN_SHOT");
        let ship = var("SCREENSCAN_SHIP").unwrap_or_else(|| "DRAK_Golem".into());
        let fov = var("SCREENSCAN_FOV").map_or(65.0, |f| f.parse().unwrap());
        let cache = var("SCREENSCAN_CACHE").map_or_else(std::env::temp_dir, PathBuf::from);

        let img = image::open(&shot).unwrap().to_rgba8();
        let (w, h) = (img.width() as usize, img.height() as usize);
        let frame = Frame::rgba(img.as_raw(), w, h).unwrap();
        let hud = Hud::cook(&ship, &cache).unwrap();
        let fonts = Fonts::load_from(&p4k).unwrap();
        let texts = texts_from(&p4k, keys(&hud)).unwrap();
        let view = View {
            eye: EyeFrom::Body(Body::Female),
            seat: None,
            vertical_fov: fov,
            viewport: [w as f32, h as f32],
            eye_correction: 0.0,
        };
        let reader = ScanReader::new(&hud, &view, &fonts, &texts, &Names::default()).unwrap();

        let cold = reader.read(&frame, None);
        assert_eq!(cold.state, PanelState::Scanned);
        assert!(cold.mass.is_some() && cold.resistance.is_some() && cold.instability.is_some());
        assert!(!cold.rows.is_empty());
        let tracked = reader.read(&frame, cold.registration.as_ref());
        assert_eq!(tracked.state, PanelState::Scanned);
        assert_eq!(tracked.mass.map(|m| m.value), cold.mass.map(|m| m.value));
    }
}
