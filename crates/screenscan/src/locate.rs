//! Layer 1: where a ship's HUD elements are on screen, from data.
//!
//! A ship's HUD projector names a root scene in metres; its cards host the
//! dashboards (the mining dashboard on `card_Mining`), each a canvas of
//! widgets whose layout the data solves. [`Hud::cook`] reads that once per
//! game build: every card's plane in the ship's frame and every element's
//! rect (or anchor point) in card pixels. [`Hud::locate`] then projects
//! them through a pinhole camera at the eye: no captures involved.
//!
//! Only ship-fixed cards are covered. The flight HUD's AR stage moves its
//! blocks at runtime, so the data doesn't place them.

use std::collections::HashMap;
use std::path::Path;

use sc_holotable::asset::{AssetConfig, AssetData, AssetSource, Datacore, Guid, RecordCollection};
use sc_holotable::install::discover_primary;
use sc_holotable::items::Items;
use sc_holotable::ui::{Camera, Canvases, Placement, Rect, Surface, TextSource};
use sc_holotable::vehicles::{
    Displays, GeometryPaths, HullGeometry, Pilot, PortContainers, Vehicles,
};
use sc_holotable::visuals::Visuals;
use serde::{Deserialize, Serialize};

use crate::Error;

/// Bumped when a cooked [`Hud`] gains something or its values change.
const COOK: u32 = 4;

/// The kind's name alone (`Shape`, not `Shape { svg: ... }`).
fn kind_name(kind: &sc_holotable::ui::WidgetKind) -> String {
    let full = format!("{kind:?}");
    full.split([' ', '(', '{'])
        .next()
        .unwrap_or_default()
        .to_string()
}

/// A ship's HUD cards and their elements, as cooked from one game build.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hud {
    /// The vehicle's record name (`DRAK_Golem`).
    pub ship: String,
    /// The build it was cooked from (`LIVE-4.10.3...`).
    pub build: String,
    pub cards: Vec<Card>,
    /// The ship's seats: the view looks along the seat the player sits in.
    pub seats: Vec<Seat>,
}

/// A seat and the frame its occupant looks along.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Seat {
    /// The port path from the hull (`hardpoint_seat_pilot`).
    pub port: String,
    /// The seat's actor bone in the seated pose, in the ship's frame: a
    /// row-major 3×4 transform whose +y is the way the occupant faces (free
    /// look centred), +z up, +x right.
    pub frame: [[f32; 4]; 3],
    /// Where a seated player's eye is, per body: `HeadCam` in the seat's
    /// idle, before the FOV's pull ([`Seat::eye`]).
    pub eyes: Vec<SeatEye>,
}

/// A body's eye in a seat, ship frame.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SeatEye {
    pub body: Body,
    /// Metres, before the FOV's pull.
    pub position: [f32; 3],
    /// The view with free look centred.
    pub forward: [f32; 3],
}

/// The character body the player is drawn with: they pick it in the
/// character customizer, and no record says which.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Body {
    Female,
    Male,
}

impl Body {
    fn data(self) -> sc_holotable::vehicles::Body {
        match self {
            Self::Female => sc_holotable::vehicles::Body::Female,
            Self::Male => sc_holotable::vehicles::Body::Male,
        }
    }
}

impl Seat {
    /// Whether this is a pilot seat (by its port name).
    pub fn is_pilot(&self) -> bool {
        self.port.to_ascii_lowercase().contains("seat_pilot")
    }

    /// The camera position of `body` seated here at `vertical_fov`
    /// (rendered, degrees): the game pulls the eye along the view with the
    /// FOV.
    pub fn eye(&self, body: Body, vertical_fov: f32) -> Option<[f32; 3]> {
        let e = self.eyes.iter().find(|e| e.body == body)?;
        let eye = sc_holotable::vehicles::Eye {
            position: e.position,
            forward: e.forward,
            idle: String::new(),
            sway: [0.0; 3],
        };
        Some(eye.at_fov(vertical_fov))
    }
}

/// One card of the HUD's root scene and what it hosts: a flat plane fixed
/// in the ship.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Card {
    /// The hosted canvas's record name (the mining dashboard).
    pub canvas: String,
    /// The HUD root scene's record name.
    pub root: String,
    /// Card pixel `(0, 0)` in the ship's frame (x right, y forward, z up;
    /// metres), and the steps of one card pixel right and down.
    pub origin: [f32; 3],
    pub x_axis: [f32; 3],
    pub y_axis: [f32; 3],
    pub elements: Vec<Element>,
}

/// A widget on a card.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Element {
    /// The record name of the canvas it belongs to (the dashboard or a
    /// component nested in it).
    pub canvas: String,
    /// Its stable path in that canvas.
    pub path: String,
    /// The widget kind's name, as the data names it (`Text`, `TextField`,
    /// `Shape`, ...).
    pub kind: String,
    pub active: bool,
    /// The localisation key of a fixed text (`@hud_Mining_LaserRange`).
    pub key: Option<String>,
    /// Where it is, in card pixels.
    pub place: Place,
}

/// An element's place in card pixels.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum Place {
    /// The data solves its rect: `[x, y, w, h]`.
    Rect([f32; 4]),
    /// Its size depends on its content (auto-sized text): only the point it
    /// hangs from is known.
    Point([f32; 2]),
}

/// The player's view of the ship: the eye in the ship's frame, looking
/// along the seat they sit in.
#[derive(Debug, Clone, PartialEq)]
pub struct View {
    pub eye: EyeFrom,
    /// The seat's [`Seat::port`]; `None`: the pilot seat.
    pub seat: Option<String>,
    /// The rendered vertical field of view, degrees (for a pilot seat the
    /// larger of the player's setting and the seat's request, within the
    /// game's limits).
    pub vertical_fov: f32,
    /// The captured screen's size, px.
    pub viewport: [f32; 2],
}

/// Where the eye comes from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum EyeFrom {
    /// The data's eye for this body in the seat, pulled for the FOV.
    Body(Body),
    /// An eye measured on screen (`r_DisplayInfo`'s camera position in the
    /// ship's zone), ship frame, metres.
    Measured([f32; 3]),
}

/// An element placed on screen.
#[derive(Debug, Clone, Copy)]
pub struct OnScreen<'a> {
    pub card: &'a Card,
    pub element: &'a Element,
    /// A [`Place::Point`] lands as a rect of no size.
    pub rect: ScreenRect,
}

/// Screen pixels, top-left origin.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ScreenRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Hud {
    /// The seat a [`View`] names, or the pilot seat.
    pub fn seat(&self, port: Option<&str>) -> Option<&Seat> {
        match port {
            Some(p) => self.seats.iter().find(|s| s.port == p),
            None => self.seats.iter().find(|s| s.is_pilot()),
        }
    }

    /// The camera position `view` puts in its seat; `None` when the seat
    /// isn't in this ship or has no eye for the body.
    pub fn eye(&self, view: &View) -> Option<[f32; 3]> {
        let seat = self.seat(view.seat.as_deref())?;
        match view.eye {
            EyeFrom::Measured(p) => Some(p),
            EyeFrom::Body(b) => seat.eye(b, view.vertical_fov),
        }
    }

    /// Every element of every card on screen for `view`; elements behind
    /// the eye are left out. Empty when [`Hud::eye`] has none.
    pub fn locate(&self, view: &View) -> Vec<OnScreen<'_>> {
        let (Some(seat), Some(eye)) = (self.seat(view.seat.as_deref()), self.eye(view)) else {
            return Vec::new();
        };
        let camera = Camera::along(&seat.frame, eye, view.vertical_fov, view.viewport);
        let mut out = Vec::new();
        for card in &self.cards {
            let surface = Surface {
                origin: card.origin,
                x_axis: card.x_axis,
                y_axis: card.y_axis,
            };
            for element in &card.elements {
                let rect = match element.place {
                    Place::Rect([x, y, w, h]) => Rect::new(x, y, w, h),
                    Place::Point([x, y]) => Rect::new(x, y, 0.0, 0.0),
                };
                if let Some(r) = surface.project(rect, &camera) {
                    out.push(OnScreen {
                        card,
                        element,
                        rect: ScreenRect {
                            x: r.x,
                            y: r.y,
                            w: r.w,
                            h: r.h,
                        },
                    });
                }
            }
        }
        out
    }

    /// The HUD of the ship whose record name is `ship` (`DRAK_Golem`), from
    /// the primary install; cached in `cache` per build and ship. The first
    /// cook of a build parses the DataCore, the ship's hull and its
    /// loadout: a minute or two.
    pub fn cook(ship: &str, cache: &Path) -> Result<Self, Error> {
        let game = |what: &str, e: &dyn std::fmt::Display| Error::GameData(format!("{what}: {e}"));
        let install = discover_primary().map_err(|e| game("finding the install", &e))?;
        let build = format!("{}-{}", install.channel, install.manifest.version);
        let key = format!("{build}-{ship}").replace(
            |c: char| !c.is_ascii_alphanumeric() && c != '.' && c != '-',
            "_",
        );
        let file = cache.join(format!("hud{COOK}-{key}.json"));
        if let Some(hud) = std::fs::read(&file)
            .ok()
            .and_then(|b| serde_json::from_slice::<Hud>(&b).ok())
        {
            return Ok(hud);
        }

        let assets =
            AssetSource::from_install(&install).map_err(|e| game("opening Data.p4k", &e))?;
        let data = AssetData::extract(&assets, &AssetConfig::standard())
            .map_err(|e| game("extracting", &e))?;
        let datacore =
            Datacore::parse(&assets, &data).map_err(|e| game("parsing the DataCore", &e))?;
        let names: HashMap<Guid, String> = datacore
            .db()
            .all_records()
            .filter_map(|r| Some((r.id(), r.name()?.rsplit('.').next()?.to_string())))
            .collect();
        let name = |g: &Guid| names.get(g).cloned().unwrap_or_default();

        let items = Items::build(datacore.records());
        let containers = PortContainers::build(&datacore, &assets);
        let vehicles = Vehicles::build(&datacore, &items, &containers, &assets);
        let visuals = Visuals::build(&datacore, &items);
        let paths = GeometryPaths::build(&datacore);
        let canvases = Canvases::build(datacore.records());
        let displays = Displays::build(&datacore);

        let (_, vehicle) = vehicles
            .iter()
            .find(|(g, _)| name(g) == ship)
            .ok_or_else(|| Error::NoHud(format!("no vehicle {ship} in {build}")))?;
        let hull = HullGeometry::read(
            &assets,
            vehicle,
            &vehicle.stock,
            &vehicles,
            &visuals,
            &paths,
        )
        .ok_or_else(|| Error::NoHud(format!("{ship}: no hull geometry")))?;

        let mut cards = Vec::new();
        for p in &hull.placements {
            for view in displays.get(&p.item).map_or(&[][..], |d| &d.views) {
                for h in canvases.hosted(&view.canvas) {
                    let Some(surface) = Surface::hosted_card(&canvases, &h, &p.transform) else {
                        continue;
                    };
                    // Everything on that card's screen shares its surface.
                    let on_card = canvases
                        .hosted(&h.canvas)
                        .into_iter()
                        .chain([h.clone()])
                        .filter(|inner| inner.screen == h.canvas);
                    let mut elements = Vec::new();
                    for inner in on_card {
                        let (Some(canvas), Some(layout)) =
                            (canvases.get(&inner.canvas), inner.layout(&canvases))
                        else {
                            continue;
                        };
                        for w in &canvas.widgets {
                            let place = match &layout[w.id.index()].placement {
                                Placement::Solved(r) => Place::Rect([r.x, r.y, r.w, r.h]),
                                Placement::Anchored { point, .. } => Place::Point(*point),
                                Placement::Runtime => continue,
                            };
                            elements.push(Element {
                                canvas: name(&inner.canvas),
                                path: w.path.clone(),
                                kind: kind_name(&w.kind),
                                active: w.active,
                                key: match &w.content {
                                    Some(TextSource::Static(k)) => Some(k.as_str().to_string()),
                                    _ => None,
                                },
                                place,
                            });
                        }
                    }
                    cards.push(Card {
                        canvas: name(&h.canvas),
                        root: name(&view.canvas),
                        origin: surface.origin,
                        x_axis: surface.x_axis,
                        y_axis: surface.y_axis,
                        elements,
                    });
                }
            }
        }
        if cards.is_empty() {
            return Err(Error::NoHud(format!("{ship}: no HUD card in {build}")));
        }
        // Each body's skeleton and clips are read once; a body the data
        // can't read leaves its eyes out.
        let pilots: Vec<(Body, Pilot)> = [Body::Female, Body::Male]
            .into_iter()
            .filter_map(|b| Some((b, Pilot::read(&assets, b.data())?)))
            .collect();
        let seats = hull
            .placements
            .iter()
            .filter_map(|p| {
                let frame = p.sit?;
                let eyes = pilots
                    .iter()
                    .filter_map(|(body, pilot)| {
                        let e = pilot.eye(&assets, p, &visuals)?;
                        Some(SeatEye {
                            body: *body,
                            position: e.position,
                            forward: e.forward,
                        })
                    })
                    .collect();
                Some(Seat {
                    port: p.path.clone(),
                    frame,
                    eyes,
                })
            })
            .collect();
        let hud = Hud {
            ship: ship.to_string(),
            build,
            cards,
            seats,
        };
        let write = || -> std::io::Result<()> {
            std::fs::create_dir_all(cache)?;
            std::fs::write(&file, serde_json::to_vec(&hud)?)
        };
        write().map_err(|e| game(&format!("writing {}", file.display()), &e))?;
        Ok(hud)
    }
}
