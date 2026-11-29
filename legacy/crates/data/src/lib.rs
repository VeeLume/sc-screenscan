//! What `sc-screenscan` reads with, from a Star Citizen install through
//! sc-holotable: the HUD fonts, the overlay font, the names the scan panel
//! can show (in the localisation the game actually loads), planets and moons,
//! and the rock maths behind the scan check.
//!
//! For the lab and for apps without their own game data. An app that already
//! cooks it fills [`sc_screenscan::Assets`] itself and needs none of this.
//!
//! ```no_run
//! # fn demo() -> anyhow::Result<()> {
//! let data = sc_screenscan_data::GameData::load_primary(&sc_screenscan_data::default_cache())?;
//! let reader = sc_screenscan::Reader::new(data.assets())?;
//! # Ok(()) }
//! ```

mod model;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};
use sc_holotable::asset::{
    AssetConfig, AssetData, AssetSource, Datacore, LocaleMap, RecordCollection,
};
use sc_holotable::install::{Installation, discover_primary};
use sc_holotable::items::Items;
use sc_holotable::locations::{Bodies, Locations};
use sc_holotable::mining::{Compositions, Elements, RockTypes, Rulesets};
use sc_holotable::mining_items::{MiningGadgets, MiningModules};
use sc_holotable::resources::Resources;
use sc_holotable::ship_weapons::ShipWeapons;
use sc_screenscan::displayinfo::Body;
use sc_screenscan::{Assets, DisplayInfoAssets, Ore, Vocabulary};
use serde::{Deserialize, Serialize};

pub use model::{LaserInput, Loadout, MiningData, ShipRocks};

/// Bumped when the cache gains something or its values change.
const CACHE: u32 = 1;
const HUD_FONTS: &str = "ui/fonts/shared/fonts_en.gfx";
const SHIP_RULESET: &str = "MiningGlobalParamsShip";
const INERT_KEY: &str = "hud_mining_empty_elements";
const DIFFICULTY_KEYS: [&str; 5] = [
    "ui_Mining_MiningLaser_DifficultyForecast_Easy",
    "ui_Mining_MiningLaser_DifficultyForecast_Fair",
    "ui_Mining_MiningLaser_DifficultyForecast_Challenging",
    "ui_Mining_MiningLaser_DifficultyForecast_Extreme",
    "ui_Mining_MiningLaser_DifficultyForecast_Impossible",
];

/// What the DataCore and the object containers give: cached, since it takes a
/// parse.
#[derive(Serialize, Deserialize)]
struct Cooked {
    /// Each ship-mineable ore's id and localisation key, in record order,
    /// with the record name to fall back to.
    ores: Vec<CookedOre>,
    mining: MiningData,
    bodies: Vec<Body>,
}

#[derive(Serialize, Deserialize)]
struct CookedOre {
    id: String,
    key: Option<String>,
    record_name: String,
}

/// Everything read from one install.
pub struct GameData {
    pub hud_fonts: Vec<u8>,
    pub overlay_font: Vec<u8>,
    pub vocabulary: Vocabulary,
    pub bodies: Vec<Body>,
    pub mining: std::sync::Arc<MiningData>,
}

/// `%LOCALAPPDATA%\sc-screenscan`.
pub fn default_cache() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map_or_else(std::env::temp_dir, PathBuf::from)
        .join("sc-screenscan")
}

impl GameData {
    /// [`GameData::load`] for the primary install.
    pub fn load_primary(cache: &Path) -> Result<Self> {
        let install = discover_primary().context("finding the Star Citizen install")?;
        Self::load(&install, cache)
    }

    /// Fonts and names are read from the install every time (a language pack
    /// can change under the same build); the DataCore part is cached in
    /// `cache` per exact build and takes a minute or so the first time.
    pub fn load(install: &Installation, cache: &Path) -> Result<Self> {
        let assets = AssetSource::from_install(install).context("opening Data.p4k")?;
        let hud_fonts = assets
            .read_data(HUD_FONTS)
            .context("reading fonts_en.gfx")?;
        let entry = assets
            .find(|n| {
                n.to_ascii_lowercase()
                    .replace('\\', "/")
                    .ends_with("engine/fonts/veramono.ttf")
            })
            .next()
            .context("VeraMono.ttf not in Data.p4k")?;
        let overlay_font = assets.read_entry(&entry)?;
        let locale = active_locale(&install.data_p4k(), &assets)?;

        let key = format!("{}-{}", install.channel, install.manifest.version).replace(
            |c: char| !c.is_ascii_alphanumeric() && c != '.' && c != '-',
            "_",
        );
        let file = cache.join(format!("data{CACHE}-{key}.json"));
        let cooked = match std::fs::read(&file)
            .ok()
            .and_then(|b| serde_json::from_slice::<Cooked>(&b).ok())
        {
            Some(c) => c,
            None => {
                let c = cook(&assets)?;
                std::fs::create_dir_all(cache)?;
                std::fs::write(&file, serde_json::to_vec(&c)?)?;
                c
            }
        };

        let shown = |key: &str| {
            locale
                .resolve_name(key)
                .filter(|t| !t.starts_with('@'))
                .map(str::to_string)
        };
        let vocabulary = Vocabulary {
            ores: cooked
                .ores
                .into_iter()
                .map(|o| Ore {
                    name: o.key.as_deref().and_then(shown).unwrap_or(o.record_name),
                    id: o.id,
                })
                .collect(),
            inert: locale
                .resolve_name(INERT_KEY)
                .unwrap_or("Inert Materials")
                .to_string(),
            difficulties: DIFFICULTY_KEYS
                .iter()
                .filter_map(|k| locale.resolve_name(k).map(str::to_string))
                .collect(),
        };
        Ok(Self {
            hud_fonts,
            overlay_font,
            vocabulary,
            bodies: cooked.bodies,
            mining: std::sync::Arc::new(cooked.mining),
        })
    }

    /// Everything the reader needs.
    pub fn assets(&self) -> Assets {
        Assets {
            hud_fonts: Some(self.hud_fonts.clone()),
            vocabulary: Some(self.vocabulary.clone()),
            display_info: Some(DisplayInfoAssets {
                font: self.overlay_font.clone(),
                bodies: self.bodies.clone(),
            }),
            scan_bin: None,
        }
    }

    /// The rock maths for the scan check, with `loadout`'s beam if given.
    pub fn rocks(&self, loadout: Option<Loadout>) -> ShipRocks {
        ShipRocks::new(self.mining.clone(), loadout)
    }
}

fn cook(assets: &AssetSource) -> Result<Cooked> {
    let data = AssetData::extract(assets, &AssetConfig::standard()).context("extracting")?;
    let datacore = Datacore::parse(assets, &data).context("parsing the DataCore")?;
    let db = datacore.db();
    let record_name = |guid: &sc_holotable::asset::Guid| {
        db.record(guid)
            .and_then(|r| {
                r.name()
                    .map(|n| n.rsplit('.').next().unwrap_or(n).to_string())
            })
            .unwrap_or_default()
    };

    let resources = Resources::build(datacore.records());
    let items = Items::build(datacore.records());
    let rulesets = Rulesets::build(&datacore, &resources);
    let (_, ruleset) = rulesets
        .iter()
        .find(|(g, _)| record_name(g) == SHIP_RULESET)
        .ok_or_else(|| anyhow!("no ship mining ruleset"))?;
    let ruleset = ruleset.clone();
    let elements = Elements::build(&datacore, &resources);

    // The ores ship rocks spawn: rock type → composition → parts.
    let compositions = Compositions::build(&datacore);
    let ship: std::collections::HashSet<_> = RockTypes::build(&datacore)
        .values()
        .filter(|r| r.ruleset == Some(ruleset.guid))
        .filter_map(|r| r.composition.and_then(|c| compositions.get(&c)))
        .flat_map(|c| c.parts.iter().filter_map(|p| p.element))
        .collect();
    let mut ores: Vec<CookedOre> = elements
        .iter()
        .filter(|(g, e)| ship.contains(*g) && e.density.is_some())
        .map(|(g, e)| CookedOre {
            id: g.to_string(),
            key: e
                .resource
                .and_then(|r| resources.get(&r))
                .map(|r| r.name_key.as_str().to_string()),
            record_name: record_name(g),
        })
        .collect();
    ores.sort_by(|a, b| a.record_name.cmp(&b.record_name));

    let lasers = ShipWeapons::build(&datacore, &items)
        .iter()
        .filter_map(|(g, w)| Some((g.to_string(), w.mining.clone()?)))
        .collect();
    let modules = MiningModules::build(&datacore, &items)
        .iter()
        .map(|(g, m)| (g.to_string(), m.clone()))
        .collect();
    let gadgets = MiningGadgets::build(&datacore, &items)
        .iter()
        .map(|(g, m)| (g.to_string(), m.clone()))
        .collect();

    // Bodies spinning about another axis than +Z are left out, as sc-nav does.
    let locations = Locations::build(datacore.records());
    let mut bodies: Vec<Body> = Bodies::build(assets, &locations)?
        .values()
        .filter(|b| b.axis == [0.0, 0.0, 1.0])
        .map(|b| Body {
            id: b.short_id().to_string(),
            center: b.position,
            radius_m: b.radius,
        })
        .collect();
    bodies.sort_by(|a, b| a.id.cmp(&b.id));

    Ok(Cooked {
        ores,
        mining: MiningData {
            ruleset,
            elements,
            lasers,
            modules,
            gadgets,
        },
        bodies,
    })
}

/// The localisation the game shows: the language `user.cfg` sets
/// (`g_language`, english by default), from the loose override file when one
/// exists (it shadows the p4k copy), else the p4k's.
fn active_locale(p4k: &Path, assets: &AssetSource) -> Result<LocaleMap> {
    let install = p4k.parent().context("p4k has no folder")?;
    let language = std::fs::read_to_string(install.join("user.cfg"))
        .ok()
        .and_then(|cfg| {
            cfg.lines().find_map(|l| {
                let (k, v) = l.split_once('=')?;
                k.trim()
                    .eq_ignore_ascii_case("g_language")
                    .then(|| v.trim().to_string())
            })
        })
        .filter(|l| !l.is_empty())
        .unwrap_or_else(|| "english".into());
    let loose = install
        .join("data")
        .join("Localization")
        .join(&language)
        .join("global.ini");
    if let Ok(bytes) = std::fs::read(&loose) {
        // Overrides come UTF-8 with BOM or UTF-16 LE.
        let parsed = if bytes.starts_with(&[0xFF, 0xFE]) {
            LocaleMap::parse(&bytes)
        } else {
            LocaleMap::parse_utf8_bom(&bytes)
        };
        if let Ok(map) = parsed {
            return Ok(map);
        }
    }
    let bytes = assets
        .read_data(&format!("localization/{language}/global.ini"))
        .or_else(|_| assets.read_data("localization/english/global.ini"))
        .context("reading global.ini")?;
    LocaleMap::parse(&bytes).context("parsing global.ini")
}
