//! The Sky tab: the whole sky as seen when lying on your back, at any time of the night.

use std::f32::consts::TAU;
use std::ops::RangeInclusive;
use std::sync::Arc;

use chrono::{Datelike, Months, NaiveDate, Timelike, Weekday};
use eframe::egui::{
    self, pos2, vec2, Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Stroke, Vec2,
};
use seestar::{DeviceInfo, Status};
use serde_json::{json, Value};

use crate::catalog::{self, Catalog, Figures, Kind, Object, Shown};
use crate::night::{self, clock, Night, Track};
use crate::search::{self, Search};
use crate::sky::{self, Site};
use crate::style::{self, Icon, AMBER, DIM};
use crate::tip::Tip;
use crate::tonight::{self, Tonight, AXIS_TEXT, DARK, DAY, DUSK, GRID};

/// Magnitudes to choose from, and the usual ones. The lowest includes what is brighter still.
const MAGNITUDES: RangeInclusive<f64> = 0.0..=14.0;
const USUAL: [f64; 2] = [0.0, 10.0];
/// They change in steps of this, and are at least one apart.
const MAGNITUDE_STEP: f64 = 0.5;
/// What has no magnitude is shown if it has a name or is large: from this size on, in arc
/// minutes, with all the others, and only larger ones with fewer of them.
const LARGE: f64 = 30.0;

fn large(faintest: f64) -> f64 {
    LARGE * 2_f64.powf((MAGNITUDES.end() - faintest) / 2.0)
}

fn within(o: &Shown, [brightest, faintest]: [f64; 2]) -> bool {
    match o.magnitude {
        Some(m) => m <= faintest && (m >= brightest || brightest <= *MAGNITUDES.start()),
        None => o.name.is_some() || o.size.is_some_and(|s| s >= large(faintest)),
    }
}

/// The time moves in steps of this.
const STEP: i64 = 300;
/// The dome by day, at dusk and when it is dark, and at the horizon what is too low.
const SKY_DAY: Color32 = Color32::from_rgb(34, 54, 92);
const SKY_DUSK: Color32 = Color32::from_rgb(17, 27, 52);
const SKY_DARK: Color32 = Color32::from_rgb(7, 11, 24);
const HORIZON: Color32 = Color32::from_rgb(46, 108, 190);
const LOW: Color32 = Color32::from_rgb(158, 194, 240);
const ICON_GAP: f32 = 6.0;
/// The height of the plan below the slider.
const PLAN: f32 = 34.0;
/// What the calendar has. The places of the Sun and the Moon are good enough for these.
const YEARS: RangeInclusive<i32> = 1950..=2100;
/// The usual height of the details of an object. They get more if they need it.
const DETAILS: f32 = 398.0;
const LINES: Color32 = Color32::from_rgb(92, 122, 172);
const NAMES: Color32 = Color32::from_rgb(150, 175, 216);
const LABELS: usize = 45;
/// How near the pointer has to be to an object.
const NEAR: f32 = 12.0;

fn color(kind: Kind) -> Color32 {
    match kind {
        Kind::Galaxy => Color32::from_rgb(255, 157, 118),
        Kind::GalaxyCluster => Color32::from_rgb(214, 120, 150),
        Kind::OpenCluster => Color32::from_rgb(111, 177, 255),
        Kind::GlobularCluster => Color32::from_rgb(240, 215, 120),
        Kind::EmissionNebula => Color32::from_rgb(240, 95, 95),
        Kind::ReflectionNebula => Color32::from_rgb(130, 160, 240),
        Kind::PlanetaryNebula => Color32::from_rgb(90, 215, 200),
        Kind::DarkNebula => Color32::from_rgb(150, 140, 130),
        Kind::SupernovaRemnant => Color32::from_rgb(200, 130, 235),
        Kind::Other => Color32::from_gray(200),
    }
}

/// The usual signs of star charts, more or less.
fn draw_sign(p: &egui::Painter, at: Pos2, r: f32, kind: Kind, strength: f32) {
    let c = color(kind).gamma_multiply(strength);
    let line = Stroke::new(1.3_f32, c);
    let square = Rect::from_center_size(at, egui::Vec2::splat(1.8 * r));
    let cross = |from: f32, to: f32| {
        for d in [vec2(1.0, 0.0), vec2(0.0, 1.0), vec2(-1.0, 0.0), vec2(0.0, -1.0)] {
            p.line_segment([at + d * from, at + d * to], line);
        }
    };
    match kind {
        Kind::Galaxy => {
            let size = vec2(1.25 * r, 0.65 * r);
            p.add(egui::epaint::EllipseShape { center: at, radius: size, fill: c, stroke: line });
        }
        Kind::GalaxyCluster => {
            for d in [vec2(-0.6, 0.45), vec2(0.6, 0.45), vec2(0.0, -0.6)] {
                p.circle_filled(at + d * r, 0.42 * r, c);
            }
        }
        Kind::OpenCluster => {
            for i in 0..6 {
                let d = egui::Vec2::angled(i as f32 / 6.0 * TAU);
                p.circle_filled(at + d * r, 0.26 * r, c);
            }
        }
        Kind::GlobularCluster => {
            p.circle_stroke(at, r, line);
            cross(0.0, r);
        }
        Kind::EmissionNebula => {
            p.rect(square, 1.0, c.gamma_multiply(0.35), line);
        }
        Kind::ReflectionNebula => {
            p.rect_stroke(square, 1.0, line);
        }
        Kind::PlanetaryNebula => {
            p.circle_stroke(at, 0.6 * r, line);
            cross(0.6 * r, 1.3 * r);
        }
        Kind::DarkNebula => {
            p.rect_filled(square, 1.0, c.gamma_multiply(0.45));
        }
        Kind::SupernovaRemnant => {
            p.circle_stroke(at, r, line);
            p.circle_filled(at, 0.3 * r, c);
        }
        Kind::Other => {
            p.circle_filled(at, 0.5 * r, c);
        }
    }
}

/// The ring of the sky below the minimum altitude, bluer towards the horizon.
fn low_sky(dome: Dome, min_altitude: f64) -> egui::Mesh {
    const PARTS: u32 = 360;
    let mut mesh = egui::Mesh::default();
    for i in 0..PARTS {
        let az = i as f64 * 360.0 / PARTS as f64;
        mesh.colored_vertex(dome.at(min_altitude, az), HORIZON.gamma_multiply(0.12));
        mesh.colored_vertex(dome.at(0.0, az), HORIZON.gamma_multiply(0.75));
        let (a, b) = (2 * i, 2 * ((i + 1) % PARTS));
        mesh.add_triangle(a, a + 1, b);
        mesh.add_triangle(a + 1, b, b + 1);
    }
    mesh
}

/// The part of the sky in view.
#[derive(Clone, Copy, Debug)]
struct Zoom {
    /// 1 for the whole sky.
    factor: f32,
    /// What is in the middle of the view, from the zenith, in radii of the dome.
    middle: Vec2,
}

impl Zoom {
    const WHOLE: Zoom = Zoom { factor: 1.0, middle: Vec2::ZERO };
    /// The frame of a telescope then fills much of the view.
    const LARGEST: f32 = 64.0;
    const LARGEST_FIGURE: f32 = 8.0;

    fn dome(self, area: Rect) -> Dome {
        let radius = whole_radius(area) * self.factor;
        Dome { center: area.center() - self.middle * radius, radius }
    }

    /// What is at the pointer stays there, as far as the dome still fills the view.
    fn by(self, area: Rect, pointer: Pos2, change: f32) -> Zoom {
        let old = self.dome(area);
        let factor = (self.factor * change).clamp(1.0, Self::LARGEST);
        let radius = whole_radius(area) * factor;
        let place = (pointer - old.center) / old.radius;
        Self::within(factor, place - (pointer - area.center()) / radius)
    }

    /// The sky moves with the pointer.
    fn dragged(self, area: Rect, by: Vec2) -> Zoom {
        Self::within(self.factor, self.middle - by / self.dome(area).radius)
    }

    /// All of these places, from the zenith in radii of the dome, with some room around them.
    fn showing(area: Rect, places: &[Vec2]) -> Zoom {
        let bounds = Rect::from_points(&places.iter().map(|p| p.to_pos2()).collect::<Vec<_>>());
        let room = area.size() / whole_radius(area) * 0.8;
        let mut factor = (room / bounds.size().max(vec2(0.01, 0.01))).min_elem();
        factor = factor.clamp(1.0, Self::LARGEST_FIGURE);
        // Near the horizon the middle cannot be there, so it takes a wider view.
        loop {
            let zoom = Self::within(factor, bounds.center().to_vec2());
            let half = area.size() / whole_radius(area) / factor / 2.0;
            let view = Rect::from_center_size(zoom.middle.to_pos2(), half * 2.0);
            if factor == 1.0 || view.contains_rect(bounds) {
                return zoom;
            }
            factor = (factor * 0.95).max(1.0);
        }
    }

    fn within(factor: f32, middle: Vec2) -> Zoom {
        // Nothing when it is all in view, so that zooming out ends where it began.
        let most = 1.0 - 1.0 / factor;
        let scale = (most / middle.length().max(1e-6)).min(1.0);
        Zoom { factor, middle: middle * scale }
    }
}

/// Where the buttons are, one below the other at the top left of the sky.
fn icons(area: Rect) -> Rect {
    let size = vec2(style::ICON_BUTTON.x, 2.0 * style::ICON_BUTTON.y + ICON_GAP);
    Rect::from_min_size(area.min, size)
}

fn whole_radius(area: Rect) -> f32 {
    area.size().min_elem() / 2.0 - 20.0
}

/// Where north is up, east is left as when looking up, and the zenith in the middle.
#[derive(Clone, Copy)]
struct Dome {
    center: Pos2,
    radius: f32,
}

impl Dome {
    fn at(self, alt: f64, az: f64) -> Pos2 {
        let r = self.ring(alt);
        let (sin, cos) = (az.to_radians().sin() as f32, az.to_radians().cos() as f32);
        self.center - vec2(sin, cos) * r
    }

    /// The part of a line that is above the horizon.
    fn visible(self, a: Pos2, b: Pos2) -> Option<[Pos2; 2]> {
        let up = |p: Pos2| p.distance(self.center) <= self.radius;
        let (a, mut low) = match (up(a), up(b)) {
            (true, true) => return Some([a, b]),
            (true, false) => (a, b),
            (false, true) => (b, a),
            _ => return None,
        };
        let mut high = a;
        for _ in 0..12 {
            let middle = high.lerp(low, 0.5);
            *(if up(middle) { &mut high } else { &mut low }) = middle;
        }
        Some([a, high])
    }

    /// How far from the middle this altitude is.
    fn ring(self, alt: f64) -> f32 {
        (1.0 - alt / 90.0) as f32 * self.radius
    }
}

/// `SE` for 135 degrees.
pub fn compass(az: f64) -> &'static str {
    const NAMES: [&str; 8] = ["N", "NE", "E", "SE", "S", "SW", "W", "NW"];
    NAMES[(az / 45.0).round() as usize % 8]
}

fn minutes(size: f64) -> String {
    if size >= 60.0 {
        format!("{:.1}°", size / 60.0)
    } else {
        format!("{size:.1}'")
    }
}

/// The best known first: bright ones, and those that have a name.
fn rank(o: &Shown) -> f64 {
    let messier = if o.designation.starts_with("M ") { 4.0 } else { 0.0 };
    let named = if o.name.is_some() { 3.0 } else { 0.0 };
    o.magnitude.unwrap_or(12.0) - messier - named
}

/// An object above the horizon, by its place in the list.
struct Up {
    object: usize,
    alt: f64,
    az: f64,
}

/// The altitude and azimuth of everything in [`Figures`].
#[derive(Default)]
struct Placed {
    stars: Vec<((f64, f64), f64)>,
    names: Vec<((f64, f64), String)>,
    lines: Vec<Vec<(f64, f64)>>,
}

/// The telescope that was connected last, for the frame of its main camera.
#[derive(Clone, Debug, PartialEq)]
pub struct Scope {
    /// As it is called in short: `S50 Pro`.
    pub model: String,
    /// The short and the long side in degrees.
    pub view: (f64, f64),
    /// The long side is then along the declination, and otherwise upright.
    pub eq_mode: bool,
}

impl Scope {
    /// Nothing for a model that is not known.
    pub fn new(device: &DeviceInfo, eq_mode: bool) -> Option<Self> {
        let view = device.field_of_view()?;
        let model = device.model.as_deref()?;
        let model = model.strip_prefix("Seestar ").unwrap_or(model);
        let model = model.split(" (").next().unwrap_or(model).to_owned();
        Some(Scope { model, view, eq_mode })
    }

    /// The outline of what the camera sees around a place in the sky of that time, as
    /// altitudes and azimuths. The last one is the first one again.
    fn frame(&self, place: (f64, f64), site: Site, t: i64) -> Vec<(f64, f64)> {
        const PARTS: usize = 8;
        let half = |side: f64| (side / 2.0).to_radians().tan();
        let (w, h) = (half(self.view.0), half(self.view.1));
        let corners = [(-w, -h), (w, -h), (w, h), (-w, h)];
        let (alt, az) = sky::altaz(place, site, t as f64);
        // Its sides are bent near the zenith, so they are drawn in parts.
        (0..=4 * PARTS)
            .map(|i| {
                let (from, to) = (corners[i / PARTS % 4], corners[(i / PARTS + 1) % 4]);
                let part = (i % PARTS) as f64 / PARTS as f64;
                let x = from.0 + (to.0 - from.0) * part;
                let y = from.1 + (to.1 - from.1) * part;
                if self.eq_mode {
                    let (ra, dec) = beside((place.0 * 15.0, place.1), x, y);
                    sky::altaz((ra / 15.0, dec), site, t as f64)
                } else {
                    let (az, alt) = beside((az, alt), x, y);
                    (alt, az)
                }
            })
            .collect()
    }
}

/// What is kept of the telescope that was connected last.
#[derive(Default)]
pub struct LastScope {
    /// Only its model and focal length.
    pub device: DeviceInfo,
    pub eq_mode: Option<bool>,
}

impl LastScope {
    pub fn load(v: &Value) -> Self {
        let device = DeviceInfo {
            model: v["model"].as_str().map(str::to_owned),
            focal_length_mm: v["focal_length"].as_f64(),
            ..Default::default()
        };
        LastScope { device, eq_mode: v["eq_mode"].as_bool() }
    }

    /// Nothing changes while none is connected.
    pub fn see(&mut self, status: &Status) {
        let new = &status.device;
        if new.model.is_none() {
            return;
        }
        if new.model != self.device.model || new.focal_length_mm != self.device.focal_length_mm {
            self.device = DeviceInfo {
                model: new.model.clone(),
                focal_length_mm: new.focal_length_mm,
                ..Default::default()
            };
            self.eq_mode = None;
        }
        self.eq_mode = status.eq_mode.or(self.eq_mode);
    }

    pub fn scope(&self) -> Option<Scope> {
        Scope::new(&self.device, self.eq_mode == Some(true))
    }
}

/// The outline of an object of its real size, as altitudes and azimuths: an ellipse, or a
/// circle as large as its longer side if its shape is not known. The last one is the first
/// one again.
fn outline(o: &Shown, place: (f64, f64), site: Site, t: i64) -> Vec<(f64, f64)> {
    const PARTS: usize = 64;
    let Some(long) = o.size else { return Vec::new() };
    let (short, angle) = o.shape.unwrap_or((long, 0.0));
    let half = |minutes: f64| (minutes / 120.0).to_radians().tan();
    let (long, short, (sin, cos)) = (half(long), half(short), angle.to_radians().sin_cos());
    (0..=PARTS)
        .map(|i| {
            let (b, a) = (i as f64 / PARTS as f64 * std::f64::consts::TAU).sin_cos();
            let (a, b) = (a * long, b * short);
            // To the east and to the north.
            let (x, y) = (a * sin + b * cos, a * cos - b * sin);
            let (ra, dec) = beside((place.0 * 15.0, place.1), x, y);
            sky::altaz((ra / 15.0, dec), site, t as f64)
        })
        .collect()
}

/// A place on the plane that touches the sky at this longitude and latitude, `x` along the
/// first and `y` along the second. Returns its longitude and latitude in degrees.
fn beside((lon, lat): (f64, f64), x: f64, y: f64) -> (f64, f64) {
    let (sin, cos) = lat.to_radians().sin_cos();
    let up = (sin + y * cos) / (1.0 + x * x + y * y).sqrt();
    let turned = x.atan2(cos - y * sin).to_degrees();
    ((lon + turned).rem_euclid(360.0), up.clamp(-1.0, 1.0).asin().to_degrees())
}

/// What the rest of the app knows that matters here.
pub struct Context<'a> {
    pub catalog: &'a Catalog,
    pub night: Option<&'a Night>,
    pub min_altitude: f64,
    pub now: i64,
    pub scope: Option<&'a Scope>,
    /// Why the telescope cannot go anywhere now, if so.
    pub blocked: Option<&'static str>,
}

/// What the app has to do with an object.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Goto(Shown),
    /// At this time, or without one in the next free time.
    Plan(Shown, Option<i64>),
    /// Only tell the user.
    Note(String),
}

/// What is at the pointer, by its place in the lists.
#[derive(Default)]
struct Near {
    object: Option<usize>,
    constellation: Option<usize>,
}

pub struct SkyView {
    /// See [`WEB_VIEW`].
    pub web_view: String,
    hidden: Vec<Kind>,
    constellations: bool,
    /// Show what the camera sees around the selected object.
    frame: bool,
    /// Of the constellations, in percent: 0 is invisible.
    opacity: f32,
    zoom: Zoom,
    details_height: f32,
    /// From the brightest to the faintest that are shown.
    magnitudes: [f64; 2],
    /// The night chosen by the user. Otherwise it is that of the plan, now.
    other: Option<Arc<Night>>,
    /// What was typed to find an object, the matches, and whether they were open.
    find: String,
    search: Search,
    finding: bool,
    /// The noon of the night of the plan.
    plan_noon: i64,
    /// The first day of the month in the calendar, while that is open.
    month: Option<NaiveDate>,
    /// Chosen by the user. Otherwise it is now, or the start of the darkness by day.
    time: Option<i64>,
    /// Read when they are first shown, the best known first.
    objects: Option<Result<Vec<Shown>, String>>,
    /// Where they are for the equinox of the night.
    places: Vec<(f64, f64)>,
    /// Its place in the list. It stays when it sets or its kind is hidden.
    selected: Option<usize>,
    /// The menu is that of an object, not of the empty sky.
    menu: bool,
    /// Read together with them.
    figures: Figures,
    up: Vec<Up>,
    placed: Placed,
    /// The night, site and time that these two are for.
    up_for: Option<(i64, sky::Site, i64)>,
}

impl SkyView {
    pub fn load(v: &Value) -> Self {
        let hidden = v["hidden"].as_array().into_iter().flatten();
        let (first, last) = (*MAGNITUDES.start(), *MAGNITUDES.end());
        let faintest = v["faintest_magnitude"].as_f64().unwrap_or(USUAL[1]);
        let faintest = faintest.clamp(first + MAGNITUDE_STEP, last);
        let brightest = v["brightest_magnitude"].as_f64().unwrap_or(USUAL[0]);
        let brightest = brightest.clamp(first, faintest - MAGNITUDE_STEP);
        let web_view = v["web_view_url"].as_str().filter(|url| is_web_view(url));
        SkyView {
            web_view: web_view.unwrap_or(WEB_VIEW).to_owned(),
            hidden: hidden.filter_map(|k| Kind::from_name(k.as_str()?)).collect(),
            magnitudes: [brightest, faintest],
            constellations: v["constellations"] != false,
            frame: v["camera_frame"] != false,
            opacity: v["constellation_opacity"].as_f64().unwrap_or(100.0).clamp(0.0, 100.0) as f32,
            time: None,
            objects: None,
            places: Vec::new(),
            selected: None,
            menu: false,
            other: None,
            find: String::new(),
            search: Search::default(),
            finding: false,
            plan_noon: 0,
            month: None,
            zoom: Zoom::WHOLE,
            details_height: DETAILS,
            figures: Figures::default(),
            up: Vec::new(),
            placed: Placed::default(),
            up_for: None,
        }
    }

    #[cfg(test)]
    pub fn time_of_slider(&self) -> Option<i64> {
        self.time
    }

    /// The objects, so that there is nothing but the constellations.
    #[cfg(test)]
    pub fn hide_all(&mut self, hide: bool) {
        self.hidden = if hide { Kind::ALL.to_vec() } else { Vec::new() };
    }

    #[cfg(test)]
    pub fn zoomed(&self) -> bool {
        self.zoom.factor > 1.0
    }

    #[cfg(test)]
    pub fn selected(&self) -> Option<usize> {
        self.selected
    }

    #[cfg(test)]
    pub fn select(&mut self, designation: &str) {
        let Some(Ok(objects)) = &self.objects else { panic!("not shown yet") };
        self.selected = objects.iter().position(|o| o.designation == designation);
        assert!(self.selected.is_some(), "{designation}");
    }

    /// Only what differs from the usual.
    pub fn settings(&self) -> Value {
        let hidden: Vec<_> = self.hidden.iter().map(|k| k.name()).collect();
        json!({
            "hidden": Some(hidden).filter(|h| !h.is_empty()),
            "constellation_opacity": (self.opacity < 100.0).then_some(self.opacity),
            "constellations": (!self.constellations).then_some(false),
            "camera_frame": (!self.frame).then_some(false),
            "brightest_magnitude": Some(self.magnitudes[0]).filter(|&m| m != USUAL[0]),
            "faintest_magnitude": Some(self.magnitudes[1]).filter(|&m| m != USUAL[1]),
            "web_view_url": Some(&self.web_view).filter(|url| *url != WEB_VIEW),
        })
    }

    /// The time of the slider, unless that is now or it follows the time.
    /// On another date it is the same hour in the night of the plan, which has only hours.
    fn chosen_time(&self, night: &Night, now: i64) -> Option<i64> {
        if self.other.is_some() {
            return Some(self.time(night, now) - night.noon + self.plan_noon);
        }
        let during = |t: &i64| (night.start..=night.end).contains(t) && (t - now).abs() >= STEP;
        self.time.filter(during)
    }

    /// The time that is shown.
    fn time(&self, night: &Night, now: i64) -> i64 {
        let during = |t: &i64| (night.start..=night.end).contains(t);
        self.time.filter(during).unwrap_or(match during(&now) {
            true => now.div_euclid(60) * 60,
            false => night.usable().0,
        })
    }

    fn wanted(&self, o: &Shown) -> bool {
        !self.hidden.contains(&o.kind) && within(o, self.magnitudes)
    }

    fn refresh(&mut self, catalog: &Catalog, night: &Night, t: i64) {
        let objects = self.objects.get_or_insert_with(|| {
            let mut all = catalog.bright(*MAGNITUDES.end(), LARGE)?;
            let mut f = catalog.figures()?;
            let places = f.stars.iter_mut().map(|s| &mut s.0);
            let places = places.chain(f.names.iter_mut().map(|n| &mut n.0));
            for place in places.chain(f.lines.iter_mut().flatten()) {
                *place = sky::precess(*place, t as f64);
            }
            self.figures = f;
            all.sort_by(|a, b| rank(a).total_cmp(&rank(b)));
            self.places = all.iter().map(|o| sky::precess((o.ra, o.dec), t as f64)).collect();
            Ok(all)
        });
        let current = Some((night.noon, night.site, t));
        if objects.is_err() || self.up_for == current {
            return;
        }
        self.up_for = current;
        let place = |(object, at): (usize, &(f64, f64))| {
            let (alt, az) = sky::altaz(*at, night.site, t as f64);
            (alt > 0.0).then_some(Up { object, alt, az })
        };
        self.up = self.places.iter().enumerate().filter_map(place).collect();
        let place = |at: &(f64, f64)| sky::altaz(*at, night.site, t as f64);
        let f = &self.figures;
        self.placed = Placed {
            stars: f.stars.iter().map(|(at, m)| (place(at), *m)).collect(),
            names: f.names.iter().map(|(at, name)| (place(at), name.clone())).collect(),
            lines: f.lines.iter().map(|l| l.iter().map(place).collect()).collect(),
        };
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        app: &Context,
        plan: &mut Tonight,
        enabled: bool,
    ) -> Option<Action> {
        let &Context { catalog, night: plan_night, min_altitude, now, .. } = app;
        let mut action = None;
        if let Some(n) = plan_night {
            self.plan_noon = n.noon;
            match &self.other {
                // The day it was chosen for has come.
                Some(o) if o.noon == n.noon => self.other = None,
                Some(o) if o.site != n.site => {
                    self.other = Some(Arc::new(Night::new(o.noon, n.site)));
                }
                _ => {}
            }
        }
        let other = self.other.clone().filter(|_| plan_night.is_some());
        let night = other.as_deref().or(plan_night);
        let app = &Context { night, ..*app };
        if let Some(n) = night {
            let t = self.time(n, now);
            self.refresh(catalog, n, t);
        }
        egui::SidePanel::left("sky_filter")
            .resizable(false)
            .exact_width(270.0)
            .frame(egui::Frame::none().fill(style::SIDE_BG).inner_margin(16.0))
            .show(ctx, |ui| {
                if !enabled {
                    ui.disable();
                }
                // From the bottom up: the filter scrolls in what is left.
                let height = self.details_height.min(ui.available_height() * 0.65);
                egui::TopBottomPanel::bottom("sky_details")
                    .exact_height(height)
                    .frame(egui::Frame::none())
                    .show_separator_line(false)
                    .show_inside(ui, |ui| {
                        let buttons = egui::TopBottomPanel::bottom("sky_actions")
                            .frame(egui::Frame::none())
                            .show_separator_line(false)
                            .show_inside(ui, |ui| self.buttons(ui, app));
                        action = action.take().or(buttons.inner);
                        let missing = self.details_panel(ui, night, plan, min_altitude, now);
                        let needed = (height + missing).max(DETAILS);
                        if (needed - self.details_height).abs() > 0.5 {
                            self.details_height = needed;
                            ui.ctx().request_repaint();
                        }
                    });
                egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                    self.filter_panel(ui, night, app.scope);
                });
            });
        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(style::SCREEN_BG).inner_margin(16.0))
            .show(ctx, |ui| {
                if !enabled {
                    ui.disable();
                }
                match (night, &self.objects) {
                    (None, _) => {
                        let text = "Connect to the telescope to use its location, or type yours \
                                    in Plan.";
                        message(ui, "Where are you observing from?", text);
                    }
                    (_, Some(Err(e))) => message(ui, "There is nothing to show", e),
                    (Some(n), _) => action = action.take().or(self.sky(ui, n, app, plan)),
                }
            });
        action
    }

    fn filter_panel(&mut self, ui: &mut egui::Ui, night: Option<&Night>, scope: Option<&Scope>) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Show").strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("None").clicked() {
                    self.hidden = Kind::ALL.to_vec();
                }
                if ui.small_button("All").clicked() {
                    self.hidden.clear();
                }
            });
        });
        ui.add_space(6.0);
        // Those above the horizon, whether their kind is shown or not.
        let mut counts = [0; Kind::ALL.len()];
        if let (Some(_), Some(Ok(objects))) = (night, &self.objects) {
            for o in self.up.iter().map(|u| &objects[u.object]) {
                counts[o.kind as usize] += usize::from(within(o, self.magnitudes));
            }
        }
        for kind in Kind::ALL {
            ui.horizontal(|ui| {
                let mut on = !self.hidden.contains(&kind);
                let (at, _) = ui.allocate_exact_size(vec2(18.0, 24.0), Sense::hover());
                draw_sign(ui.painter(), at.center(), 6.0, kind, if on { 1.0 } else { 0.4 });
                if ui.checkbox(&mut on, kind.plural()).changed() {
                    self.hidden.retain(|k| *k != kind);
                    if !on {
                        self.hidden.push(kind);
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let count = counts[kind as usize].to_string();
                    ui.label(RichText::new(count).size(12.0).color(DIM));
                });
            });
        }
        ui.add_space(8.0);
        ui.separator();
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.constellations, "Constellations");
            ui.spacing_mut().slider_width = 58.0;
            let slider = egui::Slider::new(&mut self.opacity, 0.0..=100.0);
            let slider = slider.step_by(5.0).fixed_decimals(0).suffix("%");
            ui.add_enabled(self.constellations, slider).tip("Opacity of the constellations");
        });
        ui.horizontal(|ui| {
            let text = match scope {
                Some(s) => format!("Frame of the {}", s.model),
                None => "Frame of the telescope".into(),
            };
            ui.add_enabled(scope.is_some(), egui::Checkbox::new(&mut self.frame, text))
                .tip(
                    "What the main camera sees around the selected object, when zoomed in. It is \
                     upright in ALT/AZ mode, and has north at the top in EQ mode.",
                )
                .disabled_tip("Connect to your telescope once, so that Scopsy knows its type");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some((w, h)) = scope.map(|s| s.view) {
                    ui.label(RichText::new(format!("{w:.1}° × {h:.1}°")).size(12.0).color(DIM));
                }
            });
        });
        ui.add_space(8.0);
        ui.separator();
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Magnitude Range").strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let [low, high] = &mut self.magnitudes;
                fn number(value: &mut f64, range: RangeInclusive<f64>) -> egui::DragValue<'_> {
                    egui::DragValue::new(value).range(range).speed(0.05).fixed_decimals(1)
                }
                let least = *low + MAGNITUDE_STEP;
                ui.add(number(high, least..=*MAGNITUDES.end())).tip("The faintest");
                ui.label(RichText::new("to").color(DIM));
                let most = *high - MAGNITUDE_STEP;
                ui.add(number(low, *MAGNITUDES.start()..=most)).tip("The brightest");
            });
        });
        ui.add_space(4.0);
        magnitude_slider(ui, &mut self.magnitudes);
        let text =
            "Nebulae often have no magnitude. They are shown if they have a name or are large.";
        ui.label(RichText::new(text).size(12.0).color(DIM));
        if let Some(n) = night {
            ui.add_space(8.0);
            let site = format!("Seen from {:.3}, {:.3}, as set in Plan", n.site.lat, n.site.lon);
            ui.label(RichText::new(site).size(12.0).color(DIM));
        }
    }

    /// The selected object, and why the telescope cannot go there now.
    fn target(&self, app: &Context) -> Option<(&Shown, Option<&'static str>)> {
        let (i, n) = (self.selected?, app.night?);
        let o = self.objects.as_ref()?.as_ref().ok()?.get(i)?;
        // Whatever time is shown.
        let up = sky::altaz(self.places[i], n.site, app.now as f64).0 > 0.0;
        Some((o, app.blocked.or((!up).then_some("It is below the horizon now"))))
    }

    fn buttons(&self, ui: &mut egui::Ui, app: &Context) -> Option<Action> {
        let (o, blocked) = self.target(app)?;
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.spacing_mut().button_padding = vec2(7.0, 5.0);
            let at = app.night.and_then(|n| self.chosen_time(n, app.now));
            actions(ui, o, blocked, at, &self.web_view)
        })
        .inner
    }

    /// Returns how much higher it has to be to show everything, less than 0 if it has room.
    fn details_panel(
        &self,
        ui: &mut egui::Ui,
        night: Option<&Night>,
        plan: &Tonight,
        min_altitude: f64,
        now: i64,
    ) -> f32 {
        style::header(ui, "Object Details", |_| {});
        let objects = self.objects.as_ref().and_then(|o| o.as_ref().ok());
        let selected = self.selected.and_then(|i| Some((objects?.get(i)?, self.places[i])));
        let (Some((o, at)), Some(n)) = (selected, night) else {
            ui.add_space(4.0);
            ui.label(RichText::new("Click an object in the sky to see it here.").color(DIM));
            return f32::NEG_INFINITY;
        };
        let area = egui::ScrollArea::vertical().id_salt("details").auto_shrink(false);
        let shown = area.show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 3.0;
            ui.add_space(2.0);
            ui.label(RichText::new(o.title()).size(16.0).strong());
            let t = self.time(n, now);
            let (alt, az) = sky::altaz(at, n.site, t as f64);
            let track = Track::new(n, o.ra, o.dec);
            let mut rows = vec![("Type", o.kind.name().to_owned())];
            rows.extend(o.magnitude.map(|m| ("Magnitude", format!("{m:.1}"))));
            rows.extend(o.size.map(|s| {
                let short = o.shape.map(|(short, _)| format!(" × {}", minutes(short)));
                ("Size", minutes(s) + &short.unwrap_or_default())
            }));
            rows.extend([
                ("RA", sky::format_ra(o.ra)),
                ("Dec", sky::format_dec(o.dec)),
                ("Best filter", if o.lp_filter { "LP" } else { "IR-cut" }.into()),
                (
                    "Position",
                    match alt > 0.0 {
                        true => format!("{alt:.0}° high in the {}", compass(az)),
                        false => "Below the horizon".into(),
                    },
                ),
                (
                    "Highest",
                    match track.best {
                        (best, when) if best > 0.0 => format!("{best:.0}° at {}", clock(when)),
                        _ => "Not up while it is dark".into(),
                    },
                ),
            ]);
            egui::Grid::new("object_details").num_columns(2).spacing([12.0, 2.0]).show(ui, |ui| {
                for (label, value) in rows {
                    ui.label(RichText::new(label).size(13.0).color(DIM));
                    ui.label(RichText::new(value).size(13.0));
                    ui.end_row();
                }
            });
            ui.add_space(4.0);
            let above = above(n, &track, min_altitude);
            ui.label(RichText::new(above).size(12.0).color(DIM));
            let planned = plan.planned(o, n);
            visibility(ui, n, &track, color(o.kind), min_altitude, &planned, t);
        });
        shown.content_size.y - shown.inner_rect.height()
    }

    fn sky(
        &mut self,
        ui: &mut egui::Ui,
        n: &Night,
        app: &Context,
        plan: &mut Tonight,
    ) -> Option<Action> {
        let now = app.now;
        let t = self.time(n, now);
        let date_row = ui.horizontal(|ui| {
            let title = night::local(n.noon).format("%A night").to_string();
            ui.label(RichText::new(title).size(22.0).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some(date) = self.date_buttons(ui, night::local(n.noon).date_naive()) {
                    self.go_to(date, n, t);
                }
                ui.min_rect().center().x
            })
            .inner
        });
        ui.horizontal(|ui| {
            ui.set_min_height(26.0);
            ui.spacing_mut().item_spacing.x = 24.0;
            ui.label(n.darkness());
            ui.label(RichText::new(n.moon_text()).color(AMBER));
            // Below the middle of the date.
            let at = pos2(date_row.inner, ui.min_rect().center().y);
            let color = ui.visuals().strong_text_color();
            let font = FontId::proportional(22.0);
            let time = ui.painter().text(at, Align2::CENTER_CENTER, clock(t), font, color);
            let place = pos2(time.right() + 10.0 + style::ICON_BUTTON.x / 2.0, at.y);
            let place = Rect::from_center_size(place, style::ICON_BUTTON);
            ui.allocate_new_ui(egui::UiBuilder::new().max_rect(place), |ui| {
                let chosen = self.time.is_some() || self.other.is_some();
                let b = ui.add_enabled_ui(chosen, |ui| style::icon_button(ui, Icon::Now));
                if b.inner.clicked() {
                    (self.time, self.other) = (None, None);
                }
            });
        });
        let mut action = None;
        ui.add_space(6.0);
        let space = ui.available_size() - vec2(0.0, 62.0 + PLAN + ui.spacing().item_spacing.y);
        let (area, r) =
            ui.allocate_exact_size(space.max(vec2(200.0, 200.0)), Sense::click_and_drag());
        if r.dragged_by(egui::PointerButton::Primary) && self.zoom.factor > 1.0 {
            self.zoom = self.zoom.dragged(area, r.drag_delta());
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        }
        if let Some(pointer) = r.hover_pos() {
            // With Ctrl it comes as a zoom.
            let (scroll, zoom) = ui.input(|i| (i.smooth_scroll_delta.y, i.zoom_delta()));
            if scroll != 0.0 || zoom != 1.0 {
                self.zoom = self.zoom.by(area, pointer, (scroll / 150.0).exp() * zoom);
            }
        }
        let near = self.dome(ui, area, &r, n, t, app);
        if r.clicked() && near.constellation.is_none() {
            self.selected = near.object;
        }
        if r.double_clicked() {
            match (near.object, near.constellation) {
                (Some(_), _) => {}
                (None, Some(i)) => self.zoom = self.zoom_to(area, i),
                (None, None) => self.zoom = Zoom::WHOLE,
            }
        }
        if r.secondary_clicked() {
            self.menu = near.object.is_some();
            self.selected = near.object.or(self.selected);
        }
        if let (true, Some((o, blocked))) = (self.menu, self.target(app)) {
            r.context_menu(|ui| {
                ui.label(RichText::new(&o.designation).strong());
                ui.separator();
                let at = self.chosen_time(n, now);
                action = action.take().or(actions(ui, o, blocked, at, &self.web_view));
            });
        }
        let icons = egui::UiBuilder::new().max_rect(icons(area));
        let found = ui.allocate_new_ui(icons, |ui| {
            ui.spacing_mut().item_spacing.y = ICON_GAP;
            let zoomed = self.zoom.factor > 1.0;
            let reset = ui.add_enabled_ui(zoomed, |ui| style::icon_button(ui, Icon::ResetView));
            if reset.inner.clicked() {
                self.zoom = Zoom::WHOLE;
            }
            self.find_button(ui, app.catalog)
        });
        if let Some(o) = found.inner {
            action = self.bring_into_view(app.catalog, &o, n, t).map(Action::Note);
            // From the next frame on.
            ui.ctx().request_repaint();
        }
        ui.advance_cursor_after_rect(area);
        ui.add_space(6.0);
        let bar = self.time_slider(ui, n, now, t);
        // The plan, with the same hours as the slider.
        let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), PLAN), Sense::hover());
        let line = Rect::from_x_y_ranges(bar.x_range(), row.y_range());
        let clicked = plan.strip(ui, line, (n.start, n.end), now, "Nothing in the plan yet");
        let x = bar.left() + (t - n.start) as f32 / (n.end - n.start) as f32 * bar.width();
        ui.painter().vline(x, line.y_range(), Stroke::new(1.5_f32, Color32::WHITE));
        let begin = clicked.as_ref().filter(|c| c.twice).map(|c| c.start.clamp(n.start, n.end));
        if let Some(target) = clicked.and_then(|c| plan.targets.get(c.target)) {
            let name = tonight::short(&target.name);
            let found = app.catalog.search(name);
            match found.map(|found| catalog::only(&found).cloned()) {
                Ok(Some(o)) => match self.place_of(app.catalog, &o, t) {
                    Ok(i) => {
                        self.selected = Some(i);
                        if let Some(begin) = begin {
                            self.time = Some(begin);
                            // It stays at that time, also if there is nothing to see of it.
                            if sky::altaz(self.places[i], n.site, begin as f64).0 > 0.0 {
                                self.bring_into_view(app.catalog, &o, n, begin);
                            } else {
                                let text = format!("{name} is not up at {}", clock(begin));
                                action = Some(Action::Note(text));
                            }
                        }
                    }
                    Err(e) => action = Some(Action::Note(e)),
                },
                Ok(None) => action = Some(Action::Note(format!("{name} is not in the catalog"))),
                Err(e) => action = Some(Action::Note(e)),
            }
            ui.ctx().request_repaint();
        }
        action
    }

    /// The date with the days beside it, from the right, and a calendar behind it.
    fn date_buttons(&mut self, ui: &mut egui::Ui, date: NaiveDate) -> Option<NaiveDate> {
        ui.spacing_mut().item_spacing.x = 4.0;
        let mut chosen = None;
        if ui.button("⏵").tip("The next night").clicked() {
            chosen = date.succ_opt();
        }
        let text = RichText::new(date.format("%-d %B %Y").to_string()).size(16.0);
        let button = egui::Button::new(text).min_size(vec2(170.0, 0.0));
        // What egui returns does not tell whether it is open.
        let mut open = false;
        egui::menu::menu_custom_button(ui, button, |ui| {
            open = true;
            let first = self.month.or(date.with_day(1)).unwrap_or(date);
            let (month, day) = calendar(ui, first, date);
            self.month = Some(month);
            chosen = chosen.or(day);
            ui.separator();
            if ui.add_enabled(self.other.is_some(), egui::Button::new("Tonight")).clicked() {
                chosen = Some(night::local(self.plan_noon).date_naive());
            }
            if chosen.is_some() {
                ui.close_menu();
            }
        });
        if !open {
            self.month = None;
        }
        if ui.button("⏴").tip("The night before").clicked() {
            chosen = date.pred_opt();
        }
        chosen.filter(|d| YEARS.contains(&d.year()))
    }

    /// A button with a field and a list to find an object.
    fn find_button(&mut self, ui: &mut egui::Ui, catalog: &Catalog) -> Option<Object> {
        let (mut open, mut chosen) = (false, None);
        let button = egui::Button::new("").min_size(style::ICON_BUTTON);
        let r = egui::menu::menu_custom_button(ui, button, |ui| {
            open = true;
            ui.set_width(300.0);
            let r = search::field(ui, &mut self.find, f32::INFINITY);
            if !self.finding {
                r.request_focus();
            }
            self.search.update(catalog, &self.find);
            if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                chosen = self.search.only();
                // To type more, if it can be several.
                r.request_focus();
            }
            ui.add_space(4.0);
            chosen = self.search.list(ui, 176.0).or(chosen.take());
            if chosen.is_some() {
                ui.close_menu();
            }
        });
        style::draw_icon(ui, r.response, Icon::Find);
        if !open {
            self.find.clear();
        }
        self.finding = open;
        chosen
    }

    /// Where it is among the objects of the sky. It is added if it was too faint or small.
    fn place_of(&mut self, catalog: &Catalog, found: &Object, t: i64) -> Result<usize, String> {
        // By its best known designation, which may not be the one that was typed.
        let o = catalog.shown(found)?;
        let objects = match &mut self.objects {
            Some(Ok(objects)) => objects,
            Some(Err(e)) => return Err(e.clone()),
            None => return Err("The sky is not there yet".into()),
        };
        if let Some(i) = objects.iter().position(|known| known.designation == o.designation) {
            return Ok(i);
        }
        self.places.push(sky::precess((o.ra, o.dec), t as f64));
        objects.push(o);
        self.up_for = None;
        Ok(objects.len() - 1)
    }

    /// Select what was found and bring it into view, at another hour if it is not up. Returns
    /// what the user should know about that.
    fn bring_into_view(
        &mut self,
        catalog: &Catalog,
        found: &Object,
        n: &Night,
        t: i64,
    ) -> Option<String> {
        let i = match self.place_of(catalog, found, t) {
            Ok(i) => i,
            Err(e) => return Some(e),
        };
        self.selected = Some(i);
        let name = &found.designation;
        let place = |t: i64| sky::altaz(self.places[i], n.site, t as f64);
        let (mut at, mut note) = (place(t), None);
        if at.0 <= 0.0 {
            let (best, when) = Track::new(n, found.ra, found.dec).best;
            if best <= 0.0 {
                return Some(format!("{name} is not up while it is dark in this night"));
            }
            note = Some(format!("{name} is not up at {}, so this is {}", clock(t), clock(when)));
            self.time = Some(when);
            at = place(when);
        }
        let whole = Dome { center: Pos2::ZERO, radius: 1.0 };
        self.zoom = Zoom::within(self.zoom.factor.max(4.0), whole.at(at.0, at.1).to_vec2());
        note
    }

    /// Show another night at the same hour.
    fn go_to(&mut self, date: NaiveDate, n: &Night, t: i64) {
        let Some(noon) = night::noon_of(date).filter(|noon| *noon != n.noon) else { return };
        let new = Night::new(noon, n.site);
        self.time = Some((t - n.noon + noon).clamp(new.start, new.end));
        self.other = (noon != self.plan_noon).then(|| Arc::new(new));
    }

    /// What of the constellation is above the horizon.
    fn zoom_to(&self, area: Rect, constellation: usize) -> Zoom {
        let whole = Zoom::WHOLE.dome(area);
        let of = self.placed.lines.iter().zip(&self.figures.line_of);
        let lines = of.filter(|l| *l.1 == constellation).flat_map(|l| l.0);
        let name = &self.placed.names[constellation].0;
        let up = lines.chain([name]).filter(|p| p.0 > 0.0);
        let places = up.map(|p| (whole.at(p.0, p.1) - whole.center) / whole.radius);
        Zoom::showing(area, &places.collect::<Vec<_>>())
    }

    /// Returns what is at the pointer.
    fn dome(
        &self,
        ui: &egui::Ui,
        area: Rect,
        r: &egui::Response,
        n: &Night,
        t: i64,
        &Context { min_altitude, scope, .. }: &Context,
    ) -> Near {
        let Some(Ok(objects)) = &self.objects else { return Near::default() };
        let dome = self.zoom.dome(area);
        let p = ui.painter_at(area);
        let small = FontId::proportional(12.0);
        let during = |span: Option<(i64, i64)>| span.is_some_and(|(a, b)| (a..=b).contains(&t));
        let back = match () {
            _ if during(n.dark) => SKY_DARK,
            _ if during(n.dusk) => SKY_DUSK,
            _ => SKY_DAY,
        };
        p.circle_filled(dome.center, dome.radius, back);
        if min_altitude > 0.0 {
            p.add(low_sky(dome, min_altitude));
            let line = Stroke::new(1.0_f32, HORIZON.gamma_multiply(0.7));
            p.circle_stroke(dome.center, dome.ring(min_altitude), line);
        }
        for az in [0.0, 45.0, 90.0, 135.0] {
            let line = [dome.at(0.0, az), dome.at(0.0, az + 180.0)];
            p.line_segment(line, Stroke::new(1.0_f32, GRID.gamma_multiply(0.6)));
        }
        for alt in [30.0, 60.0] {
            p.circle_stroke(dome.center, dome.ring(alt), Stroke::new(1.0_f32, GRID));
        }
        p.circle_stroke(dome.center, dome.radius, Stroke::new(1.5_f32, Color32::from_gray(138)));
        let mut taken = vec![icons(area)];
        for i in 0..8 {
            let az = i as f64 * 45.0;
            let outside =
                dome.center + (dome.at(0.0, az) - dome.center) * (1.0 + 11.0 / dome.radius);
            // At the edge of the view if the horizon is not in it.
            let mut inwards = (0..=200).map(|i| outside.lerp(dome.center, i as f32 / 200.0));
            let Some(at) = inwards.find(|at| area.shrink(8.0).contains(*at)) else { continue };
            let main = i % 2 == 0;
            let font = FontId::proportional(if main { 16.0 } else { 12.0 });
            taken.push(p.text(at, Align2::CENTER_CENTER, compass(az), font, AXIS_TEXT));
        }

        // Of the constellations, with their names and stars.
        let strength = self.opacity / 100.0;
        if self.constellations {
            for line in &self.placed.lines {
                for ends in line.windows(2) {
                    let [a, b] = [ends[0], ends[1]].map(|(alt, az)| dome.at(alt, az));
                    if let Some(part) = dome.visible(a, b) {
                        p.line_segment(part, Stroke::new(1.0_f32, LINES.gamma_multiply(strength)));
                    }
                }
            }
            for &((alt, az), magnitude) in self.placed.stars.iter().filter(|s| s.0 .0 > 0.0) {
                let size = (2.6 - 0.42 * magnitude as f32).max(0.7);
                p.circle_filled(
                    dome.at(alt, az),
                    size,
                    Color32::from_gray(225).gamma_multiply(strength),
                );
            }
        }

        let shown: Vec<(&Up, &Shown, Pos2)> = self
            .up
            .iter()
            .map(|u| (u, &objects[u.object], dome.at(u.alt, u.az)))
            .filter(|(u, o, at)| {
                let wanted = self.wanted(o) || Some(u.object) == self.selected;
                area.expand(20.0).contains(*at) && wanted
            })
            .collect();
        let pointer = r.hover_pos();
        let near = |at: &Pos2| pointer.map(|p| p.distance(*at)).filter(|d| *d < NEAR);
        // The best known one if several are equally near.
        let hovered = shown
            .iter()
            .filter_map(|s| Some((near(&s.2)?, s)))
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, s)| s);
        // The best known last, so that they are on top.
        for (_, o, at) in shown.iter().rev() {
            let size = 7.5 - 0.45 * o.magnitude.unwrap_or(10.0).clamp(3.0, 13.0) as f32;
            let size = size * (whole_radius(area) / 330.0).clamp(0.75, 1.4);
            draw_sign(&p, *at, size, o.kind, if rank(o) < 6.0 { 1.0 } else { 0.6 });
        }

        let (moon, moon_az) = (
            sky::moon_altitude(n.site, t as f64),
            sky::altaz(sky::moon_position(t as f64), n.site, t as f64).1,
        );
        if moon > 0.0 {
            let at = dome.at(moon, moon_az);
            p.circle_filled(at, 8.0, AMBER);
            let text = p.text(at + vec2(11.0, 0.0), Align2::LEFT_CENTER, "Moon", small, AMBER);
            taken.extend([text, Rect::from_center_size(at, vec2(16.0, 16.0))]);
        }
        for alt in [30.0, 60.0] {
            let at = dome.center + vec2(3.0, dome.ring(alt) - 2.0);
            let (font, text) = (FontId::proportional(11.0), format!("{alt:.0}°"));
            taken.push(p.text(at, Align2::LEFT_BOTTOM, text, font, AXIS_TEXT.gamma_multiply(0.7)));
        }
        if min_altitude >= 8.0 {
            let at = dome.center + vec2(3.0, dome.ring(min_altitude) + 1.0);
            let text = format!("Below {min_altitude:.0}°");
            let font = FontId::proportional(11.0);
            taken.push(p.text(at, Align2::LEFT_TOP, text, font, LOW));
        }
        let free = |taken: &[Rect], rect: Rect| {
            area.contains_rect(rect)
                && !taken.iter().any(|other| other.expand(2.0).intersects(rect))
        };
        // Not over another label. What is left out has a tooltip.
        let mut left = LABELS;
        let mut label = |taken: &mut Vec<Rect>, messier: bool| {
            let of = |o: &Shown| rank(o) < 7.0 && o.designation.starts_with("M ") == messier;
            for (_, o, at) in shown.iter().filter(|(_, o, _)| of(o)).take(400) {
                let font = FontId::proportional(12.0);
                let text = p.layout_no_wrap(o.designation.clone(), font, color(o.kind));
                let rect = Rect::from_min_size(*at + vec2(8.0, -text.size().y / 2.0), text.size());
                if left > 0 && free(taken, rect) {
                    p.rect_filled(rect.expand(1.0), 2.0, back.gamma_multiply(0.75));
                    p.galley(rect.min, text, Color32::WHITE);
                    taken.push(rect);
                    left -= 1;
                }
            }
        };
        label(&mut taken, true);
        let names = self
            .placed
            .names
            .iter()
            .enumerate()
            .filter(|(_, n)| self.constellations && strength > 0.0 && n.0 .0 > 4.0);
        let mut constellation = None;
        for (i, ((alt, az), name)) in names {
            let color = NAMES.gamma_multiply(strength);
            let text = p.layout_no_wrap(name.to_uppercase(), FontId::proportional(10.5), color);
            let middle = Rect::from_center_size(dome.at(*alt, *az), text.size());
            let places = [0.0, 14.0, -14.0, 28.0, -28.0].map(|y| middle.translate(vec2(0.0, y)));
            if let Some(rect) = places.into_iter().find(|r| free(&taken, *r)) {
                let here =
                    hovered.is_none() && pointer.is_some_and(|p| rect.expand(3.0).contains(p));
                if here && !r.dragged() {
                    constellation = Some(i);
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                p.galley(rect.min, text, color);
                taken.push(rect);
            }
        }
        label(&mut taken, false);

        if let Some(u) = self.up.iter().find(|u| Some(u.object) == self.selected) {
            let at = dome.at(u.alt, u.az);
            p.circle_stroke(at, NEAR - 1.0, Stroke::new(2.0_f32, AMBER));
            let draw = |line: Vec<(f64, f64)>, color: Color32| {
                let line: Vec<_> = line.iter().map(|(alt, az)| dome.at(*alt, *az)).collect();
                for side in line.windows(2) {
                    if let Some(part) = dome.visible(side[0], side[1]) {
                        p.line_segment(part, Stroke::new(1.5_f32, color));
                    }
                }
            };
            // Smaller than that circle they would only be in the way.
            let large = |degrees: f64| dome.radius * (degrees / 90.0) as f32 > 2.0 * NEAR;
            let (o, place) = (&objects[u.object], self.places[u.object]);
            if o.size.is_some_and(|s| large(s / 60.0)) {
                draw(outline(o, place, n.site, t), color(o.kind));
            }
            if let Some(s) = scope.filter(|s| self.frame && large(s.view.1)) {
                draw(s.frame(place, n.site, t), AMBER);
            }
        }
        if let Some((u, o, at)) = hovered.filter(|_| !r.context_menu_opened() && !r.dragged()) {
            p.circle_stroke(*at, NEAR, Stroke::new(1.5_f32, Color32::WHITE));
            r.clone().tip_at_pointer(|ui| {
                ui.label(RichText::new(o.title()).strong());
                ui.label(describe(o));
                let place = format!("Altitude {:.0}°, azimuth {:.0}°", u.alt, u.az);
                ui.label(format!("{place} ({})", compass(u.az)));
            });
        }
        Near { object: hovered.map(|(u, ..)| u.object), constellation }
    }

    /// As wide as the night of the chart in Plan, and with its colours.
    fn time_slider(&mut self, ui: &mut egui::Ui, n: &Night, now: i64, t: i64) -> Rect {
        let is_night = (n.start..=n.end).contains(&now);
        ui.horizontal(|ui| {
            let width = ui.available_width();
            let (all, r) = ui.allocate_exact_size(vec2(width, 48.0), Sense::click_and_drag());
            let bar = Rect::from_min_max(
                all.min + vec2(18.0, 6.0),
                pos2(all.right() - 18.0, all.top() + 26.0),
            );
            let length = (n.end - n.start) as f32;
            let x_at = |t: i64| bar.left() + (t - n.start) as f32 / length * bar.width();
            let p = ui.painter();
            p.rect_filled(bar, 0.0, DAY);
            for (span, color) in [(n.dusk, DUSK), (n.dark, DARK)] {
                if let Some((a, b)) = span {
                    let part = Rect::from_x_y_ranges(x_at(a)..=x_at(b), bar.y_range());
                    p.rect_filled(part.intersect(bar), 0.0, color);
                }
            }
            p.rect_stroke(bar, 0.0, Stroke::new(1.0_f32, GRID));
            let step = if n.end - n.start > 12 * 3600 { 2 } else { 1 };
            for hour in (n.start..=n.end).step_by(3600) {
                p.vline(x_at(hour), bar.y_range(), Stroke::new(1.0_f32, GRID));
                if night::local(hour).hour().is_multiple_of(step) {
                    let at = pos2(x_at(hour), bar.bottom() + 4.0);
                    let font = FontId::proportional(12.0);
                    p.text(at, Align2::CENTER_TOP, clock(hour), font, AXIS_TEXT);
                }
            }
            if is_night {
                p.vline(x_at(now), bar.y_range(), Stroke::new(1.5_f32, AMBER));
            }
            let handle = Rect::from_center_size(pos2(x_at(t), bar.center().y), vec2(10.0, 28.0));
            let color = if r.hovered() || r.dragged() { Color32::WHITE } else { AXIS_TEXT };
            p.rect(handle, 3.0, color, Stroke::new(1.0_f32, Color32::BLACK));
            if r.hovered() || r.dragged() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
            }
            if let Some(at) = r.interact_pointer_pos().filter(|_| r.clicked() || r.dragged()) {
                let part = ((at.x - bar.left()) / bar.width()).clamp(0.0, 1.0);
                let seconds = (part * length) as i64;
                self.time = Some(n.start + (seconds + STEP / 2) / STEP * STEP);
            }
            bar
        })
        .inner
    }
}

/// A month from Sunday to Saturday. Returns the month to show next and the day clicked.
fn calendar(
    ui: &mut egui::Ui,
    first: NaiveDate,
    selected: NaiveDate,
) -> (NaiveDate, Option<NaiveDate>) {
    let (mut month, mut day) = (first, None);
    ui.horizontal(|ui| {
        let mut turn = |ui: &mut egui::Ui, text: &str, tip: &str, months: i32| {
            let to = match months > 0 {
                true => first.checked_add_months(Months::new(months.unsigned_abs())),
                false => first.checked_sub_months(Months::new(months.unsigned_abs())),
            };
            let to = to.filter(|d| YEARS.contains(&d.year()));
            let size = vec2(26.0, 24.0);
            let b = ui.add_enabled(to.is_some(), egui::Button::new(text).min_size(size));
            if b.tip(tip).clicked() {
                month = to.unwrap_or(first);
            }
        };
        ui.spacing_mut().item_spacing.x = 4.0;
        turn(ui, "⏪", "The year before", -12);
        turn(ui, "⏴", "The month before", -1);
        let (area, _) = ui.allocate_exact_size(vec2(130.0, 24.0), Sense::hover());
        let (text, font) = (first.format("%B %Y").to_string(), FontId::proportional(14.0));
        ui.painter().text(area.center(), Align2::CENTER_CENTER, text, font, AXIS_TEXT);
        turn(ui, "⏵", "The next month", 1);
        turn(ui, "⏩", "The next year", 12);
    });
    egui::Grid::new("calendar").spacing([4.0, 4.0]).show(ui, |ui| {
        for name in ["Su", "Mo", "Tu", "We", "Th", "Fr", "Sa"] {
            ui.vertical_centered(|ui| ui.label(RichText::new(name).size(12.0).color(DIM)));
        }
        ui.end_row();
        let before = first.weekday().num_days_from_sunday();
        for _ in 0..before {
            ui.label("");
        }
        for d in first.iter_days().take_while(|d| d.month() == first.month()) {
            let b = egui::Button::new(d.day().to_string()).min_size(vec2(30.0, 26.0));
            if ui.add(b.selected(d == selected)).clicked() {
                day = Some(d);
            }
            if d.weekday() == Weekday::Sat {
                ui.end_row();
            }
        }
    });
    (month, day)
}

/// A slider with a handle for each end of the range. They cannot pass each other.
fn magnitude_slider(ui: &mut egui::Ui, range: &mut [f64; 2]) {
    const HANDLE: f32 = 7.0;
    let (first, last) = (*MAGNITUDES.start(), *MAGNITUDES.end());
    let (all, r) = ui.allocate_exact_size(vec2(ui.available_width(), 22.0), Sense::drag());
    let line = all.shrink2(vec2(HANDLE + 1.0, 0.0));
    let x_at = |m: f64| line.left() + ((m - first) / (last - first)) as f32 * line.width();
    if let Some(p) = r.interact_pointer_pos() {
        if r.drag_started() {
            // The nearest one. It stays where it is if it was taken beside its middle.
            let away = range.map(|m| p.x - x_at(m));
            let handle = usize::from(away[1].abs() < away[0].abs());
            let offset = if away[handle].abs() <= HANDLE { away[handle] } else { 0.0 };
            ui.data_mut(|d| d.insert_temp(r.id, (handle, offset)));
        }
        if let Some((handle, offset)) = ui.data(|d| d.get_temp::<(usize, f32)>(r.id)) {
            let part = f64::from((p.x - offset - line.left()) / line.width());
            let m = first + part * (last - first);
            let m = (m / MAGNITUDE_STEP).round() * MAGNITUDE_STEP;
            range[handle] = match handle {
                0 => m.clamp(first, range[1] - MAGNITUDE_STEP),
                _ => m.clamp(range[0] + MAGNITUDE_STEP, last),
            };
        }
    }
    let (p, y) = (ui.painter(), all.center().y);
    let rail = |from: f32, to: f32, color| {
        let rail = Rect::from_x_y_ranges(from..=to, y - 2.0..=y + 2.0);
        p.rect_filled(rail, 2.0, color);
    };
    rail(line.left(), line.right(), ui.visuals().widgets.inactive.bg_fill);
    let ends = range.map(x_at);
    rail(ends[0], ends[1], ui.visuals().selection.bg_fill);
    let look = ui.style().interact(&r);
    for x in ends {
        p.circle(pos2(x, y), HANDLE, look.bg_fill, look.fg_stroke);
    }
}

/// The same in the menu of an object and below its details.
fn actions(
    ui: &mut egui::Ui,
    o: &Shown,
    blocked: Option<&str>,
    at: Option<i64>,
    web_view: &str,
) -> Option<Action> {
    let mut action = None;
    if ui.button("View on Web...").clicked() {
        ui.ctx().open_url(egui::OpenUrl::new_tab(web_page(web_view, &o.designation)));
        ui.close_menu();
    }
    let go = ui.add_enabled(blocked.is_none(), egui::Button::new("Goto"));
    if go.disabled_tip(blocked.unwrap_or_default()).clicked() {
        action = Some(Action::Goto(o.clone()));
        ui.close_menu();
    }
    if ui.button("Add to Plan").clicked() {
        action = Some(Action::Plan(o.clone(), at));
        ui.close_menu();
    }
    action
}

/// When it is higher than the minimum altitude, such as `Above 20°: 18:00 to 02:30`.
fn above(n: &Night, track: &Track, min_altitude: f64) -> String {
    let last = track.altitudes.len() - 1;
    let when = |i: usize| clock(n.start + i as i64 * night::STEP);
    let mut spans = Vec::new();
    let mut from = None;
    for (i, &alt) in track.altitudes.iter().enumerate() {
        let high = alt >= min_altitude;
        if high && from.is_none() {
            from = Some(i);
        }
        if let (Some(a), true) = (from, !high || i == last) {
            spans.push((a, i));
            from = None;
        }
    }
    let times = match spans[..] {
        [] => "never this night".into(),
        [(0, b)] if b == last => "all night".into(),
        _ => {
            let span = |(a, b): &(usize, usize)| format!("{} to {}", when(*a), when(*b));
            spans.iter().map(span).collect::<Vec<_>>().join(", ")
        }
    };
    format!("Above {min_altitude:.0}°: {times}")
}

/// The altitude through the night, as on the chart of Plan. The white line is the time shown,
/// those in the color of the object are where it starts and ends in the plan.
fn visibility(
    ui: &mut egui::Ui,
    n: &Night,
    track: &Track,
    color: Color32,
    min: f64,
    planned: &[(i64, i64)],
    t: i64,
) {
    let (all, _) = ui.allocate_exact_size(vec2(ui.available_width(), 112.0), Sense::hover());
    let plot =
        Rect::from_min_max(all.min + vec2(24.0, 5.0), pos2(all.right() - 4.0, all.bottom() - 17.0));
    let length = (n.end - n.start) as f32;
    let x_at = |t: i64| plot.left() + (t - n.start) as f32 / length * plot.width();
    let y_at = |alt: f64| plot.bottom() - (alt / 90.0) as f32 * plot.height();
    let p = ui.painter();
    let inside = p.with_clip_rect(plot.intersect(ui.clip_rect()));
    inside.rect_filled(plot, 0.0, DAY);
    for (span, color) in [(n.dusk, DUSK), (n.dark, DARK)] {
        if let Some((a, b)) = span {
            let part = Rect::from_x_y_ranges(x_at(a)..=x_at(b), plot.y_range());
            inside.rect_filled(part, 0.0, color);
        }
    }
    let low = HORIZON.gamma_multiply(0.45);
    inside.rect_filled(plot.with_min_y(y_at(min)), 0.0, low);
    let font = FontId::proportional(10.5);
    for alt in [0.0, 30.0, 60.0, 90.0] {
        p.hline(plot.x_range(), y_at(alt), Stroke::new(1.0_f32, GRID));
        let at = pos2(plot.left() - 4.0, y_at(alt));
        p.text(at, Align2::RIGHT_CENTER, format!("{alt:.0}°"), font.clone(), AXIS_TEXT);
    }
    for hour in (n.start..=n.end).step_by(3600) {
        let x = x_at(hour);
        let room = x > plot.left() + 12.0 && x < plot.right() - 10.0;
        if night::local(hour).hour().is_multiple_of(3) && room {
            let at = pos2(x, plot.bottom() + 3.0);
            p.text(at, Align2::CENTER_TOP, clock(hour), font.clone(), AXIS_TEXT);
        }
    }
    let line = |altitudes: &[f64]| -> Vec<Pos2> {
        let at = |(i, &alt): (usize, &f64)| pos2(x_at(n.start + i as i64 * night::STEP), y_at(alt));
        altitudes.iter().enumerate().map(at).collect()
    };
    let moon = Stroke::new(1.0_f32, AMBER.gamma_multiply(0.7));
    inside.extend(egui::Shape::dashed_line(&line(&n.moon), moon, 3.0, 4.0));
    inside.add(egui::Shape::line(line(&track.altitudes), Stroke::new(2.0_f32, color)));
    for at in planned.iter().flat_map(|&(start, end)| [start, end]) {
        inside.vline(x_at(at), plot.y_range(), Stroke::new(1.0_f32, color));
    }
    inside.vline(x_at(t), plot.y_range(), Stroke::new(1.0_f32, Color32::from_gray(225)));
}

/// Where **View on Web** goes, with the designation in the place of [`ID`].
pub const WEB_VIEW: &str = "https://www.astroimg.com/search?q=%ID%&type=image";
pub const ID: &str = "%ID%";

/// Is it the address of a page that depends on the object?
pub fn is_web_view(url: &str) -> bool {
    let start = url.to_ascii_lowercase();
    let page = start.strip_prefix("https://").or(start.strip_prefix("http://"));
    let site = page.and_then(|p| p.split(['/', '?', '#']).next());
    site.is_some_and(|s| !s.is_empty()) && url.contains(ID) && !url.contains(char::is_whitespace)
}

/// The page about an object.
fn web_page(url: &str, designation: &str) -> String {
    let mut id = String::new();
    for b in designation.bytes() {
        match b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            true => id.push(b as char),
            false => id += &format!("%{b:02X}"),
        }
    }
    url.replace(ID, &id)
}

/// Kind, magnitude and size, as far as they are known.
fn describe(o: &Shown) -> String {
    let magnitude = o.magnitude.map(|m| format!("magnitude {m:.1}"));
    let size = o.size.map(|s| format!("{} large", minutes(s)));
    let parts = [Some(o.kind.name().to_owned()), magnitude, size];
    parts.into_iter().flatten().collect::<Vec<_>>().join(", ")
}

fn message(ui: &mut egui::Ui, title: &str, text: &str) {
    ui.add_space(80.0);
    ui.vertical_centered(|ui| {
        ui.label(RichText::new(title).size(22.0).strong());
        ui.label(RichText::new(text).color(DIM));
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::tests::catalog;
    use crate::sky::Site;

    /// 23 December 2026, 53.5 N, 113.5 W, noon there (19:00 UT).
    const NOON: i64 = 1_798_052_400;
    const SITE: Site = Site { lat: 53.5, lon: -113.5 };

    fn names(s: &SkyView) -> Vec<&str> {
        let Some(Ok(objects)) = &s.objects else { panic!() };
        let of = |u: &Up| &objects[u.object];
        s.up.iter().map(of).filter(|o| s.wanted(o)).map(|o| o.designation.as_str()).collect()
    }

    #[test]
    fn has_what_is_up_at_the_time() {
        let night = Night::new(NOON, SITE);
        let mut s = SkyView::load(&Value::Null);
        let evening = NOON + 7 * 3600;
        s.refresh(&catalog(), &night, evening);
        let up = names(&s);
        assert!(up.contains(&"M 31") && up.contains(&"M 45") && !up.contains(&"M 104"));
        assert!(up.contains(&"M 57") && !up.contains(&"NGC 5139"), "never up in the north");
        assert!(s.up.iter().all(|u| u.alt > 0.0));
        // Orion is in the east, and the Big Dipper low in the north.
        let of = |s: &SkyView, name: &str| s.placed.names.iter().find(|n| n.1 == name).unwrap().0;
        let (orion, bear) = (of(&s, "Orion"), of(&s, "Ursa Major"));
        assert!(orion.0 > 0.0 && (75.0..135.0).contains(&orion.1), "{orion:?}");
        assert!(bear.0 > 5.0 && !(60.0..300.0).contains(&bear.1), "{bear:?}");
        s.refresh(&catalog(), &night, NOON + 18 * 3600);
        let up = names(&s);
        assert!(up.contains(&"M 104") && !up.contains(&"M 42"), "the sky has turned");
        s.hidden.push(Kind::Galaxy);
        assert!(!names(&s).contains(&"M 104") && names(&s).contains(&"M 13"));
        s.magnitudes = [0.0, 5.0];
        assert!(!names(&s).contains(&"M 13"));
        // From the south it is another sky.
        // And the other way around: M 45 is of magnitude 1.
        s.magnitudes = [5.0, 14.0];
        assert!(names(&s).contains(&"M 13"));
        s.refresh(&catalog(), &night, evening);
        assert!(!names(&s).contains(&"M 45") && names(&s).contains(&"M 57"));
        s.magnitudes = USUAL;
        assert!(names(&s).contains(&"M 45"));
        let night = Night::new(NOON, Site { lat: -33.9, lon: -113.5 });
        s.refresh(&catalog(), &night, NOON + 16 * 3600);
        assert!(names(&s).contains(&"NGC 5139") && !names(&s).contains(&"M 82"));
    }

    #[test]
    fn the_dome_is_as_seen_from_below() {
        let d = Dome { center: pos2(100.0, 100.0), radius: 90.0 };
        for (alt, az, x, y) in [
            (90.0, 123.0, 100.0, 100.0),
            (0.0, 0.0, 100.0, 10.0),
            (0.0, 90.0, 10.0, 100.0),
            (45.0, 180.0, 100.0, 145.0),
            (30.0, 270.0, 160.0, 100.0),
        ] {
            assert!(d.at(alt, az).distance(pos2(x, y)) < 0.01, "{alt} {az}");
        }
        // A line ends at the horizon.
        let (up, down) = (pos2(100.0, 100.0), pos2(100.0, 250.0));
        let cut = pos2(100.0, 190.0);
        for part in [d.visible(up, down).unwrap(), d.visible(down, up).unwrap()] {
            assert!(part[0] == up && part[1].distance(cut) < 0.1, "{part:?}");
        }
        assert!(d.visible(down, down).is_none() && d.visible(up, up) == Some([up, up]));
        assert_eq!((compass(134.0), compass(359.0)), ("SE", "N"));
    }

    #[test]
    fn tells_when_an_object_is_high_enough() {
        let night = Night::new(NOON, SITE);
        let of = |ra: f64, dec: f64| above(&night, &Track::new(&night, ra, dec), 20.0);
        assert_eq!(of(2.5, 89.0), "Above 20°: all night");
        assert_eq!(of(13.4, -47.5), "Above 20°: never this night");
        let orion = of(5.588, -5.39);
        assert!(orion.starts_with("Above 20°: ") && orion.matches(" to ").count() == 1, "{orion}");
        // Low in the middle of the night, so there are two parts.
        assert_eq!(of(18.5, 45.0).matches(" to ").count(), 2, "{}", of(18.5, 45.0));
    }

    #[test]
    fn zooms_at_the_pointer() {
        let area = Rect::from_min_size(pos2(300.0, 100.0), vec2(900.0, 640.0));
        let whole = Zoom::WHOLE.dome(area);
        for (alt, az) in [(90.0, 0.0), (45.0, 100.0), (2.0, 230.0), (0.0, 0.0)] {
            let pointer = whole.at(alt, az);
            let mut zoom = Zoom::WHOLE;
            for _ in 0..30 {
                zoom = zoom.by(area, pointer, 1.3);
                assert!(zoom.dome(area).at(alt, az).distance(pointer) < 0.1, "{alt} {az}");
            }
            assert_eq!(zoom.factor, Zoom::LARGEST);
            // From elsewhere, and still back to the whole sky.
            for _ in 0..30 {
                zoom = zoom.by(area, area.left_top(), 1.0 / 1.3);
                assert!(zoom.middle.length() <= 1.0);
            }
            assert_eq!((zoom.factor, zoom.middle), (1.0, Vec2::ZERO));
        }
    }

    #[test]
    fn goes_to_another_night_at_the_same_hour() {
        let noon = night::noon_before(NOON + 6 * 3600); // wherever this computer is
        let plan = Night::new(noon, SITE);
        let mut v = SkyView::load(&Value::Null);
        v.plan_noon = noon;
        let (now, t) = (noon + 9 * 3600, noon + 9 * 3600);
        assert_eq!(v.chosen_time(&plan, now), None);
        let date = night::local(noon).date_naive() + chrono::Days::new(30);
        v.go_to(date, &plan, t);
        let other = v.other.clone().unwrap();
        assert_eq!(night::local(other.noon).date_naive(), date);
        assert_eq!(v.time(&other, now), other.noon + 9 * 3600);
        // The same hour in the plan.
        assert_eq!(v.chosen_time(&other, now), Some(t));
        v.go_to(night::local(noon).date_naive(), &other, other.noon + 7 * 3600);
        assert!(v.other.is_none());
        assert_eq!(v.time(&plan, now), noon + 7 * 3600);
        // In June there is no night at that hour.
        let june = NaiveDate::from_ymd_opt(2027, 6, 20).unwrap();
        v.go_to(june, &plan, noon + 5 * 3600);
        let other = v.other.clone().unwrap();
        assert_eq!(v.time(&other, now), other.start);
    }

    #[test]
    fn brings_what_was_found_into_view() {
        let c = catalog();
        let n = Night::new(night::noon_before(NOON + 6 * 3600), SITE);
        let area = Rect::from_min_size(pos2(300.0, 100.0), vec2(900.0, 640.0));
        let mut v = SkyView::load(&Value::Null);
        let t = n.usable().0;
        v.time = Some(t);
        v.refresh(&c, &n, t);
        let bring = |v: &mut SkyView, text: &str| {
            let found = c.search(text).unwrap().remove(0);
            let t = v.time(&n, t);
            let note = v.bring_into_view(&c, &found, &n, t);
            let t = v.time(&n, t);
            v.refresh(&c, &n, t);
            let up = v.up.iter().find(|u| Some(u.object) == v.selected);
            (note, up.map(|u| area.contains(v.zoom.dome(area).at(u.alt, u.az))))
        };
        assert_eq!(bring(&mut v, "M 31"), (None, Some(true)));
        assert_eq!(v.zoom.factor, 4.0);
        let m31 = v.selected;
        bring(&mut v, "NGC 224");
        assert_eq!(v.selected, m31, "by another designation");
        // Not up yet, so later.
        let (note, seen) = bring(&mut v, "M 65");
        assert!(note.is_some_and(|n| n.starts_with("M 65 is not up at")) && seen == Some(true));
        assert!(v.time.unwrap() > t);
        let (time, zoom) = (v.time, v.zoom.middle);
        let (note, seen) = bring(&mut v, "NGC 5139");
        assert!(note.is_some_and(|n| n.contains("not up while")) && seen.is_none());
        assert_eq!((v.time, v.zoom.middle), (time, zoom), "nothing to go to");
        // One that is not among those in the sky.
        let Some(Ok(all)) = &v.objects else { panic!() };
        let known = all.len();
        assert_eq!(bring(&mut v, "PGC 2").1.is_some(), bring(&mut v, "PGC 2").1.is_some());
        let Some(Ok(all)) = &v.objects else { panic!() };
        assert!(all.len() <= known + 1 && all.len() == v.places.len(), "only once");
    }

    #[test]
    fn has_the_signs_of_the_calendar() {
        let ctx = egui::Context::default();
        drop(ctx.run(Default::default(), |ctx| {
            assert!(ctx.fonts(|f| f.has_glyphs(&FontId::proportional(14.0), "⏪⏴⏵⏩")));
        }));
    }

    #[test]
    fn shows_all_of_a_constellation() {
        let night = Night::new(NOON, SITE);
        let area = Rect::from_min_size(pos2(300.0, 100.0), vec2(900.0, 640.0));
        let mut v = SkyView::load(&Value::Null);
        let t = night.usable().0 + 4 * 3600;
        v.refresh(&catalog(), &night, t);
        let mut zoomed = 0;
        for (i, (place, name)) in v.placed.names.iter().enumerate().filter(|n| n.1 .0 .0 > 4.0) {
            let dome = v.zoom_to(area, i).dome(area);
            let lines = v.placed.lines.iter().zip(&v.figures.line_of).filter(|l| *l.1 == i);
            for p in lines.flat_map(|l| l.0).chain([place]).filter(|p| p.0 > 0.0) {
                assert!(area.contains(dome.at(p.0, p.1)), "{name}");
            }
            zoomed += (dome.radius > 1.9 * whole_radius(area)) as usize;
        }
        assert!(zoomed >= 25, "{zoomed}");
    }

    #[test]
    fn drags_the_sky_with_the_pointer() {
        let area = Rect::from_min_size(pos2(300.0, 100.0), vec2(900.0, 640.0));
        let whole = Zoom::WHOLE.dragged(area, vec2(80.0, 50.0));
        assert_eq!((whole.factor, whole.middle), (1.0, Vec2::ZERO), "it is all in view");
        let zoom = Zoom::WHOLE.by(area, area.center(), 4.0);
        let (before, by) = (zoom.dome(area).at(60.0, 120.0), vec2(80.0, -50.0));
        let after = zoom.dragged(area, by).dome(area).at(60.0, 120.0);
        assert!(after.distance(before + by) < 0.1);
        // Never away from the sky.
        let far = zoom.dragged(area, vec2(-9000.0, 0.0));
        assert!((far.middle.length() - 0.75).abs() < 1e-3 && far.factor == 4.0);
    }

    #[test]
    fn the_address_has_the_designation() {
        let url = web_page(WEB_VIEW, "M 42");
        assert_eq!(url, "https://www.astroimg.com/search?q=M%2042&type=image");
        assert!(web_page(WEB_VIEW, "PN G1+2&x").contains("q=PN%20G1%2B2%26x&type"));
        assert_eq!(web_page("http://a.b/%ID%?n=%ID%", "M 1"), "http://a.b/M%201?n=M%201");
        assert!(is_web_view(WEB_VIEW) && is_web_view("HTTP://a.b/%ID%"));
        let wrong =
            ["", "%ID%", "https://%20", "https:///%ID%", "file:///c:/%ID%", "https://a.b/ %ID%"];
        assert!(wrong.iter().all(|url| !is_web_view(url)));
        // From a settings file that was edited by hand.
        for (url, used) in [("https://a.b/%ID%", "https://a.b/%ID%"), ("calc.exe", WEB_VIEW)] {
            let v = SkyView::load(&json!({"web_view_url": url}));
            assert_eq!(v.web_view, used);
            assert_eq!(v.settings()["web_view_url"].is_null(), used == WEB_VIEW);
        }
    }

    #[test]
    fn shows_the_present_until_a_time_is_chosen() {
        let night = Night::new(NOON, SITE);
        let mut s = SkyView::load(&Value::Null);
        let midnight = NOON + 12 * 3600;
        assert_eq!(s.time(&night, midnight + 30), midnight);
        assert_eq!(s.time(&night, NOON), night.usable().0, "by day the coming darkness");
        s.time = Some(midnight + 3600);
        assert_eq!(s.time(&night, midnight), midnight + 3600);
        let next = Night::new(NOON + 86_400, SITE);
        assert_eq!(s.time(&next, midnight + 86_400), midnight + 86_400, "not of another night");
    }

    #[test]
    fn keeps_the_filter() {
        assert_eq!(
            crate::settings::tidy(json!({"sky": SkyView::load(&Value::Null).settings()})),
            json!({})
        );
        let saved = json!({"hidden": ["Dark nebula", "Other"], "constellations": false,
                           "constellation_opacity": 40.0, "camera_frame": false, "web_view_url": "https://a.b/%ID%", "brightest_magnitude": 6.0, "faintest_magnitude": 8.5});
        assert_eq!(SkyView::load(&saved).settings(), saved);
        let odd = json!({"hidden": ["Comet", 3], "faintest_magnitude": 99});
        assert_eq!(SkyView::load(&odd).settings()["faintest_magnitude"], 14.0);
        let odd = json!({"brightest_magnitude": 12, "faintest_magnitude": 8});
        assert_eq!(SkyView::load(&odd).magnitudes, [7.5, 8.0]);
    }

    #[test]
    fn the_frame_is_upright_or_along_the_declination() {
        let device = DeviceInfo {
            model: Some("Seestar S50 Pro (simulated)".into()),
            focal_length_mm: Some(260.0),
            ..Default::default()
        };
        let site = Site { lat: 53.5, lon: -113.5 };
        let (place, t) = ((0.7123, 41.269), NOON + 8 * 3600);
        let scope = Scope::new(&device, false).unwrap();
        assert_eq!(scope.model, "S50 Pro");
        // As if altitude and azimuth were declination and right ascension.
        let apart =
            |a: (f64, f64), b: (f64, f64)| sky::separation((a.1 / 15.0, a.0), (b.1 / 15.0, b.0));
        let middle = sky::altaz(place, site, t as f64);
        for eq_mode in [false, true] {
            let f = Scope { eq_mode, ..scope.clone() }.frame(place, site, t);
            assert!(apart(f[0], f[32]) < 1e-6);
            let sides = [(0, 8), (8, 16), (16, 24), (24, 32)].map(|(a, b)| apart(f[a], f[b]));
            for (side, wanted) in sides.iter().zip([1.38, 2.45, 1.38, 2.45]) {
                assert!((side - wanted).abs() < 0.01, "{sides:?}");
            }
            // The middle of the upper side.
            let top = f[20];
            assert!((apart(top, middle) - 1.225).abs() < 0.01);
            if eq_mode {
                let north = sky::altaz((place.0, place.1 + scope.view.1 / 2.0), site, t as f64);
                assert!(apart(top, north) < 0.01);
            } else {
                assert!((top.0 - middle.0 - 1.225).abs() < 0.01 && (top.1 - middle.1).abs() < 0.01);
            }
        }
        // Also where there is no such thing as up.
        let f = Scope { eq_mode: true, ..scope }.frame((3.0, 90.0), site, t);
        assert!(f.iter().all(|p| p.0.is_finite() && (p.0 - 53.5).abs() < 1.5));
    }

    #[test]
    fn the_outline_has_the_size_and_the_angle_of_the_object() {
        let site = Site { lat: 53.5, lon: -113.5 };
        let t = NOON + 8 * 3600;
        let all = catalog().bright(14.0, 30.0).unwrap();
        let of = |designation: &str| {
            let o = all.iter().find(|o| o.designation == designation).unwrap();
            (o, (o.ra, o.dec), outline(o, (o.ra, o.dec), site, t))
        };
        let apart =
            |a: (f64, f64), b: (f64, f64)| sky::separation((a.1 / 15.0, a.0), (b.1 / 15.0, b.0));
        let (_, place, line) = of("M 31");
        assert!((apart(line[0], line[32]) - 189.1 / 60.0).abs() < 0.01);
        assert!((apart(line[16], line[48]) - 61.7 / 60.0).abs() < 0.01);
        // One end is in the north-east, where the right ascension is larger.
        let (sin, cos) = 35_f64.to_radians().sin_cos();
        let far = 189.1 / 120.0;
        let dec = place.1 + far * cos;
        let end = (place.0 + far * sin / dec.to_radians().cos() / 15.0, dec);
        assert!(apart(line[0], sky::altaz(end, site, t as f64)) < 0.03);
        let (_, place, line) = of("NGC 7000");
        let middle = sky::altaz(place, site, t as f64);
        assert!(line.iter().all(|p| (apart(*p, middle) - 1.0).abs() < 0.01), "a circle");
    }

    #[test]
    fn both_ends_of_the_magnitudes_can_be_dragged() {
        let ctx = egui::Context::default();
        let mut range = USUAL;
        let mut drag = |from: f64, to: f64| {
            // 14 magnitudes on 280 points, with room for the handles beside them.
            let at = |m: f64| pos2(8.0 + 20.0 * m as f32, 11.0);
            let button = |pos, pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            };
            let steps = [
                vec![egui::Event::PointerMoved(at(from))],
                vec![button(at(from), true)],
                vec![egui::Event::PointerMoved(at(to))],
                vec![button(at(to), false)],
                vec![],
            ];
            for events in steps {
                let _ = ctx.run(egui::RawInput { events, ..Default::default() }, |ctx| {
                    egui::Area::new("a".into()).fixed_pos(Pos2::ZERO).show(ctx, |ui| {
                        ui.set_width(296.0);
                        magnitude_slider(ui, &mut range);
                    });
                });
            }
            range
        };
        drag(20.0, 20.0); // the first frame of an area only measures it
        assert_eq!(drag(10.0, 12.1), [0.0, 12.0]);
        assert_eq!(drag(0.0, 6.0), [6.0, 12.0]);
        assert_eq!(drag(6.3, 6.3), [6.0, 12.0], "only taken, not beside its middle");
        assert_eq!(drag(6.0, 13.0), [11.5, 12.0], "not past the other one");
        assert_eq!(drag(12.0, 3.0), [11.5, 12.0]);
        assert_eq!(drag(2.0, 2.0), [2.0, 12.0], "a click brings the nearest");
        assert_eq!(drag(12.0, 20.0), [2.0, 14.0]);
    }
}
