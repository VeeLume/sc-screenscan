//! What the data says about an element beyond its place: how its text is
//! drawn, what the text is bound to, how a list repeats it, and stable ids
//! for the elements a reader asks for by name.
//!
//! These are this crate's own types: a cooked [`Hud`](crate::Hud) is read
//! back without sc-holotable, so nothing of it may leak into them.

use sc_holotable::asset::{FontConfig, Guid, RecordCollection};
use sc_holotable::ui as data;
use serde::{Deserialize, Serialize};

/// How a text element draws its text. Sizes are in card pixels, with the
/// element's [`scale`](crate::Element::scale) already applied: multiply by
/// [`OnScreen::scale`](crate::OnScreen::scale) for screen pixels.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextStyle {
    /// The face's name in the font movie ([`Hud::font_movie`](crate::Hud)),
    /// e.g. `Audimat Mono`. `None`: the data names no font style, or the
    /// font map has no face for its alias.
    pub font: Option<String>,
    /// The font size (em). `None`: the data does not decide it.
    pub px: Option<f32>,
    pub case: Case,
    /// Where the text sits in the element's rect. For an auto-sized text
    /// that is the side its box grows from (its pivot), not the alignment
    /// the widget names: the game does not draw by that one.
    pub h_align: HAlign,
    pub v_align: VAlign,
    /// Extra space between letters.
    pub letter_spacing: f32,
    /// Whether pair kerning is applied.
    pub kerning: bool,
    /// Whether the box grows with the text, horizontally and vertically:
    /// where it does, the element's rect is the box it was designed in,
    /// not the text's extent, and the text sits in it by the alignment.
    pub auto_size: [bool; 2],
    /// The text's own colour, where the widget sets one. A binding on the
    /// element's [`fill`](crate::Element::fill) overrides it at runtime.
    /// `None` for a text field: its colour is its host's parameter.
    pub color: Option<Color>,
}

/// A colour as the data gives it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Color {
    /// `[r, g, b, a]`, sRGB.
    Solid([u8; 4]),
    /// A role of the style the element is drawn under (`Bright`,
    /// `Critical`, ...), at this opacity: the ship's brand style has it in
    /// [`Hud::palette`](crate::Hud::palette).
    Role { role: String, alpha: f32 },
    /// A colour the data layer does not resolve.
    Unknown,
}

/// The colour a binding picks at runtime: the option whose integer the
/// selector evaluates to, else the default. The scan panel's instability
/// and resistance pick -1 (green), 0 (`Bright`) or 1 (`Critical`) as the
/// shown value is below, equal to or above the unmodified one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ColorSwitch {
    pub selector: Value,
    pub options: Vec<(i64, Color)>,
    pub default: Option<Color>,
}

impl ColorSwitch {
    /// The colour for the runtime variables `lookup` gives; `None` when
    /// the selector does not evaluate.
    pub fn pick(&self, lookup: &dyn Fn(&str) -> Option<f64>) -> Option<&Color> {
        let n = self.selector.eval(lookup)?;
        self.options
            .iter()
            .find(|(k, _)| *k as f64 == n)
            .map(|(_, c)| c)
            .or(self.default.as_ref())
    }
}

/// How an element is drawn bent along a circle. Its place is the flat
/// rect; the game bends it when drawing.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Curve {
    /// The part of a full circle the element's length bends through.
    pub fraction: f32,
    /// The axis it bends about.
    pub axis: CurveAxis,
}

impl Curve {
    /// The chord over the length bent: `sin(πf) / (πf)`.
    pub fn chord(&self) -> f32 {
        let a = std::f32::consts::PI * self.fraction.abs();
        if a < 1e-6 { 1.0 } else { a.sin() / a }
    }
}

/// The axis a [`Curve`] bends about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CurveAxis {
    X,
    Y,
    /// The card's normal: the element bends within the card's plane (the
    /// mining HUD's arcs).
    Z,
    /// One the data layer does not know.
    Other,
}

/// A number, integer or boolean computed at runtime from the game's
/// variables (booleans are 1 and 0): what a formatted number shows, what
/// picks a choice or a colour.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Value {
    /// A runtime variable by its binding path (`depositinstability`).
    Variable(String),
    /// A parameter of the component, set by its host; `default` without.
    Parameter {
        name: String,
        default: f64,
    },
    Constant(f64),
    Arithmetic {
        op: Arithmetic,
        lhs: Box<Value>,
        rhs: Box<Value>,
    },
    Clamp {
        input: Box<Value>,
        min: Box<Value>,
        max: Box<Value>,
    },
    /// Rounded to `places` decimals.
    Round {
        places: u32,
        input: Box<Value>,
    },
    Compare {
        op: Comparison,
        lhs: Box<Value>,
        rhs: Box<Value>,
    },
    /// Every input holds.
    All(Vec<Value>),
    /// Any input holds.
    Any(Vec<Value>),
    Not(Box<Value>),
    Select {
        condition: Box<Value>,
        if_true: Box<Value>,
        if_false: Box<Value>,
    },
    /// The result of the first statement whose conditions all hold on
    /// `input`, else `default` (the difficulty's 0..4).
    Classify {
        input: Box<Value>,
        statements: Vec<Statement>,
        default: i64,
    },
    /// A computation the data layer does not describe.
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Arithmetic {
    Add,
    Sub,
    Mul,
    Div,
    Min,
    Max,
    Mod,
    Pow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Comparison {
    Equal,
    NotEqual,
    Greater,
    GreaterOrEqual,
    Less,
    LessOrEqual,
}

impl Comparison {
    pub fn holds(self, lhs: f64, rhs: f64) -> bool {
        match self {
            Self::Equal => lhs == rhs,
            Self::NotEqual => lhs != rhs,
            Self::Greater => lhs > rhs,
            Self::GreaterOrEqual => lhs >= rhs,
            Self::Less => lhs < rhs,
            Self::LessOrEqual => lhs <= rhs,
        }
    }
}

/// One statement of a [`Value::Classify`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Statement {
    /// `input op value`, all of which must hold.
    pub conditions: Vec<(Comparison, f64)>,
    pub result: i64,
}

impl Value {
    /// The value for the runtime variables `lookup` gives (a parameter is
    /// looked up by its name and falls back to its default). `None` when a
    /// variable is unknown or the computation is [`Value::Unknown`].
    pub fn eval(&self, lookup: &dyn Fn(&str) -> Option<f64>) -> Option<f64> {
        let truth = |b: bool| if b { 1.0 } else { 0.0 };
        Some(match self {
            Self::Variable(v) => lookup(v)?,
            Self::Parameter { name, default } => lookup(name).unwrap_or(*default),
            Self::Constant(c) => *c,
            Self::Arithmetic { op, lhs, rhs } => {
                let (a, b) = (lhs.eval(lookup)?, rhs.eval(lookup)?);
                match op {
                    Arithmetic::Add => a + b,
                    Arithmetic::Sub => a - b,
                    Arithmetic::Mul => a * b,
                    Arithmetic::Div => a / b,
                    Arithmetic::Min => a.min(b),
                    Arithmetic::Max => a.max(b),
                    Arithmetic::Mod => a % b,
                    Arithmetic::Pow => a.powf(b),
                }
            }
            Self::Clamp { input, min, max } => input
                .eval(lookup)?
                .max(min.eval(lookup)?)
                .min(max.eval(lookup)?),
            Self::Round { places, input } => {
                let k = 10f64.powi(i32::try_from(*places).ok()?);
                (input.eval(lookup)? * k).round() / k
            }
            Self::Compare { op, lhs, rhs } => truth(op.holds(lhs.eval(lookup)?, rhs.eval(lookup)?)),
            Self::All(inputs) => {
                let mut all = true;
                for i in inputs {
                    all &= i.eval(lookup)? != 0.0;
                }
                truth(all)
            }
            Self::Any(inputs) => {
                let mut any = false;
                for i in inputs {
                    any |= i.eval(lookup)? != 0.0;
                }
                truth(any)
            }
            Self::Not(input) => truth(input.eval(lookup)? == 0.0),
            Self::Select {
                condition,
                if_true,
                if_false,
            } => {
                if condition.eval(lookup)? != 0.0 {
                    if_true.eval(lookup)?
                } else {
                    if_false.eval(lookup)?
                }
            }
            Self::Classify {
                input,
                statements,
                default,
            } => {
                let x = input.eval(lookup)?;
                statements
                    .iter()
                    .find(|s| s.conditions.iter().all(|(op, v)| op.holds(x, *v)))
                    .map_or(*default, |s| s.result) as f64
            }
            Self::Unknown => return None,
        })
    }
}

/// Letter case applied before drawing. A value the data layer does not
/// know reads as `None`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Case {
    None,
    Upper,
    Lower,
    Pascal,
    Camel,
}

/// Horizontal alignment in the element's box. A value the data layer does
/// not know reads as `Left`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HAlign {
    Left,
    Center,
    Right,
    Justify,
}

/// Vertical alignment in the element's box. A value the data layer does
/// not know reads as `Top`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VAlign {
    Top,
    Center,
    Bottom,
}

/// What a text set at runtime is made of: enough to know which characters
/// can appear, not the value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Bound {
    /// Free text from the named runtime variable (`depositname`).
    Variable(String),
    /// A fixed text, by localisation key.
    Key(String),
    /// A formatted number.
    Number {
        format: NumberFormat,
        /// The runtime variable it shows, where the data names one.
        variable: Option<String>,
        /// The whole computation of the number shown (the instability:
        /// the deposit's value times the laser's modifier while that
        /// applies).
        value: Value,
    },
    /// Parts drawn one after another (a number, then `%`).
    Join {
        parts: Vec<Bound>,
        /// Whether a space separates them.
        space: bool,
    },
    /// One of several texts, picked at runtime: the option whose `when`
    /// the selector evaluates to (a boolean picks `Some(1)` or `Some(0)`),
    /// else the one whose `when` is `None`.
    Choice {
        options: Vec<Bound>,
        /// Per option, the integer that picks it.
        when: Vec<Option<i64>>,
        selector: Value,
    },
    /// The input with its case changed.
    Case { case: Case, input: Box<Bound> },
    /// Set by the canvas hosting this component; the key is what it shows
    /// when the host sets nothing.
    Parameter { name: String, default: String },
    /// A binding the data layer does not describe.
    Unknown,
}

impl Bound {
    /// The first number format in the text, reading order.
    pub fn number(&self) -> Option<&NumberFormat> {
        match self {
            Self::Number { format, .. } => Some(format),
            Self::Join { parts, .. } | Self::Choice { options: parts, .. } => {
                parts.iter().find_map(Self::number)
            }
            Self::Case { input, .. } => input.number(),
            _ => None,
        }
    }

    /// The key of the fixed text drawn right after the first number
    /// (`@ea_ui_SymbolPercentage` for a percentage).
    pub fn suffix(&self) -> Option<&str> {
        match self {
            Self::Join { parts, .. } => {
                let at = parts.iter().position(|p| matches!(p, Self::Number { .. }));
                match at.and_then(|i| parts.get(i + 1)) {
                    Some(Self::Key(k)) => Some(k),
                    _ => parts.iter().find_map(Self::suffix),
                }
            }
            Self::Choice { options, .. } => options.iter().find_map(Self::suffix),
            Self::Case { input, .. } => input.suffix(),
            _ => None,
        }
    }

    /// The texts a runtime choice picks from; empty without a choice.
    pub fn options(&self) -> &[Bound] {
        match self {
            Self::Choice { options, .. } => options,
            Self::Case { input, .. } => input.options(),
            _ => &[],
        }
    }
}

/// How a number becomes text.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum NumberFormat {
    Decimal {
        /// Digits after the decimal point.
        places: u32,
        /// Minimum digits before it (leading zeros).
        min_digits: u32,
        /// Whether trailing zeros after the point are kept.
        trailing_zeros: bool,
        /// Whether thousands separators are drawn (`60,000`).
        separators: bool,
    },
    Integer {
        /// Minimum digits (leading zeros).
        min_digits: u32,
        separators: bool,
    },
    /// Scaled to an SI prefix (`1.2 k`).
    SiUnit {
        places: u32,
        separators: bool,
        /// The unit, as the data spells it (`None`, `Meter`).
        unit: String,
        /// A prefix the data forces; `None`: picked by magnitude.
        prefix: Option<String>,
    },
    Currency {
        significant_figures: u32,
        places: u32,
        separators: bool,
    },
    /// Metres or kilometres, with the unit.
    Distance {
        places: u32,
        /// Whether a space separates value and unit.
        space: bool,
    },
    Time {
        /// Whether it reads as a clock (`12:34`).
        clock: bool,
    },
}

/// How a list repeats an element: its place is the first row; row `n`
/// (0-based) sits on line `n / per_line` at position `n % per_line`, all on
/// one line without `per_line`. Steps are in card pixels.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Repeat {
    /// From one row to the next on a line.
    pub step: [f32; 2],
    /// Rows per line before the list wraps.
    pub per_line: Option<u32>,
    /// From one line to the next.
    pub line_step: [f32; 2],
    /// How many rows [`Hud::locate`](crate::Hud::locate) places: the rows
    /// the list's box holds at this step (one that only starts in it
    /// included), or [`Repeat::MAX_ROWS`] where the data fixes no box. The
    /// game fills as many as its runtime array has, which no record says.
    pub rows: u32,
}

impl Repeat {
    /// The rows placed for a list whose box the data does not fix.
    pub const MAX_ROWS: u32 = 8;

    /// Row `n`'s offset from the first, card pixels.
    pub fn offset(&self, n: u32) -> [f32; 2] {
        let (line, col) = match self.per_line {
            Some(k) if k > 0 => (n / k, n % k),
            _ => (0, n),
        };
        let (line, col) = (line as f32, col as f32);
        [
            col * self.step[0] + line * self.line_step[0],
            col * self.step[1] + line * self.line_step[1],
        ]
    }

    /// The rows a list's box of `size` holds, a row that only starts in
    /// it included: its extent along the step over the step, or with
    /// `per_line` that many per line that fits.
    pub(crate) fn rows_in(
        step: [f32; 2],
        per_line: Option<u32>,
        line_step: [f32; 2],
        size: Option<[f32; 2]>,
    ) -> u32 {
        let (along, each) = match per_line {
            Some(k) if k > 0 => (line_step, k),
            _ => (step, 1),
        };
        let axis = if along[1].abs() >= along[0].abs() {
            1
        } else {
            0
        };
        match size {
            Some(size) if along[axis].abs() > f32::EPSILON && size[axis] > 0.0 => {
                // a hair under a whole row is a whole row
                let n = (size[axis] / along[axis].abs() - 1e-3).ceil().max(1.0) as u32;
                (n * each).min(64)
            }
            _ => Self::MAX_ROWS,
        }
    }
}

/// An element's identity across builds: the record name of the canvas it
/// belongs to and its path in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ElementId<'a> {
    pub canvas: &'a str,
    pub path: &'a str,
}

/// The mining HUD's elements a reader asks for, by what they show. The
/// same component canvases sit on every mining ship's dashboard, so one id
/// serves the Golem and the Hyun alike.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Mining {
    /// The scan panel's `SCAN RESULTS` title.
    ScanTitle,
    /// Its `SCANNING` title, on the same spot while a scan runs.
    ScanningTitle,
    /// The rock's name, under the title.
    RockName,
    MassLabel,
    Mass,
    ResistanceLabel,
    Resistance,
    InstabilityLabel,
    Instability,
    /// The difficulty forecast (`EASY`, `IMPOSSIBLE`, ...).
    Difficulty,
    /// The `COMPOSITION` heading.
    CompositionLabel,
    /// The rock's volume, right of the heading.
    Volume,
    /// The composition list's box.
    CompositionList,
    /// One per composition row: the share, the ore's name, its quality.
    CompositionAmount,
    CompositionName,
    CompositionQuality,
    /// The charge arc: its whole track, flat (the game bends it).
    ChargeArc,
    /// Its three stretches, top to bottom, and the bar that fills.
    ChargeOvercharge,
    ChargeOptimal,
    ChargeDeposit,
    ChargeBar,
    /// The arc's `CHARGE LEVEL` title.
    ChargeTitle,
    /// The laser throttle readout: its percentage and its title.
    LaserPercentage,
    LaserTitle,
    /// The extraction readout, in the throttle's place while extracting.
    ExtractionPercentage,
    ExtractionTitle,
    /// The extraction-mode arc's title, in the charge arc's place.
    ExtractionArcTitle,
    /// The mode switch at the centre: its label and the two mode icons.
    ModeLabel,
    ModeFracture,
    ModeExtraction,
    /// The laser panel's titles, one per mode.
    LaserPanelFracture,
    LaserPanelExtraction,
}

impl Mining {
    /// Every id, for a reader that walks them.
    pub const ALL: [Self; 32] = [
        Self::ScanTitle,
        Self::ScanningTitle,
        Self::RockName,
        Self::MassLabel,
        Self::Mass,
        Self::ResistanceLabel,
        Self::Resistance,
        Self::InstabilityLabel,
        Self::Instability,
        Self::Difficulty,
        Self::CompositionLabel,
        Self::Volume,
        Self::CompositionList,
        Self::CompositionAmount,
        Self::CompositionName,
        Self::CompositionQuality,
        Self::ChargeArc,
        Self::ChargeOvercharge,
        Self::ChargeOptimal,
        Self::ChargeDeposit,
        Self::ChargeBar,
        Self::ChargeTitle,
        Self::LaserPercentage,
        Self::LaserTitle,
        Self::ExtractionPercentage,
        Self::ExtractionTitle,
        Self::ExtractionArcTitle,
        Self::ModeLabel,
        Self::ModeFracture,
        Self::ModeExtraction,
        Self::LaserPanelFracture,
        Self::LaserPanelExtraction,
    ];

    /// Where the data has it.
    pub const fn id(self) -> ElementId<'static> {
        const SCAN: &str = "HUD_Base_MiningScanResultsComponent";
        const POWER: &str = "HUD_Base_MiningPowerComponent";
        const THROTTLE: &str = "HUD_Base_MiningThrottleComponent";
        const SPEED: &str = "HUD_Base_ExtractionSpeedComponent";
        const MODE: &str = "HUD_Base_MiningMode";
        const LASER: &str = "HUD_Base_MiningLaserInfoComponent";
        let (canvas, path) = match self {
            Self::ScanTitle => (SCAN, "Base/Title_Holder/MiningScanner-Title-ScanResults"),
            Self::ScanningTitle => (SCAN, "Base/Title_Holder/MiningScanner-Title-Scanning"),
            Self::RockName => (SCAN, "Base/ScanResults/MiningScanner-Type-Result"),
            Self::MassLabel => (SCAN, "Base/ScanResults/Mass_Holder/Mass_Label"),
            Self::Mass => (SCAN, "Base/ScanResults/Mass_Holder/Mass_Result"),
            Self::ResistanceLabel => (SCAN, "Base/ScanResults/Resistance_Holder/Resistance_Label"),
            Self::Resistance => (SCAN, "Base/ScanResults/Resistance_Holder/Resistance_Result"),
            Self::InstabilityLabel => (
                SCAN,
                "Base/ScanResults/Instability_Holder/Instability_Label",
            ),
            Self::Instability => (
                SCAN,
                "Base/ScanResults/Instability_Holder/Instability_Result",
            ),
            Self::Difficulty => (
                SCAN,
                "Base/ScanResults/DifficultyForecast_Holder/DifficultyForecast-String",
            ),
            Self::CompositionLabel => (SCAN, "Base/ScanResults/CompositionLabel"),
            Self::Volume => (SCAN, "Base/ScanResults/MineableRockVolume"),
            Self::CompositionList => (SCAN, "Base/ScanResults/MiningScanner-CompositionList"),
            Self::CompositionAmount => (SCAN, "Base-CompositionList/CompositionList-Amount"),
            Self::CompositionName => (
                SCAN,
                "Base-CompositionList/base_AutoScroll_Container/CompositionList-Entries",
            ),
            Self::CompositionQuality => (SCAN, "Base-CompositionList/CompositionList-Quality"),
            Self::ChargeArc => (POWER, "Curvature"),
            Self::ChargeOvercharge => (POWER, "Curvature/OverCharge-Section"),
            Self::ChargeOptimal => (POWER, "Curvature/Optimal-Section"),
            Self::ChargeDeposit => (POWER, "Curvature/DepositPower-Section"),
            Self::ChargeBar => (
                POWER,
                "Curvature/DepositPower-Section/LinearProgress-MiningPower-ChargeBar",
            ),
            Self::ChargeTitle => (POWER, "Title"),
            Self::LaserPercentage => (THROTTLE, "Percentage"),
            Self::LaserTitle => (THROTTLE, "Title"),
            Self::ExtractionPercentage => (SPEED, "Percentage"),
            Self::ExtractionTitle => (SPEED, "Title"),
            Self::ExtractionArcTitle => ("HUD_Base_ExtractionMode", "Title"),
            Self::ModeLabel => (MODE, "Base-MiningMode/Label"),
            Self::ModeFracture => (MODE, "Base-MiningMode/Icon_Fracture"),
            Self::ModeExtraction => (MODE, "Base-MiningMode/Icon_Extraction"),
            Self::LaserPanelFracture => (LASER, "title_fracture"),
            Self::LaserPanelExtraction => (LASER, "title_extract"),
        };
        ElementId { canvas, path }
    }
}

impl From<Mining> for ElementId<'static> {
    fn from(m: Mining) -> Self {
        m.id()
    }
}

/// A text widget's style as this crate hands it out: font style resolved
/// to a face, sizes brought to card pixels by the widget's `scale`.
pub(crate) fn text_style(
    style: &data::TextStyle,
    scale: [f32; 2],
    fonts: &data::FontStyles,
    faces: &FontConfig,
) -> TextStyle {
    let face = |g: Guid| Some(faces.face(&fonts.get(&g)?.alias)?.to_string());
    TextStyle {
        font: style.font_style.value.and_then(face),
        px: style.px.value.map(|px| px * scale[1].abs()),
        case: case(&style.case.value),
        h_align: match style.h_align.value {
            data::HAlign::Center => HAlign::Center,
            data::HAlign::Right => HAlign::Right,
            data::HAlign::Justify => HAlign::Justify,
            data::HAlign::Left | data::HAlign::Unrecognized(_) => HAlign::Left,
        },
        v_align: match style.v_align.value {
            data::VAlign::Center => VAlign::Center,
            data::VAlign::Bottom => VAlign::Bottom,
            data::VAlign::Top | data::VAlign::Unrecognized(_) => VAlign::Top,
        },
        letter_spacing: style.letter_spacing.value * scale[0].abs(),
        kerning: style.kerning.value,
        auto_size: style.auto_size,
        color: style.color.as_ref().map(color),
    }
}

pub(crate) fn color(c: &data::ColorValue) -> Color {
    match c {
        data::ColorValue::Solid(c) => Color::Solid([c.r, c.g, c.b, c.a]),
        data::ColorValue::Role { role, alpha } => Color::Role {
            role: format!("{role:?}"),
            alpha: *alpha,
        },
        data::ColorValue::Opaque { .. } => Color::Unknown,
    }
}

/// A fill binding as a switch; `None` for one the data layer does not
/// fold.
pub(crate) fn color_switch(c: &data::ColorSource) -> Option<ColorSwitch> {
    match c {
        data::ColorSource::Switch {
            selector,
            options,
            default,
        } => Some(ColorSwitch {
            selector: value(selector),
            options: options.iter().map(|(k, c)| (*k, color(c))).collect(),
            default: default.as_ref().map(color),
        }),
        data::ColorSource::Opaque { .. } => None,
    }
}

pub(crate) fn curve(c: &data::Curve) -> Curve {
    Curve {
        fraction: c.fraction,
        axis: match c.axis {
            data::CurveAxis::X => CurveAxis::X,
            data::CurveAxis::Y => CurveAxis::Y,
            data::CurveAxis::Z => CurveAxis::Z,
            data::CurveAxis::Unrecognized(_) => CurveAxis::Other,
        },
    }
}

pub(crate) fn value(v: &data::ValueExpr) -> Value {
    use data::ValueExpr as V;
    let b = |v: &V| Box::new(value(v));
    let cmp = |op: &data::Comparison| -> Option<Comparison> {
        Some(match op {
            data::Comparison::Equal => Comparison::Equal,
            data::Comparison::NotEqual => Comparison::NotEqual,
            data::Comparison::Greater => Comparison::Greater,
            data::Comparison::GreaterOrEqual => Comparison::GreaterOrEqual,
            data::Comparison::Less => Comparison::Less,
            data::Comparison::LessOrEqual => Comparison::LessOrEqual,
            data::Comparison::Unrecognized(_) => return None,
        })
    };
    match v {
        V::Variable(name) => Value::Variable(name.clone()),
        V::Parameter { name, default } => Value::Parameter {
            name: name.clone(),
            default: *default,
        },
        V::Constant(c) => Value::Constant(*c),
        V::Arithmetic { op, lhs, rhs } => {
            let op = match op {
                data::Arithmetic::Add => Arithmetic::Add,
                data::Arithmetic::Sub => Arithmetic::Sub,
                data::Arithmetic::Mul => Arithmetic::Mul,
                data::Arithmetic::Div => Arithmetic::Div,
                data::Arithmetic::Min => Arithmetic::Min,
                data::Arithmetic::Max => Arithmetic::Max,
                data::Arithmetic::Mod => Arithmetic::Mod,
                data::Arithmetic::Pow => Arithmetic::Pow,
                data::Arithmetic::Unrecognized(_) => return Value::Unknown,
            };
            Value::Arithmetic {
                op,
                lhs: b(lhs),
                rhs: b(rhs),
            }
        }
        V::Clamp { input, min, max } => Value::Clamp {
            input: b(input),
            min: b(min),
            max: b(max),
        },
        V::Round { places, input } => Value::Round {
            places: *places,
            input: b(input),
        },
        V::Compare { op, lhs, rhs } => match cmp(op) {
            Some(op) => Value::Compare {
                op,
                lhs: b(lhs),
                rhs: b(rhs),
            },
            None => Value::Unknown,
        },
        V::All(inputs) => Value::All(inputs.iter().map(value).collect()),
        V::Any(inputs) => Value::Any(inputs.iter().map(value).collect()),
        V::Not(input) => Value::Not(b(input)),
        V::Select {
            condition,
            if_true,
            if_false,
        } => Value::Select {
            condition: b(condition),
            if_true: b(if_true),
            if_false: b(if_false),
        },
        V::Classify {
            input,
            statements,
            default,
        } => {
            let mut out = Vec::new();
            for s in statements {
                let mut conditions = Vec::new();
                for (op, v) in &s.conditions {
                    match cmp(op) {
                        Some(op) => conditions.push((op, *v)),
                        None => return Value::Unknown,
                    }
                }
                out.push(Statement {
                    conditions,
                    result: s.result,
                });
            }
            Value::Classify {
                input: b(input),
                statements: out,
                default: *default,
            }
        }
        V::Opaque { .. } | V::Missing => Value::Unknown,
    }
}

fn case(c: &data::TextCase) -> Case {
    match c {
        data::TextCase::Upper => Case::Upper,
        data::TextCase::Lower => Case::Lower,
        data::TextCase::Pascal => Case::Pascal,
        data::TextCase::Camel => Case::Camel,
        data::TextCase::None | data::TextCase::Unrecognized(_) => Case::None,
    }
}

pub(crate) fn bound(expr: &data::TextExpr) -> Bound {
    use data::TextExpr as E;
    match expr {
        E::Variable { binding } => Bound::Variable(binding.clone()),
        E::Literal(key) => Bound::Key(key.as_str().to_string()),
        E::Number { format, input } => Bound::Number {
            format: number_format(format),
            variable: input.variable.clone(),
            value: value(&input.expr),
        },
        E::Combine { parts, with_space } => Bound::Join {
            parts: parts.iter().map(bound).collect(),
            space: *with_space,
        },
        E::Choice { options, selector } => Bound::Choice {
            options: options.iter().map(|o| bound(&o.text)).collect(),
            when: options.iter().map(|o| o.when).collect(),
            selector: value(selector),
        },
        E::Case { case: c, input } => Bound::Case {
            case: case(c),
            input: Box::new(bound(input)),
        },
        E::Parameter { name, default } => Bound::Parameter {
            name: name.clone(),
            default: default.as_str().to_string(),
        },
        E::Opaque { .. } | E::Missing => Bound::Unknown,
    }
}

fn number_format(f: &data::NumberFormat) -> NumberFormat {
    use data::NumberFormat as F;
    match f {
        F::Decimal {
            places,
            zeros,
            trailing_zeros,
            separators,
        } => NumberFormat::Decimal {
            places: *places,
            min_digits: *zeros,
            trailing_zeros: *trailing_zeros,
            separators: *separators,
        },
        F::Integer { zeros, separators } => NumberFormat::Integer {
            min_digits: (*zeros).clamp(0, u32::MAX as i64) as u32,
            separators: *separators,
        },
        F::SiUnit {
            places,
            separators,
            unit,
            forced_prefix,
        } => NumberFormat::SiUnit {
            places: *places,
            separators: *separators,
            unit: unit.clone(),
            // `INVALID` is the data's spelling of "not forced".
            prefix: Some(forced_prefix.clone()).filter(|p| p != "INVALID" && !p.is_empty()),
        },
        F::Currency {
            significant_figures,
            places,
            separators,
        } => NumberFormat::Currency {
            significant_figures: *significant_figures,
            places: *places,
            separators: *separators,
        },
        F::Distance { places, with_space } => NumberFormat::Distance {
            places: *places,
            space: *with_space,
        },
        F::Time { clock } => NumberFormat::Time { clock: *clock },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn percent() -> Bound {
        Bound::Join {
            parts: vec![
                Bound::Number {
                    format: NumberFormat::Decimal {
                        places: 2,
                        min_digits: 1,
                        trailing_zeros: true,
                        separators: false,
                    },
                    variable: Some("share".into()),
                    value: Value::Variable("share".into()),
                },
                Bound::Key("@ea_ui_SymbolPercentage".into()),
            ],
            space: false,
        }
    }

    #[test]
    fn a_joined_number_gives_its_format_and_suffix() {
        let b = percent();
        assert!(matches!(
            b.number(),
            Some(NumberFormat::Decimal { places: 2, .. })
        ));
        assert_eq!(b.suffix(), Some("@ea_ui_SymbolPercentage"));
        assert!(b.options().is_empty());
        // through a case change too
        let upper = Bound::Case {
            case: Case::Upper,
            input: Box::new(b),
        };
        assert_eq!(upper.suffix(), Some("@ea_ui_SymbolPercentage"));
    }

    #[test]
    fn a_bare_number_has_no_suffix() {
        let b = Bound::Number {
            format: NumberFormat::Integer {
                min_digits: 0,
                separators: true,
            },
            variable: None,
            value: Value::Unknown,
        };
        assert!(b.number().is_some());
        assert_eq!(b.suffix(), None);
    }

    #[test]
    fn a_choice_lists_its_options() {
        let b = Bound::Choice {
            options: vec![Bound::Key("@a".into()), Bound::Key("@b".into())],
            when: vec![Some(1), Some(0)],
            selector: Value::Unknown,
        };
        assert_eq!(b.options().len(), 2);
        assert_eq!(b.number(), None);
    }

    fn var(v: &str) -> Box<Value> {
        Box::new(Value::Variable(v.into()))
    }

    #[test]
    fn a_colour_follows_the_shown_value_against_the_unmodified() {
        // the scan panel's instability: 0 equal, -1 below, 1 above
        let select = |op, then: f64, otherwise: Value| Value::Select {
            condition: Box::new(Value::Compare {
                op,
                lhs: var("shown"),
                rhs: var("unmodified"),
            }),
            if_true: Box::new(Value::Constant(then)),
            if_false: Box::new(otherwise),
        };
        let switch = ColorSwitch {
            selector: select(
                Comparison::Equal,
                0.0,
                select(Comparison::Less, -1.0, Value::Constant(1.0)),
            ),
            options: vec![
                (-1, Color::Solid([0x40, 0xCE, 0x54, 255])),
                (
                    0,
                    Color::Role {
                        role: "Bright".into(),
                        alpha: 1.0,
                    },
                ),
                (
                    1,
                    Color::Role {
                        role: "Critical".into(),
                        alpha: 1.0,
                    },
                ),
            ],
            default: None,
        };
        let at = |shown: f64| {
            move |v: &str| match v {
                "shown" => Some(shown),
                "unmodified" => Some(13.77),
                _ => None,
            }
        };
        let role = |c: Option<&Color>| match c {
            Some(Color::Role { role, .. }) => role.clone(),
            other => format!("{other:?}"),
        };
        assert_eq!(role(switch.pick(&at(13.77))), "Bright");
        assert_eq!(role(switch.pick(&at(18.60))), "Critical");
        assert!(matches!(switch.pick(&at(9.0)), Some(Color::Solid(_))));
        assert_eq!(switch.pick(&|_| None), None);
    }

    #[test]
    fn a_classify_takes_the_first_statement_that_holds() {
        let v = Value::Classify {
            input: Box::new(Value::Arithmetic {
                op: Arithmetic::Div,
                lhs: var("mass"),
                rhs: var("power"),
            }),
            statements: vec![
                Statement {
                    conditions: vec![(Comparison::Less, 1.0)],
                    result: 0,
                },
                Statement {
                    conditions: vec![(Comparison::GreaterOrEqual, 1.0), (Comparison::Less, 2.0)],
                    result: 1,
                },
            ],
            default: 4,
        };
        let at = |mass: f64| move |n: &str| (n == "mass").then_some(mass).or(Some(1.0));
        assert_eq!(v.eval(&at(0.5)), Some(0.0));
        assert_eq!(v.eval(&at(1.5)), Some(1.0));
        assert_eq!(v.eval(&at(9.0)), Some(4.0));
    }

    #[test]
    fn a_curve_shortens_its_chord() {
        let charge = Curve {
            fraction: 0.26,
            axis: CurveAxis::Z,
        };
        assert!((charge.chord() - 0.892).abs() < 1e-3, "{}", charge.chord());
        let flat = Curve {
            fraction: 0.0,
            ..charge
        };
        assert_eq!(flat.chord(), 1.0);
    }

    #[test]
    fn rows_step_down_and_wrap() {
        let column = Repeat {
            step: [0.0, 17.5],
            per_line: None,
            line_step: [0.0, 0.0],
            rows: 7,
        };
        assert_eq!(column.offset(0), [0.0, 0.0]);
        assert_eq!(column.offset(3), [0.0, 52.5]);
        let grid = Repeat {
            step: [10.0, 0.0],
            per_line: Some(3),
            line_step: [0.0, 20.0],
            rows: 6,
        };
        assert_eq!(grid.offset(4), [10.0, 20.0]);
    }

    #[test]
    fn a_list_box_holds_its_extent_over_the_step() {
        let none = [0.0, 0.0];
        assert_eq!(
            Repeat::rows_in([0.0, 17.5], None, none, Some([245.0, 122.5])),
            7
        );
        assert_eq!(
            Repeat::rows_in([20.0, 0.0], None, none, Some([90.0, 6.0])),
            5
        );
        // the scan panel's composition list: one row per line
        assert_eq!(
            Repeat::rows_in([245.0, 0.0], Some(1), [0.0, 21.875], Some([245.0, 122.5])),
            6
        );
        // no box, or no step: the documented maximum
        assert_eq!(
            Repeat::rows_in([0.0, 17.5], None, none, None),
            Repeat::MAX_ROWS
        );
        assert_eq!(
            Repeat::rows_in(none, None, none, Some([10.0, 10.0])),
            Repeat::MAX_ROWS
        );
    }

    #[test]
    fn mining_ids_are_distinct() {
        let mut seen = std::collections::HashSet::new();
        for m in Mining::ALL {
            assert!(seen.insert(m.id()), "{m:?} repeats a path");
        }
    }
}
