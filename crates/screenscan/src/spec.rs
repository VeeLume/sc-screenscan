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
    },
    /// Parts drawn one after another (a number, then `%`).
    Join {
        parts: Vec<Bound>,
        /// Whether a space separates them.
        space: bool,
    },
    /// One of several texts, picked at runtime.
    Choice(Vec<Bound>),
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
            Self::Join { parts, .. } | Self::Choice(parts) => parts.iter().find_map(Self::number),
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
            Self::Choice(parts) => parts.iter().find_map(Self::suffix),
            Self::Case { input, .. } => input.suffix(),
            _ => None,
        }
    }

    /// The texts a runtime choice picks from; empty without a choice.
    pub fn options(&self) -> &[Bound] {
        match self {
            Self::Choice(options) => options,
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
        },
        E::Combine { parts, with_space } => Bound::Join {
            parts: parts.iter().map(bound).collect(),
            space: *with_space,
        },
        E::Choice { options, .. } => Bound::Choice(options.iter().map(|o| bound(&o.text)).collect()),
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
        };
        assert!(b.number().is_some());
        assert_eq!(b.suffix(), None);
    }

    #[test]
    fn a_choice_lists_its_options() {
        let b = Bound::Choice(vec![Bound::Key("@a".into()), Bound::Key("@b".into())]);
        assert_eq!(b.options().len(), 2);
        assert_eq!(b.number(), None);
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
