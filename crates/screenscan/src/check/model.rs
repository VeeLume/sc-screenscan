//! A hook for the consumer's model of the rock.
//!
//! Resistance and instability follow from the mass and the composition;
//! how, only the consumer knows (ore properties, the ship's lasers). It
//! implements [`Model`]; [`check_model`] holds a reading against what the
//! model predicts and says, per field, agrees / disagrees / untested.
//!
//! Two things learned in the consumer are fixed here:
//!
//! - **The panel cuts figures off**, so a prediction is a [`Span`], not a
//!   number: the rows hide up to a hundredth each and the mass up to a
//!   tonne, and on an ore of high instability that moves the result by
//!   more than the last digit shown (10393 t at 24.87 against a model's
//!   24.81). [`reach`] works the span out from what one hidden hundredth
//!   and one hidden tonne add.
//! - **A model never repairs two values to fit each other.** It ties the
//!   instability to the mass, so among a mass's look-alikes there is
//!   nearly always one whose instability has a look-alike that fits: the
//!   consumer once "corrected" a right 10393 t at 24.87 to 10333 t at
//!   24.67, and 8811 t to 8511 t. A repair is proposed for *one* value,
//!   and only while the others are sure on their own.

use serde::{Deserialize, Serialize};

use super::digits::{regained, swaps};
use super::{Field, Proposal, Read, Rule, Scan};

/// Where a value can be before the panel cuts it off.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Span {
    pub lo: f32,
    pub hi: f32,
}

/// Slack on a span's ends for a model's f32 arithmetic.
const SPAN_EPS: f32 = 0.002;

impl Span {
    pub fn new(lo: f32, hi: f32) -> Self {
        Self {
            lo: lo.min(hi),
            hi: lo.max(hi),
        }
    }

    /// A model that gives one number.
    pub fn point(v: f32) -> Self {
        Self { lo: v, hi: v }
    }

    /// Whether the panel can show `shown` steps of `step` (468 of 0.01 for
    /// 4.68) for a value in the span: the value shown was cut from one in
    /// shown..shown+step. The slack is given at the top end only; at the
    /// bottom it would take the digit below for the same value (0.38 for a
    /// rock at 0.392, which then ties with the right 0.39).
    pub fn shows(&self, shown: u32, step: f32) -> bool {
        let at = shown as f32 * step;
        self.lo < at + step - SPAN_EPS && self.hi + SPAN_EPS >= at
    }
}

/// A model's span over the digits the panel hides: `base` is its value for
/// the figures as shown, `per_row` what one hidden hundredth of a percent
/// on each row adds (0 for the inert row), `per_tonne` what a hidden tonne
/// adds, `hidden` how many hundredths the shown rows lack to 100.00
/// ([`hidden`]). The hidden hundredths go to the rows that add the most
/// for the top end, the least for the bottom, one a row at most.
pub fn reach(base: f32, per_row: &[f32], per_tonne: f32, hidden: u32) -> Span {
    let take = (hidden as usize).min(per_row.len());
    let mut sorted = per_row.to_vec();
    sorted.sort_by(f32::total_cmp);
    let down: f32 = sorted[..take].iter().sum();
    let up: f32 = sorted[sorted.len() - take..].iter().sum();
    Span {
        lo: base + down + per_tonne.min(0.0),
        hi: base + up + per_tonne.max(0.0),
    }
}

/// How many hundredths of a percent the shown rows lack to 100.00.
pub fn hidden(rows: &[ModelRow]) -> u32 {
    10_000u32.saturating_sub(rows.iter().map(|r| r.percent).sum())
}

/// A composition row as the model gets it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelRow {
    pub name: String,
    /// Hundredths of a percent, as shown (cut off).
    pub percent: u32,
    pub quality: Option<u32>,
    pub inert: bool,
}

/// What the model expects the panel to show in one state of the rock.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Prediction {
    /// Percent, before the panel cuts it to a whole number. (Whether the
    /// game cuts or rounds the resistance is not established; a consumer
    /// that finds it rounds gives the span half a percent higher.)
    pub resistance: Span,
    /// Before the panel cuts it to two decimals.
    pub instability: Span,
}

/// The consumer's model of a rock. What else it knows (the ore catalog,
/// the loadout) it holds itself.
pub trait Model {
    /// What the panel should show for this mass (tonnes) and these rows:
    /// one prediction per state it may be in (the rock on its own, the
    /// beam on it). Empty when the model has no answer (an ore it doesn't
    /// know).
    fn predict(&self, mass: u32, rows: &[ModelRow]) -> Vec<Prediction>;
}

/// The model's word on a field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Agreement {
    Agrees,
    Disagrees,
    /// Not read, or the model had nothing to go on.
    Untested,
}

/// Why a reading that disagrees got no repair proposed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Refusal {
    /// A row's name or percent is in doubt: the model's inputs are, so it
    /// cannot say which of the others is wrong.
    Rows,
    /// More than one of mass, resistance and instability is in doubt. The
    /// model ties them together, so a pair of repairs fits by chance.
    Joint,
    /// All three are sure and still disagree: nothing to single out.
    AllSure,
    /// No single digit of the doubted value makes the reading fit.
    NoFit,
    /// Several do: a guess.
    Ambiguous,
}

/// A reading against the model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelVerdict {
    pub resistance: Agreement,
    pub instability: Agreement,
    /// The prediction (index into [`Model::predict`]'s answer) that both
    /// agree with.
    pub basis: Option<usize>,
    /// The repair of the one doubted value that makes the reading fit.
    /// A proposal: nothing is changed.
    pub proposal: Option<Proposal>,
    /// Why there is none, when both were read and don't agree.
    pub refused: Option<Refusal>,
}

const UNTESTED: ModelVerdict = ModelVerdict {
    resistance: Agreement::Untested,
    instability: Agreement::Untested,
    basis: None,
    proposal: None,
    refused: None,
};

fn fits(p: &Prediction, resistance: Option<u32>, instability: Option<u32>) -> (bool, bool) {
    (
        resistance.is_some_and(|r| p.resistance.shows(r, 1.0)),
        instability.is_some_and(|i| p.instability.shows(i, 0.01)),
    )
}

/// Holds a reading's resistance and instability against the consumer's
/// model for its mass and rows. Untested when the mass, a row's name or a
/// row's percent is unread, or the model has no answer.
///
/// With several predictions the one most of the reading agrees with
/// counts, the first of equals.
///
/// A repair is searched only for a reading that disagrees, and costs a
/// model run per look-alike when the mass is the doubted value (some
/// eighty for a five-digit mass).
pub fn check_model(model: &dyn Model, scan: &Scan) -> ModelVerdict {
    let Some(mass) = &scan.mass else {
        return UNTESTED;
    };
    let rows: Option<Vec<ModelRow>> = scan
        .rows
        .iter()
        .map(|r| {
            Some(ModelRow {
                name: r.name.as_ref()?.value.clone(),
                percent: r.percent.as_ref()?.value,
                quality: r.quality.as_ref().map(|q| q.value),
                inert: r.inert,
            })
        })
        .collect();
    let Some(rows) = rows.filter(|r| !r.is_empty()) else {
        return UNTESTED;
    };
    let predictions = model.predict(mass.value, &rows);
    let value = |r: &Option<Read<u32>>| r.as_ref().map(|r| r.value);
    let (resistance, instability) = (value(&scan.resistance), value(&scan.instability));
    let Some((basis, (r_ok, i_ok))) = predictions
        .iter()
        .map(|p| fits(p, resistance, instability))
        .enumerate()
        .max_by_key(|&(k, (r, i))| (u8::from(r) + u8::from(i), std::cmp::Reverse(k)))
    else {
        return UNTESTED;
    };
    let word = |read: Option<u32>, ok| match read {
        None => Agreement::Untested,
        Some(_) if ok => Agreement::Agrees,
        Some(_) => Agreement::Disagrees,
    };
    let mut verdict = ModelVerdict {
        resistance: word(resistance, r_ok),
        instability: word(instability, i_ok),
        basis: (r_ok && i_ok).then_some(basis),
        proposal: None,
        refused: None,
    };
    if let (Some(r), Some(i), None) = (&scan.resistance, &scan.instability, verdict.basis) {
        match repair(model, scan, &rows, &predictions, mass, r, i) {
            Ok(p) => verdict.proposal = Some(p),
            Err(why) => verdict.refused = Some(why),
        }
    }
    verdict
}

/// The single-value repair, or why there is none.
fn repair(
    model: &dyn Model,
    scan: &Scan,
    rows: &[ModelRow],
    predictions: &[Prediction],
    mass: &Read<u32>,
    resistance: &Read<u32>,
    instability: &Read<u32>,
) -> Result<Proposal, Refusal> {
    let rows_sure = scan.rows.iter().all(|r| {
        r.name.as_ref().is_some_and(|n| n.sure) && r.percent.as_ref().is_some_and(|p| p.sure)
    });
    if !rows_sure {
        return Err(Refusal::Rows);
    }
    let (r, i) = (resistance.value, instability.value);
    let both = |p: &Prediction, r: u32, i: u32| fits(p, Some(r), Some(i)) == (true, true);
    let (field, from, found): (Field, u32, Vec<u32>) =
        match (mass.sure, resistance.sure, instability.sure) {
            (true, true, true) => return Err(Refusal::AllSure),
            (false, true, true) => {
                let found = swaps(mass.value, 1)
                    .into_iter()
                    .chain(regained(mass.value, 1, 0))
                    .filter(|&m| model.predict(m, rows).iter().any(|p| both(p, r, i)))
                    .collect();
                (Field::Mass, mass.value, found)
            }
            (true, false, true) => {
                let found = swaps(r, 1)
                    .into_iter()
                    .chain(regained(r, 1, 0))
                    .filter(|&to| to <= 100 && predictions.iter().any(|p| both(p, to, i)))
                    .collect();
                (Field::Resistance, r, found)
            }
            (true, true, false) => {
                let found = swaps(i, 3)
                    .into_iter()
                    .chain(regained(i, 3, 2))
                    .filter(|&to| predictions.iter().any(|p| both(p, r, to)))
                    .collect();
                (Field::Instability, i, found)
            }
            _ => return Err(Refusal::Joint),
        };
    match found.as_slice() {
        [] => Err(Refusal::NoFit),
        [to] => Ok(Proposal {
            field,
            from,
            to: *to,
            rule: Rule::Model,
        }),
        _ => Err(Refusal::Ambiguous),
    }
}

#[cfg(test)]
mod tests {
    use super::super::Row;
    use super::*;

    /// A stand-in model: instability is the mass times a rate, more under
    /// the beam; the span is the hidden tonne.
    struct Rate {
        per_tonne: f32,
        resistance: f32,
        beam: Option<f32>,
    }

    impl Model for Rate {
        fn predict(&self, mass: u32, rows: &[ModelRow]) -> Vec<Prediction> {
            if rows.iter().any(|r| r.name == "?") {
                return Vec::new();
            }
            let at = |rate: f32| Prediction {
                resistance: Span::point(self.resistance),
                instability: reach(mass as f32 * rate, &[], rate, 0),
            };
            std::iter::once(at(self.per_tonne))
                .chain(self.beam.map(|f| at(self.per_tonne * f)))
                .collect()
        }
    }

    fn rate(per_tonne: f32, resistance: f32) -> Rate {
        Rate {
            per_tonne,
            resistance,
            beam: None,
        }
    }

    fn scan(mass: Read<u32>, resistance: Read<u32>, instability: Read<u32>) -> Scan {
        Scan {
            mass: Some(mass),
            resistance: Some(resistance),
            instability: Some(instability),
            rows: vec![Row {
                name: Some(Read::sure("TITANIUM (ORE)".to_string())),
                percent: Some(Read::sure(10_000)),
                quality: Some(Read::sure(516)),
                inert: false,
            }],
            ..Scan::default()
        }
    }

    fn doubt(v: u32) -> Read<u32> {
        Read::unsure(v, 0.2)
    }

    #[test]
    fn a_shown_figure_is_cut_from_the_span() {
        // 2026-12-09: the panel's 24.87 against a model's 24.811; with the
        // hidden digits the model reaches 24.805..24.876
        assert!(!Span::point(24.811).shows(2487, 0.01));
        let span = Span::new(24.805, 24.876);
        assert!(span.shows(2487, 0.01));
        // the consumer's old joint "fix" stays out
        assert!(!span.shows(2467, 0.01));
        // the digit below the cut-off value is another value
        let small = Span::new(0.392, 0.393);
        assert!(small.shows(39, 0.01) && !small.shows(38, 0.01) && !small.shows(40, 0.01));
        // a whole percent the same way
        assert!(Span::point(17.9).shows(17, 1.0) && !Span::point(17.9).shows(18, 1.0));
        // a model a hair under the figure it was cut from still agrees
        assert!(Span::point(12.1295).shows(1213, 0.01));
    }

    #[test]
    fn the_hidden_share_goes_where_it_moves_the_value_most() {
        // rows shown add up to 99.98: two hidden hundredths; aslarite adds
        // 0.03 per hundredth, agricium 0.015, titanium and inert nothing
        let s = reach(24.811, &[0.015, 0.03, 0.0, 0.0, 0.0], 0.002, 2);
        assert!((s.hi - 24.858).abs() < 1e-3, "{}", s.hi);
        assert!((s.lo - 24.811).abs() < 1e-3, "{}", s.lo);
        // nothing hidden: the tonne alone
        let s = reach(10.0, &[0.5], -0.01, 0);
        assert!((s.lo - 9.99).abs() < 1e-4 && (s.hi - 10.0).abs() < 1e-4);
        // never more than a hundredth a row
        let s = reach(1.0, &[0.5], 0.0, 3);
        assert!((s.hi - 1.5).abs() < 1e-5);
        // the rows of the 10393 t rock hide three hundredths
        let rows: Vec<ModelRow> = [413, 337, 1036, 4139, 4072]
            .iter()
            .map(|&percent| ModelRow {
                name: "x".into(),
                percent,
                quality: None,
                inert: false,
            })
            .collect();
        assert_eq!(hidden(&rows), 3);
    }

    #[test]
    fn a_reading_the_model_reaches_agrees() {
        // 8811 t at 18 % / 18.92
        let m = rate(0.0021475, 18.2);
        let v = check_model(
            &m,
            &scan(Read::sure(8811), Read::sure(18), Read::sure(1892)),
        );
        assert_eq!(
            (v.resistance, v.instability),
            (Agreement::Agrees, Agreement::Agrees)
        );
        assert_eq!((v.basis, v.proposal, v.refused), (Some(0), None, None));
        // doubted values that fit are confirmed all the same
        let v = check_model(&m, &scan(doubt(8811), doubt(18), doubt(1892)));
        assert_eq!(v.basis, Some(0));
    }

    #[test]
    fn mass_and_instability_are_never_repaired_together() {
        // playtest 2026-12-09: 10393 t at 24.87, the model a little off at
        // 24.81. One mass look-alike has an instability look-alike that
        // fits, and the consumer took the pair:
        let m = rate(0.0023876, 20.0);
        let pair = check_model(
            &m,
            &scan(Read::sure(10333), Read::sure(20), Read::sure(2467)),
        );
        assert_eq!(pair.basis, Some(0));
        // here both in doubt means no repair at all
        let v = check_model(&m, &scan(doubt(10393), Read::sure(20), doubt(2487)));
        assert_eq!(
            (v.resistance, v.instability),
            (Agreement::Agrees, Agreement::Disagrees)
        );
        assert_eq!((v.proposal, v.refused), (None, Some(Refusal::Joint)));
        // the other invented mass: 8811 t read 8511 with a doubted 18.32
        let m = rate(0.0021475, 18.2);
        let v = check_model(&m, &scan(doubt(8511), Read::sure(18), doubt(1832)));
        assert_eq!((v.proposal, v.refused), (None, Some(Refusal::Joint)));
    }

    #[test]
    fn one_doubted_value_is_repaired_when_the_others_are_sure() {
        let m = rate(0.0021475, 18.2);
        // the mass: 8511 for 8811, instability sure
        let v = check_model(&m, &scan(doubt(8511), Read::sure(18), Read::sure(1892)));
        assert_eq!(v.instability, Agreement::Disagrees);
        assert_eq!(
            v.proposal,
            Some(Proposal {
                field: Field::Mass,
                from: 8511,
                to: 8811,
                rule: Rule::Model
            })
        );
        // a lost digit: 811 for 8811
        let v = check_model(&m, &scan(doubt(811), Read::sure(18), Read::sure(1892)));
        assert_eq!(v.proposal.map(|p| p.to), Some(8811));
        // the instability: 4.08 for 4.68 at 2800 t
        let m = rate(0.001672, 0.0);
        let v = check_model(&m, &scan(Read::sure(2800), Read::sure(0), doubt(408)));
        assert_eq!(
            v.proposal,
            Some(Proposal {
                field: Field::Instability,
                from: 408,
                to: 468,
                rule: Rule::Model
            })
        );
        // the resistance: 8 for 0
        let v = check_model(&m, &scan(Read::sure(2800), doubt(8), Read::sure(468)));
        assert_eq!(v.resistance, Agreement::Disagrees);
        assert_eq!(
            v.proposal,
            Some(Proposal {
                field: Field::Resistance,
                from: 8,
                to: 0,
                rule: Rule::Model
            })
        );
    }

    #[test]
    fn sure_values_are_not_overruled() {
        let m = rate(0.0021475, 18.2);
        // the reader sure of all three: the model can only disagree
        let v = check_model(
            &m,
            &scan(Read::sure(8511), Read::sure(18), Read::sure(1892)),
        );
        assert_eq!((v.proposal, v.refused), (None, Some(Refusal::AllSure)));
        // a row in doubt: the model's own inputs are
        let mut s = scan(doubt(8511), Read::sure(18), Read::sure(1892));
        s.rows[0].percent = Some(doubt(10_000));
        assert_eq!(check_model(&m, &s).refused, Some(Refusal::Rows));
    }

    #[test]
    fn a_repair_with_two_fits_is_not_offered() {
        // 659 t at 0.81, mass read 655: 657 and 658 fit as well as 659
        let m = rate(0.001229, 0.0);
        let v = check_model(&m, &scan(doubt(655), Read::sure(0), Read::sure(81)));
        assert_eq!((v.proposal, v.refused), (None, Some(Refusal::Ambiguous)));
        // and the model cannot tell them apart either: both agree
        for mass in [658, 659] {
            let v = check_model(&m, &scan(Read::sure(mass), Read::sure(0), Read::sure(81)));
            assert_eq!(v.basis, Some(0));
        }
        // nothing a digit away fits
        let v = check_model(&m, &scan(doubt(155), Read::sure(0), Read::sure(81)));
        assert_eq!(v.refused, Some(Refusal::NoFit));
    }

    #[test]
    fn the_beam_is_a_second_prediction() {
        // 11,153 t: 13.77 on its own, 18.60 under the beam
        let m = Rate {
            per_tonne: 0.0012347,
            resistance: 0.0,
            beam: Some(1.3508),
        };
        let bare = check_model(
            &m,
            &scan(Read::sure(11153), Read::sure(0), Read::sure(1377)),
        );
        assert_eq!(bare.basis, Some(0));
        let beam = check_model(
            &m,
            &scan(Read::sure(11153), Read::sure(0), Read::sure(1860)),
        );
        assert_eq!(beam.basis, Some(1));
        // 16.60 is neither
        let v = check_model(
            &m,
            &scan(Read::sure(11153), Read::sure(0), Read::sure(1660)),
        );
        assert_eq!(
            (v.resistance, v.instability, v.basis),
            (Agreement::Agrees, Agreement::Disagrees, None)
        );
        // doubted, one digit makes it fit, and that is the beam's 18.60
        let v = check_model(&m, &scan(Read::sure(11153), Read::sure(0), doubt(1660)));
        assert_eq!(v.proposal.map(|p| p.to), Some(1860));
    }

    #[test]
    fn what_cannot_be_modelled_is_untested() {
        let m = rate(0.0021475, 18.2);
        let full = scan(Read::sure(8811), Read::sure(18), Read::sure(1892));
        // no mass
        let mut s = full.clone();
        s.mass = None;
        assert_eq!(check_model(&m, &s), UNTESTED);
        // a row's name unread, no rows
        let mut s = full.clone();
        s.rows[0].name = None;
        assert_eq!(check_model(&m, &s), UNTESTED);
        s.rows.clear();
        assert_eq!(check_model(&m, &s), UNTESTED);
        // an ore the model doesn't know
        let mut s = full.clone();
        s.rows[0].name = Some(Read::sure("?".to_string()));
        assert_eq!(check_model(&m, &s), UNTESTED);
        // one of the two unread: the other is still held to the model
        let mut s = full;
        s.resistance = None;
        let v = check_model(&m, &s);
        assert_eq!(
            (v.resistance, v.instability),
            (Agreement::Untested, Agreement::Agrees)
        );
        assert_eq!((v.basis, v.refused), (None, None));
    }
}
