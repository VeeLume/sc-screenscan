//! The scan check's rock maths, on sc-holotable's `mining`.

use std::collections::HashMap;
use std::sync::Arc;

use sc_holotable::asset::{Guid, RecordCollection};
use sc_holotable::mining::{Elements, Entry, Laser, ModifiedRock, Rock, Ruleset, Setup};
use sc_holotable::mining_items::{MiningGadget, MiningModule};
use sc_holotable::ship_weapons::MiningLaserStats;
use sc_screenscan::{RockModel, ScannerValues};
use serde::{Deserialize, Serialize};

/// The ship mining rules and parts, by id.
#[derive(Serialize, Deserialize)]
pub struct MiningData {
    pub ruleset: Ruleset,
    pub elements: Elements,
    pub lasers: HashMap<String, MiningLaserStats>,
    pub modules: HashMap<String, MiningModule>,
    pub gadgets: HashMap<String, MiningGadget>,
}

/// The beams on the rock. The JSON a Starlume recording holds reads as this.
/// A laser's crafted quality is not modelled: it counts as sold.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Loadout {
    #[serde(default)]
    pub lasers: Vec<LaserInput>,
    #[serde(default)]
    pub gadget: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LaserInput {
    pub laser: String,
    #[serde(default)]
    pub modules: Vec<String>,
    #[serde(default)]
    pub owner: u32,
    #[serde(default)]
    pub distance_m: Option<f32>,
    #[serde(default)]
    pub off: bool,
}

/// [`RockModel`] for ship rocks.
pub struct ShipRocks {
    data: Arc<MiningData>,
    loadout: Option<Loadout>,
}

impl ShipRocks {
    pub fn new(data: Arc<MiningData>, loadout: Option<Loadout>) -> Self {
        Self { data, loadout }
    }

    fn rock(&self, input: &sc_screenscan::Rock) -> Option<Rock> {
        if input.mass.is_nan() || input.mass <= 0.0 {
            return None;
        }
        let entries = input
            .entries
            .iter()
            .filter(|e| e.percent > 0.0)
            .map(|e| {
                let element = self
                    .data
                    .elements
                    .iter()
                    .map(|(g, _)| *g)
                    .find(|g: &Guid| g.to_string() == e.element)?;
                Some(Entry {
                    element,
                    fraction: e.percent / 100.0,
                    quality: e.quality,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        if entries.is_empty() || entries.iter().map(|e| e.fraction).sum::<f32>() > 1.0 + 1e-3 {
            return None;
        }
        Rock::from_mass(
            &self.data.ruleset,
            &self.data.elements,
            &entries,
            input.mass,
        )
    }

    /// The loadout's firing lasers and gadget; `None` when it names a part
    /// this build doesn't have, or more modules than slots.
    fn setup(&self, loadout: &Loadout) -> Option<(Vec<Laser>, Vec<MiningGadget>)> {
        let gadgets = match &loadout.gadget {
            None => vec![],
            Some(id) => vec![self.data.gadgets.get(id)?.clone()],
        };
        let lasers = loadout
            .lasers
            .iter()
            .filter(|l| !l.off)
            .map(|l| {
                let stats = self.data.lasers.get(&l.laser)?;
                if l.modules.len() > stats.module_slots as usize {
                    return None;
                }
                let mut laser = Laser::new(stats.clone());
                laser.owner = l.owner;
                laser.distance_m = l.distance_m.unwrap_or(0.0).max(0.0);
                laser.modules = l
                    .modules
                    .iter()
                    .map(|id| self.data.modules.get(id).cloned())
                    .collect::<Option<_>>()?;
                Some(laser)
            })
            .collect::<Option<Vec<_>>>()?;
        Some((lasers, gadgets))
    }
}

impl RockModel for ShipRocks {
    fn scanner_values(&self, rock: &sc_screenscan::Rock) -> Option<ScannerValues> {
        let rock = self.rock(rock)?;
        let modified = |lasers, gadgets| {
            ModifiedRock::new(
                &self.data.ruleset,
                &rock,
                &Setup {
                    lasers,
                    gadgets,
                    activations: vec![],
                },
            )
        };
        let bare = modified(vec![], vec![]);
        let beam = match &self.loadout {
            Some(l) => {
                let (lasers, gadgets) = self.setup(l)?;
                (!lasers.is_empty()).then(|| modified(lasers, gadgets))
            }
            None => None,
        };
        Some(ScannerValues {
            bare_resistance_pct: (bare.resistance * 100.0).floor(),
            bare_instability: bare.instability,
            beam_resistance_pct: beam.as_ref().map(|m| (m.resistance * 100.0).floor()),
            beam_instability: beam.as_ref().map(|m| m.instability),
        })
    }
}
