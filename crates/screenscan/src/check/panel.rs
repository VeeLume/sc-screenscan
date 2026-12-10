//! One scan reading against the scan panel's own rules.
//!
//! What the game's panel does, each seen on screenshots:
//!
//! - It **cuts every figure off**, it never rounds. The rows' percents add
//!   up to 100 before the cut, so the shown ones add up to 100.00 less
//!   under a hundredth per row: with `n` rows 100.00 down to
//!   100.00 − (n−1)·0.01 ([`sum_window`]; 99.97..100.00 on four rows).
//! - Resistance is a whole percent 0..=100, quality 0..=1000.
//! - The inert row has quality 0 and is last.
//! - A panel may be **incomplete** and still right: while a scan fills in
//!   (0.00 SCU, rows missing, the inert row first), and under server lag,
//!   when the game shows one row of 100.00 % inert and instability 0.00
//!   for a rock that has ores ([`PanelState`]). Its values then are not
//!   the rock's, so no rule is held against them.

use serde::{Deserialize, Serialize};

use super::digits::{regained, swaps};
use super::{Field, Mark, Proposal, Rule, Scan};

/// Whether the panel shows a finished scan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PanelState {
    /// A finished scan: the rules apply.
    Complete,
    /// The scan is still filling in: no rows yet, 0.00 SCU, the inert row
    /// listed before an ore, or rows short of 100 with no difficulty word
    /// yet.
    Filling,
    /// The game's own incomplete scan under server lag: a lone inert row
    /// at 100.00 % and instability 0.00. The mass may be right; the
    /// composition is a stand-in.
    Lagging,
}

/// What one rule says about one field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    pub field: Field,
    pub mark: Mark,
    pub rule: Rule,
}

/// A reading's verdict: per field what the rules confirm or contradict
/// (anything not named is untested), and the repairs a rule pins.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScanVerdict {
    pub state: PanelState,
    pub findings: Vec<Finding>,
    /// Single-value repairs a rule leaves no choice about. Proposals: the
    /// reading itself is untouched.
    pub proposals: Vec<Proposal>,
    /// The rows' percents summed, hundredths, when every row has one.
    pub row_sum: Option<u32>,
}

impl ScanVerdict {
    /// The rules' word on a field: contradicted if any rule fails on it,
    /// confirmed if one holds, else untested.
    pub fn mark(&self, field: Field) -> Mark {
        let mut mark = Mark::Untested;
        for f in self.findings.iter().filter(|f| f.field == field) {
            match f.mark {
                Mark::Contradicted => return Mark::Contradicted,
                Mark::Confirmed => mark = Mark::Confirmed,
                Mark::Untested => {}
            }
        }
        mark
    }

    /// Whether any rule fails.
    pub fn contradicted(&self) -> bool {
        self.findings.iter().any(|f| f.mark == Mark::Contradicted)
    }
}

/// The sums (hundredths) `rows` shown percents can have. Each row hides
/// under a hundredth and the hidden parts add up to a whole number of
/// hundredths, so at most `rows − 1` are missing.
pub fn sum_window(rows: usize) -> std::ops::RangeInclusive<u32> {
    10_000u32.saturating_sub(rows.saturating_sub(1) as u32)..=10_000
}

/// Whether the panel shows a finished scan. See [`PanelState`].
pub fn panel_state(scan: &Scan) -> PanelState {
    let value = |r: &Option<super::Read<u32>>| r.as_ref().map(|r| r.value);
    if scan.rows.is_empty() || value(&scan.volume) == Some(0) {
        return PanelState::Filling;
    }
    // The rows come in one by one and the difficulty word last: a list
    // that is short with no word under it is still coming (seen: the first
    // ore row and the inert row, mass and instability already right, for
    // nine frames). One of the two alone is a misread or glare.
    let sum: Option<u32> = scan.rows.iter().map(|r| value(&r.percent)).sum();
    if scan.difficulty.is_none() && sum.is_some_and(|s| s < *sum_window(scan.rows.len()).start()) {
        return PanelState::Filling;
    }
    if let [only] = scan.rows.as_slice() {
        if only.inert && value(&only.percent) == Some(10_000) && value(&scan.instability) == Some(0)
        {
            return PanelState::Lagging;
        }
    } else if scan.rows[..scan.rows.len() - 1].iter().any(|r| r.inert) {
        return PanelState::Filling;
    }
    PanelState::Complete
}

/// Checks one reading against the panel's rules.
pub fn check_scan(scan: &Scan) -> ScanVerdict {
    let mut v = ScanVerdict {
        state: panel_state(scan),
        findings: Vec::new(),
        proposals: Vec::new(),
        row_sum: scan
            .rows
            .iter()
            .map(|r| r.percent.as_ref().map(|p| p.value))
            .sum::<Option<u32>>()
            .filter(|_| !scan.rows.is_empty()),
    };
    if v.state != PanelState::Complete {
        return v;
    }
    ranges(scan, &mut v);
    inert_row(scan, &mut v);
    row_sum(scan, &mut v);
    v
}

fn ranges(scan: &Scan, v: &mut ScanVerdict) {
    let mut out = |field| {
        v.findings.push(Finding {
            field,
            mark: Mark::Contradicted,
            rule: Rule::Range,
        })
    };
    if scan.resistance.as_ref().is_some_and(|r| r.value > 100) {
        out(Field::Resistance);
    }
    for (i, row) in scan.rows.iter().enumerate() {
        if row.percent.as_ref().is_some_and(|p| p.value > 10_000) {
            out(Field::RowPercent(i));
        }
        if row.quality.as_ref().is_some_and(|q| q.value > 1000) {
            out(Field::RowQuality(i));
        }
    }
}

/// The inert row's quality is 0: nothing else can stand there, so a read
/// of anything else is wrong and the repair is known.
fn inert_row(scan: &Scan, v: &mut ScanVerdict) {
    for (i, row) in scan.rows.iter().enumerate().filter(|(_, r)| r.inert) {
        let Some(q) = &row.quality else { continue };
        let field = Field::RowQuality(i);
        if q.value == 0 {
            v.findings.push(Finding {
                field,
                mark: Mark::Confirmed,
                rule: Rule::InertRow,
            });
        } else {
            v.findings.push(Finding {
                field,
                mark: Mark::Contradicted,
                rule: Rule::InertRow,
            });
            v.proposals.push(Proposal {
                field,
                from: q.value,
                to: 0,
                rule: Rule::InertRow,
            });
        }
    }
}

fn row_sum(scan: &Scan, v: &mut ScanVerdict) {
    let Some(sum) = v.row_sum else { return };
    let n = scan.rows.len();
    let window = sum_window(n);
    let mark = if window.contains(&sum) {
        Mark::Confirmed
    } else if sum < *window.start() && !scan.rows[n - 1].inert && scan.volume.is_none() {
        // Short, no inert row to close the list and no volume to say the
        // scan is done: rows may be missing rather than misread.
        return;
    } else {
        Mark::Contradicted
    };
    for i in 0..n {
        v.findings.push(Finding {
            field: Field::RowPercent(i),
            mark,
            rule: Rule::RowSum,
        });
    }
    if mark == Mark::Contradicted
        && let Some(p) = sum_repair(scan, sum)
    {
        v.proposals.push(p);
    }
}

/// The one digit that makes the rows add up: a swapped digit, or one the
/// reader lost, in the one row whose percent it was unsure of, when exactly
/// one value fits. With no row in doubt or several there is none: two
/// misread rows have a single digit that makes them add up as well, and it
/// is wrong (13.04 / 51.90 / 34.36 for 13.84 / 51.80 / 34.35 "repairs" to
/// 13.74). A wrong last digit mostly has several fits and so gets none; a
/// wrong leading one has exactly one.
fn sum_repair(scan: &Scan, sum: u32) -> Option<Proposal> {
    let window = sum_window(scan.rows.len());
    let mut doubted = scan
        .rows
        .iter()
        .enumerate()
        .filter_map(|(i, r)| r.percent.as_ref().filter(|p| !p.sure).map(|p| (i, p.value)));
    let (i, from) = doubted.next()?;
    if doubted.next().is_some() {
        return None;
    }
    let rest = sum - from;
    let mut fits = swaps(from, 3)
        .into_iter()
        .chain(regained(from, 3, 2))
        .filter(|&to| to <= 10_000 && window.contains(&(rest + to)));
    let to = fits.next()?;
    fits.next().is_none().then_some(Proposal {
        field: Field::RowPercent(i),
        from,
        to,
        rule: Rule::RowSum,
    })
}

#[cfg(test)]
mod tests {
    use super::super::{Read, Row};
    use super::*;

    /// Rows from (percent in hundredths, sure) with the last one inert.
    fn rows(p: &[(u32, bool)]) -> Vec<Row> {
        let n = p.len();
        p.iter()
            .enumerate()
            .map(|(i, &(pct, sure))| Row {
                name: Some(Read::sure(
                    if i + 1 == n {
                        "INERT MATERIALS"
                    } else {
                        "IRON (ORE)"
                    }
                    .to_string(),
                )),
                percent: Some(if sure {
                    Read::sure(pct)
                } else {
                    Read::unsure(pct, 0.2)
                }),
                quality: Some(Read::sure(if i + 1 == n { 0 } else { 325 })),
                inert: i + 1 == n,
            })
            .collect()
    }

    fn scan(p: &[(u32, bool)]) -> Scan {
        Scan {
            mass: Some(Read::sure(11153)),
            resistance: Some(Read::sure(0)),
            instability: Some(Read::sure(1377)),
            difficulty: Some(Read::sure("Easy".to_string())),
            rows: rows(p),
            ..Scan::default()
        }
    }

    fn sure(p: &[u32]) -> Scan {
        scan(&p.iter().map(|&p| (p, true)).collect::<Vec<_>>())
    }

    #[test]
    fn the_window_is_a_hundredth_per_row_but_one() {
        assert_eq!(sum_window(1), 10_000..=10_000);
        assert_eq!(sum_window(4), 9_997..=10_000);
        assert_eq!(sum_window(0), 10_000..=10_000);
    }

    #[test]
    fn real_panels_add_up() {
        // truth.json, by eye: four rows 99.97..99.99, three 99.98/99.99
        for p in [
            &[796, 673, 5268, 3262][..], // 03-50-54: 99.99
            &[892, 1022, 5739, 2345],    // 03-51-51: 99.98
            &[620, 811, 5546, 3020],     // 04-01-05: 99.97
            &[978, 7309, 746, 964],      // 06-08-24: 99.97
            &[1240, 4182, 4577],         // 06-11-39: 99.99
            &[1205, 8160, 633],          // 06-11-50: 99.98
            // the recording's five-row rocks: 99.98, 99.97
            &[226, 356, 1119, 4031, 4266],
            &[413, 337, 1036, 4139, 4072],
        ] {
            let v = check_scan(&sure(p));
            assert_eq!(v.state, PanelState::Complete);
            for i in 0..p.len() {
                assert_eq!(v.mark(Field::RowPercent(i)), Mark::Confirmed, "{p:?}");
            }
            assert!(v.proposals.is_empty());
        }
    }

    #[test]
    fn a_lone_ore_row_is_exactly_100() {
        // 03-59-01: 100.00 % copper, no inert row
        let mut s = sure(&[10_000]);
        s.rows[0].inert = false;
        assert_eq!(check_scan(&s).mark(Field::RowPercent(0)), Mark::Confirmed);
        // 108.00 for 100.00 (recording, eleven times): out of range, and
        // 100.00 is the one repair
        s.rows[0].percent = Some(Read::unsure(10_800, 0.1));
        let v = check_scan(&s);
        assert_eq!(v.mark(Field::RowPercent(0)), Mark::Contradicted);
        assert_eq!(
            v.proposals,
            [Proposal {
                field: Field::RowPercent(0),
                from: 10_800,
                to: 10_000,
                rule: Rule::RowSum
            }]
        );
    }

    #[test]
    fn a_wrong_leading_digit_in_the_unsure_row_is_pinned() {
        // 11,153 t iron: 13.62 / 83.68 / 2.68, the middle read 63.68
        let v = check_scan(&scan(&[(1362, true), (6368, false), (268, true)]));
        assert_eq!(v.row_sum, Some(7998));
        assert!((0..3).all(|i| v.mark(Field::RowPercent(i)) == Mark::Contradicted));
        assert_eq!(
            v.proposals,
            [Proposal {
                field: Field::RowPercent(1),
                from: 6368,
                to: 8368,
                rule: Rule::RowSum
            }]
        );
        // a lost digit: 3.68 for 83.68
        let v = check_scan(&scan(&[(1362, true), (368, false), (268, true)]));
        assert_eq!(v.proposals.len(), 1);
        assert_eq!(v.proposals[0].to, 8368);
    }

    #[test]
    fn a_repair_needs_one_row_in_doubt() {
        // every row unsure: 13.62 -> 33.62 fits as well as 63.68 -> 83.68
        let v = check_scan(&scan(&[(1362, false), (6368, false), (268, false)]));
        assert!(v.contradicted());
        assert!(v.proposals.is_empty());
        // the reader sure of all three, and wrong: nothing says which row
        let v = check_scan(&sure(&[1362, 6368, 268]));
        assert!(v.contradicted() && v.proposals.is_empty());
        // the recording's 10,782 t rock, 13.84 / 51.80 / 34.35 read as
        // 13.04 / 51.90 / 34.36: one digit (13.74) makes that add up, and
        // it is wrong. Two rows in doubt, so it is not offered
        let v = check_scan(&scan(&[(1304, false), (5190, false), (3436, true)]));
        assert!(v.contradicted() && v.proposals.is_empty());
    }

    #[test]
    fn a_wrong_last_digit_fits_several_ways() {
        // 2.60 for 2.68 (sum 99.90): 2.68 and 2.69 fit, and so does 2.70
        let v = check_scan(&scan(&[(1362, true), (8368, true), (260, false)]));
        assert!(v.contradicted() && v.proposals.is_empty());
        // 2.88 for 2.68 (sum 100.18) has one: only 2.68 is a digit away
        let v = check_scan(&scan(&[(1362, true), (8368, true), (288, false)]));
        assert_eq!(v.proposals.len(), 1);
        assert_eq!(v.proposals[0].to, 268);
    }

    #[test]
    fn a_misread_inside_the_window_passes() {
        // 83.69 for 83.68 still adds up (99.99): the sum cannot see it
        let v = check_scan(&sure(&[1362, 8369, 268]));
        assert_eq!(v.mark(Field::RowPercent(1)), Mark::Confirmed);
    }

    #[test]
    fn too_much_is_wrong_whatever_is_missing() {
        // the inert row lost and 83.68 read as 93.68: 107.30
        let mut s = sure(&[1362, 9368]);
        s.rows[1].inert = false;
        let v = check_scan(&s);
        assert_eq!(v.mark(Field::RowPercent(0)), Mark::Contradicted);
        // short with no inert row and no volume: rows may be missing
        let mut s = sure(&[1362, 8368]);
        s.rows[1].inert = false;
        let v = check_scan(&s);
        assert_eq!(v.mark(Field::RowPercent(0)), Mark::Untested);
        assert!(!v.contradicted());
        // a volume says the scan is done: then short is wrong
        s.volume = Some(Read::sure(1386));
        assert!(check_scan(&s).contradicted());
    }

    #[test]
    fn ranges() {
        let mut s = sure(&[1362, 8368, 268]);
        s.resistance = Some(Read::sure(108));
        s.rows[0].quality = Some(Read::sure(3590));
        let v = check_scan(&s);
        assert_eq!(v.mark(Field::Resistance), Mark::Contradicted);
        assert_eq!(v.mark(Field::RowQuality(0)), Mark::Contradicted);
        assert_eq!(v.mark(Field::RowQuality(1)), Mark::Untested);
        assert_eq!(v.mark(Field::Mass), Mark::Untested);
    }

    #[test]
    fn the_inert_row_has_quality_0() {
        let mut s = sure(&[1362, 8368, 268]);
        assert_eq!(check_scan(&s).mark(Field::RowQuality(2)), Mark::Confirmed);
        s.rows[2].quality = Some(Read::sure(8));
        let v = check_scan(&s);
        assert_eq!(v.mark(Field::RowQuality(2)), Mark::Contradicted);
        assert_eq!(
            v.proposals,
            [Proposal {
                field: Field::RowQuality(2),
                from: 8,
                to: 0,
                rule: Rule::InertRow
            }]
        );
    }

    #[test]
    fn an_incomplete_panel_is_not_held_to_the_rules() {
        // 06-12-10: still filling, inert first, 0.00 SCU, no difficulty
        let mut s = sure(&[1141, 3365]);
        s.rows.swap(0, 1);
        s.volume = Some(Read::sure(0));
        let v = check_scan(&s);
        assert_eq!(v.state, PanelState::Filling);
        assert!(v.findings.is_empty() && v.proposals.is_empty());
        // the inert row before an ore says the same without the volume
        s.volume = None;
        assert_eq!(panel_state(&s), PanelState::Filling);
        // nothing read yet
        assert_eq!(panel_state(&Scan::default()), PanelState::Filling);
        // 06-11-22: server lag, one row of 100.00 % inert, instability 0.00
        let mut s = sure(&[10_000]);
        s.mass = Some(Read::sure(2880));
        s.instability = Some(Read::sure(0));
        s.volume = Some(Read::sure(2016));
        let v = check_scan(&s);
        assert_eq!(v.state, PanelState::Lagging);
        assert!(v.findings.is_empty());
    }
}
