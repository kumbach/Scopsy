//! The Plan tab, for tonight: what is up, when, and in which order to observe it.

use eframe::egui::{self, pos2, vec2, Align2, Color32, FontId, Rect, RichText, Sense, Stroke};
use seestar::plan::Plan;
use serde_json::{json, Value};

use crate::app::EXPOSURES;
use crate::night::{self, clock, duration, Block, Grip, Night, Target, Track};
use crate::sky::Site;
use crate::style::{self, primary, AMBER, DIM};

const COLORS: [Color32; 8] = [
    Color32::from_rgb(111, 177, 255),
    Color32::from_rgb(255, 157, 118),
    Color32::from_rgb(143, 214, 148),
    Color32::from_rgb(185, 185, 185),
    Color32::from_rgb(159, 159, 216),
    Color32::from_rgb(111, 208, 207),
    Color32::from_rgb(229, 154, 200),
    Color32::from_rgb(200, 180, 140),
];
const DAY: Color32 = Color32::from_rgb(52, 55, 61);
const DUSK: Color32 = Color32::from_rgb(35, 38, 44);
const DARK: Color32 = Color32::from_rgb(18, 20, 25);
const GRID: Color32 = Color32::from_rgb(74, 78, 87);
const AXIS_TEXT: Color32 = Color32::from_gray(196);
const LOW_TEXT: Color32 = Color32::from_rgb(219, 167, 143);
const SELECTED: Color32 = Color32::from_rgb(29, 71, 120);
/// Closer to the Moon than this is worth a warning, and a stronger one.
const MOON_CLOSE_DEG: f64 = 30.0;
const MOON_VERY_CLOSE_DEG: f64 = 20.0;
/// How near a block's edge counts as grabbing the edge.
const EDGE: f32 = 7.0;

/// What the rest of the app knows that matters here.
pub struct Context {
    pub now: i64,
    /// Why a plan cannot start now, if so.
    pub blocked: Option<&'static str>,
    pub running: bool,
    /// Plans can refocus and park (firmware 9 or later).
    pub plan_options: bool,
    /// Connected to a telescope that cannot do those things.
    pub old_firmware: bool,
    /// The telescope's general exposure setting, in seconds.
    pub exposure_s: Option<u32>,
    /// Exposure and gain in use, which a plan does not carry.
    pub camera: Option<String>,
    /// Looking up a target's coordinates.
    pub resolving: bool,
}

#[derive(Debug, PartialEq)]
pub enum Action {
    /// Look up a target to add.
    Find(String),
    /// Start this plan. The number is the smallest distance of a target from
    /// the Sun, in degrees.
    Start(Box<Plan>, f64),
    Problem(String),
}

struct Dragging {
    block: usize,
    grip: Grip,
    shared: bool,
    /// Pointer time minus block start.
    offset: i64,
}

pub struct Tonight {
    pub targets: Vec<Target>,
    pub blocks: Vec<Block>,
    pub min_altitude: f64,
    pub refocus: bool,
    pub park: bool,
    /// Free text. Unlike the blocks, it is kept when the night is over.
    pub notes: String,
    /// Typed by the user; otherwise the site follows the telescope.
    own_site: bool,
    lat: String,
    lon: String,
    /// What the telescope last reported.
    scope_site: Option<Site>,
    name: String,
    selected: Option<usize>,
    /// The night the blocks were made for.
    noon: i64,
    night: Option<Night>,
    tracks: Vec<Track>,
    dragging: Option<Dragging>,
    dropped: Option<(usize, egui::Pos2)>,
    /// Where the chart is, for dropping targets on.
    drop_area: Rect,
}

fn parse_site(lat: &str, lon: &str) -> Option<Site> {
    let number = |text: &str, limit: f64| {
        let v: f64 = text.trim().replace('\u{2212}', "-").parse().ok()?;
        (v.abs() <= limit).then_some(v)
    };
    Some(Site { lat: number(lat, 90.0)?, lon: number(lon, 180.0)? })
}

impl Default for Tonight {
    fn default() -> Self {
        Tonight {
            targets: Vec::new(),
            blocks: Vec::new(),
            min_altitude: 20.0,
            refocus: true,
            park: true,
            notes: String::new(),
            own_site: false,
            lat: String::new(),
            lon: String::new(),
            scope_site: None,
            name: String::new(),
            selected: None,
            noon: 0,
            night: None,
            tracks: Vec::new(),
            dragging: None,
            dropped: None,
            drop_area: Rect::NOTHING,
        }
    }
}

// ── state ───────────────────────────────────────────────────────────────

impl Tonight {
    pub fn load(text: &str) -> Self {
        let mut s = Tonight::default();
        let v: Value = serde_json::from_str(text).unwrap_or_default();
        let field = |key: &str| v[key].as_str().unwrap_or_default().to_owned();
        (s.lat, s.lon) = (field("lat"), field("lon"));
        s.own_site = v["own_site"].as_bool().unwrap_or(false);
        s.min_altitude = v["min_altitude"].as_f64().unwrap_or(20.0).clamp(0.0, 80.0);
        s.refocus = v["refocus"].as_bool().unwrap_or(true);
        s.park = v["park"].as_bool().unwrap_or(true);
        s.notes = field("notes");
        s.noon = v["noon"].as_i64().unwrap_or(0);
        for t in v["targets"].as_array().into_iter().flatten() {
            let (Some(name), Some(ra), Some(dec)) =
                (t["name"].as_str(), t["ra"].as_f64(), t["dec"].as_f64())
            else {
                continue;
            };
            s.targets.push(Target {
                name: name.into(),
                ra,
                dec,
                lp_filter: t["lp_filter"].as_bool().unwrap_or(false),
                exposure_s: t["exposure_s"]
                    .as_u64()
                    .and_then(|s| EXPOSURES.into_iter().find(|&e| e as u64 == s)),
                color: t["color"].as_u64().unwrap_or(0) as usize % COLORS.len(),
            });
        }
        for b in v["blocks"].as_array().into_iter().flatten() {
            let (Some(target), Some(start), Some(end)) =
                (b[0].as_u64(), b[1].as_i64(), b[2].as_i64())
            else {
                continue;
            };
            let sorted = s.blocks.last().is_none_or(|last| last.end <= start);
            if (target as usize) < s.targets.len() && start < end && sorted {
                s.blocks.push(Block { target: target as usize, start, end });
            }
        }
        s
    }

    pub fn save(&self) -> String {
        let targets: Vec<Value> = self
            .targets
            .iter()
            .map(|t| {
                json!({"name": t.name, "ra": t.ra, "dec": t.dec, "lp_filter": t.lp_filter, "exposure_s": t.exposure_s,
                       "color": t.color})
            })
            .collect();
        let blocks: Vec<Value> =
            self.blocks.iter().map(|b| json!([b.target, b.start, b.end])).collect();
        json!({"lat": self.lat, "lon": self.lon, "own_site": self.own_site,
               "min_altitude": self.min_altitude, "refocus": self.refocus, "park": self.park,
               "noon": self.noon, "notes": self.notes, "targets": targets, "blocks": blocks})
        .to_string()
    }

    pub fn telescope_at(&mut self, lat: f64, lon: f64) {
        // Some report 0 to 360 east.
        let lon = if lon > 180.0 { lon - 360.0 } else { lon };
        self.scope_site = Some(Site { lat, lon });
        if !self.own_site {
            self.use_telescope_site();
        }
    }

    fn use_telescope_site(&mut self) {
        if let Some(s) = self.scope_site {
            (self.lat, self.lon) = (format!("{:.3}", s.lat), format!("{:.3}", s.lon));
            self.own_site = false;
        }
    }

    pub fn add(&mut self, name: String, ra: f64, dec: f64) {
        let used = |c: &usize| self.targets.iter().filter(|t| t.color == *c).count();
        let color = (0..COLORS.len()).min_by_key(used).unwrap_or(0);
        if self.name.trim() == name {
            self.name.clear();
        }
        self.targets.push(Target { name, ra, dec, lp_filter: false, exposure_s: None, color });
        self.selected = Some(self.targets.len() - 1);
    }

    fn remove(&mut self, i: usize) {
        self.targets.remove(i);
        self.blocks.retain(|b| b.target != i);
        for b in &mut self.blocks {
            b.target -= (b.target > i) as usize;
        }
        self.tracks.clear();
        self.selected = None;
        self.dragging = None;
    }

    /// Bring the night and the curves up to date.
    fn refresh(&mut self, now: i64) {
        let noon = night::noon_before(now);
        if noon != self.noon {
            self.noon = noon;
            self.blocks.clear(); // they were for another night
            self.dragging = None;
        }
        let site = parse_site(&self.lat, &self.lon);
        let current = self.night.as_ref().map(|n| (n.noon, n.site));
        if current != site.map(|s| (noon, s)) {
            self.night = site.map(|s| Night::new(noon, s));
            self.tracks.clear();
        }
        if let Some(n) = &self.night {
            for t in &self.targets[self.tracks.len()..] {
                self.tracks.push(Track::new(n, t.ra, t.dec));
            }
        }
    }

    fn start(&self, now: i64, plan_options: bool) -> Action {
        match night::to_plan(&self.targets, &self.blocks, now) {
            Ok(mut plan) => {
                if plan_options {
                    plan.refocus = Some(self.refocus);
                    plan.park_at_end = Some(self.park);
                } else {
                    // Only newer firmware knows these.
                    plan.targets.iter_mut().for_each(|t| t.extra.clear());
                }
                let sun = night::remaining(&self.blocks, now)
                    .iter()
                    .flat_map(|b| [b.start, b.end].map(|t| self.tracks[b.target].sun_distance(t)))
                    .fold(180.0, f64::min);
                Action::Start(Box::new(plan), sun)
            }
            Err(e) => Action::Problem(e),
        }
    }
}

// ── drawing ─────────────────────────────────────────────────────────────

impl Tonight {
    /// Draw the whole screen, below the menu and above the bottom bar.
    pub fn show(&mut self, ctx: &egui::Context, app: &Context, enabled: bool) -> Option<Action> {
        self.refresh(app.now);
        let mut action = None;
        egui::SidePanel::left("targets")
            .resizable(false)
            .exact_width(270.0)
            .frame(egui::Frame::none().fill(style::SIDE_BG).inner_margin(16.0))
            .show(ctx, |ui| {
                if !enabled {
                    ui.disable();
                }
                action = self.target_panel(ui, app);
            });
        self.refresh(app.now); // the panel may have changed the site or list
        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(style::SCREEN_BG).inner_margin(16.0))
            .show(ctx, |ui| {
                if !enabled {
                    ui.disable();
                }
                let footer = egui::TopBottomPanel::bottom("plan_footer")
                    .frame(egui::Frame::none())
                    .show_separator_line(false)
                    .show_inside(ui, |ui| self.footer(ui, app));
                action = action.take().or(footer.inner);
                egui::CentralPanel::default().frame(egui::Frame::none()).show_inside(ui, |ui| {
                    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                        self.plan_area(ui, app);
                    });
                });
            });
        action
    }

    fn target_panel(&mut self, ui: &mut egui::Ui, app: &Context) -> Option<Action> {
        let mut action = None;
        ui.label(RichText::new("Add a target").strong());
        ui.horizontal(|ui| {
            let r = ui.add(
                egui::TextEdit::singleline(&mut self.name)
                    .desired_width(170.0)
                    .margin(vec2(8.0, 7.0))
                    .hint_text("Name, such as M 42"),
            );
            let mut go = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if app.resolving {
                ui.spinner();
            } else {
                go |= ui.add(egui::Button::new("Add").min_size(vec2(46.0, 30.0))).clicked();
                let name = self.name.trim();
                if go && !name.is_empty() {
                    match self.targets.iter().position(|t| t.name.eq_ignore_ascii_case(name)) {
                        Some(i) => self.selected = Some(i),
                        None => action = Some(Action::Find(name.to_owned())),
                    }
                }
            }
        });
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("My targets").strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(RichText::new("highest tonight").size(12.0).color(DIM));
            });
        });

        // Laid out from the bottom so that the list gets what is left.
        egui::TopBottomPanel::bottom("site")
            .frame(egui::Frame::none())
            .show_separator_line(false)
            .show_inside(ui, |ui| self.site_section(ui));
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            let mut remove = None;
            for i in 0..self.targets.len() {
                if self.target_row(ui, i) {
                    remove = Some(i);
                }
            }
            if let Some(i) = remove {
                self.remove(i);
            }
            if self.targets.is_empty() {
                ui.label(RichText::new("Nothing here yet. Add a target above.").color(DIM));
            }
        });
        action
    }

    /// One entry of the list. Returns true if it should be removed.
    fn target_row(&mut self, ui: &mut egui::Ui, i: usize) -> bool {
        let t = &self.targets[i];
        let on = self.selected == Some(i);
        let size = vec2(ui.available_width(), 46.0);
        let (rect, r) = ui.allocate_exact_size(size, Sense::click_and_drag());
        let color = COLORS[t.color];
        if on || r.hovered() {
            let fill = if on { SELECTED } else { Color32::from_gray(48) };
            ui.painter().rect_filled(rect, 4.0, fill);
        }
        let paint = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
        let swatch = Rect::from_center_size(rect.left_center() + vec2(14.0, 0.0), vec2(12.0, 12.0));
        paint.rect_filled(swatch, 2.0, color);
        let planned = self.blocks.iter().any(|b| b.target == i);
        let note = if planned { "Planned" } else { "Not planned" };
        let (big, small) = (FontId::proportional(14.0), FontId::proportional(12.0));
        let (white, grey) = (Color32::from_gray(230), Color32::from_gray(188));
        let (top, bottom) = (rect.top() + 6.0, rect.bottom() - 6.0);
        if let Some(track) = self.tracks.get(i) {
            let (alt, at) = track.best;
            let x = rect.right() - 8.0;
            paint.text(
                pos2(x, top),
                Align2::RIGHT_TOP,
                format!("{alt:.0}°"),
                big.clone(),
                if alt < self.min_altitude { AMBER } else { white },
            );
            let when = if alt > 0.0 { clock(at) } else { "never up".into() };
            paint.text(pos2(x, bottom), Align2::RIGHT_BOTTOM, when, small.clone(), grey);
        }
        let names = paint.with_clip_rect(rect.with_max_x(rect.right() - 60.0));
        names.text(pos2(rect.left() + 30.0, top), Align2::LEFT_TOP, &t.name, big, white);
        names.text(pos2(rect.left() + 30.0, bottom), Align2::LEFT_BOTTOM, note, small, grey);

        if r.clicked() {
            self.selected = (!on).then_some(i);
        }
        if r.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            if let Some(p) = r.interact_pointer_pos() {
                let layer = egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("drag_target"));
                let paint = ui.ctx().layer_painter(layer);
                let tag = Rect::from_min_size(p + vec2(10.0, -12.0), vec2(110.0, 24.0));
                paint.rect_filled(tag, 3.0, color);
                paint.with_clip_rect(tag).text(
                    tag.left_center() + vec2(8.0, 0.0),
                    Align2::LEFT_CENTER,
                    &t.name,
                    FontId::proportional(13.0),
                    Color32::from_gray(16),
                );
            }
        }
        if r.drag_stopped() {
            self.dropped = r.interact_pointer_pos().map(|p| (i, p));
        }
        let mut remove = false;
        r.context_menu(|ui| {
            if ui.button("Remove from the list").clicked() {
                ui.close_menu();
                remove = true;
            }
        });
        remove
    }

    fn site_section(&mut self, ui: &mut egui::Ui) {
        let tip = "Click a target to trace it on the chart. Drag it onto the chart to schedule \
                   it. Right-click to remove it.";
        ui.label(RichText::new(tip).size(12.0).color(DIM));
        ui.add_space(10.0);
        ui.label(RichText::new("Observing site").strong());
        let mut changed = false;
        egui::Grid::new("site_grid").num_columns(2).show(ui, |ui| {
            for (label, text, hint) in [
                ("Latitude", &mut self.lat, "degrees north"),
                ("Longitude", &mut self.lon, "degrees, west is -"),
            ] {
                ui.label(label);
                let edit = egui::TextEdit::singleline(text).desired_width(130.0).hint_text(hint);
                changed |= ui.add(edit).changed();
                ui.end_row();
            }
        });
        // Emptying both hands the choice back to the telescope.
        if changed {
            self.own_site = !(self.lat.trim().is_empty() && self.lon.trim().is_empty());
        }
        if self.own_site && self.scope_site.is_some() {
            if ui.small_button("Use the telescope's location").clicked() {
                self.use_telescope_site();
            }
        } else {
            let text = match (self.own_site, self.night.is_some()) {
                (true, true) => "Set by you",
                (true, false) => "Not a valid position yet",
                (false, true) => "From the telescope",
                (false, false) => "Read from the telescope on connecting",
            };
            ui.label(RichText::new(text).size(12.0).color(DIM));
        }
    }

    fn plan_area(&mut self, ui: &mut egui::Ui, app: &Context) {
        let Some(n) = &self.night else {
            self.dropped = None;
            ui.add_space(80.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new("Where are you observing from?").size(22.0).strong());
                let text =
                    "Connect to the telescope to use its location, or type yours on the left.";
                ui.label(RichText::new(text).color(DIM));
            });
            return;
        };
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 24.0;
            ui.label(RichText::new(n.title()).size(22.0).strong());
            ui.label(n.darkness());
            ui.label(RichText::new(n.moon_text()).color(AMBER));
        });
        ui.add_space(6.0);
        self.chart(ui, app.now);
        ui.add_space(10.0);
        self.table(ui, app);
        ui.add_space(10.0);
        ui.label(RichText::new("Notes").strong());
        ui.add_space(4.0);
        ui.add(
            egui::TextEdit::multiline(&mut self.notes)
                .id_salt("plan_notes")
                .desired_width(f32::INFINITY)
                .desired_rows(4)
                .margin(vec2(8.0, 7.0))
                .hint_text("Anything to remember about this plan"),
        );
    }

    fn chart(&mut self, ui: &mut egui::Ui, now: i64) {
        let Some(n) = &self.night else { return };
        let width = ui.available_width();
        // Leave room for a few rows of the table when the window is low.
        let height = (width * 0.3).min(ui.available_height() - 280.0).max(160.0);
        let (outer, _) = ui.allocate_exact_size(vec2(width, height + 72.0), Sense::hover());
        let plot =
            Rect::from_min_size(outer.min + vec2(34.0, 8.0), vec2(outer.width() - 46.0, height));
        let line =
            Rect::from_min_size(plot.left_bottom() + vec2(0.0, 8.0), vec2(plot.width(), 34.0));
        self.drop_area = Rect::from_min_max(plot.min, line.max);
        let (start, end) = (n.start, n.end);
        let x_at = |t: i64| plot.left() + (t - start) as f32 / (end - start) as f32 * plot.width();
        let t_at = |x: f32| {
            start + (((x - plot.left()) / plot.width()) as f64 * (end - start) as f64) as i64
        };
        let y_at = |alt: f64| plot.bottom() - (alt / 90.0) as f32 * plot.height();

        // Sky, minimum altitude and grid.
        let all = ui.painter();
        let paint = all.with_clip_rect(plot.intersect(ui.clip_rect()));
        paint.rect_filled(plot, 0.0, DAY);
        for (span, color) in [(n.dusk, DUSK), (n.dark, DARK)] {
            if let Some((a, b)) = span {
                paint.rect_filled(
                    Rect::from_x_y_ranges(x_at(a)..=x_at(b), plot.y_range()),
                    0.0,
                    color,
                );
            }
        }
        let low = plot.with_min_y(y_at(self.min_altitude));
        paint.rect_filled(low, 0.0, Color32::from_rgba_unmultiplied(90, 48, 32, 90));
        let small = FontId::proportional(12.0);
        for alt in [0, 30, 60, 90] {
            let y = y_at(alt as f64);
            let color = if alt == 0 { Color32::from_gray(138) } else { GRID };
            all.hline(plot.x_range(), y, Stroke::new(1.0_f32, color));
            let at = pos2(plot.left() - 6.0, y);
            all.text(at, Align2::RIGHT_CENTER, format!("{alt}°"), small.clone(), AXIS_TEXT);
        }
        if self.min_altitude >= 8.0 {
            let text = format!("Below {:.0}°", self.min_altitude);
            let at = plot.left_bottom() + vec2(8.0, -5.0);
            paint.text(at, Align2::LEFT_BOTTOM, text, small.clone(), LOW_TEXT);
        }
        let step = if end - start > 12 * 3600 { 2 } else { 1 };
        for t in (start..=end).step_by(3600) {
            use chrono::Timelike;
            if night::local(t).hour().is_multiple_of(step) && t > start && t < end {
                let at = pos2(x_at(t), line.bottom() + 6.0);
                all.text(at, Align2::CENTER_TOP, clock(t), small.clone(), AXIS_TEXT);
            }
        }

        // Curves, the traced one last so that it is on top.
        let points = |alts: &[f64]| -> Vec<egui::Pos2> {
            let at = |(i, &a): (usize, &f64)| pos2(x_at(start + i as i64 * night::STEP), y_at(a));
            alts.iter().enumerate().map(at).collect()
        };
        let moon = points(&n.moon);
        paint.extend(egui::Shape::dashed_line(&moon, Stroke::new(1.5_f32, AMBER), 3.0, 5.0));
        let planned = |i: usize| self.blocks.iter().any(|b| b.target == i);
        let mut order: Vec<usize> = (0..self.tracks.len()).collect();
        order.sort_by_key(|&i| (self.selected == Some(i), planned(i)));
        let mut labels: Vec<(egui::Pos2, &str, Color32)> = Vec::new();
        let top = |line: &[egui::Pos2]| {
            line.iter().copied().fold(plot.left_bottom(), |a, b| if b.y < a.y { b } else { a })
        };
        for i in order {
            let line = points(&self.tracks[i].altitudes);
            let (width, strength) = match (self.selected, planned(i)) {
                (Some(s), _) if s == i => (4.0, 1.0),
                (Some(_), p) => (if p { 2.5 } else { 1.5_f32 }, 0.3),
                (None, true) => (2.5, 1.0),
                (None, false) => (1.5, 0.6),
            };
            let color = COLORS[self.targets[i].color];
            if planned(i) || self.selected == Some(i) {
                labels.push((top(&line), &self.targets[i].name, color));
            }
            paint.add(egui::Shape::line(line, Stroke::new(width, color.gamma_multiply(strength))));
        }
        labels.push((top(&moon), "Moon", AMBER));
        let mut taken: Vec<Rect> = Vec::new();
        for (p, text, color) in labels {
            if p.y >= plot.bottom() {
                continue; // never up
            }
            let galley = all.layout_no_wrap(text.to_owned(), FontId::proportional(13.0), color);
            let size = galley.size();
            let x = (p.x - size.x / 2.0).clamp(plot.left() + 4.0, plot.right() - size.x - 4.0);
            let mut r = Rect::from_min_size(pos2(x, (p.y - size.y - 4.0).max(plot.top())), size);
            while let Some(other) = taken.iter().find(|o| o.intersects(r)) {
                r = r.translate(vec2(0.0, other.bottom() + 1.0 - r.top()));
            }
            taken.push(r);
            all.galley(r.min, galley, color);
        }

        // The plan underneath.
        all.rect_filled(line, 3.0, Color32::from_gray(36));
        if self.blocks.is_empty() {
            let text = "Drag a target here to schedule it";
            all.text(line.center(), Align2::CENTER_CENTER, text, small.clone(), DIM);
        }
        let mut drag_to = None;
        let mut remove = None;
        for (i, b) in self.blocks.iter().enumerate() {
            let rect =
                Rect::from_x_y_ranges(x_at(b.start) + 1.0..=x_at(b.end) - 1.0, line.y_range());
            let r = ui.interact(rect, ui.id().with(("block", i)), Sense::click_and_drag());
            let grip_at = |x: f32| {
                let edge = EDGE.min(rect.width() / 4.0);
                match (x - rect.left() < edge, rect.right() - x < edge) {
                    (true, _) => Grip::Start,
                    (_, true) => Grip::End,
                    _ => Grip::Whole,
                }
            };
            let held = self.dragging.as_ref().filter(|d| d.block == i).map(|d| d.grip);
            if let Some(grip) = held.or(r.hover_pos().map(|p| grip_at(p.x))) {
                ui.ctx().set_cursor_icon(match grip {
                    Grip::Whole => egui::CursorIcon::Grab,
                    _ => egui::CursorIcon::ResizeHorizontal,
                });
            }
            if r.drag_started() {
                // Where the button went down, not where the drag was noticed.
                if let Some(p) = ui.input(|i| i.pointer.press_origin()) {
                    let grip = grip_at(p.x);
                    self.dragging = Some(Dragging {
                        block: i,
                        grip,
                        shared: night::touches(&self.blocks, i, grip),
                        offset: t_at(p.x) - b.start,
                    });
                }
            }
            if let (true, Some(p)) = (r.dragged(), r.interact_pointer_pos()) {
                drag_to = Some(t_at(p.x));
            }
            let t = &self.targets[b.target];
            let past = b.end <= now;
            let fill = COLORS[t.color].gamma_multiply(if past { 0.4 } else { 1.0 });
            all.rect_filled(rect, 3.0, fill);
            all.with_clip_rect(rect.shrink2(vec2(4.0, 0.0)).intersect(ui.clip_rect())).text(
                rect.left_center() + vec2(8.0, 0.0),
                Align2::LEFT_CENTER,
                format!("{}, {}", t.name, duration(b.end - b.start)),
                FontId::proportional(13.0),
                Color32::from_gray(16),
            );
            r.context_menu(|ui| {
                if ui.button("Take out of the plan").clicked() {
                    ui.close_menu();
                    remove = Some(i);
                }
            });
        }
        if (start..end).contains(&now) {
            let ys = plot.top()..=line.bottom();
            all.vline(x_at(now), ys, Stroke::new(1.5_f32, Color32::from_gray(235)));
        }

        // Changes last, now that nothing is being drawn from the plan.
        match (&self.dragging, drag_to) {
            (Some(d), Some(t)) => {
                let t = if d.grip == Grip::Whole { t - d.offset } else { t };
                night::drag(&mut self.blocks, d.block, d.grip, d.shared, t, n);
            }
            _ => self.dragging = None,
        }
        if let Some((target, p)) = self.dropped.take() {
            if self.drop_area.contains(p) {
                night::place(&mut self.blocks, target, t_at(p.x), n);
                ui.ctx().request_repaint();
            }
        }
        if let Some(i) = remove {
            self.blocks.remove(i);
        }
    }

    fn table(&mut self, ui: &mut egui::Ui, app: &Context) {
        if self.blocks.is_empty() {
            return;
        }
        let mut remove = None;
        egui::Frame::none().fill(style::SIDE_BG).rounding(4.0).inner_margin(10.0).show(ui, |ui| {
            let column = (ui.available_width() / 6.5 - 12.0).max(80.0);
            let grid = egui::Grid::new("plan").num_columns(7).min_col_width(column);
            grid.spacing(vec2(12.0, 10.0)).show(ui, |ui| {
                for title in
                    ["Target", "Time", "Altitude", "Moon distance", "Exposure", "Filter", ""]
                {
                    ui.label(RichText::new(title).color(DIM));
                }
                ui.end_row();
                for (i, b) in self.blocks.iter().enumerate() {
                    let (t, track) = (&mut self.targets[b.target], &self.tracks[b.target]);
                    ui.label(RichText::new(&t.name).color(COLORS[t.color]).strong());
                    ui.label(format!("{} to {}", clock(b.start), clock(b.end)));
                    let (lo, hi) = track.range(b);
                    let text = format!("{lo:.0}° to {hi:.0}°");
                    ui.label(match lo < self.min_altitude {
                        true => RichText::new(text + ", too low").color(AMBER),
                        false => RichText::new(text),
                    });
                    let moon = track.moon_distance(b);
                    ui.label(match moon {
                        m if m < MOON_VERY_CLOSE_DEG => {
                            RichText::new(format!("{m:.0}°, very close")).color(AMBER)
                        }
                        m if m < MOON_CLOSE_DEG => {
                            RichText::new(format!("{m:.0}°, close")).color(AMBER)
                        }
                        m => RichText::new(format!("{m:.0}°")),
                    });
                    let default = match app.exposure_s {
                        Some(s) => format!("Default ({s} s)"),
                        None => "Default".into(),
                    };
                    let chosen = t.exposure_s.filter(|_| !app.old_firmware);
                    ui.add_enabled_ui(!app.old_firmware, |ui| {
                        egui::ComboBox::from_id_salt(("exposure", i))
                            .selected_text(chosen.map_or(default.clone(), |s| format!("{s} s")))
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut t.exposure_s, None, default);
                                for s in EXPOSURES {
                                    let label = format!("{s} s");
                                    ui.selectable_value(&mut t.exposure_s, Some(s), label);
                                }
                            })
                            .response
                            .on_hover_text("Default is the exposure set in Live View")
                            .on_disabled_hover_text("Needs firmware 9 or later");
                    });
                    let names = ["None", "Light pollution"];
                    egui::ComboBox::from_id_salt(("filter", i))
                        .selected_text(names[t.lp_filter as usize])
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut t.lp_filter, false, names[0]);
                            ui.selectable_value(&mut t.lp_filter, true, names[1]);
                        });
                    if ui.button("✖").on_hover_text("Take out of the plan").clicked() {
                        remove = Some(i);
                    }
                    ui.end_row();
                }
            });
        });
        if let Some(i) = remove {
            self.blocks.remove(i);
        }
    }

    fn footer(&mut self, ui: &mut egui::Ui, app: &Context) -> Option<Action> {
        let mut action = None;
        ui.add_space(8.0);
        let size = vec2(ui.available_width(), 36.0);
        let row = egui::Layout::left_to_right(egui::Align::Center);
        ui.allocate_ui_with_layout(size, row, |ui| {
            ui.add_enabled_ui(app.plan_options, |ui| {
                let why = "Needs a connected telescope with firmware 9 or later";
                ui.checkbox(&mut self.refocus, "Refocus on each target")
                    .on_disabled_hover_text(why);
                ui.checkbox(&mut self.park, "Park when finished").on_disabled_hover_text(why);
            });
            ui.add_space(12.0);
            ui.label("Minimum altitude");
            ui.add(egui::DragValue::new(&mut self.min_altitude).range(0.0..=80.0).suffix("°"))
                .on_hover_text("Targets lower than this are marked");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if app.running {
                    ui.label(RichText::new("The plan is running").color(style::GREEN));
                    return;
                }
                let blocked = match self.blocks.is_empty() {
                    true => Some("Schedule a target first"),
                    false if self.night.is_none() => Some("Enter your observing site first"),
                    false => app.blocked,
                };
                let button = primary("Start this plan").min_size(vec2(140.0, 36.0));
                let r = ui.add_enabled(blocked.is_none(), button);
                if r.on_disabled_hover_text(blocked.unwrap_or_default()).clicked() {
                    action = Some(self.start(app.now, app.plan_options));
                }
                if let Some(camera) = &app.camera {
                    ui.label(RichText::new(camera).color(DIM)).on_hover_text(
                        "Set these in Live View. An exposure chosen in the table is used instead.",
                    );
                }
            });
        });
        action
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{Event, PointerButton, Pos2, RawInput};

    const SCREEN: Rect = Rect { min: Pos2::ZERO, max: Pos2::new(1400.0, 780.0) };

    struct Bench {
        ctx: egui::Context,
        tonight: Tonight,
        now: i64,
        blocked: Option<&'static str>,
    }

    impl Bench {
        fn new() -> Self {
            // 24 December 2026 at 01:30 UTC, an evening at the site. The hours
            // shown depend on the time zone of the computer; nothing here does.
            let mut b = Bench {
                ctx: egui::Context::default(),
                tonight: Tonight::default(),
                now: 1_798_075_800,
                blocked: None,
            };
            b.tonight.telescope_at(53.5, 246.5);
            b.tonight.add("M 31".into(), 0.7123, 41.269);
            b.tonight.add("M 81".into(), 9.926, 69.07);
            b.tonight.selected = None;
            b.frame(vec![]);
            b.frame(vec![]);
            b
        }

        fn frame(&mut self, events: Vec<Event>) -> (Option<Action>, egui::FullOutput) {
            let input = RawInput { screen_rect: Some(SCREEN), events, ..Default::default() };
            let app = Context {
                now: self.now,
                blocked: self.blocked,
                running: false,
                plan_options: true,
                old_firmware: false,
                exposure_s: Some(20),
                camera: None,
                resolving: false,
            };
            let mut action = None;
            let out = self.ctx.clone().run(input, |ctx| {
                action = self.tonight.show(ctx, &app, true);
            });
            (action, out)
        }

        fn drag(&mut self, from: Pos2, to: Pos2) -> Option<Action> {
            let button = |pos, pressed| Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            };
            self.frame(vec![Event::PointerMoved(from)]);
            self.frame(vec![button(from, true)]);
            if from != to {
                self.frame(vec![Event::PointerMoved(from.lerp(to, 0.5))]);
                self.frame(vec![Event::PointerMoved(to)]);
            }
            let action = self.frame(vec![button(to, false)]).0;
            self.frame(vec![]);
            action
        }

        fn find(&mut self, text: &str) -> Pos2 {
            let shapes = self.frame(vec![]).1.shapes;
            let pos = shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == text => {
                    Some(t.visual_bounding_rect().center())
                }
                _ => None,
            });
            pos.unwrap_or_else(|| panic!("{text:?} is not shown"))
        }

        /// A point on the timeline, at a fraction of its width.
        fn line(&self, fraction: f32) -> Pos2 {
            let r = self.tonight.drop_area;
            pos2(r.left() + r.width() * fraction, r.bottom() - 10.0)
        }

        fn x(&self, t: i64) -> f32 {
            let n = self.tonight.night.as_ref().unwrap();
            (t - n.start) as f32 / (n.end - n.start) as f32
        }
    }

    #[test]
    fn dragging_schedules_and_start_sends_it() {
        let mut b = Bench::new();
        let (first, second) = (b.find("M 31"), b.find("M 81"));
        b.drag(first, b.line(0.3));
        b.drag(second, b.line(0.6));
        let blocks = b.tonight.blocks.clone();
        assert_eq!(blocks.iter().map(|b| b.target).collect::<Vec<_>>(), [0, 1]);
        assert_eq!(blocks[0].end, blocks[1].start);
        assert!((b.x(blocks[0].start) - 0.3).abs() < 0.01);

        // Drag the edge between them; both follow.
        let edge = b.line(b.x(blocks[1].start)) + vec2(-3.0, 0.0);
        b.drag(edge, b.line(0.5));
        let moved = b.tonight.blocks.clone();
        assert_eq!(moved[0].end, moved[1].start);
        assert!((b.x(moved[0].end) - 0.5).abs() < 0.01);
        assert_eq!((moved[0].start, moved[1].end), (blocks[0].start, blocks[1].end));

        let start = b.find("Start this plan");
        let Some(Action::Start(plan, sun)) = b.drag(start, start) else { panic!("not started") };
        let names: Vec<_> = plan.targets.iter().map(|t| t.target_name.as_str()).collect();
        assert_eq!(names, ["M 31", "M 81"]);
        assert_eq!((plan.refocus, plan.park_at_end), (Some(true), Some(true)));
        assert!(sun > 60.0);

        b.blocked = Some("The telescope is busy");
        let start = b.find("Start this plan");
        assert_eq!(b.drag(start, start), None);
    }

    #[test]
    fn exposure_goes_with_the_plan_and_the_cross_removes() {
        let mut b = Bench::new();
        for (name, at) in [("M 31", 0.3), ("M 81", 0.6)] {
            let row = b.find(name);
            b.drag(row, b.line(at));
        }
        let combo = b.find("Default (20 s)");
        b.drag(combo, combo);
        let choice = b.find("30 s");
        b.drag(choice, choice);
        assert_eq!(b.tonight.targets[0].exposure_s, Some(30));
        assert_eq!(Tonight::load(&b.tonight.save()).targets, b.tonight.targets);

        let extra = |action| match action {
            Action::Start(plan, _) => {
                plan.targets.into_iter().map(|t| Value::Object(t.extra)).collect::<Vec<_>>()
            }
            other => panic!("{other:?}"),
        };
        let camera = json!({"camera": {"exp_ms": {"stack_l": 30_000}}});
        assert_eq!(extra(b.tonight.start(b.now, true)), [camera, json!({})]);
        assert_eq!(extra(b.tonight.start(b.now, false)), [json!({}), json!({})]);

        let cross = b.find("✖"); // the first row
        b.drag(cross, cross);
        assert_eq!(b.tonight.blocks.iter().map(|b| b.target).collect::<Vec<_>>(), [1]);
    }

    #[test]
    fn notes_are_typed_saved_and_kept() {
        let mut b = Bench::new();
        let hint = b.find("Anything to remember about this plan");
        b.drag(hint, hint);
        b.frame(vec![Event::Text("Dew after 2.".into())]);
        b.frame(vec![Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        }]);
        b.frame(vec![Event::Text("\"Trees\" east".into())]);
        let mut again = Tonight::load(&b.tonight.save());
        assert_eq!(again.notes, "Dew after 2.\n\"Trees\" east");
        again.refresh(b.now + 86_400); // the next night
        assert_eq!(again.notes, b.tonight.notes);
    }

    #[test]
    fn dropping_elsewhere_does_nothing_and_clicking_traces() {
        let mut b = Bench::new();
        let row = b.find("M 81");
        b.drag(row, pos2(700.0, 700.0));
        assert!(b.tonight.blocks.is_empty());
        b.drag(row, row);
        assert_eq!(b.tonight.selected, Some(1));
    }

    #[test]
    fn survives_a_restart_but_not_the_next_day() {
        let mut b = Bench::new();
        let row = b.find("M 81");
        b.drag(row, b.line(0.4));
        let mut again = Tonight::load(&b.tonight.save());
        assert_eq!((&again.targets, &again.blocks), (&b.tonight.targets, &b.tonight.blocks));
        again.refresh(b.now + 60);
        assert_eq!(again.blocks.len(), 1);
        again.refresh(b.now + 86_400);
        assert!(again.blocks.is_empty() && again.targets.len() == 2);
        again.remove(0);
        assert_eq!(again.targets[0].name, "M 81");
        // Damaged settings are not fatal.
        assert!(Tonight::load("{\"targets\": 3, \"blocks\": [[9, 1, 2]]").targets.is_empty());
    }

    #[test]
    fn your_own_site_wins_over_the_telescope() {
        let mut t = Tonight::default();
        t.telescope_at(53.5, 246.5);
        assert_eq!(parse_site(&t.lat, &t.lon), Some(Site { lat: 53.5, lon: -113.5 }));
        (t.lat, t.lon, t.own_site) = ("10".into(), "20".into(), true);
        t.telescope_at(53.5, 246.5);
        assert_eq!(parse_site(&t.lat, &t.lon), Some(Site { lat: 10.0, lon: 20.0 }));
        assert_eq!(parse_site("91", "0"), None);
    }
}
