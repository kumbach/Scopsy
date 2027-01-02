//! The Plan tab, for tonight: what is up, when, and in which order to observe it.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use eframe::egui::{self, pos2, vec2, Align2, Color32, FontId, Rect, RichText, Sense, Stroke};
use seestar::plan::Plan;
use serde_json::{json, Value};

use crate::app::EXPOSURES;
use crate::catalog::{Catalog, Shown};
use crate::dome::compass;
use crate::night::{self, clock, duration, Block, Grip, Night, Target, Track};
use crate::scripts::{self, Step};
use crate::search::{self, Search};
use crate::share;
use crate::sky::{self, Site};
use crate::store;
use crate::style::{self, primary, Icon, AMBER, DIM};
use crate::tip::Tip;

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
pub const DAY: Color32 = Color32::from_rgb(52, 55, 61);
pub const DUSK: Color32 = Color32::from_rgb(35, 38, 44);
pub const DARK: Color32 = Color32::from_rgb(18, 20, 25);
pub const GRID: Color32 = Color32::from_rgb(74, 78, 87);
pub const AXIS_TEXT: Color32 = Color32::from_gray(196);
const LOW_TEXT: Color32 = Color32::from_rgb(219, 167, 143);
const SELECTED: Color32 = Color32::from_rgb(29, 71, 120);
/// Closer to the Moon than this is worth a warning, and a stronger one.
const MOON_CLOSE_DEG: f64 = 30.0;
const MOON_VERY_CLOSE_DEG: f64 = 20.0;
/// How near a block's edge counts as grabbing the edge.
const EDGE: f32 = 7.0;

/// What the rest of the app knows that matters here.
pub struct Context<'a> {
    pub now: i64,
    /// Why a plan cannot start now, if so.
    pub blocked: Option<&'static str>,
    pub running: bool,
    /// Plans can refocus (firmware 9 or later).
    pub plan_options: bool,
    /// Connected to a telescope that cannot do those things.
    pub old_firmware: bool,
    /// The telescope's general exposure setting, in seconds.
    pub exposure_s: Option<u32>,
    pub catalog: &'a Catalog,
    /// The names of the scripts that there are.
    pub scripts: &'a [String],
}

/// A saved plan that is ready to be sent.
pub struct Ready {
    pub plan: Plan,
    /// The smallest distance of a target from the Sun, in degrees.
    pub sun: f64,
    pub save_frames: bool,
    pub scripts: Vec<Step>,
}

#[derive(Debug, PartialEq)]
pub enum Action {
    /// Start this plan. The number is the smallest distance of a target from
    /// the Sun, in degrees.
    Start(Box<Plan>, f64),
    Problem(String),
    /// Other scripts, or none, were chosen for the plan that is open.
    Scripts,
}

struct Dragging {
    block: usize,
    grip: Grip,
    shared: bool,
    /// Pointer time minus block start.
    offset: i64,
}

/// Name of the plan made before the user has named one.
const UNTITLED: &str = "Untitled plan";

/// One entry of the list of plans. Its times are hours of the night, so that it
/// can be used on any night.
struct SavedPlan {
    name: String,
    /// Unix time, for sorting.
    created: i64,
    /// Out of date for the current plan; see [`Tonight::content`].
    body: Value,
    /// What its file contains, if it has one.
    written: Option<Value>,
}

impl SavedPlan {
    fn new(name: &str, created: i64) -> Self {
        SavedPlan { name: name.into(), created, body: Value::Null, written: None }
    }
}

/// The dialog that asks for the name of a new plan, or another for this one.
struct Naming {
    name: String,
    rename: bool,
    /// Why the last attempt to rename failed.
    problem: Option<String>,
    /// Not drawn yet: the text still has to be focused and selected.
    fresh: bool,
}

/// The dialog with the QR code of the plan.
enum Sharing {
    /// Nothing is uploaded before the user agrees. With the problem of the last attempt.
    Asking(Option<String>),
    Uploading(Receiver<Result<String, String>>),
    Done(egui::TextureHandle),
}

/// The dialog for the properties of a target, as text.
struct Editing {
    target: usize,
    name: String,
    ra: String,
    dec: String,
    notes: String,
    /// Not drawn yet: the first field still has to be focused.
    fresh: bool,
}

pub struct Tonight {
    pub targets: Vec<Target>,
    pub blocks: Vec<Block>,
    pub min_altitude: f64,
    pub refocus: bool,
    /// Save every exposure as a file, not only the stacks.
    pub save_frames: bool,
    /// The scripts that run when the plan completes, one after the other.
    pub scripts: Vec<Step>,
    /// The same while they are being changed.
    choosing: Option<Vec<Step>>,
    pub notes: String,
    /// Every plan. The entry of the current one is brought up to date when
    /// saving or changing to another.
    plans: Vec<SavedPlan>,
    current: usize,
    naming: Option<Naming>,
    editing: Option<Editing>,
    sharing: Option<Sharing>,
    /// The user is asked whether to delete the current plan. With the problem of the last
    /// attempt.
    deleting: Option<Result<(), String>>,
    /// The last QR code, and the plan it is for, so that it is not uploaded twice.
    shared: Option<(Value, egui::TextureHandle)>,
    /// Uploads a plan and returns the link to it. Another one in tests.
    upload: fn(&Value) -> Result<String, String>,
    /// The target the user is asked about before it leaves the list.
    removing: Option<usize>,
    /// Where the files of the plans and the targets are.
    folder: Option<PathBuf>,
    /// What the file of the targets contains, if there is one.
    written_targets: Option<Vec<Value>>,
    /// Why that file could not be read. It is then left alone.
    unreadable_targets: Option<String>,
    /// Typed by the user; otherwise the site follows the telescope.
    own_site: bool,
    lat: String,
    lon: String,
    /// A plan was renamed, from and to, since the app asked.
    pub renamed: Option<(String, String)>,
    /// What the telescope last reported.
    scope_site: Option<Site>,
    name: String,
    search: Search,
    selected: Option<usize>,
    /// Scroll the list to the selected target.
    reveal: bool,
    /// The night the blocks were made for.
    noon: i64,
    night: Option<Night>,
    tracks: Vec<Track>,
    dragging: Option<Dragging>,
    dropped: Option<(usize, egui::Pos2)>,
    /// Where the chart is, for dropping targets on.
    drop_area: Rect,
}

/// A block that was clicked in [`Tonight::strip`].
pub struct Clicked {
    pub target: usize,
    /// In the night of the strip.
    pub start: i64,
    /// The second time in a short while.
    pub twice: bool,
}

/// Where a target is drawn while it is dragged to the chart.
pub fn drag_layer() -> egui::LayerId {
    egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("drag_target"))
}

/// Name, RA and Dec of a saved target.
fn saved_target(v: &Value) -> Option<(&str, f64, f64)> {
    Some((v["name"].as_str()?, v["ra"].as_f64()?, v["dec"].as_f64()?))
}

/// The properties of a target that have a place of their own in [`Target`].
const PROPERTIES: [&str; 7] = ["name", "ra", "dec", "notes", "color", "lp_filter", "exposure_s"];

/// The designation in the name of a target, for where there is little room: `M 31` for
/// `M 31 Andromeda Galaxy`, and for `M 31 - Andromeda Galaxy` as it was called earlier.
pub fn short(name: &str) -> &str {
    if let Some((designation, _)) = name.split_once(" - ") {
        return designation;
    }
    let digit = |c: char| c.is_ascii_digit();
    let mut spaces = name.match_indices(' ').map(|(i, _)| i);
    let (Some(first), second) = (spaces.next(), spaces.next()) else { return name };
    let end = match second {
        _ if name[..first].contains(digit) => first,
        Some(second) if name[first..second].contains(digit) => second,
        _ => return name,
    };
    // With another number it is not clear what it is, as in `Comet C/2023 A3`.
    if name[end..].contains(digit) {
        name
    } else {
        &name[..end]
    }
}

/// Is this the name of a target with this designation?
fn has_designation(name: &str, designation: &str) -> bool {
    let start = name.get(..designation.len());
    start.is_some_and(|s| s.eq_ignore_ascii_case(designation))
        && matches!(name.as_bytes().get(designation.len()), None | Some(b' '))
}

/// Only for targets that are best with the LP filter. Plans start with it.
const BEST_FILTER: &str = "best_filter";

impl Target {
    fn best_with_lp(&self) -> bool {
        self.other.get(BEST_FILTER).is_some_and(|f| f == "LP")
    }
}

/// Is this the saved target? Reading a number back can change its last digit.
fn is_target(t: &Target, (name, ra, dec): (&str, f64, f64)) -> bool {
    t.name == name && (t.ra - ra).abs() < 1e-6 && (t.dec - dec).abs() < 1e-6
}

/// Would two plans use the same file? Windows ignores upper and lower case.
fn same_file(a: &str, b: &str) -> bool {
    store::file_stem(a).to_lowercase() == store::file_stem(b).to_lowercase()
}

fn exposure(v: &Value) -> Option<u32> {
    EXPOSURES.into_iter().find(|&s| v.as_u64() == Some(s as u64))
}

/// Time of day for a number of seconds after noon.
fn time_of_day(after_noon: i64) -> String {
    let minutes = (after_noon.div_euclid(60) + 720).rem_euclid(1440);
    format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

/// The reverse, for a time in the 24 hours after noon. Also takes a number of
/// seconds, as an earlier version saved.
fn after_noon(v: &Value) -> Option<i64> {
    let Some(text) = v.as_str() else { return v.as_i64() };
    let (h, m) = text.split_once(':')?;
    let (h, m) = (h.trim().parse::<i64>().ok()?, m.trim().parse::<i64>().ok()?);
    let valid = (0..24).contains(&h) && (0..60).contains(&m);
    valid.then(|| (h * 60 + m - 720).rem_euclid(1440) * 60)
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
            save_frames: true,
            scripts: Vec::new(),
            choosing: None,
            notes: String::new(),
            plans: vec![SavedPlan::new(UNTITLED, 0)],
            current: 0,
            naming: None,
            editing: None,
            sharing: None,
            deleting: None,
            shared: None,
            upload: share::upload,
            removing: None,
            folder: None,
            written_targets: None,
            unreadable_targets: None,
            own_site: false,
            lat: String::new(),
            lon: String::new(),
            renamed: None,
            scope_site: None,
            name: String::new(),
            search: Search::default(),
            selected: None,
            reveal: false,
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
    /// From the settings and the files in `folder`, the app's own.
    pub fn load(v: &Value, folder: Option<PathBuf>) -> Self {
        let mut s = Tonight { folder, ..Default::default() };
        let field = |key: &str| v[key].as_str().unwrap_or_default().to_owned();
        (s.lat, s.lon) = (field("lat"), field("lon"));
        s.own_site = v["own_site"].as_bool().unwrap_or(false);
        s.min_altitude = v["min_altitude"].as_f64().unwrap_or(20.0).clamp(0.0, 80.0);

        s.noon = v["noon"].as_i64().unwrap_or(0);
        match s.folder.as_deref().map_or(Ok(None), store::read_targets) {
            Ok(targets) => s.written_targets = targets,
            Err(e) => {
                let name = store::TARGETS;
                s.unreadable_targets =
                    Some(format!("Could not read {name}, so it is left unchanged: {e}"));
            }
        }
        // The settings have targets from an earlier version, or because the
        // file could not be written. An older plan refers to their order.
        for t in v["targets"].as_array().into_iter().flatten() {
            s.load_target(t);
        }
        for t in s.written_targets.clone().unwrap_or_default() {
            let Some(id) = saved_target(&t) else { continue };
            match s.targets.iter().position(|have| is_target(have, id)) {
                Some(i) => s.complete_target(i, &t),
                None => s.load_target(&t),
            }
        }
        let mut plans: Vec<SavedPlan> = Vec::new();
        if let Some(home) = &s.folder {
            store::move_plans(home);
            let folder = store::plans_folder(home);
            // Those that could not be moved are written to the right place later.
            for (from, moved) in [(folder.as_path(), true), (home.as_path(), false)] {
                for (name, body) in store::read_plans(from) {
                    if plans.iter().any(|p| same_file(&p.name, &name)) {
                        continue;
                    }
                    let created = body["created"].as_i64().unwrap_or(0);
                    let written = moved.then(|| body.clone());
                    plans.push(SavedPlan { created, written, name, body });
                }
            }
        }
        plans.sort_by_key(|p| p.created);
        // Plans that have no file: from an earlier version, or because the
        // file could not be written.
        for (i, p) in v["plans"].as_array().into_iter().flatten().enumerate() {
            let Some(name) = p["name"].as_str() else { continue };
            let mut body = p["plan"].clone();
            for b in body["blocks"].as_array_mut().into_iter().flatten() {
                for key in ["start", "end"] {
                    if let Some(seconds) = b[key].as_i64() {
                        b[key] = json!(time_of_day(seconds));
                    }
                }
            }
            match plans.iter_mut().find(|p| same_file(&p.name, name)) {
                Some(plan) => plan.body = body,
                None => {
                    let created = body["created"].as_i64().unwrap_or(i as i64);
                    plans.push(SavedPlan { body, ..SavedPlan::new(name, created) });
                }
            }
        }
        if plans.is_empty() {
            s.open_older(v);
            return s;
        }
        let index = v["current"].as_u64().unwrap_or(0) as usize;
        let current = v["plan"].as_str().or(v["plans"][index]["name"].as_str());
        s.current =
            plans.iter().position(|p| Some(p.name.as_str()) == current).unwrap_or(plans.len() - 1);
        s.plans = plans;
        s.open();
        s
    }

    fn load_target(&mut self, v: &Value) {
        let Some((name, ra, dec)) = saved_target(v) else { return };
        let color = v["color"].as_u64().map(|c| c as usize % COLORS.len());
        self.targets.push(Target {
            name: name.into(),
            ra,
            dec,
            lp_filter: v["lp_filter"].as_bool().unwrap_or(false),
            exposure_s: exposure(&v["exposure_s"]),
            color: color.unwrap_or_else(|| self.free_color()),
            ..Default::default()
        });
        self.complete_target(self.targets.len() - 1, v);
    }

    /// Fill in what a target does not have yet.
    fn complete_target(&mut self, i: usize, v: &Value) {
        let t = &mut self.targets[i];
        if t.notes.is_empty() {
            t.notes = v["notes"].as_str().unwrap_or_default().to_owned();
        }
        for (key, value) in v.as_object().into_iter().flatten() {
            // An earlier version gave every target a designation, mostly empty.
            let unused = key == "designation" && value == "";
            if !unused && !PROPERTIES.contains(&key.as_str()) {
                t.other.entry(key.as_str()).or_insert_with(|| value.clone());
            }
        }
    }

    /// Change the name, position and notes of a target, also in the plans that
    /// use it.
    fn change_target(&mut self, i: usize, new: Target) {
        let old = std::mem::replace(&mut self.targets[i], new);
        let new = &self.targets[i];
        for p in &mut self.plans {
            for b in p.body["blocks"].as_array_mut().into_iter().flatten() {
                if saved_target(b).is_some_and(|b| is_target(&old, b)) {
                    b["name"] = json!(new.name);
                    b["ra"] = json!(new.ra);
                    b["dec"] = json!(new.dec);
                }
            }
        }
        self.tracks.clear();
        let _ = self.write_files(); // a problem is reported by the next save
    }

    /// What the file of the targets should contain. Exposure and filter are
    /// not in it, as they belong to the plans. Whatever else the file has, such
    /// as properties this version does not know, is kept.
    fn targets_content(&self) -> Vec<Value> {
        let written = self.written_targets.as_deref().unwrap_or_default();
        let targets = self.targets.iter().map(|t| {
            let mut v = Value::Object(t.other.clone());
            v["name"] = json!(t.name);
            v["notes"] = json!(t.notes);
            v["ra"] = json!(t.ra);
            v["dec"] = json!(t.dec);
            v["color"] = json!(t.color);
            v
        });
        targets.chain(written.iter().filter(|v| saved_target(v).is_none()).cloned()).collect()
    }

    fn write_targets(&mut self) -> Result<(), String> {
        let Some(folder) = &self.folder else { return Ok(()) };
        if let Some(problem) = &self.unreadable_targets {
            return Err(problem.clone());
        }
        let content = self.targets_content();
        if content != self.written_targets.as_deref().unwrap_or_default() {
            store::write_targets(folder, &content)
                .map_err(|e| format!("Could not save {}: {e}", store::TARGETS))?;
            self.written_targets = Some(content);
        }
        Ok(())
    }

    /// Bring all files up to date.
    pub fn write_files(&mut self) -> Result<(), String> {
        let targets = self.write_targets();
        self.write_plans().and(targets)
    }

    /// What the file of a plan should contain. `None` for the plan that is
    /// there before the user has made one, while there is nothing in it.
    fn content(&self, i: usize) -> Option<Value> {
        let p = &self.plans[i];
        let mut body = if i == self.current { self.snapshot() } else { p.body.clone() };
        let empty = body["blocks"].as_array().is_none_or(|b| b.is_empty())
            && body["notes"].as_str().unwrap_or_default().trim().is_empty();
        if empty && p.name == UNTITLED && p.written.is_none() {
            return None;
        }
        body["name"] = json!(p.name);
        body["created"] = json!(p.created);
        Some(body)
    }

    /// Bring the files of the plans up to date.
    fn write_plans(&mut self) -> Result<(), String> {
        let Some(folder) = self.folder.as_deref().map(store::plans_folder) else { return Ok(()) };
        let mut result = Ok(());
        for i in 0..self.plans.len() {
            let Some(content) = self.content(i) else { continue };
            let plan = &mut self.plans[i];
            if plan.written.as_ref() == Some(&content) {
                continue;
            }
            match store::write_plan(&folder, &plan.name, &content) {
                Ok(()) => plan.written = Some(content),
                Err(e) => result = Err(format!("Could not save the plan {}: {e}", plan.name)),
            }
        }
        result
    }

    /// Everything but the targets and the plans, unless they could not be
    /// written to their files.
    pub fn settings(&self) -> Value {
        let mut targets = self.targets_content();
        if self.written_targets.as_ref() == Some(&targets) {
            targets.clear();
        }
        let unwritten: Vec<Value> = (0..self.plans.len())
            .filter_map(|i| Some((&self.plans[i], self.content(i)?)))
            .filter(|(p, content)| p.written.as_ref() != Some(content))
            .map(|(p, content)| json!({"name": p.name, "plan": content}))
            .collect();
        let mut v = json!({"lat": self.lat, "lon": self.lon, "own_site": self.own_site,
                           "min_altitude": self.min_altitude,
                           "plan": self.plans[self.current].name});
        if !targets.is_empty() {
            v["targets"] = json!(targets);
        }
        if !unwritten.is_empty() {
            v["plans"] = json!(unwritten);
        }
        v
    }

    /// The current plan. It has its own copy of the targets, so it survives
    /// their removal from the list.
    fn snapshot(&self) -> Value {
        let blocks: Vec<Value> = self
            .blocks
            .iter()
            .map(|b| {
                let t = &self.targets[b.target];
                json!({"name": t.name, "ra": t.ra, "dec": t.dec, "lp_filter": t.lp_filter,
                       "exposure_s": t.exposure_s, "start": time_of_day(b.start - self.noon),
                       "end": time_of_day(b.end - self.noon)})
            })
            .collect();
        json!({"refocus": self.refocus, "save_frames": self.save_frames,
               "scripts": scripts::save_steps(&self.scripts), "notes": self.notes, "blocks": blocks})
    }

    /// Show the current plan as it was saved, at the same hours of this night.
    fn open(&mut self) {
        let body = std::mem::take(&mut self.plans[self.current].body);
        self.blocks.clear();
        (self.selected, self.dragging, self.dropped) = (None, None, None);
        self.refocus = body["refocus"].as_bool().unwrap_or(true);
        self.save_frames = body["save_frames"].as_bool().unwrap_or(true);
        self.scripts = scripts::load_steps(&body);
        self.notes = body["notes"].as_str().unwrap_or_default().to_owned();
        for t in &mut self.targets {
            (t.lp_filter, t.exposure_s) = (t.best_with_lp(), None);
        }
        for b in body["blocks"].as_array().into_iter().flatten() {
            let (Some(name), Some(ra), Some(dec), Some(start), Some(end)) = (
                b["name"].as_str(),
                b["ra"].as_f64(),
                b["dec"].as_f64(),
                after_noon(&b["start"]),
                after_noon(&b["end"]),
            ) else {
                continue;
            };
            let end = if end <= start { end + 86_400 } else { end };
            let (start, end) = (self.noon + start, self.noon + end);
            if start >= end || self.blocks.last().is_some_and(|last| last.end > start) {
                continue;
            }
            let same = |t: &Target| is_target(t, (name, ra, dec));
            let target = self.targets.iter().position(same).unwrap_or_else(|| {
                self.targets.push(Target {
                    name: name.into(),
                    ra,
                    dec,
                    color: self.free_color(),
                    ..Default::default()
                });
                self.targets.len() - 1
            });
            let t = &mut self.targets[target];
            t.lp_filter = b["lp_filter"].as_bool().unwrap_or(false);
            t.exposure_s = exposure(&b["exposure_s"]);
            self.blocks.push(Block { target, start, end });
        }
    }

    /// The one plan of settings from before plans had names.
    fn open_older(&mut self, v: &Value) {
        self.refocus = v["refocus"].as_bool().unwrap_or(true);
        self.notes = v["notes"].as_str().unwrap_or_default().to_owned();
        for b in v["blocks"].as_array().into_iter().flatten() {
            let (Some(target), Some(start), Some(end)) =
                (b[0].as_u64(), b[1].as_i64(), b[2].as_i64())
            else {
                continue;
            };
            let sorted = self.blocks.last().is_none_or(|last| last.end <= start);
            if (target as usize) < self.targets.len() && start < end && sorted {
                self.blocks.push(Block { target: target as usize, start, end });
            }
        }
    }

    fn select_plan(&mut self, i: usize) {
        if i != self.current {
            self.plans[self.current].body = self.snapshot();
            self.current = i;
            self.open();
            let _ = self.write_plans(); // a problem is reported by the next save
        }
    }

    fn new_plan(&mut self, name: String) {
        if self.content(self.current).is_none() {
            self.plans.remove(self.current);
        } else {
            self.plans[self.current].body = self.snapshot();
        }
        self.plans.push(SavedPlan::new(&name, chrono::Utc::now().timestamp()));
        self.current = self.plans.len() - 1;
        self.open();
        let _ = self.write_plans(); // a problem is reported by the next save
    }

    /// Give the current plan, and its file, another name.
    fn rename_plan(&mut self, name: String) -> Result<(), String> {
        let plan = &mut self.plans[self.current];
        if let (Some(folder), Some(_)) = (&self.folder, &plan.written) {
            match store::rename_plan(&store::plans_folder(folder), &plan.name, &name) {
                Ok(()) => {}
                // Deleted by hand: the plan is still here, so write it again.
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => plan.written = None,
                Err(e) => return Err(format!("Could not rename the file: {e}")),
            }
        }
        let old = std::mem::replace(&mut plan.name, name.clone());
        self.renamed = Some((old, name));
        let _ = self.write_plans(); // a problem is reported by the next save
        Ok(())
    }

    /// Delete the current plan and its file, and open the one before it.
    fn delete_plan(&mut self) -> Result<(), String> {
        let plan = &self.plans[self.current];
        if let (Some(folder), Some(_)) = (&self.folder, &plan.written) {
            match store::delete_plan(&store::plans_folder(folder), &plan.name) {
                // Or deleted by hand.
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    return Err(format!("Could not delete the file: {e}"));
                }
                _ => {}
            }
        }
        self.plans.remove(self.current);
        if self.plans.is_empty() {
            self.plans.push(SavedPlan::new(UNTITLED, 0));
        }
        self.current = self.current.saturating_sub(1);
        self.open();
        Ok(())
    }

    fn name_taken(&self, name: &str) -> bool {
        // Also a file that is not a readable plan must not be overwritten.
        let file = self.folder.as_ref().map(|f| store::plan_path(&store::plans_folder(f), name));
        let targets = store::TARGETS.trim_end_matches(".json");
        same_file(name, targets)
            || self.plans.iter().any(|p| same_file(&p.name, name))
            || file.is_some_and(|f| f.exists())
    }

    /// The date of the night, with a number if there is such a plan already.
    fn suggested_name(&self) -> String {
        let date = night::local(self.noon).format("%-d %B %Y").to_string();
        let numbered = (2..).map(|n| format!("{date} ({n})"));
        std::iter::once(date.clone())
            .chain(numbered)
            .find(|name| !self.name_taken(name))
            .unwrap_or_default()
    }

    fn free_color(&self) -> usize {
        let used = |c: &usize| self.targets.iter().filter(|t| t.color == *c).count();
        (0..COLORS.len()).min_by_key(used).unwrap_or(0)
    }

    /// Where the user is observing from, if known.
    pub fn site(&self) -> Option<Site> {
        parse_site(&self.lat, &self.lon)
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

    pub fn add(&mut self, name: String, ra: f64, dec: f64, lp_filter: bool) {
        let color = self.free_color();
        let mut other = serde_json::Map::new();
        if lp_filter {
            other.insert(BEST_FILTER.into(), json!("LP"));
        }
        self.targets.push(Target { name, ra, dec, lp_filter, color, other, ..Default::default() });
        self.selected = Some(self.targets.len() - 1);
        let _ = self.write_targets(); // a problem is reported by the next save
    }

    /// Add an object to the list, unless it is there, and to the current plan, also if it is
    /// planned already: at a chosen time, which may have passed, or in the next free time. Says what came of it, as an error if the user should
    /// look at it.
    pub fn plan_object(&mut self, o: &Shown, at: Option<i64>, now: i64) -> Result<String, String> {
        let name = &o.designation;
        let known = self.targets.iter().position(|t| has_designation(&t.name, name));
        let i = known.unwrap_or_else(|| {
            self.add(o.title().replacen(" - ", " ", 1), o.ra, o.dec, o.lp_filter);
            self.targets.len() - 1
        });
        self.selected = Some(i);
        self.reveal = true;
        self.refresh(now);
        let (blocks, lowest) = (&mut self.blocks, self.min_altitude);
        let Some((n, track)) = self.night.as_ref().zip(self.tracks.get(i)) else {
            return Err(format!(
                "{name} is in My targets, but there is no plan without a location"
            ));
        };
        let fitted = match at {
            Some(t) => night::fit_at(blocks, i, t, n),
            None => night::fit(blocks, i, track, lowest, now, n),
        };
        let (dark, light) = n.usable();
        match fitted {
            Some(b) => {
                let text = format!("{name} is in the plan, {} to {}", clock(b.start), clock(b.end));
                match () {
                    _ if b.start < dark || b.end > light => {
                        Err(text + ", but it is not dark then tonight")
                    }
                    _ if track.range(&b).0 < lowest => Err(format!(
                        "{text}, but it is below {lowest:.0}° for some of that tonight"
                    )),
                    _ => Ok(text),
                }
            }
            None if at.is_some() => Err(format!(
                "{name} is in My targets, but the plan has no free time from then on. Drag it onto \
                 the chart in Plan"
            )),
            None => Err(format!(
                "{name} is in My targets, but the plan has no free time while it is dark and above \
                 {:.0}°. Drag it onto the chart in Plan",
                self.min_altitude
            )),
        }
    }

    /// When an object starts and ends in the plan, once for each block. In another night
    /// than that of the plan these are the same hours, as in [`Self::strip`].
    pub fn planned(&self, o: &Shown, shown: &Night) -> Vec<(i64, i64)> {
        let Some(n) = &self.night else { return Vec::new() };
        let away = shown.noon - n.noon;
        // The target can have another of its names, but then it is at the same place.
        let same = |t: &Target| {
            has_designation(&t.name, &o.designation)
                || sky::separation((t.ra, t.dec), (o.ra, o.dec)) < 0.01
        };
        let blocks = self.blocks.iter().filter(|b| same(&self.targets[b.target]));
        blocks.map(|b| (b.start + away, b.end + away)).collect()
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
        let _ = self.write_targets(); // a problem is reported by the next save
    }

    /// Bring the night and the curves up to date.
    fn refresh(&mut self, now: i64) {
        let noon = night::noon_before(now);
        if noon != self.noon {
            // Another night: the plan keeps its hours.
            for b in &mut self.blocks {
                b.start += noon - self.noon;
                b.end += noon - self.noon;
            }
            self.noon = noon;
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

    /// The start and end of each block of the target with this `name`, this night. The Plan
    /// tab does not have to have been opened, which is what moves the blocks to the night.
    pub fn times(&self, name: &str, now: i64) -> Vec<(i64, i64)> {
        let later = night::noon_before(now) - self.noon;
        let blocks = self.blocks.iter().filter(|b| self.targets[b.target].name == name);
        blocks.map(|b| (b.start + later, b.end + later)).collect()
    }

    /// The night of the chart, if the site is known.
    pub fn night(&mut self, now: i64) -> Option<&Night> {
        self.refresh(now);
        self.night.as_ref()
    }

    fn start(&self, now: i64, plan_options: bool) -> Action {
        match night::to_plan(&self.targets, &self.blocks, now) {
            Ok(mut plan) => {
                plan.plan_name = self.plans[self.current].name.clone();
                if plan_options {
                    plan.refocus = Some(self.refocus);
                    // A script can do that. It is sent, as the telescope has a setting for it too.
                    plan.park_at_end = Some(false);
                    // The main camera, named as the phone app does.
                    for t in &mut plan.targets {
                        t.extra.insert("camera_mode".into(), "tele".into());
                    }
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

    /// One of the plans by itself, for this night. The plan that is open in the window
    /// stays as it is.
    fn alone(&self, i: usize) -> Option<Tonight> {
        let (body, p) = (self.content(i)?, &self.plans[i]);
        let mut t = Tonight {
            plans: vec![SavedPlan { body, ..SavedPlan::new(&p.name, p.created) }],
            min_altitude: self.min_altitude,
            lat: self.lat.clone(),
            lon: self.lon.clone(),
            noon: self.noon,
            night: self.night.clone(),
            ..Default::default()
        };
        t.open();
        Some(t)
    }

    /// The plan that is open here, as the telescope wants it, or why it cannot start.
    fn ready(&self, now: i64, plan_options: bool) -> Result<Ready, String> {
        if self.blocks.is_empty() {
            return Err("There are no targets in this plan".into());
        }
        if self.night.is_none() {
            return Err("Enter your observing site in Scopsy first".into());
        }
        match self.start(now, plan_options) {
            Action::Start(plan, sun) => {
                let scripts = self.scripts.clone();
                Ok(Ready { plan: *plan, sun, save_frames: self.save_frames, scripts })
            }
            Action::Problem(e) => Err(e),
            Action::Scripts => unreachable!("only from the footer"),
        }
    }

    /// A plan to start from a phone, by its name.
    pub fn ready_plan(&mut self, name: &str, now: i64, options: bool) -> Result<Ready, String> {
        self.refresh(now);
        let i = self.plans.iter().position(|p| p.name == name);
        let mut plan = i.and_then(|i| self.alone(i)).ok_or("This plan is no longer there")?;
        plan.refresh(now);
        plan.ready(now, options)
    }

    /// Every plan with its details, the newest first, for the web page. `exposure_s` is
    /// the general exposure, and older firmware uses no other.
    pub fn for_phones(&mut self, now: i64, exposure_s: Option<u32>, old_firmware: bool) -> Value {
        self.refresh(now);
        let plans = (0..self.plans.len()).rev().filter_map(|i| self.alone(i)).map(|mut t| {
            t.refresh(now);
            t.details(now, exposure_s, old_firmware)
        });
        plans.collect()
    }

    fn details(&self, now: i64, exposure_s: Option<u32>, old_firmware: bool) -> Value {
        let targets = self.blocks.iter().map(|b| {
            let t = &self.targets[b.target];
            let track = self.tracks.get(b.target);
            let altitude = track.map(|track| {
                let (lowest, text) = altitudes(track, b);
                let low = lowest < self.min_altitude;
                json!([if low { text + ", too low" } else { text }, low])
            });
            let exposure = match (t.exposure_s.filter(|_| !old_firmware), exposure_s) {
                (Some(s), _) => format!("{s} s"),
                (_, Some(s)) => format!("Default ({s} s)"),
                _ => "Default".into(),
            };
            json!({
                "name": t.name,
                "time": when(b),
                "altitude": altitude,
                "moon": track.map(|track| moon_text(track.moon_distance(b))),
                "exposure": exposure,
                "filter": if t.lp_filter { "LP" } else { "IR-cut" },
            })
        });
        let hours = self.blocks.first().zip(self.blocks.last());
        let planned: i64 = self.blocks.iter().map(|b| b.end - b.start).sum();
        json!({
            "name": self.plans[self.current].name,
            "night": self.night.as_ref().map(Night::title),
            "hours": hours.map(|(a, b)| format!("{} to {}", clock(a.start), clock(b.end))),
            "planned": hours.map(|_| hours_minutes(planned)),
            "refocus": self.refocus,
            "save_frames": self.save_frames,
            // Without the parameters, which may have a password.
            "script": (!self.scripts.is_empty()).then(|| scripts::names(&self.scripts)),
            "notes": self.notes.trim(),
            "targets": targets.collect::<Vec<_>>(),
            "problem": self.ready(now, true).err(),
        })
    }
}

// ── drawing ─────────────────────────────────────────────────────────────

impl Tonight {
    /// Draw the whole screen, below the menu and above the bottom bar.
    pub fn show(&mut self, ctx: &egui::Context, app: &Context, enabled: bool) -> Option<Action> {
        self.refresh(app.now);
        let below_menu = ctx.available_rect().top();
        let asking = self.naming.is_some()
            || self.editing.is_some()
            || self.removing.is_some()
            || self.sharing.is_some()
            || self.deleting.is_some()
            || self.choosing.is_some();
        let enabled = enabled && !asking;
        let mut action = None;
        egui::SidePanel::left("targets")
            .resizable(false)
            .exact_width(270.0)
            .frame(egui::Frame::none().fill(style::SIDE_BG).inner_margin(16.0))
            .show(ctx, |ui| {
                if !enabled {
                    ui.disable();
                }
                self.target_panel(ui, app);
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
        self.naming_dialog(ctx, below_menu);
        self.editing_dialog(ctx, below_menu);
        self.removing_dialog(ctx, below_menu);
        self.sharing_dialog(ctx, below_menu);
        self.deleting_dialog(ctx, below_menu);
        if self.scripts_dialog(ctx, below_menu, app.scripts) {
            action = Some(Action::Scripts);
        }
        action
    }

    /// Which scripts run at the end. Returns whether others were chosen.
    fn scripts_dialog(&mut self, ctx: &egui::Context, below_menu: f32, there: &[String]) -> bool {
        let Some(mut steps) = self.choosing.take() else { return false };
        let (mut save, mut cancel) = (false, ctx.input(|i| i.key_pressed(egui::Key::Escape)));
        let title = "Scripts after the plan";
        style::dialog(ctx, below_menu, vec2(640.0, 380.0), title, |ui| {
            let intro = match steps.len() {
                _ if there.is_empty() => "There are no scripts yet. Write them under ☰ / Scripts.",
                0 => "Nothing runs when the plan completes.",
                _ => "These run one after the other, also if one of them fails.",
            };
            ui.label(RichText::new(intro).size(12.0).color(DIM));
            ui.add_space(6.0);
            let (mut remove, mut raise) = (None, None);
            let last = steps.len().saturating_sub(1);
            egui::ScrollArea::vertical().auto_shrink(false).max_height(230.0).show(ui, |ui| {
                for (i, step) in steps.iter_mut().enumerate() {
                    ui.push_id(i, |ui| {
                        ui.horizontal(|ui| {
                            let gone = !there.contains(&step.script);
                            let name = RichText::new(&step.script);
                            let name = if gone { name.color(AMBER) } else { name };
                            let list = egui::ComboBox::from_id_salt("step").width(200.0).truncate();
                            let list = list.selected_text(name).show_ui(ui, |ui| {
                                for s in there {
                                    ui.selectable_value(&mut step.script, s.clone(), s);
                                }
                            });
                            if gone {
                                list.response.tip("This script is no longer there");
                            }
                            scripts::parameters_edit(ui, &mut step.parameters, 250.0);
                            let up = ui.add_enabled(i > 0, egui::Button::new("⬆"));
                            if up.tip("Run it earlier").clicked() {
                                raise = Some(i);
                            }
                            let down = ui.add_enabled(i < last, egui::Button::new("⬇"));
                            if down.tip("Run it later").clicked() {
                                raise = Some(i + 1);
                            }
                            if ui.button("✖").tip("Do not run it").clicked() {
                                remove = Some(i);
                            }
                        });
                    });
                }
                if !there.is_empty() {
                    let list = egui::ComboBox::from_id_salt("add_step").width(200.0);
                    list.selected_text("Add a script").show_ui(ui, |ui| {
                        for s in there {
                            if ui.selectable_label(false, s).clicked() {
                                steps.push(Step { script: s.clone(), ..Default::default() });
                            }
                        }
                    });
                }
            });
            if let Some(i) = raise {
                steps.swap(i - 1, i);
            }
            if let Some(i) = remove {
                steps.remove(i);
            }
            ui.add_space(8.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                save = ui.add(primary("Save")).clicked();
                cancel |= ui.button("Cancel").clicked();
            });
        });
        if save {
            let changed = self.scripts != steps;
            self.scripts = steps;
            return changed;
        }
        self.choosing = (!cancel).then_some(steps);
        false
    }

    /// Asks for the name of a plan, over everything but the menu bar: STOP
    /// has to stay within reach.
    fn naming_dialog(&mut self, ctx: &egui::Context, below_menu: f32) {
        let Some(mut naming) = self.naming.take() else { return };
        let (mut create, mut cancel) = (false, ctx.input(|i| i.key_pressed(egui::Key::Escape)));
        let name = naming.name.trim().to_owned();
        let rename = naming.rename;
        let own = rename && same_file(&name, &self.plans[self.current].name);
        let taken = !own && self.name_taken(&name);
        let title = if rename { "Rename plan" } else { "New plan" };
        style::dialog(ctx, below_menu, vec2(360.0, 170.0), title, |ui| {
            ui.label("Name");
            let mut edit = egui::TextEdit::singleline(&mut naming.name)
                .desired_width(f32::INFINITY)
                .margin(vec2(8.0, 7.0))
                .show(ui);
            if naming.fresh {
                // Typing replaces the text; Enter accepts it.
                naming.fresh = false;
                edit.response.request_focus();
                let end = egui::text::CCursor::new(naming.name.chars().count());
                let all = egui::text::CCursorRange::two(egui::text::CCursor::new(0), end);
                edit.state.cursor.set_char_range(Some(all));
                edit.state.store(ui.ctx(), edit.response.id);
            }
            create = edit.response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let (text, color) = match &naming.problem {
                _ if taken => ("This name is already in use", AMBER),
                Some(problem) => (problem.as_str(), AMBER),
                None if rename => ("Its file is renamed too", DIM),
                None => ("Your current plan stays in the list", DIM),
            };
            ui.label(RichText::new(text).size(12.0).color(color));
            ui.add_space(8.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let ok = !name.is_empty() && !taken;
                create |=
                    ui.add_enabled(ok, primary(if rename { "Rename" } else { "Create" })).clicked();
                create &= ok;
                cancel |= ui.button("Cancel").clicked();
            });
        });
        if create && rename {
            if let Err(problem) = self.rename_plan(name) {
                self.naming = Some(Naming { problem: Some(problem), fresh: true, ..naming });
            }
        } else if create {
            self.new_plan(name);
        } else if !cancel {
            self.naming = Some(naming);
        }
    }

    fn edit_target(&mut self, i: usize) {
        let t = &self.targets[i];
        self.editing = Some(Editing {
            target: i,
            name: t.name.clone(),
            ra: sky::format_ra(t.ra),
            dec: sky::format_dec(t.dec),
            notes: t.notes.clone(),
            fresh: true,
        });
    }

    /// The target as edited, or what is wrong with it.
    fn edited(&self, e: &Editing) -> Result<Target, &'static str> {
        let old = &self.targets[e.target];
        let name = e.name.trim();
        if name.is_empty() {
            return Err("A target needs a name");
        }
        let taken = |(i, t): (usize, &Target)| i != e.target && t.name.eq_ignore_ascii_case(name);
        if self.targets.iter().enumerate().any(taken) {
            return Err("Another target has this name");
        }
        let (mut ra, mut dec) = sky::parse_target(&e.ra, &e.dec)?;
        // The text is rounded, so keep the number unless the text was changed.
        if e.ra == sky::format_ra(old.ra) {
            ra = old.ra;
        }
        if e.dec == sky::format_dec(old.dec) {
            dec = old.dec;
        }
        Ok(Target { name: name.into(), ra, dec, notes: e.notes.trim_end().into(), ..old.clone() })
    }

    fn editing_dialog(&mut self, ctx: &egui::Context, below_menu: f32) {
        let Some(mut e) = self.editing.take() else { return };
        let (mut save, mut cancel) = (false, ctx.input(|i| i.key_pressed(egui::Key::Escape)));
        style::dialog(ctx, below_menu, vec2(420.0, 320.0), "Edit target", |ui| {
            let mut enter = false;
            let mut field = |ui: &mut egui::Ui, label: &str, text: &mut String| {
                ui.label(label);
                let edit = egui::TextEdit::singleline(text)
                    .desired_width(f32::INFINITY)
                    .margin(vec2(8.0, 7.0));
                let r = ui.add(edit);
                enter |= r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                r
            };
            let first = field(ui, "Name", &mut e.name);
            if std::mem::take(&mut e.fresh) {
                first.request_focus();
            }
            ui.columns(2, |ui| {
                field(&mut ui[0], "RA", &mut e.ra);
                field(&mut ui[1], "Dec", &mut e.dec);
            });
            ui.label("Notes");
            egui::ScrollArea::vertical().max_height(90.0).show(ui, |ui| {
                ui.add(
                    egui::TextEdit::multiline(&mut e.notes)
                        .id_salt("target_notes")
                        .desired_width(f32::INFINITY)
                        .desired_rows(4)
                        .margin(vec2(8.0, 7.0)),
                );
            });
            let problem = self.edited(&e).err();
            // Always there, so that the dialog keeps its size.
            ui.label(RichText::new(problem.unwrap_or(" ")).size(12.0).color(AMBER));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                save = ui.add_enabled(problem.is_none(), primary("Save")).clicked() || enter;
                cancel |= ui.button("Cancel").clicked();
            });
        });
        match self.edited(&e) {
            _ if cancel => {}
            Ok(new) if save => self.change_target(e.target, new),
            _ => self.editing = Some(e),
        }
    }

    fn removing_dialog(&mut self, ctx: &egui::Context, below_menu: f32) {
        let Some(i) = self.removing.filter(|&i| i < self.targets.len()) else { return };
        let (mut remove, mut cancel) = (false, ctx.input(|i| i.key_pressed(egui::Key::Escape)));
        style::dialog(ctx, below_menu, vec2(380.0, 150.0), "Remove target", |ui| {
            let t = &self.targets[i];
            ui.label(format!("Remove {} from My targets?", t.name));
            let planned = self.blocks.iter().any(|b| b.target == i);
            let text = match (planned, t.notes.is_empty()) {
                (true, true) => "It is also taken out of the plan you have open.",
                (true, false) => {
                    "It is also taken out of the plan you have open, and its notes are deleted."
                }
                (false, false) => "Its notes are deleted too.",
                (false, true) => " ",
            };
            ui.label(RichText::new(text).size(12.0).color(AMBER));
            ui.add_space(8.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                remove = ui.add(primary("Remove")).clicked();
                cancel |= ui.button("Cancel").clicked();
            });
        });
        if remove || cancel {
            self.removing = None;
        }
        if remove && !cancel {
            self.remove(i);
        }
    }

    fn deleting_dialog(&mut self, ctx: &egui::Context, below_menu: f32) {
        let Some(last) = self.deleting.take() else { return };
        let (mut delete, mut cancel) = (false, ctx.input(|i| i.key_pressed(egui::Key::Escape)));
        style::dialog(ctx, below_menu, vec2(380.0, 150.0), "Delete plan", |ui| {
            let text = format!("Delete {}?", self.plans[self.current].name);
            ui.add(egui::Label::new(text).truncate());
            let text = match &last {
                Ok(()) => "This cannot be undone. Your targets stay in the list.",
                Err(problem) => problem,
            };
            ui.add(egui::Label::new(RichText::new(text).size(12.0).color(AMBER)).truncate());
            ui.add_space(8.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                delete = ui.add(primary("Delete")).clicked();
                cancel |= ui.button("Cancel").clicked();
            });
        });
        if cancel {
            return;
        }
        self.deleting = match delete {
            true => self.delete_plan().err().map(Err),
            false => Some(last),
        };
    }

    /// What the QR code of the plan depends on.
    fn to_share(&self) -> Value {
        json!([self.plans[self.current].name, self.snapshot()["blocks"]])
    }

    /// The whole plan for the Seestar app, also what has passed: it has hours, but no date.
    fn share_request(&self) -> Result<Value, String> {
        let mut plan = night::to_plan(&self.targets, &self.blocks, self.noon)?;
        plan.plan_name = self.plans[self.current].name.clone();
        Ok(share::request(plan, chrono::Utc::now().timestamp_millis()))
    }

    fn start_upload(&self, ctx: &egui::Context) -> Sharing {
        let request = match self.share_request() {
            Ok(request) => request,
            Err(e) => return Sharing::Asking(Some(e)),
        };
        let (out, answer) = mpsc::channel();
        let (upload, ctx) = (self.upload, ctx.clone());
        std::thread::spawn(move || {
            let _ = out.send(upload(&request)); // nobody waits if the dialog was closed
            ctx.request_repaint();
        });
        Sharing::Uploading(answer)
    }

    fn sharing_dialog(&mut self, ctx: &egui::Context, below_menu: f32) {
        let Some(mut sharing) = self.sharing.take() else { return };
        if let Sharing::Uploading(answer) = &sharing {
            let result = match answer.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Disconnected) => Some(Err("it was interrupted".into())),
                Err(TryRecvError::Empty) => None,
            };
            match result.map(|link| link.and_then(|link| share::code(&link))) {
                Some(Ok(image)) => {
                    let sharp = egui::TextureOptions::NEAREST;
                    let code = ctx.load_texture("plan_qr", image, sharp);
                    self.shared = Some((self.to_share(), code.clone()));
                    sharing = Sharing::Done(code);
                }
                Some(Err(e)) => sharing = Sharing::Asking(Some(format!("No QR code: {e}"))),
                None => {}
            }
        }
        let (mut create, mut close) = (false, ctx.input(|i| i.key_pressed(egui::Key::Escape)));
        let height = if matches!(sharing, Sharing::Done(_)) { 430.0 } else { 270.0 };
        let title = "QR code for the Seestar app";
        style::dialog(ctx, below_menu, vec2(420.0, height), title, |ui| {
            if let Sharing::Done(code) = &sharing {
                ui.label("Scan this with the Seestar app to import the plan.");
                ui.add_space(6.0);
                ui.vertical_centered(|ui| {
                    // Every module as wide as the others.
                    let side = code.size()[0] as f32;
                    ui.image((code.id(), egui::Vec2::splat(side * (290.0 / side).floor())));
                });
            } else {
                ui.label(
                    "The Seestar app gets the plan from ZWO\'s server, so Scopsy has to upload it \
                     there: its name, and the targets with their times, exposures and filters.",
                );
                ui.label("Anyone with the code can read it, and it cannot be deleted.");
                let text = "The app has steps of 10 minutes, so times are rounded to them. Notes \
                            and the options below the plan are not included.";
                ui.label(RichText::new(text).size(12.0).color(DIM));
                if let Sharing::Asking(Some(problem)) = &sharing {
                    let text = RichText::new(problem).size(12.0).color(AMBER);
                    ui.add(egui::Label::new(text).truncate());
                }
            }
            ui.add_space(8.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| match &sharing {
                Sharing::Asking(_) => {
                    create = ui.add(primary("Create QR code")).clicked();
                    close |= ui.button("Cancel").clicked();
                }
                Sharing::Uploading(_) => {
                    close |= ui.button("Cancel").clicked();
                    ui.label("Uploading...");
                    ui.spinner();
                }
                Sharing::Done(_) => close |= ui.button("Close").clicked(),
            });
        });
        if create {
            sharing = self.start_upload(ctx);
        }
        if !close {
            self.sharing = Some(sharing);
        }
    }

    /// Choosing a plan and making a new one, from the right.
    fn plan_picker(&mut self, ui: &mut egui::Ui) {
        if ui.add(egui::Button::new("New Plan").min_size(vec2(80.0, 26.0))).clicked() {
            let name = self.suggested_name();
            self.naming = Some(Naming { name, rename: false, problem: None, fresh: true });
        }
        // Not the empty one that is there without any plan.
        let any = self.plans.len() > 1 || self.content(self.current).is_some();
        let bin = ui.add_enabled_ui(any, |ui| style::bin_button(ui, "Delete this plan"));
        if bin.inner.disabled_tip("There is no plan to delete").clicked() {
            self.deleting = Some(Ok(()));
        }
        if style::pencil_button(ui, "Rename this plan").clicked() {
            let name = self.plans[self.current].name.clone();
            self.naming = Some(Naming { name, rename: true, problem: None, fresh: true });
        }
        let mut chosen = self.current;
        egui::ComboBox::from_id_salt("plans")
            // Without the label beside it, which must not get into the title.
            .width((ui.available_width() - 90.0).clamp(80.0, 170.0))
            .truncate()
            .selected_text(&self.plans[self.current].name)
            .show_ui(ui, |ui| {
                for (i, p) in self.plans.iter().enumerate().rev() {
                    ui.selectable_value(&mut chosen, i, &p.name);
                }
            });
        ui.label("Select Plan:");
        self.select_plan(chosen);
    }

    fn target_panel(&mut self, ui: &mut egui::Ui, app: &Context) {
        let mut chosen = None;
        ui.label(RichText::new("Add a target").strong());
        ui.horizontal(|ui| {
            // What the button leaves, without the margins of the field. Any wider, and
            // the panel would grow and leave a gap beside it.
            let width = ui.available_width() - 46.0 - ui.spacing().item_spacing.x - 36.0;
            let r = search::field(ui, &mut self.name, width);
            self.search.update(app.catalog, &self.name);
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let only = self.search.only();
            let add = egui::Button::new("Add").min_size(vec2(46.0, 30.0));
            let add = ui.add_enabled(only.is_some(), add);
            if add.disabled_tip("Choose one from the list").clicked() || enter {
                chosen = only;
            }
        });
        if !self.name.trim().is_empty() {
            ui.add_space(4.0);
            chosen = self.search.list(ui, 154.0).or(chosen);
        }
        if let Some(o) = chosen {
            self.name.clear();
            // Also if it was added by another of its names.
            let same = |t: &Target| has_designation(&t.name, &o.designation);
            match self.targets.iter().position(same) {
                Some(i) => self.selected = Some(i),
                None => self.add(o.title().replacen(" - ", " ", 1), o.ra, o.dec, o.lp_filter),
            }
        }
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
            for i in 0..self.targets.len() {
                self.target_row(ui, i);
            }
            if self.targets.is_empty() {
                ui.label(RichText::new("Nothing here yet. Add a target above.").color(DIM));
            }
        });
    }

    /// One entry of the list.
    fn target_row(&mut self, ui: &mut egui::Ui, i: usize) {
        let t = &self.targets[i];
        let on = self.selected == Some(i);
        let size = vec2(ui.available_width(), 46.0);
        let (rect, r) = ui.allocate_exact_size(size, Sense::click_and_drag());
        if on && std::mem::take(&mut self.reveal) {
            ui.scroll_to_rect(rect, None);
        }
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
        let mut name = egui::text::LayoutJob::simple_singleline(t.name.clone(), big, white);
        name.wrap = egui::text::TextWrapping::truncate_at_width(rect.width() - 90.0);
        let name = ui.fonts(|f| f.layout_job(name));
        let cut = name.elided;
        names.galley(pos2(rect.left() + 30.0, top), name, white);
        names.text(pos2(rect.left() + 30.0, bottom), Align2::LEFT_BOTTOM, note, small, grey);

        if r.clicked() {
            self.selected = (!on).then_some(i);
        }
        if r.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            if let Some(p) = r.interact_pointer_pos() {
                let layer = drag_layer();
                let paint = ui.ctx().layer_painter(layer);
                let tag = Rect::from_min_size(p + vec2(10.0, -12.0), vec2(110.0, 24.0));
                paint.rect_filled(tag, 3.0, color);
                paint.with_clip_rect(tag).text(
                    tag.left_center() + vec2(8.0, 0.0),
                    Align2::LEFT_CENTER,
                    short(&t.name),
                    FontId::proportional(13.0),
                    Color32::from_gray(16),
                );
            }
        }
        if r.drag_stopped() {
            self.dropped = r.interact_pointer_pos().map(|p| (i, p));
        }
        let (mut edit, mut remove) = (false, false);
        r.context_menu(|ui| {
            if ui.button("Edit...").clicked() {
                ui.close_menu();
                edit = true;
            }
            if ui.button("Remove from the list...").clicked() {
                ui.close_menu();
                remove = true;
            }
        });
        let more = [cut.then_some(&t.name), Some(&t.notes).filter(|n| !n.is_empty())];
        let more: Vec<_> = more.into_iter().flatten().map(String::as_str).collect();
        if !more.is_empty() && !r.context_menu_opened() {
            r.tip(more.join("\n"));
        }
        if edit {
            self.edit_target(i);
        }
        if remove {
            self.removing = Some(i);
        }
    }

    fn site_section(&mut self, ui: &mut egui::Ui) {
        let tip = "Click a target to see its path on the chart, and again to hide it. Drag it \
                   onto the chart to schedule it. Right-click to edit or remove it.";
        ui.add_space(8.0);
        ui.label(RichText::new(tip).size(12.0).color(DIM));
        ui.add_space(4.0);
        ui.separator();
        ui.add_space(4.0);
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
        let (title, darkness, moon) = (n.title(), n.darkness(), n.moon_text());
        ui.horizontal(|ui| {
            ui.label(RichText::new(title).size(22.0).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                self.plan_picker(ui);
            });
        });
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 24.0;
            ui.label(darkness);
            ui.label(RichText::new(moon).color(AMBER));
        });
        self.refresh(app.now); // another plan can bring targets along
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

        // Curves of the planned targets and the selected one, which is last so that it is on top.
        let points = |alts: &[f64]| -> Vec<egui::Pos2> {
            let at = |(i, &a): (usize, &f64)| pos2(x_at(start + i as i64 * night::STEP), y_at(a));
            alts.iter().enumerate().map(at).collect()
        };
        let moon = points(&n.moon);
        paint.extend(egui::Shape::dashed_line(&moon, Stroke::new(1.5_f32, AMBER), 3.0, 5.0));
        let planned = |i: usize| self.blocks.iter().any(|b| b.target == i);
        let shown = |i: usize| planned(i) || self.selected == Some(i);
        let mut order: Vec<usize> = (0..self.tracks.len()).filter(|&i| shown(i)).collect();
        order.sort_by_key(|&i| self.selected == Some(i));
        let mut labels: Vec<(egui::Pos2, &str, Color32)> = Vec::new();
        let top = |line: &[egui::Pos2]| {
            line.iter().copied().fold(plot.left_bottom(), |a, b| if b.y < a.y { b } else { a })
        };
        for i in order {
            let line = points(&self.tracks[i].altitudes);
            let (width, strength) = match self.selected {
                Some(s) if s == i => (4.0_f32, 1.0),
                Some(_) => (2.5, 0.3),
                None => (2.5, 1.0),
            };
            let color = COLORS[self.targets[i].color];
            labels.push((top(&line), short(&self.targets[i].name), color));
            paint.add(egui::Shape::line(line, Stroke::new(width, color.gamma_multiply(strength))));
        }
        // Where the selected one starts and ends in the plan, as in the details in Sky.
        for b in self.blocks.iter().filter(|b| self.selected == Some(b.target)) {
            let line = Stroke::new(1.5_f32, COLORS[self.targets[b.target].color]);
            paint.vline(x_at(b.start), plot.y_range(), line);
            paint.vline(x_at(b.end), plot.y_range(), line);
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
        let all = all.clone();
        let select = self.strip(ui, line, (start, end), now, "Drag a target here to schedule it");
        if (start..end).contains(&now) {
            let ys = plot.top()..=line.bottom();
            all.vline(x_at(now), ys, Stroke::new(1.5_f32, Color32::from_gray(235)));
        }
        if let (Some((target, p)), Some(n)) = (self.dropped.take(), &self.night) {
            if self.drop_area.contains(p) {
                night::place(&mut self.blocks, target, t_at(p.x), n);
                ui.ctx().request_repaint();
            }
        }
        if let Some(block) = select {
            (self.selected, self.reveal) = (Some(block.target), true);
            ui.ctx().request_repaint();
        }
    }

    /// What is planned, as blocks in this `line` that can be moved, resized and taken out.
    /// It goes from `start` to `end`, which can be in another night: the plan has the same
    /// hours there. Returns the block that was clicked.
    pub fn strip(
        &mut self,
        ui: &mut egui::Ui,
        line: Rect,
        (start, end): (i64, i64),
        now: i64,
        empty: &str,
    ) -> Option<Clicked> {
        let n = self.night.as_ref()?;
        let away = night::noon_before(start) - n.noon;
        let (start, end) = (start - away, end - away);
        let x_at = |t: i64| line.left() + (t - start) as f32 / (end - start) as f32 * line.width();
        let t_at = |x: f32| {
            start + (((x - line.left()) / line.width()) as f64 * (end - start) as f64) as i64
        };
        let all = ui.painter().clone();
        all.rect_filled(line, 3.0, Color32::from_gray(36));
        if self.blocks.is_empty() {
            let font = FontId::proportional(12.0);
            all.text(line.center(), Align2::CENTER_CENTER, empty, font, DIM);
        }
        let mut drag_to = None;
        let (mut remove, mut select) = (None, None);
        for (i, b) in self.blocks.iter().enumerate() {
            // A plan from a longer night can reach past this one's edges.
            let rect =
                Rect::from_x_y_ranges(x_at(b.start) + 1.0..=x_at(b.end) - 1.0, line.y_range())
                    .intersect(line);
            if !rect.is_positive() {
                continue;
            }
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
            if r.clicked() {
                select = Some(Clicked {
                    target: b.target,
                    start: b.start + away,
                    twice: r.double_clicked(),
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
            let past = away == 0 && b.end <= now;
            let fill = COLORS[t.color].gamma_multiply(if past { 0.4 } else { 1.0 });
            all.rect_filled(rect, 3.0, fill);
            // With the duration if there is room for it.
            let (name, ink) = (short(&t.name), Color32::from_gray(16));
            let layout = |text| all.layout_no_wrap(text, FontId::proportional(13.0), ink);
            let mut text = layout(format!("{name}, {}", duration(b.end - b.start)));
            let mut margin = 8.0;
            if text.size().x > rect.width() - 2.0 * margin {
                text = layout(name.to_owned());
                margin = ((rect.width() - text.size().x) / 2.0).clamp(2.0, 8.0);
            }
            // The rest of the name below, as much of it as there is room for.
            let rest = t.name[name.len()..].trim_start_matches([' ', '-']);
            let room = rect.width() - 16.0;
            let full = (!rest.is_empty() && room >= 30.0).then(|| {
                let font = FontId::proportional(11.0);
                let mut job = egui::text::LayoutJob::simple_singleline(rest.to_owned(), font, ink);
                job.wrap = egui::text::TextWrapping::truncate_at_width(room);
                all.layout_job(job)
            });
            let height = text.size().y + full.as_ref().map_or(0.0, |f| f.size().y);
            let at = rect.left_center() + vec2(margin, -height / 2.0);
            let inside = rect.shrink2(vec2(1.0, 0.0)).intersect(ui.clip_rect());
            let inside = all.with_clip_rect(inside);
            if let Some(full) = full {
                inside.galley(pos2(rect.left() + 8.0, at.y + text.size().y), full, ink);
            }
            inside.galley(at, text, ink);
            // All of it, as a narrow bar cuts it off.
            let r = r.tip(format!("{}\n{}", t.name, when(b)));
            r.context_menu(|ui| {
                if ui.button("Take out of the plan").clicked() {
                    ui.close_menu();
                    remove = Some(i);
                }
            });
        }

        // Changes last, now that nothing is being drawn from the plan.
        match (&self.dragging, drag_to) {
            (Some(d), Some(t)) => {
                let t = if d.grip == Grip::Whole { t - d.offset } else { t };
                night::drag(&mut self.blocks, d.block, d.grip, d.shared, t, n);
            }
            _ => self.dragging = None,
        }
        if let Some(i) = remove {
            self.blocks.remove(i);
        }
        select
    }

    fn table(&mut self, ui: &mut egui::Ui, app: &Context) {
        if self.blocks.is_empty() {
            return;
        }
        let mut remove = None;
        egui::Frame::none().fill(style::SIDE_BG).rounding(4.0).inner_margin(10.0).show(ui, |ui| {
            // Closer together in a small window, for the cross to stay in sight.
            let width = ui.available_width();
            let (column, gap) =
                if width < 760.0 { (72.0, 6.0) } else { (width / 6.5 - 12.0, 12.0) };
            let grid = egui::Grid::new("plan").num_columns(7).min_col_width(column);
            grid.spacing(vec2(gap, 10.0)).show(ui, |ui| {
                for title in
                    ["Target", "Time", "Altitude", "Moon distance", "Exposure", "Filter", ""]
                {
                    ui.label(RichText::new(title).color(DIM));
                }
                ui.end_row();
                for (i, b) in self.blocks.iter().enumerate() {
                    let (t, track) = (&mut self.targets[b.target], &self.tracks[b.target]);
                    ui.vertical(|ui| {
                        ui.set_max_width(column);
                        let name = RichText::new(&t.name).color(COLORS[t.color]).strong();
                        ui.add(egui::Label::new(name).wrap());
                    });
                    ui.label(when(b)).tip("In brackets: the integration time, if nothing is lost");
                    let (lo, text) = altitudes(track, b);
                    ui.label(match lo < self.min_altitude {
                        true => {
                            let low = if width < 760.0 { ", low" } else { ", too low" };
                            RichText::new(text + low).color(AMBER)
                        }
                        false => RichText::new(text),
                    });
                    let (moon, close) = moon_text(track.moon_distance(b));
                    let moon = RichText::new(moon);
                    ui.label(if close { moon.color(AMBER) } else { moon });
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
                            .tip("Default is the exposure set in Live View")
                            .disabled_tip("Needs firmware 9 or later");
                    });
                    style::filter_list(ui, ("filter", i), &mut t.lp_filter);
                    if ui.button("✖").tip("Take out of the plan").clicked() {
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

    /// Opens the dialog with the QR code. As tall as the button that starts the plan.
    fn qr_button(&mut self, ui: &mut egui::Ui) {
        let ready = !self.blocks.is_empty() && self.night.is_some();
        ui.add_enabled_ui(ready, |ui| {
            let (_, r) = ui.allocate_exact_size(vec2(36.0, 36.0), Sense::click());
            let r = style::draw_icon(ui, r, Icon::QrCode).disabled_tip("Schedule a target first");
            if r.clicked() {
                let now = self.to_share();
                let same = self.shared.as_ref().filter(|(plan, _)| *plan == now);
                self.sharing = Some(match same {
                    Some((_, code)) => Sharing::Done(code.clone()),
                    None => Sharing::Asking(None),
                });
            }
        });
    }

    /// The name of the plan that is open.
    pub fn plan_name(&self) -> &str {
        &self.plans[self.current].name
    }

    fn script_row(&mut self, ui: &mut egui::Ui, there: &[String]) {
        ui.horizontal(|ui| {
            ui.label("When the plan completes, run");
            let gone = self.scripts.iter().any(|s| !there.contains(&s.script));
            let name = RichText::new(scripts::names(&self.scripts));
            let name = if gone { name.color(AMBER) } else { name };
            let room = ui.available_width() - if gone { 210.0 } else { 0.0 };
            let button = egui::Button::new(name).truncate();
            let r = ui.scope(|ui| {
                ui.set_max_width(room.min(420.0));
                ui.add(button)
            });
            let r = r.inner.tip(
                "Choose which scripts run on this computer, and their parameters. They run once \
                 the plan has completed, but not if it is stopped. Scopsy has to be open and \
                 connected then. The plan leaves the arm open, so choose a script that parks the \
                 telescope. What they print is in the log. A change also counts for this plan \
                 while it is running. Write scripts under ☰ / Scripts",
            );
            if r.clicked() {
                self.choosing = Some(self.scripts.clone());
            }
            if gone {
                let text = RichText::new("A script is no longer there").size(12.0);
                ui.label(text.color(AMBER));
            }
        });
    }

    fn footer(&mut self, ui: &mut egui::Ui, app: &Context) -> Option<Action> {
        let mut action = None;
        ui.add_space(8.0);
        self.script_row(ui, app.scripts);
        ui.add_space(4.0);
        let size = vec2(ui.available_width(), 36.0);
        let row = egui::Layout::left_to_right(egui::Align::Center);
        ui.allocate_ui_with_layout(size, row, |ui| {
            ui.add_enabled_ui(app.plan_options, |ui| {
                let why = "Needs a connected telescope with firmware 9 or later";
                ui.checkbox(&mut self.refocus, "Refocus on each target")
                    .disabled_tip(why);
            });
            ui.checkbox(&mut self.save_frames, "Save each frame").tip(
                "Saves every exposure that is stacked as a file of its own, not only the stack. \
                 They need space on the telescope. A continuous capture saves every exposure \
                 anyway. The telescope keeps this setting and shares it with the phone app.",
            );
            // Closer together in a small window.
            let small = size.x < 760.0;
            ui.add_space(if small { 0.0 } else { 12.0 });
            ui.label("Minimum altitude");
            ui.add(egui::DragValue::new(&mut self.min_altitude).range(0.0..=80.0).suffix("°"))
                .tip("Targets lower than this are marked");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if app.running {
                    self.qr_button(ui);
                    let text = match small {
                        true => "Plan running",
                        false => "The telescope is running a plan.\nOnly the scripts can still change.",
                    };
                    ui.label(RichText::new(text).size(12.0).color(style::GREEN)).tip(
                        "It got its own copy at the start, with its times. To \
                         change it, stop it and start the plan again.",
                    );
                    return;
                }
                let blocked = match self.blocks.is_empty() {
                    true => Some("Schedule a target first"),
                    false if self.night.is_none() => Some("Enter your observing site first"),
                    false => app.blocked,
                };
                let button = primary("Start this plan").min_size(vec2(if small { 96.0 } else { 140.0 }, 36.0));
                let r = ui.add_enabled(blocked.is_none(), button);
                if r.disabled_tip(blocked.unwrap_or_default()).clicked() {
                    action = Some(self.start(app.now, app.plan_options));
                }
                self.qr_button(ui);
                // The table has it too, if there is no room for it here.
                if let Some(s) = app.exposure_s.filter(|_| ui.available_width() > 95.0) {
                    let text = RichText::new(format!("{s} s exposures")).color(DIM);
                    ui.add(egui::Label::new(text).truncate()).tip(
                        "Set this under Capture in Live View. An exposure chosen in the table is used \
                         instead, but the telescope uses one for the whole plan.",
                    );
                }
            });
        });
        action
    }
}

/// The time of a block, and in brackets how long it is.
fn when(b: &Block) -> String {
    format!("{} to {} ({})", clock(b.start), clock(b.end), hours_minutes(b.end - b.start))
}

pub fn hours_minutes(seconds: i64) -> String {
    format!("{}h {:02}m", seconds / 3600, seconds % 3600 / 60)
}

/// The lowest altitude during a block, and a text with the lowest and the highest.
fn altitudes(track: &Track, b: &Block) -> (f64, String) {
    let ((lo, lo_az), (hi, hi_az)) = track.extremes(b);
    (lo, format!("{lo:.0}° {} to {hi:.0}° {}", compass(lo_az), compass(hi_az)))
}

/// The distance from the Moon, and whether it is worth a warning.
fn moon_text(degrees: f64) -> (String, bool) {
    match degrees {
        m if m < MOON_VERY_CLOSE_DEG => (format!("{m:.0}°, very close"), true),
        m if m < MOON_CLOSE_DEG => (format!("{m:.0}°, close"), true),
        m => (format!("{m:.0}°"), false),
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
        catalog: Catalog,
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
                catalog: crate::catalog::tests::catalog(),
            };
            b.tonight.telescope_at(53.5, 246.5);
            b.tonight.add("M 31".into(), 0.7123, 41.269, false);
            b.tonight.add("M 81".into(), 9.926, 69.07, false);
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
                catalog: &self.catalog,
                scripts: &[],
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

        fn click(&mut self, text: &str) {
            let at = self.find(text);
            self.drag(at, at);
        }

        /// Right-click a text and choose from the menu.
        fn menu(&mut self, text: &str, item: &str) {
            let pos = self.find(text);
            let button = |pressed| Event::PointerButton {
                pos,
                button: PointerButton::Secondary,
                pressed,
                modifiers: Default::default(),
            };
            self.frame(vec![Event::PointerMoved(pos)]);
            self.frame(vec![button(true)]);
            self.frame(vec![button(false)]);
            self.click(item);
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
        assert_eq!((plan.refocus, plan.park_at_end), (Some(true), Some(false)));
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
        assert_eq!(Tonight::load(&b.tonight.settings(), None).targets, b.tonight.targets);

        let extra = |action| match action {
            Action::Start(plan, _) => {
                plan.targets.into_iter().map(|t| Value::Object(t.extra)).collect::<Vec<_>>()
            }
            other => panic!("{other:?}"),
        };
        let camera = json!({"camera_mode": "tele", "camera": {"exp_ms": {"stack_l": 30_000}}});
        assert_eq!(extra(b.tonight.start(b.now, true)), [camera, json!({"camera_mode": "tele"})]);
        assert_eq!(extra(b.tonight.start(b.now, false)), [json!({}), json!({})]);

        let cross = b.find("✖"); // the first row
        b.drag(cross, cross);
        assert_eq!(b.tonight.blocks.iter().map(|b| b.target).collect::<Vec<_>>(), [1]);
    }

    #[test]
    fn nothing_is_wider_than_the_target_panel() {
        let mut b = Bench::new();
        for name in ["", "M 4"] {
            b.tonight.name = name.into();
            b.frame(vec![]);
            b.frame(vec![]);
            let panel = egui::containers::panel::PanelState::load(&b.ctx, "targets".into());
            assert_eq!(panel.unwrap().rect.width(), 270.0, "{name:?}");
        }
    }

    #[test]
    fn the_footer_fits_the_smallest_window() {
        let mut b = Bench::new();
        let app = Context {
            now: b.now,
            blocked: None,
            running: false,
            plan_options: true,
            old_firmware: false,
            exposure_s: Some(20),
            catalog: &b.catalog,
            scripts: &[],
        };
        let size = Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 600.0));
        let input = || RawInput { screen_rect: Some(size), ..Default::default() };
        let mut frame = || b.ctx.clone().run(input(), |ctx| drop(b.tonight.show(ctx, &app, true)));
        frame();
        let shapes = frame().shapes;
        let place = |text: &str| {
            let found = shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == text => Some(t.visual_bounding_rect()),
                _ => None,
            });
            found.unwrap_or_else(|| panic!("{text}"))
        };
        let (altitude, start) = (place("20°"), place("Start this plan"));
        let buttons: Vec<_> = shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Rect(r) if r.rect.height() == 36.0 => Some(r.rect),
                _ => None,
            })
            .collect();
        let qr = buttons.iter().find(|r| r.width() == 36.0).expect("the QR code");
        assert!(altitude.max.x + 6.0 < qr.min.x, "{altitude:?} {qr:?}");
        assert!(qr.max.x + 6.0 < start.min.x && start.max.x < 984.0, "{qr:?} {start:?}");
        assert!(buttons.iter().any(|r| r.width() > 90.0 && r.y_range() == qr.y_range()));

        let app = Context { running: true, ..app };
        let mut frame = || b.ctx.clone().run(input(), |ctx| drop(b.tonight.show(ctx, &app, true)));
        frame();
        let shapes = frame().shapes;
        let running = shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == "Plan running" => Some(t),
            _ => None,
        });
        let running = running.expect("that it runs");
        assert_eq!(running.galley.rows.len(), 1);
        assert!(altitude.max.x + 6.0 < running.visual_bounding_rect().min.x);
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
        let save = b.find("Save each frame");
        b.drag(save, save);
        let mut again = Tonight::load(&b.tonight.settings(), None);
        assert_eq!(again.notes, "Dew after 2.\n\"Trees\" east");
        assert!(!again.save_frames);
        again.refresh(b.now + 86_400); // the next night
        assert_eq!(again.notes, b.tonight.notes);
    }

    #[test]
    fn a_plan_is_deleted_with_its_file_after_asking() {
        let temp = store::tests::Temp::new("delete-plan");
        let mut b = Bench::new();
        b.tonight.folder = Some(temp.0.clone());
        // Left of New Plan.
        let bin = b.find("New Plan") - vec2(40.0 + 8.0 + 14.0, 0.0);
        b.drag(bin, bin);
        assert!(b.tonight.deleting.is_none(), "there is none yet");

        b.tonight.notes = "first".into();
        b.tonight.new_plan("Second".into());
        b.tonight.notes = "second".into();
        b.tonight.write_plans().unwrap();
        let file = |name: &str| store::plan_path(&store::plans_folder(&temp.0), name);
        assert!(file(UNTITLED).exists() && file("Second").exists());

        b.drag(bin, bin);
        b.find("Delete Second?");
        b.click("Cancel");
        assert!(b.tonight.plans.len() == 2 && file("Second").exists());
        b.drag(bin, bin);
        b.click("Delete");
        assert!(!file("Second").exists() && file(UNTITLED).exists());
        assert_eq!((b.tonight.plans.len(), b.tonight.notes.as_str()), (1, "first"));

        // The last one leaves an empty one, and its file does not come back.
        b.drag(bin, bin);
        b.click("Delete");
        b.tonight.write_plans().unwrap();
        assert!(!file(UNTITLED).exists() && b.tonight.notes.is_empty());
        assert_eq!(b.tonight.plans.len(), 1);
        assert_eq!(b.tonight.targets.len(), 2);
        let again = Tonight::load(&b.tonight.settings(), Some(temp.0.clone()));
        assert!(again.plans.len() == 1 && again.notes.is_empty());
    }

    #[test]
    fn plans_are_named_kept_and_reopened() {
        let mut b = Bench::new();
        let row = b.find("M 31");
        b.drag(row, b.line(0.4));
        b.tonight.targets[0].exposure_s = Some(10);
        b.tonight.notes = "first".into();
        let first = b.tonight.blocks.clone();

        // The suggested name is selected, so typing replaces it.
        let button = b.find("New Plan");
        b.drag(button, button);
        b.frame(vec![Event::Text("Galaxies".into())]);
        let create = b.find("Create");
        b.drag(create, create);
        let t = &b.tonight;
        assert_eq!(t.plans[t.current].name, "Galaxies");
        assert!(t.blocks.is_empty() && t.notes.is_empty() && t.naming.is_none());
        assert_eq!((t.targets.len(), t.targets[0].exposure_s), (2, None));

        // A name can be used only once.
        b.drag(button, button);
        b.frame(vec![Event::Text("galaxies".into())]);
        let create = b.find("Create");
        b.drag(create, create);
        assert!(b.tonight.naming.is_some() && b.tonight.plans.len() == 2);
        let cancel = b.find("Cancel");
        b.drag(cancel, cancel);
        assert!(b.tonight.naming.is_none());

        // Back to the first one, although its target has left the list.
        let row = b.find("M 81");
        b.drag(row, b.line(0.5));
        b.tonight.remove(0);
        let combo = b.find("Galaxies");
        b.drag(combo, combo);
        let item = b.find(UNTITLED);
        b.drag(item, item);
        let t = &b.tonight;
        assert_eq!((t.notes.as_str(), t.blocks.len()), ("first", 1));
        let m31 = &t.targets[t.blocks[0].target];
        assert_eq!((m31.name.as_str(), m31.exposure_s), ("M 31", Some(10)));
        assert_eq!((t.blocks[0].start, t.blocks[0].end), (first[0].start, first[0].end));

        // Both survive a restart.
        let mut again = Tonight::load(&t.settings(), None);
        again.refresh(b.now);
        assert_eq!((again.current, &again.blocks), (0, &t.blocks));
        again.select_plan(1);
        assert_eq!(again.targets[again.blocks[0].target].name, "M 81");
    }

    #[test]
    fn phones_get_every_plan_and_can_start_any() {
        let mut b = Bench::new();
        let now = b.now;
        assert_eq!(b.tonight.for_phones(now, None, false), json!([]), "not the empty one");
        let row = b.find("M 31");
        b.drag(row, b.line(0.4));
        b.tonight.targets[0].exposure_s = Some(10);
        b.tonight.save_frames = false;
        let step = |name: &str| Step { script: name.into(), parameters: "-Secret 1".into() };
        b.tonight.scripts = vec![step("end.ps1"), step("off.bat")];
        b.tonight.notes = "first ".into();
        b.tonight.new_plan("Galaxies".into());
        let before = (b.tonight.snapshot(), b.tonight.settings(), b.tonight.targets.clone());

        let plans = b.tonight.for_phones(now, Some(20), false);
        assert_eq!((&plans[0]["name"], &plans[1]["name"]), (&json!("Galaxies"), &json!(UNTITLED)));
        assert_eq!(plans[0]["problem"], "There are no targets in this plan");
        assert!(plans[0]["hours"].is_null() && plans[1]["problem"].is_null());
        assert_eq!(
            (&plans[1]["notes"], &plans[1]["save_frames"]),
            (&json!("first"), &json!(false))
        );
        let target = &plans[1]["targets"][0];
        assert_eq!((&target["name"], &target["exposure"]), (&json!("M 31"), &json!("10 s")));
        let hours = plans[1]["hours"].as_str().unwrap();
        assert!(target["time"].as_str().unwrap().starts_with(hours), "{target}");
        assert!(target["altitude"][0].as_str().unwrap().contains("° "), "{target}");
        assert!(target["moon"][0].as_str().unwrap().contains('°'), "{target}");
        let plans = b.tonight.for_phones(now, Some(20), true);
        assert_eq!(plans[1]["targets"][0]["exposure"], "Default (20 s)");

        let ready = b.tonight.ready_plan(UNTITLED, now, true).ok().unwrap();
        assert_eq!((ready.plan.plan_name.as_str(), ready.save_frames), (UNTITLED, false));
        assert_eq!(
            (ready.scripts, &plans[1]["script"]),
            (vec![step("end.ps1"), step("off.bat")], &json!("end.ps1, off.bat"))
        );
        assert_eq!(ready.plan.targets[0].exposure(), Some(10));
        assert!(ready.sun > 30.0);
        for name in ["Galaxies", "galaxies"] {
            assert!(b.tonight.ready_plan(name, now, true).is_err(), "{name}");
        }
        let late = b.tonight.ready_plan(UNTITLED, now + 14 * 3600, true).err();
        assert!(late.is_some(), "every time has passed");
        b.tonight.refresh(now);
        let after = (b.tonight.snapshot(), b.tonight.settings(), b.tonight.targets.clone());
        assert_eq!(before, after, "the one in the window is as it was");

        b.tonight.lat.clear();
        let plans = b.tonight.for_phones(now, None, false);
        assert_eq!(plans[1]["problem"], "Enter your observing site in Scopsy first");
        assert!(plans[1]["targets"][0]["altitude"].is_null());
    }

    #[test]
    fn older_settings_become_a_plan() {
        let old = r#"{"noon": 1000000, "notes": "old", "park": false,
            "targets": [{"name": "M 31", "ra": 0.7, "dec": 41.0, "exposure_s": 30}],
            "blocks": [[0, 1019800, 1030000]]}"#;
        let t = Tonight::load(&serde_json::from_str(old).unwrap(), None);
        assert_eq!(t.blocks, [Block { target: 0, start: 1_019_800, end: 1_030_000 }]);
        assert_eq!((t.notes.as_str(), t.targets[0].exposure_s), ("old", Some(30)));
        let mut again = Tonight::load(&t.settings(), None);
        again.refresh(1_000_000);
        let hours = |t: &Tonight| t.blocks[0].start - t.noon;
        assert_eq!(hours(&again), hours(&t));
        assert_eq!(t.plans[0].name, UNTITLED);
    }

    #[test]
    fn each_plan_has_a_file() {
        let temp = store::tests::Temp::new("plans");
        let folder = Some(temp.0.clone());
        let mut b = Bench::new();
        b.tonight.folder = folder.clone();
        b.tonight.write_plans().unwrap();
        assert_eq!(std::fs::read_dir(&temp.0).unwrap().count(), 0, "nothing to save yet");

        b.tonight.new_plan("Winter: 1/2".into());
        let row = b.find("M 31");
        b.drag(row, b.line(0.4));
        b.tonight.notes = "cold".into();
        b.tonight.write_plans().unwrap();
        let path = temp.0.join("plans/Winter_ 1_2.json");
        let file: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!((&file["name"], &file["notes"]), (&json!("Winter: 1/2"), &json!("cold")));
        let block = b.tonight.blocks[0];
        assert_eq!(file["blocks"][0]["start"], json!(clock(block.start)));
        assert_eq!(file["blocks"][0]["end"], json!(clock(block.end)));
        assert!(b.tonight.name_taken("winter_ 1_2"), "would be the same file");

        b.tonight.new_plan("Second".into());
        b.tonight.select_plan(0);
        let settings = b.tonight.settings();
        assert!(settings.get("plans").is_none(), "{settings}");
        let mut again = Tonight::load(&settings, folder.clone());
        again.refresh(b.now);
        assert_eq!((&again.blocks, again.notes.as_str()), (&b.tonight.blocks, "cold"));
        assert_eq!(again.plans.iter().map(|p| &p.name).collect::<Vec<_>>().len(), 2);

        // A plan that cannot be written stays in the settings.
        let blocker = temp.0.join("blocker");
        std::fs::write(&blocker, "").unwrap();
        again.folder = Some(blocker);
        again.notes = "changed".into();
        assert!(again.write_plans().is_err());
        assert_eq!(Tonight::load(&again.settings(), folder).notes, "changed");
    }

    #[test]
    fn targets_have_a_file() {
        let temp = store::tests::Temp::new("targets");
        let folder = Some(temp.0.clone());
        let path = temp.0.join("My Targets.json");
        let read =
            || -> Value { serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap() };
        let mut t = Tonight::load(&Value::Null, folder.clone());
        t.write_files().unwrap();
        assert!(!path.exists(), "nothing to save yet");
        assert!(t.name_taken("my targets"), "a plan would overwrite the list");

        // From the settings of an earlier version.
        let old = json!({"targets": [{"name": "M 31", "ra": 0.7, "dec": 41.0, "color": 2}]});
        let mut t = Tonight::load(&old, folder.clone());
        t.write_files().unwrap();
        assert_eq!(
            read(),
            json!([{"name": "M 31", "ra": 0.7, "dec": 41.0, "notes": "",
                    "color": 2}])
        );
        assert!(t.settings().get("targets").is_none());
        t.add("M 81".into(), 9.926, 69.07, false);
        assert_eq!(read().as_array().unwrap().len(), 2, "saved at once");

        // The file had another name at first.
        let first = temp.0.join("My Targets.txt");
        std::fs::rename(&path, &first).unwrap();
        let t = Tonight::load(&t.settings(), folder.clone());
        assert!(path.exists() && !first.exists() && t.targets.len() == 2);
        assert_eq!(t.plans.len(), 1, "it is not a plan");

        // Edited by hand: a new property, a bare target and an unfinished one.
        let mut edited = read();
        edited[0]["magnitude"] = json!(3.4);
        edited[0]["designation"] = json!(""); // from an earlier version
        edited.as_array_mut().unwrap().push(json!({"name": "M 42", "ra": 5.588, "dec": -5.39}));
        edited.as_array_mut().unwrap().push(json!({"name": "later"}));
        std::fs::write(&path, edited.to_string()).unwrap();
        let mut t = Tonight::load(&t.settings(), folder.clone());
        assert_eq!(t.targets.iter().map(|t| &t.name).collect::<Vec<_>>(), ["M 31", "M 81", "M 42"]);
        t.remove(1);
        let now = read();
        assert_eq!((&now[0]["magnitude"], &now[1]["name"]), (&json!(3.4), &json!("M 42")));
        assert_eq!(now[2], json!({"name": "later"}));
        assert!(now[0].get("designation").is_none());

        // A typing mistake must not cost the user the file or new targets.
        std::fs::write(&path, "[{\"name\": ").unwrap();
        let mut t = Tonight::load(&t.settings(), folder.clone());
        t.add("M 13".into(), 16.695, 36.46, false);
        assert!(t.write_files().is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "[{\"name\": ");
        std::fs::write(&path, now.to_string()).unwrap();
        let mut t = Tonight::load(&t.settings(), folder);
        t.write_files().unwrap();
        assert_eq!((t.targets.len(), read().as_array().unwrap().len()), (3, 4));
    }

    #[test]
    fn targets_are_found_by_designation_or_name() {
        let mut b = Bench::new();
        b.tonight.name = "rosette".into();
        b.click("Add");
        assert_eq!(b.tonight.targets.len(), 2, "there is more than one");
        let (clear, add) = (b.find("✖"), b.find("Add"));
        assert!(
            (35.0..50.0).contains(&(add.x - clear.x)),
            "at the end of the field: {clear} {add}"
        );
        b.click("✖");
        assert!(b.tonight.name.is_empty());
        b.tonight.name = "Crab Nebula".into();
        b.click("Add");
        b.tonight.name = "bode".into();
        b.click("M 81Bode's Galaxy");
        let names: Vec<_> = b.tonight.targets.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["M 31", "M 81", "M 1 Crab Nebula"], "M 81 was there already");
        b.tonight.name = "M 1".into();
        b.click("Add");
        assert_eq!((b.tonight.targets.len(), b.tonight.selected), (3, Some(2)));
        b.tonight.name = "NGC 70".into(); // has no name
        b.click("Add");
        assert_eq!(b.tonight.targets.pop().unwrap().name, "NGC 70");
        b.tonight.selected = Some(1);
        assert_eq!((b.tonight.selected, b.tonight.name.as_str()), (Some(1), ""));
        // Its best filter is where every plan starts.
        assert!(b.tonight.targets[2].lp_filter && !b.tonight.targets[1].lp_filter);
        b.tonight.new_plan("Second".into());
        assert!(b.tonight.targets[2].lp_filter && !b.tonight.targets[1].lp_filter);
    }

    #[test]
    fn the_designation_is_taken_from_the_name() {
        for (name, designation) in [
            ("M 31 Andromeda Galaxy", "M 31"),
            ("M 31 - Andromeda Galaxy", "M 31"),
            ("M31 Andromeda", "M31"),
            ("Sh2-155 Cave Nebula", "Sh2-155"),
            ("NGC 70", "NGC 70"),
            ("Comet C/2023 A3", "Comet C/2023 A3"),
            ("The Moon", "The Moon"),
            ("Pleiades", "Pleiades"),
        ] {
            assert_eq!(short(name), designation);
        }
        for name in ["M 31", "m 31 Andromeda Galaxy", "M 31 - Andromeda Galaxy"] {
            assert!(has_designation(name, "M 31") && !has_designation(name, "M 3"), "{name}");
        }
    }

    #[test]
    fn a_block_shows_the_rest_of_the_name_below_the_designation() {
        let mut b = Bench::new();
        let row = b.find("M 31");
        b.drag(row, b.line(0.3));
        b.tonight.targets[0].name = "M 31 Andromeda Galaxy".into();
        let block = b.tonight.blocks[0];
        let line = b.tonight.drop_area;
        let mut lines = |length: i64| {
            b.tonight.blocks[0].end = block.start + length;
            let found = b.frame(vec![]).1.shapes.into_iter().filter_map(|s| match s.shape {
                egui::Shape::Text(t) if t.pos.y > line.bottom() - 34.0 => {
                    let inside = t.visual_bounding_rect();
                    (inside.bottom() <= line.bottom() && inside.left() > line.left())
                        .then(|| t.galley.rows.iter().map(|r| r.text()).collect::<String>())
                }
                _ => None,
            });
            found.collect::<Vec<_>>()
        };
        let long = lines(3 * 3600);
        assert!(long.contains(&"Andromeda Galaxy".into()), "{long:?}");
        assert!(long.iter().any(|t| t.starts_with("M 31, ")), "{long:?}");
        let cut = lines(3600);
        assert!(cut.iter().any(|t| t.starts_with("And") && t.ends_with('…')), "{cut:?}");
        let narrow = lines(600);
        assert!(!narrow.iter().any(|t| t.contains("And") || t.contains('…')), "{narrow:?}");
    }

    #[test]
    fn a_bar_has_a_tooltip_with_the_integration_time() {
        let mut b = Bench::new();
        let row = b.find("M 31");
        b.drag(row, b.line(0.3));
        b.tonight.targets[0].name = "M 31 Andromeda Galaxy".into();
        // Too narrow for anything but the designation.
        b.tonight.blocks[0].end = b.tonight.blocks[0].start + 1200;
        let block = b.tonight.blocks[0];
        b.ctx.all_styles_mut(|s| s.interaction.tooltip_delay = 0.0);
        let text = format!(
            "M 31 Andromeda Galaxy\n{} to {} (0h 20m)",
            clock(block.start),
            clock(block.end)
        );
        let bar = b.line(b.x(block.start + 600));
        let mut shown = |at: Pos2| {
            b.frame(vec![Event::PointerMoved(at)]);
            (0..30).for_each(|_| drop(b.frame(vec![])));
            b.frame(vec![]).1.shapes.iter().any(|s| match &s.shape {
                egui::Shape::Text(t) => t.galley.text() == text,
                _ => false,
            })
        };
        assert!(shown(bar));
        assert!(!shown(bar + vec2(150.0, 0.0)), "not beside it");
    }

    #[test]
    fn the_table_shows_the_integration_time_and_fits() {
        let mut b = Bench::new();
        let row = b.find("M 31");
        b.drag(row, b.line(0.3));
        b.tonight.blocks[0].end = b.tonight.blocks[0].start + 9900;
        let block = b.tonight.blocks[0];
        let (start, end) = (clock(block.start), clock(block.end));
        b.find(&format!("{start} to {end} (2h 45m)"));
        b.tonight.blocks[0].end -= 2700;
        b.find(&format!("{start} to {} (2h 00m)", clock(block.end - 2700)));
        b.tonight.blocks[0].end += 2700;
        // Calculated apart from this: azimuth 286° and 252°.
        b.find("42° W to 66° W");
        b.tonight.min_altitude = 60.0;

        // In the smallest window too.
        let app = Context {
            now: b.now,
            blocked: None,
            running: false,
            plan_options: true,
            old_firmware: false,
            exposure_s: Some(20),
            catalog: &b.catalog,
            scripts: &[],
        };
        let size = Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 600.0));
        let input = || RawInput { screen_rect: Some(size), ..Default::default() };
        let mut frame = || b.ctx.clone().run(input(), |ctx| drop(b.tonight.show(ctx, &app, true)));
        frame();
        frame();
        let shapes = frame().shapes;
        let place = |text: &str| {
            let found = shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text().contains(text) => {
                    Some(t.visual_bounding_rect())
                }
                _ => None,
            });
            found.unwrap_or_else(|| panic!("{text}"))
        };
        place(" W, low");
        // Two letters more for each direction, as in NW, would fit too.
        assert!(place("✖").max.x + 20.0 < 980.0, "{:?}", place("✖"));
        let (title, label) = (place(" night, "), place("Select Plan:"));
        assert!(title.max.x + 4.0 < label.min.x, "{title:?} {label:?}");
    }

    #[test]
    fn the_qr_code_is_made_only_after_asking() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static UPLOADS: AtomicUsize = AtomicUsize::new(0);
        let mut b = Bench::new();
        b.tonight.upload = |request| {
            assert_eq!(request["metadata"]["targetCount"], 1);
            match UPLOADS.fetch_add(1, Ordering::SeqCst) {
                0 => Err("no internet".into()),
                _ => Ok("https://app.zwoastro.com/Seestar/plan?id=sh0xivw4".into()),
            }
        };
        let row = b.find("M 31");
        b.drag(row, b.line(0.3));
        // Left of the button that starts the plan.
        let start = b.find("Start this plan");
        let button = pos2(start.x - 70.0 - 8.0 - 18.0, start.y);
        b.drag(button, button);
        b.find("QR code for the Seestar app");
        assert_eq!(UPLOADS.load(Ordering::SeqCst), 0);

        let wait = |b: &mut Bench| {
            for _ in 0..200 {
                b.frame(vec![]);
                if !matches!(b.tonight.sharing, Some(Sharing::Uploading(_))) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            panic!("no answer");
        };
        b.click("Create QR code");
        wait(&mut b);
        b.find("No QR code: no internet");
        b.click("Create QR code");
        wait(&mut b);
        b.find("Scan this with the Seestar app to import the plan.");
        b.click("Close");
        assert!(b.tonight.sharing.is_none());

        // The same plan has its code already, a changed one has not.
        b.drag(button, button);
        b.find("Scan this with the Seestar app to import the plan.");
        b.click("Close");
        b.tonight.blocks[0].end += 600;
        b.drag(button, button);
        b.find("Create QR code");
        b.click("Cancel");
        assert_eq!(UPLOADS.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_target_can_be_edited() {
        let temp = store::tests::Temp::new("edit");
        let mut b = Bench::new();
        b.tonight.folder = Some(temp.0.clone());
        b.tonight.targets[0].other.insert("magnitude".into(), json!(3.4));
        let (ra, dec) = (b.tonight.targets[0].ra, b.tonight.targets[0].dec);
        let row = b.find("M 31");
        b.drag(row, b.line(0.4));
        b.tonight.new_plan("Second".into()); // the first one uses M 31 too

        b.menu("M 31", "Edit...");
        let e = b.tonight.editing.as_mut().unwrap();
        e.notes = "Needs a mosaic\nsecond line".into();
        e.name = "Andromeda".into();
        b.click("Save");
        let t = b.tonight.targets[0].clone();
        assert!(b.tonight.editing.is_none());
        assert_eq!((t.name.as_str(), t.notes.lines().count()), ("Andromeda", 2));
        assert_eq!((t.ra, t.dec), (ra, dec), "not rounded to what is shown");

        // The other plan follows, and nothing is lost in the file.
        b.tonight.select_plan(0);
        assert_eq!((b.tonight.targets.len(), b.tonight.blocks[0].target), (2, 0));
        let again = Tonight::load(&b.tonight.settings(), Some(temp.0.clone()));
        assert_eq!(again.targets, b.tonight.targets);
        assert_eq!(again.targets[0].other["magnitude"], json!(3.4));

        // What cannot be used is not saved, and Cancel changes nothing.
        b.menu("M 81", "Edit...");
        for (name, ra) in [("andromeda", "1"), ("", "1"), ("M 81", "25")] {
            let e = b.tonight.editing.as_mut().unwrap();
            (e.name, e.ra) = (name.into(), ra.into());
            b.click("Save");
            assert!(b.tonight.editing.is_some(), "{name:?} {ra}");
        }
        let before = b.tonight.targets.clone();
        b.click("Cancel");
        assert!(b.tonight.editing.is_none() && b.tonight.targets == before);
    }

    #[test]
    fn removing_a_target_asks_first() {
        let mut b = Bench::new();
        let row = b.find("M 31");
        b.drag(row, b.line(0.4));
        b.menu("M 31", "Remove from the list...");
        b.find("Remove M 31 from My targets?");
        b.find("It is also taken out of the plan you have open.");
        assert_eq!(b.tonight.targets.len(), 2, "not yet");
        b.click("Cancel");
        assert!(b.tonight.removing.is_none());
        assert_eq!((b.tonight.targets.len(), b.tonight.blocks.len()), (2, 1));

        b.menu("M 31", "Remove from the list...");
        b.click("Remove");
        assert!(b.tonight.removing.is_none() && b.tonight.blocks.is_empty());
        assert_eq!(b.tonight.targets.iter().map(|t| &t.name).collect::<Vec<_>>(), ["M 81"]);
    }

    #[test]
    fn renaming_a_plan_renames_its_file() {
        let temp = store::tests::Temp::new("rename");
        let files = || {
            let names = std::fs::read_dir(temp.0.join("plans")).unwrap();
            let mut names: Vec<_> =
                names.map(|f| f.unwrap().file_name().into_string().unwrap()).collect();
            names.sort();
            names
        };
        let mut b = Bench::new();
        b.tonight.folder = Some(temp.0.clone());
        b.tonight.new_plan("Other".into());
        b.tonight.new_plan("First".into());
        b.tonight.notes = "cold".into();
        // Left of the bin.
        let pencil = b.find("New Plan") - vec2(62.0 + 36.0, 0.0);
        let rename = |b: &mut Bench, name: &str| {
            b.drag(pencil, pencil);
            assert!(b.tonight.naming.as_ref().is_some_and(|n| n.rename));
            b.frame(vec![Event::Text(name.into())]);
            let button = b.find("Rename");
            b.drag(button, button);
        };

        rename(&mut b, "Better");
        assert!(b.tonight.naming.is_none());
        assert_eq!(files(), ["Better.json", "Other.json"]);
        // Only upper and lower case differ: the same file, but not taken.
        rename(&mut b, "BETTER");
        assert_eq!(files(), ["BETTER.json", "Other.json"]);

        rename(&mut b, "other");
        assert!(b.tonight.naming.is_some(), "the name is taken");
        let cancel = b.find("Cancel");
        b.drag(cancel, cancel);
        assert_eq!(files(), ["BETTER.json", "Other.json"]);

        std::fs::remove_file(temp.0.join("plans/BETTER.json")).unwrap();
        rename(&mut b, "Again");
        assert_eq!(files(), ["Again.json", "Other.json"]);
        let again = Tonight::load(&b.tonight.settings(), Some(temp.0.clone()));
        assert_eq!(again.plans[again.current].name, "Again");
        assert_eq!((again.plans.len(), again.notes.as_str()), (2, "cold"));
    }

    #[test]
    fn times_of_day() {
        for (seconds, text) in
            [(0, "12:00"), (27_000, "19:30"), (43_200, "00:00"), (68_400, "07:00")]
        {
            assert_eq!(time_of_day(seconds), text);
            assert_eq!(after_noon(&json!(text)), Some(seconds));
        }
        assert_eq!(after_noon(&json!(27_000)), Some(27_000));
        assert_eq!(after_noon(&json!("25:00")), None);
    }

    #[test]
    fn only_planned_and_selected_targets_are_on_the_chart() {
        let mut b = Bench::new();
        let curves = |b: &mut Bench| {
            let shapes = b.frame(vec![]).1.shapes;
            let color = |s: &egui::epaint::PathStroke| match s.color {
                egui::epaint::ColorMode::Solid(c) => Some(c),
                _ => None,
            };
            let drawn = shapes.iter().filter_map(|s| match &s.shape {
                egui::Shape::Path(p) if p.points.len() > 50 => color(&p.stroke),
                _ => None,
            });
            drawn.collect::<Vec<_>>()
        };
        assert!(curves(&mut b).is_empty());
        let (planned, other) = (b.find("M 31"), b.find("M 81"));
        b.drag(planned, b.line(0.3));
        let color = COLORS[b.tonight.targets[0].color];
        assert_eq!(curves(&mut b), [color]);
        b.drag(other, other);
        assert_eq!(b.tonight.selected, Some(1));
        let selected = COLORS[b.tonight.targets[1].color];
        assert_eq!(curves(&mut b), [color.gamma_multiply(0.3), selected]);
        b.drag(other, other);
        assert_eq!(b.tonight.selected, None);
        assert_eq!(curves(&mut b), [color]);
        b.tonight.blocks.clear();
        assert!(curves(&mut b).is_empty());
    }

    #[test]
    fn clicking_a_block_selects_its_target_in_the_list() {
        let mut b = Bench::new();
        for i in 0..30 {
            b.tonight.add(format!("T {i}"), 1.0, 60.0, false);
        }
        b.tonight.selected = None;
        let row = b.find("M 31");
        b.drag(row, b.line(0.3));
        let night = b.tonight.night.as_ref().unwrap();
        night::place(
            &mut b.tonight.blocks,
            31,
            night.start + (night.end - night.start) * 7 / 10,
            night,
        );
        for (block, target) in [(0.35, 0), (0.73, 31), (0.73, 31), (0.35, 0)] {
            let before = b.tonight.blocks.clone();
            b.drag(b.line(block), b.line(block));
            assert_eq!(b.tonight.selected, Some(target), "also if it was already");
            assert_eq!(b.tonight.blocks, before);
            for _ in 0..60 {
                b.frame(vec![]); // scrolling takes a moment
            }
            let name = b.tonight.targets[target].name.clone();
            let shapes = b.frame(vec![]).1.shapes;
            let seen = shapes.iter().any(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == name && t.pos.x < 300.0 => {
                    s.clip_rect.contains_rect(t.visual_bounding_rect())
                }
                _ => false,
            });
            assert!(seen, "{name} is scrolled into view");
        }
    }

    #[test]
    fn the_selected_target_has_lines_where_it_starts_and_ends() {
        let mut b = Bench::new();
        for (name, at) in [("M 31", 0.3), ("M 81", 0.6)] {
            let row = b.find(name);
            b.drag(row, b.line(at));
        }
        for selected in [None, Some(0), Some(1)] {
            b.tonight.selected = selected;
            let shapes = b.frame(vec![]).1.shapes;
            let colors = [0, 1].map(|i| COLORS[b.tonight.targets[i].color]);
            let drawn = shapes.iter().filter_map(|s| match &s.shape {
                egui::Shape::LineSegment { points: [p, q], stroke } if p.x == q.x => {
                    let target = colors
                        .iter()
                        .position(|&c| stroke.color == egui::epaint::ColorMode::Solid(c));
                    target.map(|i| (i, p.x))
                }
                _ => None,
            });
            let drawn: Vec<_> = drawn.collect();
            let block = b.tonight.blocks.iter().find(|b| Some(b.target) == selected);
            let wanted = block.map(|k| [k.start, k.end].map(|t| (k.target, b.line(b.x(t)).x)));
            let wanted = wanted.into_iter().flatten().collect::<Vec<_>>();
            assert_eq!(drawn.len(), wanted.len(), "{selected:?}");
            for (d, w) in drawn.iter().zip(&wanted) {
                assert!(d.0 == w.0 && (d.1 - w.1).abs() < 1.0, "{d:?} {w:?}");
            }
        }
    }

    #[test]
    fn tells_when_an_object_is_planned() {
        let mut b = Bench::new();
        let found = b.catalog.search("M 31").unwrap().remove(0);
        let o = b.catalog.shown(&found).unwrap();
        let night = b.tonight.night.clone().unwrap();
        assert!(b.tonight.planned(&o, &night).is_empty(), "only in the list");
        let hour = |h: i64| night.noon + h * 3600;
        let block = |target, start, end| Block { target, start: hour(start), end: hour(end) };
        b.tonight.blocks = vec![block(0, 7, 9), block(1, 9, 10), block(0, 11, 12)];
        let times = vec![(hour(7), hour(9)), (hour(11), hour(12))];
        assert_eq!(b.tonight.planned(&o, &night), times, "not those of M 81");
        // By another of its names, at the place in the catalog.
        let target = &mut b.tonight.targets[0];
        (target.name, target.ra, target.dec) = ("Andromeda Galaxy".into(), o.ra, o.dec);
        assert_eq!(b.tonight.planned(&o, &night), times);
        // The same hours while the sky of another night is shown.
        let week = 7 * 86400;
        let later = Night::new(night.noon + week, night.site);
        let moved: Vec<_> = times.iter().map(|(a, b)| (a + week, b + week)).collect();
        assert_eq!(b.tonight.planned(&o, &later), moved);
    }

    #[test]
    fn dropping_elsewhere_does_nothing_and_clicking_selects() {
        let mut b = Bench::new();
        let row = b.find("M 81");
        b.drag(row, pos2(700.0, 700.0));
        assert!(b.tonight.blocks.is_empty());
        b.drag(row, row);
        assert_eq!(b.tonight.selected, Some(1));
    }

    #[test]
    fn survives_a_restart_and_moves_to_the_next_night() {
        let mut b = Bench::new();
        let row = b.find("M 81");
        b.drag(row, b.line(0.4));
        let mut again = Tonight::load(&b.tonight.settings(), None);
        again.refresh(b.now);
        assert_eq!((&again.targets, &again.blocks), (&b.tonight.targets, &b.tonight.blocks));
        again.refresh(b.now + 60);
        assert_eq!(again.blocks.len(), 1);
        again.refresh(b.now + 86_400);
        assert_eq!(again.blocks[0].start, b.tonight.blocks[0].start + 86_400);
        again.remove(0);
        assert_eq!(again.targets[0].name, "M 81");
        // Damaged settings are not fatal.
        let damaged = json!({"targets": 3, "blocks": [[9, 1, 2]]});
        assert!(Tonight::load(&damaged, None).targets.is_empty());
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
