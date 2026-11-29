//! Names on the panel (the rock, the composition rows, the difficulty),
//! matched against the names the game can show, rendered in the HUD's own
//! font.
//!
//! The candidates ([`Vocabulary`]) should come from the localisation the
//! game actually loads (a language pack or patched text included): every ore
//! the ship ruleset offers, the inert row and the difficulty labels, each
//! uppercased as the HUD draws them. The font (Blender Pro Bold) is read
//! from the user's own `fonts_en.gfx`. Each candidate is rendered once at
//! the reference scale and slid over the name band; the best match names
//! it, and the runner-up stays for the cross-checks.
//!
//! The rock's own name (above MASS) is a larger size than the rows: the
//! HUD's layout data (MiningScanner-Type-Result) sets it at 21 px, the
//! composition entries at 19, both unkerned. Rendered like a row it
//! matched no ore better than ~0.4 and the read wandered between ores of
//! the same shape; each ore therefore also gets renderings at the rock
//! line's size, a few sizes around it (fitted on 72 labelled shots:
//! copper, laranite, ice, torite; 72/72, mean margin 0.13).

use sc_screenscan_font::Font;
use sc_screenscan_vision::{Gray, Scorer, Template};
use serde::{Deserialize, Serialize};

/// The HUD font the panel's names are drawn in, as `fonts_en.gfx` names it.
pub const NAME_FONT: &str = "Blender Pro Bold";

/// An ore the ship ruleset offers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Ore {
    /// The caller's id for it; readings and [`RockModel`](crate::RockModel)
    /// speak in it.
    pub id: String,
    /// Its name in the localisation the game shows.
    pub name: String,
}

/// Every name the panel can show, in the language the game shows.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Vocabulary {
    pub ores: Vec<Ore>,
    /// The inert material row (`hud_mining_empty_elements`).
    pub inert: String,
    /// The difficulty forecast labels, easy first.
    pub difficulties: Vec<String>,
}

/// Rendering that matches the captures: em size (reference pixels) and
/// glow blur, calibrated on normal captures.
const PX: f32 = 17.0;
const BLUR: f32 = 0.6;
/// The rock name's em sizes (reference px): the data's 21 px at the
/// panel's scale (~0.875 of the layout's px) and its neighbours, which
/// absorb the panel scale's fit error. Unkerned, as the data says. Each
/// ore scores its best of them.
const ROCK_PX: [f32; 3] = [18.2, 18.4, 18.6];
/// Among rock names within this score of the best, an ore the composition
/// rows list wins (the rock is named after an ore it holds).
const ROCK_PREFER: f32 = 0.05;

#[derive(Debug, Clone, PartialEq)]
pub enum NameKind {
    /// An ore (catalog element id).
    Element(String),
    Inert,
    Difficulty,
}

pub struct NameEntry {
    pub kind: NameKind,
    /// As the HUD shows it (uppercased).
    pub text: String,
    t: Gray,
    /// `t` prepared for each name band's size (cropped to the band, as a
    /// slide over it compares): `None` where nothing of it has shape.
    prepared: Vec<((usize, usize), Option<Template>)>,
    /// Ores only: the rock-name renderings (one per [`ROCK_PX`]),
    /// prepared for the rock band.
    rock: Vec<Option<Template>>,
}

impl NameEntry {
    fn template(&self, w: usize, h: usize) -> Option<Template> {
        match self.prepared.iter().find(|(s, _)| *s == (w, h)) {
            Some((_, t)) => t.clone(),
            None => prepare(&self.t, w, h),
        }
    }
}

/// `t` cropped to a `w` x `h` band (its top-left part when larger) and
/// prepared for direct NCC.
fn prepare(t: &Gray, w: usize, h: usize) -> Option<Template> {
    let (tw, th) = (t.w.min(w), t.h.min(h));
    let mut c = Gray::new(tw, th);
    for y in 0..th {
        c.v[y * tw..(y + 1) * tw].copy_from_slice(&t.v[y * t.w..y * t.w + tw]);
    }
    Template::new(&c)
}

/// The names the panel can show, rendered.
pub struct NameSet {
    entries: Vec<NameEntry>,
}

/// A band's best name and its runner-up (indices into the set), with the
/// score gap between them.
#[derive(Debug, Clone, Copy)]
pub struct NameMatch {
    pub best: usize,
    pub score: f32,
    pub alt: Option<usize>,
    pub margin: f32,
}

impl NameSet {
    /// Render every name in `vocabulary` with `font` ([`NAME_FONT`]).
    pub fn build(font: &Font, vocabulary: &Vocabulary) -> Self {
        let mut entries = Vec::new();
        let mut unkerned = font.clone();
        unkerned.kerning.clear();
        let (rw, rh) = crate::scan::rock_band_size();
        let mut push = |kind: NameKind, text: String| {
            let up = text.trim().to_uppercase();
            if up.is_empty() {
                return;
            }
            let t = font.render(&up, PX, 1.0).blur(BLUR).padded(1);
            let prepared = crate::scan::name_band_sizes()
                .into_iter()
                .map(|(w, h)| ((w, h), prepare(&t, w, h)))
                .collect();
            let rock = if matches!(kind, NameKind::Element(_)) {
                ROCK_PX
                    .iter()
                    .map(|&px| prepare(&unkerned.render(&up, px, 1.0).blur(BLUR).padded(1), rw, rh))
                    .collect()
            } else {
                Vec::new()
            };
            entries.push(NameEntry {
                kind,
                text: up,
                t,
                prepared,
                rock,
            });
        };
        for ore in &vocabulary.ores {
            push(NameKind::Element(ore.id.clone()), ore.name.clone());
        }
        push(NameKind::Inert, vocabulary.inert.clone());
        for text in &vocabulary.difficulties {
            push(NameKind::Difficulty, text.clone());
        }
        Self { entries }
    }

    /// The ids of the ores in the set, in the vocabulary's order.
    pub fn ore_ids(&self) -> Vec<String> {
        self.entries
            .iter()
            .filter_map(|e| match &e.kind {
                NameKind::Element(id) => Some(id.clone()),
                _ => None,
            })
            .collect()
    }

    /// An ore's name as the HUD shows it.
    pub fn ore_name(&self, id: &str) -> Option<&str> {
        self.entries
            .iter()
            .find(|e| matches!(&e.kind, NameKind::Element(i) if i == id))
            .map(|e| e.text.as_str())
    }

    pub fn get(&self, i: usize) -> &NameEntry {
        &self.entries[i]
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The rock's name on the rock band: the best ore at the rock line's size, except
    /// that an ore in `held` (the composition rows' ores) within
    /// [`ROCK_PREFER`] of it wins.
    pub fn best_rock(&self, band: &Gray, held: &[String]) -> Option<NameMatch> {
        let mut scored = self.rock_scored(band);
        scored.sort_by(|a, b| b.1.total_cmp(&a.1));
        let top = scored.first()?.1;
        let is_held = |i: usize| match &self.entries[i].kind {
            NameKind::Element(id) => held.contains(id),
            _ => false,
        };
        let pick = scored
            .iter()
            .position(|&(i, s)| is_held(i) && top - s <= ROCK_PREFER)
            .unwrap_or(0);
        let (best, score) = scored[pick];
        let alt = scored
            .iter()
            .enumerate()
            .find(|(k, _)| *k != pick)
            .map(|(_, a)| *a);
        Some(NameMatch {
            best,
            score,
            alt: alt.map(|a| a.0),
            margin: alt.map_or(1.0, |a| score - a.1),
        })
    }

    /// Each ore's best score on the rock band, at the rock line's sizes.
    fn rock_scored(&self, band: &Gray) -> Vec<(usize, f32)> {
        let scorer = Scorer::new(band);
        self.entries
            .iter()
            .enumerate()
            .filter(|(_, e)| !e.rock.is_empty())
            .map(|(i, e)| {
                let s = e
                    .rock
                    .iter()
                    .map(|t| slide(&scorer, t.clone()))
                    .fold(0.0f32, f32::max);
                (i, s)
            })
            .collect()
    }

    /// Every ore's score on the rock band, at its sizes, best first (dev
    /// probe).
    #[doc(hidden)]
    pub fn rock_scores(&self, band: &Gray) -> Vec<(String, f32)> {
        let mut s: Vec<(String, f32)> = self
            .rock_scored(band)
            .into_iter()
            .map(|(i, v)| (self.entries[i].text.clone(), v))
            .collect();
        s.sort_by(|a, b| b.1.total_cmp(&a.1));
        s
    }

    /// Every ore's score on a band, best first (dev probe).
    #[doc(hidden)]
    pub fn scores(&self, band: &Gray) -> Vec<(String, f32)> {
        let scorer = Scorer::new(band);
        let mut s: Vec<(String, f32)> = self
            .entries
            .iter()
            .filter(|e| matches!(e.kind, NameKind::Element(_)))
            .map(|e| (e.text.clone(), slide(&scorer, e.template(band.w, band.h))))
            .collect();
        s.sort_by(|a, b| b.1.total_cmp(&a.1));
        s
    }

    /// The best candidate (of those `want` accepts) for a name band
    /// (brightness ink at the reference scale).
    pub fn best(&self, band: &Gray, want: impl Fn(&NameKind) -> bool) -> Option<NameMatch> {
        let scorer = Scorer::new(band);
        let mut scored: Vec<(usize, f32)> = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| want(&e.kind))
            .map(|(i, e)| (i, slide(&scorer, e.template(band.w, band.h))))
            .collect();
        scored.sort_by(|a, b| b.1.total_cmp(&a.1));
        let (best, score) = *scored.first()?;
        let alt = scored.get(1).copied();
        Some(NameMatch {
            best,
            score,
            alt: alt.map(|a| a.0),
            margin: alt.map_or(1.0, |a| score - a.1),
        })
    }
}

/// Best NCC of a name's template anywhere in its band (prepared for the
/// band's size, so a template wider or taller than the band is compared by
/// the part that fits); 0 for a flat template or none above 0.
fn slide(band: &Scorer, t: Option<Template>) -> f32 {
    t.and_then(|t| band.best(&t, 0..i64::MAX, 0..i64::MAX, 0.0))
        .map_or(0.0, |b| b.0.max(0.0))
}
