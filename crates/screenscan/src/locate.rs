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

use sc_holotable::asset::{
    AssetConfig, AssetData, AssetSource, Datacore, FontConfig, Guid, RecordCollection,
};
use sc_holotable::install::{Installation, discover_primary};
use sc_holotable::items::Items;
use sc_holotable::manufacturers::Manufacturers;
use sc_holotable::ui::{
    Camera, Canvases, FontStyles, Placement, Rect, Styles, Surface, TextFields, TextSource,
    WidgetKind,
};
use sc_holotable::vehicles::{
    Displays, FovLimits, GeometryPaths, HullGeometry, Pilot, PortContainers, Vehicles,
};
use sc_holotable::visuals::{FovMode, Visuals};
use serde::{Deserialize, Serialize};

use crate::Error;
use crate::spec::{self, Bound, ColorSwitch, Curve, ElementId, Repeat, TextStyle};

/// Bumped when a cooked [`Hud`] gains something or its values change.
const COOK: u32 = 7;

/// The side of the card-pixel square [`Hud::locate`] measures the local
/// screen scale with.
const PROBE: f32 = 32.0;

fn surface(card: &Card) -> Surface {
    Surface {
        origin: card.origin,
        x_axis: card.x_axis,
        y_axis: card.y_axis,
    }
}

/// The kind's name alone (`Shape`, not `Shape { svg: ... }`).
fn kind_name(kind: &WidgetKind) -> String {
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
    /// The in-archive path of the font movie the elements' faces
    /// ([`TextStyle::font`]) are stored in.
    pub font_movie: String,
    pub cards: Vec<Card>,
    /// The ship's seats: the view looks along the seat the player sits in.
    pub seats: Vec<Seat>,
    /// The lowest and highest vertical FOV the game renders, degrees;
    /// `None` when the build lacks them.
    pub fov_limits: Option<[f32; 2]>,
    /// The ship's brand style: each colour role (`Bright`, `Critical`,
    /// ...) and its `[r, g, b, a]`, for a [`spec::Color::Role`].
    pub palette: Vec<(String, [u8; 4])>,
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
    /// What the seat asks of the player's FOV; `None`: nothing.
    pub fov: Option<SeatFov>,
}

/// A seat's request for the vertical FOV the player is rendered at,
/// degrees.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum SeatFov {
    /// The larger of this and the player's own (every pilot seat: 60).
    IfBigger(f32),
    /// A request whose rule is not known (no seat makes one in 4.10).
    Other(f32),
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
    /// Whether this is a pilot seat (by its port name): a ground vehicle's
    /// driver seat (the ROC's `hardpoint_seat_driver`) is its pilot's.
    pub fn is_pilot(&self) -> bool {
        let port = self.port.to_ascii_lowercase();
        port.contains("seat_pilot") || port.contains("seat_driver")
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
    /// What a text set at runtime is made of; an element has this or a
    /// [`Element::key`], never both.
    pub bound: Option<Bound>,
    /// How its text is drawn, for a text element.
    pub text: Option<TextStyle>,
    /// Where it is, in card pixels (the first row's place under a
    /// [`Element::repeat`]).
    pub place: Place,
    /// Card pixels per pixel of the element's own content: every `scale`
    /// on the way down to it, negative where one flips. The place and the
    /// text style have it applied already.
    pub scale: [f32; 2],
    /// How a list repeats it, for a part of a list's row.
    pub repeat: Option<Repeat>,
    /// How it is drawn bent, where it is: [`Element::place`] is flat.
    pub curve: Option<Curve>,
    /// The colour a binding draws it in at runtime (a text's colour), where
    /// one does.
    pub fill: Option<ColorSwitch>,
}

impl Element {
    /// Its identity across builds.
    pub fn id(&self) -> ElementId<'_> {
        ElementId {
            canvas: &self.canvas,
            path: &self.path,
        }
    }
}

/// Where an auto-sized text is drawn. Its box shrinks to the text about
/// its pivot point, so the rect the data solves is only the box it was
/// designed in: the text sits in that rect at the pivot's fraction, whatever
/// alignment the widget names (the Golem's `LOCK TARG AUTO`, top-aligned
/// with a pivot at mid-height, are drawn at mid-height; `GSAF`, with a pivot
/// at the top, at the top). A pivot at a start, a middle or an end is told
/// as that alignment in the rect; any other leaves the axis to the content,
/// hung from the pivot point. An axis a `scale` flips is left as it is.
fn hang(place: Place, style: &mut TextStyle, pivot: [f32; 2], scale: [f32; 2]) -> Place {
    let mut place = place;
    for axis in 0..2 {
        if !style.auto_size[axis] || scale[axis] < 0.0 {
            continue;
        }
        let at = [0.0, 0.5, 1.0]
            .iter()
            .position(|f| (pivot[axis] - f).abs() < 1e-3);
        match (at, axis) {
            (Some(0), 0) => style.h_align = spec::HAlign::Left,
            (Some(1), 0) => style.h_align = spec::HAlign::Center,
            (Some(_), 0) => style.h_align = spec::HAlign::Right,
            (Some(0), _) => style.v_align = spec::VAlign::Top,
            (Some(1), _) => style.v_align = spec::VAlign::Center,
            (Some(_), _) => style.v_align = spec::VAlign::Bottom,
            (None, _) => {
                let (point, mut size) = match place {
                    Place::Rect([x, y, w, h]) => {
                        ([x + pivot[0] * w, y + pivot[1] * h], [Some(w), Some(h)])
                    }
                    Place::Anchored { point, size, .. } => (point, size),
                };
                size[axis] = None;
                place = Place::Anchored { point, pivot, size };
            }
        }
    }
    place
}

/// An element's place in card pixels.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum Place {
    /// The data solves its rect: `[x, y, w, h]`.
    Rect([f32; 4]),
    /// Its size depends on its content (auto-sized text): it hangs from a
    /// point.
    Anchored {
        point: [f32; 2],
        /// Which point of the element sits there, in fractions of its size:
        /// `[0, 0.5]` is the left edge's middle, so the text grows
        /// rightwards from the point.
        pivot: [f32; 2],
        /// The size on each axis, where the data fixes it.
        size: [Option<f32>; 2],
    },
}

impl Place {
    /// The rect as far as the data decides it: an anchored element's
    /// undecided axis has no extent and starts at the point.
    pub fn rect(&self) -> [f32; 4] {
        match *self {
            Self::Rect(r) => r,
            Self::Anchored { point, pivot, size } => {
                let (w, h) = (size[0].unwrap_or(0.0), size[1].unwrap_or(0.0));
                [point[0] - pivot[0] * w, point[1] - pivot[1] * h, w, h]
            }
        }
    }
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
    /// game's limits): [`Hud::player_view`] reads it from the profile.
    pub vertical_fov: f32,
    /// The captured screen's size, px.
    pub viewport: [f32; 2],
    /// How far the data's eye ([`EyeFrom::Body`]) is moved along the view,
    /// metres, negative backwards: 0, or the ship's measured
    /// [`eye_correction`] ([`Hud::player_view`] sets it). A measured eye
    /// is never moved.
    pub eye_correction: f32,
}

/// The measured gap between the eye the data gives ([`Seat::eye`]) and the
/// game's real camera, per ship by record name: metres along the view,
/// negative where the real eye sits further back.
///
/// A stand-in for a gap open in sc-holotable (Firefly note 01a22b8c,
/// "Pilot eye ~2.2 cm forward residual"): there, `r_DisplayInfo`'s camera
/// position put the data's eye about 2.5 cm in front of the game's in the
/// Golem (+2.6 cm at a FOV of 60, +2.2 at 84; the Hyun and the MOTH about
/// 2 cm, the Constellation about 5 cm). With the HUD card some 0.6 m ahead,
/// a centimetre of eye is about 1.7 % of HUD scale, which is what placed
/// the Golem's HUD 3.5 % too large at the profile's FOV.
///
/// Each value here is fitted on our own captures, by the median scale the
/// scan panel registers at (1: placed as drawn). The Golem's, on the
/// labelled screenshots and the 2026-12-09 recording (1440p, the
/// profile's 63.09°):
///
/// | correction | screenshots | recording |
/// |-----------:|------------:|----------:|
/// | 0          | 0.966       | 0.963     |
/// | −0.015     | 0.991       |           |
/// | −0.020     | 0.999       | 0.997     |
/// | −0.021     | 1.001       | 0.998     |
/// | −0.0225    | 1.004       |           |
/// | −0.025     | 1.008       | 1.005     |
///
/// (the old stand-in, 65° and no correction: 1.000 and 0.997). The fit,
/// −0.021 (−0.0205 on the screenshots, −0.022 on the recording), is 4 mm
/// short of sc-holotable's −0.025, inside the spread it measured across
/// FOVs. Ships not listed get no correction until they are measured the
/// same way.
///
/// **Not yet the readers' default.** The card faces the eye almost square
/// on, so a FOV and an eye distance trade off as a pure scale: at 63.09°,
/// −0.0202 reproduces the 65° stand-in to 0.15 px over the scan panel and
/// the charge gauge, and the scan reader reads the two alike (`lab
/// robust`). At −0.021 it reads the labelled screenshots and the
/// 2026-12-09 recording as well as the stand-in or better, field by field,
/// but for one instability on each (a near-white `1` its views take for a
/// `4` on one screenshot, unsure): what is left that turns on the exact
/// pixels is which glyph wins a near tie at the text size locate gives,
/// rounded to 0.1 px. The readers stay on the stand-in until that is
/// settled.
pub const EYE_CORRECTIONS: &[(&str, f32)] = &[("DRAK_Golem", -0.021)];

/// [`EYE_CORRECTIONS`]' value for `ship`; 0 for a ship not measured.
pub fn eye_correction(ship: &str) -> f32 {
    EYE_CORRECTIONS
        .iter()
        .find(|(s, _)| *s == ship)
        .map_or(0.0, |(_, c)| *c)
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
    /// Which row of its list this is; `0` without a [`Element::repeat`].
    pub row: u32,
    /// [`Place::rect`] on screen: an anchored element has no extent on the
    /// axes the data leaves to its content.
    pub rect: ScreenRect,
    /// Screen pixels per card pixel here: a text's size on screen is its
    /// [`TextStyle::px`] times `scale[1]`.
    pub scale: [f32; 2],
}

impl OnScreen<'_> {
    /// Where a text of `ems` em would be drawn: [`OnScreen::rect`] with the
    /// axes the data leaves to the content filled in about the pivot, one
    /// em high and `ems` em wide. `None` without a font size.
    pub fn line(&self, ems: f32) -> Option<ScreenRect> {
        let px = self.element.text.as_ref()?.px?;
        let Place::Anchored { pivot, size, .. } = self.element.place else {
            return Some(self.rect);
        };
        let mut r = self.rect;
        if size[0].is_none() {
            r.w = ems * px * self.scale[0];
            r.x -= pivot[0] * r.w;
        }
        if size[1].is_none() {
            r.h = px * self.scale[1];
            r.y -= pivot[1] * r.h;
        }
        Some(r)
    }
}

/// What [`Hud::locate`] placed: every [`OnScreen`], with lookups.
#[derive(Debug, Clone)]
pub struct Located<'a>(Vec<OnScreen<'a>>);

impl<'a> Located<'a> {
    /// The element with this id (a [`spec::Mining`] or an [`ElementId`]);
    /// the first row of a repeated one.
    pub fn find<'i>(&self, id: impl Into<ElementId<'i>>) -> Option<&OnScreen<'a>> {
        self.rows(id).next()
    }

    /// Every row of the element with this id, first to last.
    pub fn rows<'s, 'i>(
        &'s self,
        id: impl Into<ElementId<'i>>,
    ) -> impl Iterator<Item = &'s OnScreen<'a>> {
        let id = id.into();
        self.0.iter().filter(move |p| p.element.id() == id)
    }

    /// The elements whose fixed text is `key` (`@hud_mining_scanning_depositmass`).
    pub fn by_key<'s>(&'s self, key: &'s str) -> impl Iterator<Item = &'s OnScreen<'a>> {
        self.0
            .iter()
            .filter(move |p| p.element.key.as_deref() == Some(key))
    }

    /// What the seat sees of a ship that has a HUD card per seat (the
    /// MOLE's pilot and copilot cards host the same dashboard): of the
    /// cards that place `id`, only the one that places it nearest the
    /// middle of a `viewport` px screen, with every card that hosts
    /// another canvas. Unchanged for a ship with one such card.
    pub fn seat_copy<'i>(&self, id: impl Into<ElementId<'i>>, viewport: [f32; 2]) -> Self {
        let id = id.into();
        let off = |p: &OnScreen| {
            let r = p.rect;
            (r.x + r.w / 2.0 - viewport[0] / 2.0).hypot(r.y + r.h / 2.0 - viewport[1] / 2.0)
        };
        let Some(card) = self
            .rows(id)
            .min_by(|a, b| off(a).total_cmp(&off(b)))
            .map(|p| p.card)
        else {
            return self.clone();
        };
        Self(
            self.0
                .iter()
                .filter(|p| std::ptr::eq(p.card, card) || p.card.canvas != card.canvas)
                .copied()
                .collect(),
        )
    }
}

impl<'a> std::ops::Deref for Located<'a> {
    type Target = [OnScreen<'a>];

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<'a> IntoIterator for Located<'a> {
    type Item = OnScreen<'a>;
    type IntoIter = std::vec::IntoIter<OnScreen<'a>>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

/// The player's settings that decide the view, as the game last saved
/// them in the install's profile.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Player {
    /// The vertical FOV set on the slider, degrees: a seat may render more
    /// ([`Hud::rendered_fov`]).
    pub fov: Option<f32>,
    /// The render size, px.
    pub size: Option<[u32; 2]>,
}

impl Player {
    /// From the primary install's profile.
    pub fn read() -> Result<Self, Error> {
        let game = |what: &str, e: &dyn std::fmt::Display| Error::GameData(format!("{what}: {e}"));
        let install = discover_primary().map_err(|e| game("finding the install", &e))?;
        let p = install
            .profile()
            .map_err(|e| game("reading the profile", &e))?;
        Ok(Self {
            fov: p.fov,
            size: p.width.zip(p.height).map(|(w, h)| [w, h]),
        })
    }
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

    /// The vertical FOV the game renders a player who set `player` degrees
    /// at, seated in `seat` (`None`: the pilot seat): the larger of theirs
    /// and the seat's request, within the build's limits. `None` when the
    /// limits are unknown or the seat's request follows a rule not known.
    pub fn rendered_fov(&self, player: f32, seat: Option<&str>) -> Option<f32> {
        let [lo, hi] = self.fov_limits?;
        let wanted = match self.seat(seat).and_then(|s| s.fov) {
            None => player,
            Some(SeatFov::IfBigger(f)) => player.max(f),
            Some(SeatFov::Other(_)) => return None,
        };
        Some(wanted.clamp(lo, hi))
    }

    /// The FOV the game renders the player of the primary install at in
    /// `seat`, from their saved settings ([`Player::read`]).
    ///
    /// With the data's eye alone it sizes the Golem's HUD 3.5 % too large
    /// (the labelled screenshots and the 2026-12-09 recording register at
    /// a median scale of 0.966 and 0.963 at the install's 63.09): the eye
    /// needs its measured [`eye_correction`] ([`Hud::player_view`]).
    pub fn player_fov(&self, seat: Option<&str>) -> Result<f32, Error> {
        let player = Player::read()?;
        let fov = player
            .fov
            .ok_or_else(|| Error::GameData("the profile sets no FOV".into()))?;
        self.rendered_fov(fov, seat)
            .ok_or_else(|| Error::GameData("no FOV rule for this seat in this build".into()))
    }

    /// The pilot seat's view for the player of the primary install, `body`
    /// seated, on a `viewport` px screen: the FOV from their profile
    /// ([`Hud::player_fov`]), the eye corrected by the ship's measured
    /// [`eye_correction`]. Set [`View::vertical_fov`] or
    /// [`View::eye_correction`] after to override either. It places the
    /// HUD at the scale the game draws it, but the scan reader is still
    /// tuned to the 65° stand-in: see [`EYE_CORRECTIONS`].
    pub fn player_view(&self, body: Body, viewport: [f32; 2]) -> Result<View, Error> {
        Ok(View {
            eye: EyeFrom::Body(body),
            seat: None,
            vertical_fov: self.player_fov(None)?,
            viewport,
            eye_correction: eye_correction(&self.ship),
        })
    }

    /// The camera position `view` puts in its seat; `None` when the seat
    /// isn't in this ship or has no eye for the body.
    pub fn eye(&self, view: &View) -> Option<[f32; 3]> {
        let seat = self.seat(view.seat.as_deref())?;
        match view.eye {
            EyeFrom::Measured(p) => Some(p),
            EyeFrom::Body(b) => {
                let eye = seat.eye(b, view.vertical_fov)?;
                // along the seat's view (the sit frame's +y), as the FOV's
                // pull moves it
                let forward = [seat.frame[0][1], seat.frame[1][1], seat.frame[2][1]];
                let n = forward.iter().map(|v| v * v).sum::<f32>().sqrt().max(1e-6);
                Some(std::array::from_fn(|i| {
                    eye[i] + forward[i] / n * view.eye_correction
                }))
            }
        }
    }

    /// The element with this id (a [`spec::Mining`] or an [`ElementId`]),
    /// on the first card that has it.
    pub fn element<'i>(&self, id: impl Into<ElementId<'i>>) -> Option<&Element> {
        let id = id.into();
        self.elements().find(|e| e.id() == id)
    }

    /// The elements whose fixed text is `key`.
    pub fn by_key<'s>(&'s self, key: &'s str) -> impl Iterator<Item = &'s Element> {
        self.elements()
            .filter(move |e| e.key.as_deref() == Some(key))
    }

    fn elements(&self) -> impl Iterator<Item = &Element> {
        self.cards.iter().flat_map(|c| &c.elements)
    }

    /// Every element of every card on screen for `view`, a repeated one
    /// once per row ([`Repeat::rows`]); elements behind the eye are left
    /// out. Empty when [`Hud::eye`] has none.
    pub fn locate(&self, view: &View) -> Located<'_> {
        let Some(camera) = self.camera(view) else {
            return Located(Vec::new());
        };
        let mut out = Vec::new();
        for card in &self.cards {
            let surface = surface(card);
            for element in &card.elements {
                let [x, y, w, h] = element.place.rect();
                for row in 0..element.repeat.map_or(1, |r| r.rows) {
                    let [dx, dy] = element.repeat.map_or([0.0; 2], |r| r.offset(row));
                    let (x, y) = (x + dx, y + dy);
                    // The local scale, from a square around the middle: a
                    // card seen at an angle has no single one.
                    let (cx, cy) = (x + w / 2.0, y + h / 2.0);
                    let probe = Rect::new(cx - PROBE / 2.0, cy - PROBE / 2.0, PROBE, PROBE);
                    let (Some(r), Some(p)) = (
                        surface.project(Rect::new(x, y, w, h), &camera),
                        surface.project(probe, &camera),
                    ) else {
                        continue;
                    };
                    out.push(OnScreen {
                        card,
                        element,
                        row,
                        rect: ScreenRect {
                            x: r.x,
                            y: r.y,
                            w: r.w,
                            h: r.h,
                        },
                        scale: [p.w / PROBE, p.h / PROBE],
                    });
                }
            }
        }
        Located(out)
    }

    /// Where `point` (card px) of `card` lands on screen for `view`; `None`
    /// behind the eye or without one.
    pub fn project(&self, view: &View, card: &Card, point: [f32; 2]) -> Option<[f32; 2]> {
        self.camera(view)?.project(surface(card).point(point))
    }

    fn camera(&self, view: &View) -> Option<Camera> {
        let seat = self.seat(view.seat.as_deref())?;
        let eye = self.eye(view)?;
        Some(Camera::along(
            &seat.frame,
            eye,
            view.vertical_fov,
            view.viewport,
        ))
    }

    /// The HUD of the ship whose record name is `ship` (`DRAK_Golem`), from
    /// the primary install; cached in `cache` per build and ship. The first
    /// cook of a build parses the DataCore, the ship's hull and its
    /// loadout: a minute or two. An app that has the install and the
    /// parsed DataCore already calls [`Hud::cook_from`] instead.
    pub fn cook(ship: &str, cache: &Path) -> Result<Self, Error> {
        Self::cook_each(&[ship], cache)?
            .pop()
            .unwrap_or_else(|| Err(Error::NoHud(format!("{ship}: not cooked"))))
    }

    /// [`Hud::cook`] for several ships, one result per ship in order: the
    /// DataCore is parsed once, and only when one of them is not cached.
    /// The outer error is the install's or the parse's; a ship that does
    /// not cook gets its own.
    pub fn cook_each(ships: &[&str], cache: &Path) -> Result<Vec<Result<Self, Error>>, Error> {
        let game = |what: &str, e: &dyn std::fmt::Display| Error::GameData(format!("{what}: {e}"));
        let install = discover_primary().map_err(|e| game("finding the install", &e))?;
        let file = |ship: &str| {
            let key = format!("{}-{ship}", build_of(&install)).replace(
                |c: char| !c.is_ascii_alphanumeric() && c != '.' && c != '-',
                "_",
            );
            cache.join(format!("hud{COOK}-{key}.json"))
        };
        let mut out: Vec<Option<Result<Self, Error>>> = ships
            .iter()
            .map(|ship| {
                std::fs::read(file(ship))
                    .ok()
                    .and_then(|b| serde_json::from_slice::<Hud>(&b).ok())
                    .map(Ok)
            })
            .collect();
        if out.iter().all(Option::is_some) {
            return Ok(out.into_iter().flatten().collect());
        }

        let assets =
            AssetSource::from_install(&install).map_err(|e| game("opening Data.p4k", &e))?;
        let data = AssetData::extract(&assets, &AssetConfig::standard())
            .map_err(|e| game("extracting", &e))?;
        let datacore =
            Datacore::parse(&assets, &data).map_err(|e| game("parsing the DataCore", &e))?;
        for (ship, slot) in ships.iter().zip(&mut out) {
            if slot.is_some() {
                continue;
            }
            let hud = Self::cook_from(&install, &assets, &datacore, ship).and_then(|hud| {
                let path = file(ship);
                let write = || -> std::io::Result<()> {
                    std::fs::create_dir_all(cache)?;
                    std::fs::write(&path, serde_json::to_vec(&hud)?)
                };
                write().map_err(|e| game(&format!("writing {}", path.display()), &e))?;
                Ok(hud)
            });
            *slot = Some(hud);
        }
        Ok(out.into_iter().flatten().collect())
    }

    /// The HUD of the ship whose record name is `ship` (`DRAK_Golem`), from
    /// game data the caller has already opened: [`Hud::cook`] without the
    /// install discovery, the parse and the cache, for an app that chose
    /// the install and parsed its DataCore itself.
    ///
    /// The caller passes the install (its channel and build version name
    /// [`Hud::build`]), that install's `Data.p4k` as an [`AssetSource`]
    /// and the [`Datacore`] parsed from it. The three must be of one
    /// build: nothing here can tell them apart. The result is the value
    /// [`Hud::cook`] would cache for that build; caching it is the
    /// caller's (it serialises with serde).
    ///
    /// It touches no file of its own: everything beyond the DataCore is
    /// read from `assets` (the hull's geometry, the seats' skeletons and
    /// clips, the font map).
    ///
    /// Stack: it runs sc-holotable's record builders (items, vehicles,
    /// visuals, UI canvases) over `datacore`, whose generated decoders are
    /// deep. The workbench runs it on a release build's main thread; an
    /// app that runs those builders on a big-stack thread for that reason
    /// calls this there too.
    pub fn cook_from(
        install: &Installation,
        assets: &AssetSource,
        datacore: &Datacore,
        ship: &str,
    ) -> Result<Self, Error> {
        let game = |what: &str, e: &dyn std::fmt::Display| Error::GameData(format!("{what}: {e}"));
        let build = build_of(install);
        let names: HashMap<Guid, String> = datacore
            .db()
            .all_records()
            .filter_map(|r| Some((r.id(), r.name()?.rsplit('.').next()?.to_string())))
            .collect();
        let name = |g: &Guid| names.get(g).cloned().unwrap_or_default();

        let items = Items::build(datacore.records());
        let containers = PortContainers::build(datacore, assets);
        let vehicles = Vehicles::build(datacore, &items, &containers, assets);
        let visuals = Visuals::build(datacore, &items);
        let paths = GeometryPaths::build(datacore);
        let canvases = Canvases::build(datacore.records());
        let displays = Displays::build(datacore);
        let fonts = FontStyles::build(datacore.records());
        let fields = TextFields::build(datacore.records());
        let styles = Styles::build(datacore.records());
        let faces = assets
            .read(FontConfig::PATH)
            .and_then(|b| FontConfig::parse(&b))
            .map_err(|e| game("reading the font map", &e))?;

        let (_, vehicle) = vehicles
            .iter()
            .find(|(g, _)| name(g) == ship)
            .ok_or_else(|| {
                // the record names that share the name's last word, so a
                // caller guessing a name sees what the build calls it
                let word = ship.rsplit('_').next().unwrap_or(ship).to_ascii_lowercase();
                let mut near: Vec<String> = vehicles
                    .iter()
                    .map(|(g, _)| name(g))
                    .filter(|n| n.to_ascii_lowercase().contains(&word))
                    .collect();
                near.sort();
                near.dedup();
                near.truncate(16);
                let near = match near.is_empty() {
                    true => String::new(),
                    false => format!("; similar: {}", near.join(", ")),
                };
                Error::NoHud(format!("no vehicle {ship} in {build}{near}"))
            })?;
        // A ship's text fields are styled under its maker's brand.
        let brand = vehicle
            .manufacturer
            .and_then(|m| Manufacturers::build(datacore.records()).get(&m)?.ui_style);
        let palette = brand
            .and_then(|b| styles.get(&b))
            .map(|s| {
                s.colors()
                    .map(|(role, c)| (format!("{role:?}"), [c.r, c.g, c.b, c.a]))
                    .collect()
            })
            .unwrap_or_default();
        let hull = HullGeometry::read(
            assets,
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
                            let l = &layout[w.id.index()];
                            let place = match &l.placement {
                                Placement::Solved(r) => Place::Rect([r.x, r.y, r.w, r.h]),
                                Placement::Anchored { point, pivot, size } => Place::Anchored {
                                    point: *point,
                                    pivot: *pivot,
                                    size: *size,
                                },
                                Placement::Runtime => continue,
                            };
                            let mut text = w.text.as_ref().map(|style| {
                                // A text field's font and size come from its
                                // preset, under the ship's brand.
                                let style = match w.kind {
                                    WidgetKind::TextField => fields.resolve(style, brand.as_ref()),
                                    _ => style.clone(),
                                };
                                spec::text_style(&style, l.scale, &fonts, &faces)
                            });
                            // A flex container places its items itself:
                            // what their pivots do there is not known.
                            let in_flex = w.affects_layout
                                && w.parent
                                    .and_then(|p| canvas.widget(p))
                                    .is_some_and(|p| p.flex.is_some());
                            let place = match &mut text {
                                Some(style) if !in_flex => {
                                    hang(place, style, w.frame.pivot, l.scale)
                                }
                                _ => place,
                            };
                            let repeat = l.repeat.map(|r| {
                                let list = layout[r.list.index()].placement.rect();
                                Repeat {
                                    step: r.step,
                                    per_line: r.per_line,
                                    line_step: r.line_step,
                                    rows: Repeat::rows_in(
                                        r.step,
                                        r.per_line,
                                        r.line_step,
                                        list.map(|b| [b.w, b.h]),
                                    ),
                                }
                            });
                            elements.push(Element {
                                canvas: name(&inner.canvas),
                                path: w.path.clone(),
                                kind: kind_name(&w.kind),
                                active: w.active,
                                key: match &w.content {
                                    Some(TextSource::Static(k)) => Some(k.as_str().to_string()),
                                    _ => None,
                                },
                                bound: match &w.content {
                                    Some(TextSource::Bound(e)) => Some(spec::bound(e)),
                                    _ => None,
                                },
                                text,
                                place,
                                scale: l.scale,
                                repeat,
                                curve: w.curve.as_ref().map(spec::curve),
                                fill: w.fill.as_ref().and_then(spec::color_switch),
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
            .filter_map(|b| Some((b, Pilot::read(assets, b.data())?)))
            .collect();
        let seats = hull
            .placements
            .iter()
            .filter_map(|p| {
                let frame = p.sit?;
                let eyes = pilots
                    .iter()
                    .filter_map(|(body, pilot)| {
                        let e = pilot.eye(assets, p, &visuals)?;
                        Some(SeatEye {
                            body: *body,
                            position: e.position,
                            forward: e.forward,
                        })
                    })
                    .collect();
                let fov = visuals
                    .get(&p.item)
                    .and_then(|v| v.seat.as_ref()?.fov.as_ref())
                    .and_then(|r| match r.mode {
                        FovMode::None => None,
                        FovMode::ApplyIfBigger => Some(SeatFov::IfBigger(r.fov)),
                        _ => Some(SeatFov::Other(r.fov)),
                    });
                Some(Seat {
                    port: p.path.clone(),
                    frame,
                    eyes,
                    fov,
                })
            })
            .collect();
        Ok(Hud {
            ship: ship.to_string(),
            build,
            font_movie: FontConfig::MOVIE_PATH.to_string(),
            cards,
            seats,
            fov_limits: FovLimits::build(datacore).map(|l| l.vertical),
            palette,
        })
    }
}

/// [`Hud::build`] for `install`: one place, so the cache key [`Hud::cook`]
/// looks up and the value [`Hud::cook_from`] stores can't drift apart.
fn build_of(install: &Installation) -> String {
    format!("{}-{}", install.channel, install.manifest.version)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spec::Mining;

    fn element(path: &str, place: Place, repeat: Option<Repeat>) -> Element {
        Element {
            canvas: "Panel".into(),
            path: path.into(),
            kind: "Text".into(),
            active: true,
            key: (path == "Label").then(|| "@label".to_string()),
            bound: None,
            text: Some(TextStyle {
                font: None,
                px: Some(20.0),
                case: spec::Case::None,
                h_align: spec::HAlign::Left,
                v_align: spec::VAlign::Top,
                letter_spacing: 0.0,
                kerning: false,
                auto_size: [true, false],
                color: None,
            }),
            place,
            scale: [1.0, 1.0],
            repeat,
            curve: None,
            fill: None,
        }
    }

    /// A 1000×1000 px card, one metre wide, a metre ahead of an eye at the
    /// origin looking along +y: at a 90° FOV on a 1000 px screen a card
    /// pixel is half a screen pixel.
    fn hud() -> Hud {
        let rows = Repeat {
            step: [100.0, 0.0],
            per_line: Some(1),
            line_step: [0.0, 40.0],
            rows: 3,
        };
        let anchored = Place::Anchored {
            point: [600.0, 400.0],
            pivot: [1.0, 0.0],
            size: [None, Some(30.0)],
        };
        Hud {
            ship: "Test".into(),
            build: "TEST".into(),
            font_movie: String::new(),
            cards: vec![Card {
                canvas: "Dashboard".into(),
                root: "Root".into(),
                origin: [-0.5, 1.0, 0.5],
                x_axis: [0.001, 0.0, 0.0],
                y_axis: [0.0, 0.0, -0.001],
                elements: vec![
                    element("Label", Place::Rect([100.0, 100.0, 200.0, 50.0]), None),
                    element("Row/Value", anchored, Some(rows)),
                ],
            }],
            seats: vec![Seat {
                port: "hardpoint_seat_pilot".into(),
                frame: [
                    [1.0, 0.0, 0.0, 0.0],
                    [0.0, 1.0, 0.0, 0.0],
                    [0.0, 0.0, 1.0, 0.0],
                ],
                eyes: Vec::new(),
                fov: Some(SeatFov::IfBigger(60.0)),
            }],
            fov_limits: Some([54.0, 84.0]),
            palette: Vec::new(),
        }
    }

    fn view() -> View {
        View {
            eye: EyeFrom::Measured([0.0; 3]),
            seat: None,
            vertical_fov: 90.0,
            viewport: [1000.0, 1000.0],
            eye_correction: 0.0,
        }
    }

    #[test]
    fn the_data_eye_is_moved_along_the_view_by_the_correction() {
        let mut hud = hud();
        hud.seats[0].eyes.push(SeatEye {
            body: Body::Female,
            position: [0.0, 0.0, 0.0],
            forward: [0.0, 1.0, 0.0],
        });
        let at = |shift: f32| {
            let view = View {
                eye: EyeFrom::Body(Body::Female),
                vertical_fov: 65.0,
                eye_correction: shift,
                ..view()
            };
            hud.eye(&view).expect("an eye")
        };
        // 65° is the pull's reference: no pull, so only the correction
        assert_eq!(at(0.0), [0.0, 0.0, 0.0]);
        assert!((at(-0.02)[1] + 0.02).abs() < 1e-6);
        assert!(eye_correction("DRAK_Golem") < 0.0);
        assert_eq!(eye_correction("Test"), 0.0);
        // a measured eye stays where it was measured
        let measured = View {
            eye_correction: -0.02,
            ..view()
        };
        assert_eq!(hud.eye(&measured), Some([0.0; 3]));
    }

    #[test]
    fn elements_are_found_by_id_and_key() {
        let hud = hud();
        let id = ElementId {
            canvas: "Panel",
            path: "Row/Value",
        };
        assert_eq!(hud.element(id).map(|e| e.path.as_str()), Some("Row/Value"));
        assert!(hud.element(Mining::Mass).is_none());
        assert_eq!(hud.by_key("@label").count(), 1);
        let placed = hud.locate(&view());
        assert_eq!(placed.len(), 4);
        assert_eq!(placed.by_key("@label").count(), 1);
        assert_eq!(placed.find(id).map(|p| p.row), Some(0));
        assert_eq!(placed.rows(id).count(), 3);
    }

    #[test]
    fn a_seat_reads_its_own_copy_of_a_card() {
        let mut hud = hud();
        // another seat's copy of the dashboard, a metre to the right, and
        // a card of another canvas beside
        let mut copy = hud.cards[0].clone();
        copy.origin[0] += 1.0;
        let mut other = hud.cards[0].clone();
        other.canvas = "Generic".into();
        hud.cards.insert(0, copy);
        hud.cards.push(other);
        let id = ElementId {
            canvas: "Panel",
            path: "Label",
        };
        let placed = hud.locate(&view());
        assert_eq!(placed.rows(id).count(), 3);
        let seen = placed.seat_copy(id, view().viewport);
        let cards: Vec<&str> = seen.rows(id).map(|p| p.card.canvas.as_str()).collect();
        assert_eq!(cards, ["Dashboard", "Generic"]);
        // the copy straight ahead, not the first one
        assert!(seen.rows(id).all(|p| p.rect.x < 500.0));
        // one card: nothing to choose
        let one = hud.cards[1..2].to_vec();
        let single = Hud {
            cards: one,
            ..hud.clone()
        };
        let placed = single.locate(&view());
        assert_eq!(placed.seat_copy(id, view().viewport).len(), placed.len());
    }

    #[test]
    fn every_row_of_a_list_is_placed_a_line_apart() {
        let hud = hud();
        let placed = hud.locate(&view());
        let id = ElementId {
            canvas: "Panel",
            path: "Row/Value",
        };
        let rows: Vec<&OnScreen> = placed.rows(id).collect();
        for (n, p) in rows.iter().enumerate() {
            assert_eq!(p.row, n as u32);
            // card px (600, 400 + 40n) at half a screen px per card px
            assert!((p.rect.x - 550.0).abs() < 0.01, "{:?}", p.rect);
            assert!((p.rect.y - (450.0 + 20.0 * n as f32)).abs() < 0.01);
            assert!((p.scale[0] - 0.5).abs() < 1e-3 && (p.scale[1] - 0.5).abs() < 1e-3);
            // the height is the data's, the width is the content's
            assert!(p.rect.w.abs() < 0.01 && (p.rect.h - 15.0).abs() < 0.01);
            // 4 em of 20 card px, ending at the point (pivot x = 1)
            let line = p.line(4.0).expect("a font size");
            assert!((line.w - 40.0).abs() < 0.01 && (line.x - 510.0).abs() < 0.01);
            assert!((line.h - 15.0).abs() < 0.01);
        }
    }

    #[test]
    fn the_fov_is_the_larger_of_the_players_and_the_seats_within_the_limits() {
        let mut hud = hud();
        assert_eq!(hud.rendered_fov(63.09, None), Some(63.09));
        assert_eq!(hud.rendered_fov(55.0, None), Some(60.0));
        assert_eq!(hud.rendered_fov(95.0, None), Some(84.0));
        hud.seats[0].fov = None;
        assert_eq!(hud.rendered_fov(50.0, None), Some(54.0));
        hud.seats[0].fov = Some(SeatFov::Other(70.0));
        assert_eq!(hud.rendered_fov(63.0, None), None);
        hud.fov_limits = None;
        hud.seats[0].fov = None;
        assert_eq!(hud.rendered_fov(63.0, None), None);
    }

    #[test]
    fn an_anchored_place_hangs_its_known_size_from_the_pivot() {
        let place = Place::Anchored {
            point: [100.0, 50.0],
            pivot: [0.5, 0.5],
            size: [None, Some(20.0)],
        };
        assert_eq!(place.rect(), [100.0, 40.0, 0.0, 20.0]);
    }

    fn auto_sized(h: spec::HAlign, v: spec::VAlign) -> TextStyle {
        TextStyle {
            h_align: h,
            v_align: v,
            auto_size: [true, true],
            ..element("T", Place::Rect([0.0; 4]), None)
                .text
                .expect("a text")
        }
    }

    #[test]
    fn an_auto_sized_text_sits_at_its_pivot() {
        use spec::{HAlign, VAlign};
        let rect = Place::Rect([10.0, 20.0, 42.0, 42.0]);
        // `LOCK`: named top-aligned, drawn at mid-height
        let mut lock = auto_sized(HAlign::Left, VAlign::Top);
        assert_eq!(hang(rect, &mut lock, [0.0, 0.5], [1.0, 1.0]), rect);
        assert_eq!((lock.h_align, lock.v_align), (HAlign::Left, VAlign::Center));
        // `GSAF`: a pivot at the top-left keeps it there
        let mut gsaf = auto_sized(HAlign::Left, VAlign::Top);
        assert_eq!(hang(rect, &mut gsaf, [0.0, 0.0], [1.0, 1.0]), rect);
        assert_eq!((gsaf.h_align, gsaf.v_align), (HAlign::Left, VAlign::Top));
        // the alignment named does not count, on either axis
        let mut value = auto_sized(HAlign::Right, VAlign::Top);
        assert_eq!(hang(rect, &mut value, [0.5, 1.0], [1.0, 1.0]), rect);
        assert_eq!(
            (value.h_align, value.v_align),
            (HAlign::Center, VAlign::Bottom)
        );
        // only on the axes that grow, and not where a scale flips
        let mut fixed = auto_sized(HAlign::Right, VAlign::Top);
        fixed.auto_size = [false, true];
        hang(rect, &mut fixed, [0.5, 0.5], [1.0, -1.0]);
        assert_eq!((fixed.h_align, fixed.v_align), (HAlign::Right, VAlign::Top));
    }

    #[test]
    fn a_pivot_no_alignment_names_leaves_the_axis_to_the_content() {
        let mut label = auto_sized(spec::HAlign::Left, spec::VAlign::Top);
        let place = hang(
            Place::Rect([100.0, 50.0, 56.0, 56.0]),
            &mut label,
            [0.0, 0.25],
            [1.0, 1.0],
        );
        assert_eq!(
            place,
            Place::Anchored {
                point: [100.0, 64.0],
                pivot: [0.0, 0.25],
                size: [Some(56.0), None],
            }
        );
        assert_eq!(label.v_align, spec::VAlign::Top);
        // an axis already left to the content stays so
        let anchored = Place::Anchored {
            point: [5.0, 5.0],
            pivot: [0.0, 0.25],
            size: [None, Some(20.0)],
        };
        assert_eq!(
            hang(anchored, &mut label, [0.0, 0.25], [1.0, 1.0]),
            Place::Anchored {
                point: [5.0, 5.0],
                pivot: [0.0, 0.25],
                size: [None, None],
            }
        );
    }

    #[test]
    #[ignore = "cooks from the game install; SCREENSCAN_CACHE names the cook cache"]
    fn the_golem_has_every_mining_element() {
        let cache = std::env::var_os("SCREENSCAN_CACHE").expect("set SCREENSCAN_CACHE");
        let hud = Hud::cook("DRAK_Golem", Path::new(&cache)).expect("the Golem cooks");
        for id in Mining::ALL {
            assert!(hud.element(id).is_some(), "{id:?} is not in the data");
        }
        let mass = hud.element(Mining::Mass).expect("checked above");
        let style = mass.text.as_ref().expect("a text");
        assert!(style.font.is_some() && style.px.is_some(), "{style:?}");
        assert!(mass.bound.as_ref().is_some_and(|b| b.number().is_some()));
        let resistance = hud.element(Mining::Resistance).expect("checked above");
        let bound = resistance.bound.as_ref().expect("a bound value");
        assert_eq!(bound.suffix(), Some("@ea_ui_SymbolPercentage"));
        // Auto-sized texts sit at their pivots: both rows of toggles at
        // mid-height, `GSAF` at the top, though the data names all of them
        // top-aligned.
        let v_align = |key: &str| {
            let e = hud.by_key(key).next().expect(key);
            e.text.as_ref().expect("a text").v_align
        };
        for key in ["@flightHUD_Label_LOCK", "@flightHUD_Label_GEAR"] {
            assert_eq!(v_align(key), spec::VAlign::Center, "{key}");
        }
        assert_eq!(v_align("@flightHUD_Label_GSAF"), spec::VAlign::Top);
        assert_eq!(style.v_align, spec::VAlign::Center, "mass: {style:?}");
        for id in [
            Mining::CompositionAmount,
            Mining::CompositionName,
            Mining::CompositionQuality,
        ] {
            let repeat = hud.element(id).and_then(|e| e.repeat).expect("a list row");
            assert!(repeat.rows >= 2, "{id:?}: {repeat:?}");
            assert!(repeat.offset(1)[1] > 0.0, "{id:?} steps down: {repeat:?}");
        }
    }
}
