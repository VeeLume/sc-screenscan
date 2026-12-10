//! Numbers as the digits the panel shows, since a misread changes digits,
//! not amounts: 2000 is one digit from 2800, and 35 is 359 less a digit.

/// `v`'s decimal digits, at least `min` of them (3.37 % is 337, 0.07 is
/// 007: the panel always shows the units and both decimals).
pub(crate) fn digits(v: u32, min: usize) -> Vec<u8> {
    let mut d = Vec::with_capacity(8);
    let mut v = v;
    loop {
        d.push((v % 10) as u8);
        v /= 10;
        if v == 0 {
            break;
        }
    }
    while d.len() < min {
        d.push(0);
    }
    d.reverse();
    d
}

pub(crate) fn number(d: &[u8]) -> u32 {
    d.iter()
        .fold(0u32, |n, &x| n.saturating_mul(10).saturating_add(x as u32))
}

fn subsequence(short: &[u8], long: &[u8]) -> bool {
    let mut it = long.iter();
    short.iter().all(|s| it.any(|l| l == s))
}

/// How many digits a misread needs to turn one into the other: digits
/// that differ at equal length, digits lost when one is the other with
/// some missing, else the better of the two alignments with the overhang
/// counted.
pub(crate) fn distance(a: &[u8], b: &[u8]) -> usize {
    let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    let gap = long.len() - short.len();
    if gap == 0 {
        return a.iter().zip(b).filter(|(x, y)| x != y).count();
    }
    if subsequence(short, long) {
        return gap;
    }
    let differ = |off: usize| {
        short
            .iter()
            .zip(&long[off..])
            .filter(|(x, y)| x != y)
            .count()
    };
    gap + differ(0).min(differ(gap))
}

/// Every value one swapped digit away, digit count kept (so no leading
/// zero beyond the `min` the panel always shows).
pub(crate) fn swaps(v: u32, min: usize) -> Vec<u32> {
    let d = digits(v, min);
    let mut out = Vec::with_capacity(d.len() * 9);
    for p in 0..d.len() {
        for x in 0..10u8 {
            if x == d[p] || (p == 0 && x == 0 && d.len() > min) {
                continue;
            }
            let mut e = d.clone();
            e[p] = x;
            out.push(number(&e));
        }
    }
    out
}

/// Every value with one digit more in the whole part (`frac` decimals stay
/// as they are): what was shown when the reader lost a digit.
pub(crate) fn regained(v: u32, min: usize, frac: usize) -> Vec<u32> {
    let d = digits(v, min);
    if d.len() >= 9 {
        return Vec::new();
    }
    let mut out = Vec::new();
    for p in 0..=d.len().saturating_sub(frac) {
        for x in 0..10u8 {
            if p == 0 && x == 0 {
                continue;
            }
            let mut e = d.clone();
            e.insert(p, x);
            out.push(number(&e));
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digits_keep_the_places_the_panel_always_shows() {
        assert_eq!(digits(337, 3), [3, 3, 7]);
        assert_eq!(digits(7, 3), [0, 0, 7]);
        assert_eq!(digits(0, 1), [0]);
        assert_eq!(digits(10393, 1), [1, 0, 3, 9, 3]);
        assert_eq!(number(&[0, 0, 7]), 7);
    }

    #[test]
    fn distance_counts_swapped_and_lost_digits() {
        let d = |a: u32, b: u32| distance(&digits(a, 1), &digits(b, 1));
        assert_eq!(d(2800, 2000), 1);
        assert_eq!(d(2800, 2608), 2);
        // lost digits: 359 read as 35, 11153 as 1153, 316 as 16
        assert_eq!(d(359, 35), 1);
        assert_eq!(d(11153, 1153), 1);
        assert_eq!(d(316, 16), 1);
        assert_eq!(d(8811, 861), 2);
        assert_eq!(d(2423, 585), 4);
    }

    #[test]
    fn swaps_and_regained_digits() {
        let s = swaps(9368, 3);
        assert!(s.contains(&8368) && s.contains(&9360) && !s.contains(&368));
        assert_eq!(s.len(), 4 * 9 - 1);
        // the units may be 0 when they are the first digit shown
        assert!(swaps(368, 3).contains(&68));
        let r = regained(368, 3, 2);
        assert!(r.contains(&8368) && r.contains(&3068) && !r.contains(&3608));
    }
}
