//! The Observations tab, and the record of every stack that it shows. A stack is
//! recorded while the app is connected, each in a file of its own.

use std::path::{Path, PathBuf};
use std::{fs, io};

use eframe::egui::{self, pos2, vec2, Align2, Color32, FontId, Rect, RichText, Sense};
use seestar::stars::Measurement;
use seestar::Status;
use serde_json::{json, Value};

use crate::night;
use crate::store;
use crate::style::{self, primary, DIM, PANEL_TEXT};
use crate::tip::Tip;
use crate::tracking::{legend, Trend};

/// A restart of the app during a stack does not make it two, for this long.
const RESUME: i64 = 12 * 3600;
/// The frame count of the previous stack may linger at first. A stack that
/// starts over this soon has not started before.
const SETTLE: i64 = 15;

const ROW: f32 = 100.0;
/// For the button at the end of a row.
const BUTTON: f32 = 40.0;
/// Titles and widths of the columns. The trend gets what is left.
const COLUMNS: [(&str, f32); 6] = [
    ("Started", 130.0),
    ("Target", 160.0),
    ("Frames", 115.0),
    ("Integration", 85.0),
    ("Exposure", 75.0),
    ("Filter", 60.0),
];

#[derive(Debug, Clone, Default, PartialEq)]
struct Stack {
    /// Unix time, like all times here.
    started: i64,
    /// When it was last seen running.
    ended: i64,
    target: String,
    ra: Option<f64>,
    dec: Option<f64>,
    frames: i64,
    dropped: i64,
    /// The frames were only saved, not stacked.
    continuous: bool,
    exposure_ms: Option<f64>,
    /// Only kept in the file, not shown.
    gain: Option<f64>,
    filter: Option<String>,
    trend: Trend,
    /// Written by the user.
    note: String,
    /// Name of its file, without extension.
    file: String,
    /// Changed since it was written.
    dirty: bool,
}

/// What was clicked in a row.
enum Click {
    Subs,
    Remove,
    Note,
}

/// The note that is being written.
struct Editing {
    /// File of its stack.
    file: String,
    text: String,
    /// Has not got the keyboard yet.
    fresh: bool,
    state: Writing,
}

/// What became of the field of a note in this frame.
#[derive(PartialEq)]
enum Writing {
    /// Its row is not on the screen.
    Hidden,
    Active,
    Done,
    Cancelled,
}

#[derive(Default)]
pub struct Stacks {
    folder: Option<PathBuf>,
    /// The oldest first.
    list: Vec<Stack>,
    /// The last one is of this connection.
    current: bool,
    running: bool,
    /// File of the stack to delete, while asking whether to.
    removing: Option<String>,
    editing: Option<Editing>,
    /// A note has changed since the app asked.
    noted: bool,
}

impl Stacks {
    /// `home` is the app's folder. Without one, nothing is kept.
    pub fn load(home: Option<&Path>) -> Self {
        let folder = home.map(|h| h.join("Stacks"));
        let files = folder.as_deref().map(store::read_json).unwrap_or_default();
        let mut list: Vec<_> = files.iter().filter_map(|(f, v)| Stack::from_json(f, v)).collect();
        list.sort_by_key(|s| s.started);
        Stacks { folder, list, ..Default::default() }
    }

    /// Take note of the stack that is running. An interruption, such as for
    /// focusing, does not make it another one. Returns whether it is new.
    pub fn see(&mut self, now: i64, status: &Status, filter: Option<String>) -> bool {
        let target = status.target_name.clone().unwrap_or_default();
        let frames = status.stacked_frames.or(status.saved_frames);
        let continuous = status.stacked_frames.is_none() && status.saved_frames.is_some();
        let same = self.list.last().is_some_and(|s| {
            let goes_on = s.target == target
                && frames.is_none_or(|n| n >= s.frames && continuous == s.continuous);
            goes_on && (self.current || now - s.ended < RESUME)
        });
        // After connecting, the count tells whether this is the one from before.
        if !self.current && frames.is_none() {
            return false;
        }
        if !same {
            self.list.pop_if(|s| {
                let settling = self.current && s.target == target && now - s.started < SETTLE;
                s.trend.is_empty() && (s.frames == 0 || (settling && !s.saved()))
            });
            let file = format!("{} {target}", night::local(now).format("%Y-%m-%d %H.%M.%S"));
            let file = store::file_stem(&file);
            self.list.push(Stack { started: now, target, file, continuous, ..Default::default() });
        }
        (self.current, self.running) = (true, true);
        let Some(s) = self.list.last_mut() else { return false };
        s.ended = now;
        s.frames = frames.unwrap_or(s.frames);
        s.dropped = status.dropped_frames.unwrap_or(s.dropped);
        s.ra = status.target_ra.or(s.ra);
        s.dec = status.target_dec.or(s.dec);
        s.exposure_ms = status.exposure_ms.or(s.exposure_ms);
        s.gain = status.gain.or(s.gain);
        s.filter = filter.or(s.filter.take());
        s.dirty = true;
        !same
    }

    /// No stack is running. Returns whether one was until now.
    pub fn pause(&mut self) -> bool {
        std::mem::take(&mut self.running)
    }

    /// The connection is gone, and maybe the next one is to another telescope.
    pub fn disconnect(&mut self) {
        (self.current, self.running) = (false, false);
    }

    pub fn add(&mut self, at: i64, measurement: Measurement) {
        if let Some(s) = self.list.last_mut().filter(|_| self.current) {
            s.trend.add(at, measurement);
            s.dirty = true;
        }
    }

    /// Seconds since the stack that is running began.
    pub fn age(&self, now: i64) -> i64 {
        self.list.last().filter(|_| self.current).map_or(0, |s| now - s.started)
    }

    /// When the stack that is running began, as far as the app has seen it.
    pub fn started(&self) -> Option<i64> {
        self.list.last().filter(|_| self.current && self.running).map(|s| s.started)
    }

    /// Of the stack that is running.
    pub fn trend(&self) -> Option<&Trend> {
        self.list.last().filter(|_| self.current).map(|s| &s.trend)
    }

    /// Write what has changed.
    pub fn write(&mut self) -> Result<(), String> {
        let Some(folder) = &self.folder else { return Ok(()) };
        for s in self.list.iter_mut().filter(|s| s.dirty && s.frames > 0) {
            let path = folder.join(format!("{}.json", s.file));
            store::write_json(&path, &s.to_json())
                .map_err(|e| format!("Could not save the stack {}: {e}", s.file))?;
            s.dirty = false;
        }
        Ok(())
    }

    /// The stacks that have ended, the latest first. The plan that is running
    /// may still go on with the one of its `planned` target.
    fn ended(&self, planned: Option<&str>) -> Vec<usize> {
        let ended = |&i: &usize| {
            let goes_on = self.current && i + 1 == self.list.len();
            let goes_on = goes_on && planned == Some(self.list[i].target.as_str());
            self.list[i].frames > 0 && !self.is_running(i) && !goes_on
        };
        (0..self.list.len()).rev().filter(ended).collect()
    }

    /// The same as in the table, for the web page.
    pub fn completed(&self, planned: Option<&str>) -> Value {
        let stacks = self.ended(planned).into_iter().map(|i| {
            let s = &self.list[i];
            json!({"cells": s.cells(), "trend": s.trend.for_web()})
        });
        json!({"titles": COLUMNS.map(|c| c.0), "stacks": stacks.collect::<Vec<_>>()})
    }

    fn is_running(&self, i: usize) -> bool {
        self.running && i + 1 == self.list.len()
    }

    /// Asking whether to delete a stack.
    pub fn asking(&self) -> bool {
        self.removing.is_some()
    }

    pub fn stop_asking(&mut self) {
        self.removing = None;
    }

    /// Keep the note that is being written, and close its field.
    pub fn finish_note(&mut self) {
        let Some(e) = self.editing.take() else { return };
        let Some(s) = self.list.iter_mut().find(|s| s.file == e.file) else { return };
        let note = e.text.trim();
        if s.note != note {
            s.note = note.into();
            (s.dirty, self.noted) = (true, true);
        }
    }

    /// Whether a note has changed since this was called last.
    pub fn take_noted(&mut self) -> bool {
        std::mem::take(&mut self.noted)
    }

    /// Forget a stack and delete its file.
    fn remove(&mut self, file: &str) -> Result<(), String> {
        let Some(i) = self.list.iter().position(|s| s.file == file) else { return Ok(()) };
        if self.is_running(i) {
            return Err("This stack is still running".into());
        }
        if let Some(folder) = &self.folder {
            match fs::remove_file(folder.join(format!("{file}.json"))) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => {
                    return Err(format!("Could not delete the summary {file}: {e}"));
                }
                _ => {}
            }
        }
        // What is measured from now on does not belong to the one before it.
        self.current &= i + 1 != self.list.len();
        self.list.remove(i);
        Ok(())
    }

    pub fn removing_dialog(&mut self, ctx: &egui::Context, below_menu: f32) -> Result<(), String> {
        let Some(s) = self.list.iter().find(|s| Some(&s.file) == self.removing.as_ref()) else {
            self.removing = None;
            return Ok(());
        };
        let (mut remove, mut cancel) = (false, ctx.input(|i| i.key_pressed(egui::Key::Escape)));
        style::dialog(ctx, below_menu, vec2(380.0, 150.0), "Delete summary", |ui| {
            let start = night::local(s.started).format("%d %b %Y, %H:%M");
            let target = if s.target.is_empty() { "the stack" } else { &s.target };
            ui.label(format!("Delete the summary of {target} from {start}?"));
            let text = "Only the summary is deleted. The images on the telescope are kept.";
            ui.label(RichText::new(text).size(12.0).color(DIM));
            ui.add_space(8.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                remove = ui.add(primary("Delete")).clicked();
                cancel |= ui.button("Cancel").clicked();
            });
        });
        if !remove && !cancel {
            return Ok(());
        }
        match self.removing.take() {
            Some(file) if !cancel => self.remove(&file),
            _ => Ok(()),
        }
    }

    /// A stack gets its row when it has ended. `planned` is the target of the plan
    /// that is running. Returns the target whose single exposures to show, which needs a
    /// telescope that is `online`.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        planned: Option<&str>,
        online: bool,
    ) -> Option<String> {
        let shown = self.ended(planned);
        if shown.is_empty() {
            self.finish_note();
            ui.centered_and_justified(|ui| {
                let text = "No completed stacks yet. Every stack that runs while Scopsy is \
                            connected is added here when it ends.";
                ui.label(RichText::new(text).color(DIM));
            });
            return None;
        }

        let (titles, _) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::hover());
        let mut x = titles.left() + 8.0;
        for (title, width) in COLUMNS {
            let at = pos2(x, titles.center().y);
            let font = FontId::proportional(12.0);
            ui.painter().text(at, Align2::LEFT_CENTER, title, font, DIM);
            x += width;
        }
        let rest = titles.with_min_x(x);
        let layout = egui::Layout::left_to_right(egui::Align::Center);
        ui.allocate_new_ui(egui::UiBuilder::new().max_rect(rest).layout(layout), |ui| {
            legend(ui);
            let note = RichText::new("Change since the start").size(12.0).color(DIM);
            ui.add(egui::Label::new(note).truncate());
        });
        ui.separator();
        ui.spacing_mut().item_spacing.y = 0.0;
        let (mut remove, mut subs, mut note) = (None, None, None);
        if let Some(e) = &mut self.editing {
            e.state = Writing::Hidden;
        }
        egui::ScrollArea::vertical().auto_shrink(false).show_rows(
            ui,
            ROW,
            shown.len(),
            |ui, rows| {
                for &i in &shown[rows] {
                    let stack = &self.list[i];
                    let editing = self.editing.as_mut().filter(|e| e.file == stack.file);
                    let writing = editing.is_some();
                    match stack.row(ui, online, editing) {
                        Some(Click::Remove) => remove = Some(stack.file.clone()),
                        Some(Click::Subs) => subs = Some(stack.target.clone()),
                        // The second click only closes the field.
                        Some(Click::Note) if !writing => {
                            note = Some(Editing {
                                file: stack.file.clone(),
                                text: stack.note.clone(),
                                fresh: true,
                                state: Writing::Active,
                            });
                        }
                        Some(Click::Note) | None => {}
                    }
                }
            },
        );
        match self.editing.as_ref().map(|e| &e.state) {
            Some(Writing::Cancelled) => self.editing = None,
            Some(Writing::Active) if note.is_none() => {}
            _ => self.finish_note(),
        }
        if note.is_some() {
            self.editing = note;
        }
        self.removing = remove.or(self.removing.take());
        subs
    }
}

impl Editing {
    /// Enter or a click elsewhere keeps the note, Esc does not.
    fn show(&mut self, ui: &mut egui::Ui) {
        let field = egui::TextEdit::singleline(&mut self.text)
            .id_salt("stack_note")
            .char_limit(200)
            .hint_text("Note")
            .font(FontId::proportional(12.0))
            .desired_width(f32::INFINITY);
        let r = ui.add(field);
        if std::mem::take(&mut self.fresh) {
            r.request_focus();
        }
        self.state = match () {
            _ if ui.input(|i| i.key_pressed(egui::Key::Escape)) => Writing::Cancelled,
            _ if r.has_focus() => Writing::Active,
            _ => Writing::Done,
        };
    }
}

impl Stack {
    fn saved(&self) -> bool {
        !self.dirty
    }

    /// The second line of a cell is less important.
    fn cells(&self) -> [(String, String); COLUMNS.len()] {
        let or_dash = |v: Option<String>| (v.unwrap_or("-".into()), String::new());
        let start = night::local(self.started);
        let until = night::clock(self.ended);
        let position = self.ra.zip(self.dec).map(|(ra, dec)| {
            let minutes = (ra * 60.0).round() as i64;
            format!("{:02}h {:02}m, {dec:+.1}°", minutes / 60 % 24, minutes % 60)
        });
        let target = if self.target.is_empty() { "-" } else { &self.target };
        let dropped = (self.dropped > 0).then(|| format!("{} dropped", self.dropped));
        let more = if self.continuous { Some("not stacked".into()) } else { dropped };
        [
            (start.format("%d %b %Y").to_string(), format!("{} - {until}", start.format("%H:%M"))),
            (target.into(), position.unwrap_or_default()),
            (self.frames.to_string(), more.unwrap_or_default()),
            or_dash(self.exposure_ms.map(|ms| integration(self.frames, ms))),
            or_dash(self.exposure_ms.map(|ms| format!("{} s", ms / 1000.0))),
            or_dash(self.filter.clone()),
        ]
    }

    fn row(&self, ui: &mut egui::Ui, online: bool, editing: Option<&mut Editing>) -> Option<Click> {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
        let mut x = rect.left() + 8.0;
        let mut subs = Rect::NOTHING;
        let mut clicked = None;
        let top = rect.top() + 30.0;
        for ((text, more), (title, width)) in self.cells().into_iter().zip(COLUMNS) {
            if title == "Frames" {
                // Right beside the number.
                let font = FontId::proportional(14.0);
                let number = ui.fonts(|f| f.layout_no_wrap(text.clone(), font, PANEL_TEXT));
                let left = x + number.size().x + 8.0;
                subs = Rect::from_min_max(pos2(left, top), pos2(x + width, top + 18.0));
            }
            for (text, y, size, color) in
                [(text, top, 14.0, PANEL_TEXT), (more, top + 19.0, 12.0, DIM)]
            {
                let cell = Rect::from_min_size(pos2(x, y), vec2(width - 8.0, 18.0));
                let text = RichText::new(text).size(size).color(color);
                let label = egui::Label::new(text).truncate();
                let layout = egui::Layout::left_to_right(egui::Align::Center);
                ui.allocate_new_ui(egui::UiBuilder::new().max_rect(cell).layout(layout), |ui| {
                    ui.add(label)
                });
            }
            x += width;
        }
        let layout = egui::Layout::left_to_right(egui::Align::Center);
        ui.allocate_new_ui(egui::UiBuilder::new().max_rect(subs).layout(layout), |ui| {
            let why_not = match () {
                _ if !online => Some("Connect to the telescope to see the single exposures"),
                _ if self.target.is_empty() => Some("The target of this stack is not known"),
                _ => None,
            };
            let link = egui::Link::new(RichText::new("view subs").size(12.0));
            let link = ui.add_enabled(why_not.is_none(), link);
            let link = link.tip("Show the single exposures in Captures");
            if link.disabled_tip(why_not.unwrap_or_default()).clicked() {
                clicked = Some(Click::Subs);
            }
        });
        let note = Rect::from_min_max(
            pos2(rect.left() + 8.0, rect.bottom() - 31.0),
            pos2(x - 8.0, rect.bottom() - 5.0),
        );
        ui.allocate_new_ui(egui::UiBuilder::new().max_rect(note).layout(layout), |ui| {
            if style::pencil_button(ui, "Edit the note").clicked() {
                clicked = Some(Click::Note);
            }
            match editing {
                Some(e) => e.show(ui),
                None => {
                    let text = RichText::new(&self.note).size(12.0).color(DIM);
                    ui.add(egui::Label::new(text).truncate());
                }
            }
        });
        let at = pos2(rect.right() - BUTTON / 2.0, rect.center().y);
        let button = Rect::from_center_size(at, style::DELETE_BUTTON);
        ui.allocate_new_ui(egui::UiBuilder::new().max_rect(button), |ui| {
            if style::delete_button(ui, "Delete this summary").clicked() {
                clicked = Some(Click::Remove);
            }
        });
        let chart = rect.with_min_x(x).with_max_x(rect.right() - BUTTON).shrink2(vec2(0.0, 4.0));
        ui.allocate_new_ui(egui::UiBuilder::new().max_rect(chart), |ui| {
            self.trend.chart(ui, chart.height(), "No trend was measured");
        });
        let line = egui::Stroke::new(1.0_f32, Color32::from_gray(62));
        ui.painter().hline(rect.x_range(), rect.bottom() - 0.5, line);
        clicked
    }

    fn to_json(&self) -> Value {
        json!({
            "target": self.target,
            "ra": self.ra,
            "dec": self.dec,
            "started": night::local(self.started).to_rfc3339(),
            "ended": night::local(self.ended).to_rfc3339(),
            "frames": self.frames,
            "dropped": self.dropped,
            "continuous": self.continuous,
            "exposure_ms": self.exposure_ms,
            "gain": self.gain,
            "filter": self.filter,
            "note": self.note,
            "trend": self.trend.to_json(),
        })
    }

    fn from_json(file: &str, v: &Value) -> Option<Self> {
        let time =
            |v: &Value| Some(chrono::DateTime::parse_from_rfc3339(v.as_str()?).ok()?.timestamp());
        let started = time(&v["started"])?;
        Some(Stack {
            started,
            ended: time(&v["ended"]).unwrap_or(started),
            target: v["target"].as_str()?.into(),
            ra: v["ra"].as_f64(),
            dec: v["dec"].as_f64(),
            frames: v["frames"].as_i64()?,
            dropped: v["dropped"].as_i64().unwrap_or(0),
            continuous: v["continuous"].as_bool().unwrap_or(false),
            exposure_ms: v["exposure_ms"].as_f64(),
            gain: v["gain"].as_f64(),
            filter: v["filter"].as_str().map(str::to_owned),
            trend: Trend::from_json(&v["trend"]),
            note: v["note"].as_str().unwrap_or_default().into(),
            file: file.into(),
            dirty: false,
        })
    }
}

/// The exposure of all frames together, as hh:mm:ss.
pub fn integration(frames: i64, exposure_ms: f64) -> String {
    let seconds = (frames as f64 * exposure_ms / 1000.0).round() as u64;
    format!("{:02}:{:02}:{:02}", seconds / 3600, seconds / 60 % 60, seconds % 60)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::store::tests::Temp;
    use crate::tracking::tests::measured;

    impl Stacks {
        /// Target and frames of each.
        pub fn summary(&self) -> Vec<(&str, i64)> {
            self.list.iter().map(|s| (s.target.as_str(), s.frames)).collect()
        }
    }

    pub fn status(target: &str, frames: Option<i64>) -> Status {
        Status {
            target_name: Some(target.into()),
            stacked_frames: frames,
            exposure_ms: Some(20_000.0),
            gain: Some(80.0),
            ..Default::default()
        }
    }

    const T: i64 = 1_798_075_800;

    #[test]
    fn every_stack_is_recorded_once() {
        let mut s = Stacks::default();
        assert!(!s.see(T, &status("M 42", None), None), "not known yet");
        assert!(s.see(T, &status("M 42", Some(0)), Some("LP".into())));
        s.add(T + 5, measured(Some(4.0), 900.0));
        assert!(!s.see(T + 60, &status("M 42", Some(3)), None));
        assert!(s.pause() && !s.pause());
        assert!(!s.see(T + 200, &status("M 42", Some(3)), None), "after focusing");
        assert_eq!(s.trend().unwrap().count(), 1);
        assert_eq!(s.list[0].filter.as_deref(), Some("LP"));
        assert!(s.see(T + 300, &status("M 42", Some(0)), None), "started again");
        assert!(s.trend().unwrap().is_empty());
        s.see(T + 400, &status("M 42", Some(5)), None);
        // The count of the previous stack lingers for a moment.
        assert!(s.see(T + 500, &status("M 31", Some(5)), None));
        assert!(s.see(T + 502, &status("M 31", Some(0)), None));
        s.see(T + 600, &status("M 31", Some(4)), None);
        assert_eq!(s.summary(), [("M 42", 3), ("M 42", 5), ("M 31", 4)]);
        // One without any frames is not worth keeping.
        s.see(T + 700, &status("M 1", Some(0)), None);
        s.see(T + 800, &status("M 2", Some(0)), None);
        assert_eq!(s.summary().len(), 4);
        assert_eq!(s.summary()[3], ("M 2", 0));
    }

    #[test]
    fn a_row_leads_to_its_subs() {
        let mut s = Stacks::default();
        s.see(T, &status("M 42", Some(3)), None);
        s.disconnect();
        let clicked = |s: &mut Stacks, online| {
            let ctx = egui::Context::default();
            let mut asked = None;
            let mut pos = pos2(0.0, 0.0);
            for step in 0..5 {
                let button = |pressed| egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                };
                let events = match step {
                    2 => vec![egui::Event::PointerMoved(pos)],
                    3 => vec![button(true)],
                    4 => vec![button(false)],
                    _ => vec![],
                };
                let screen_rect = Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1200.0, 600.0)));
                let input = egui::RawInput { screen_rect, events, ..Default::default() };
                let out = ctx.run(input, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        asked = s.show(ui, None, online).or(asked.take());
                    });
                });
                for shape in &out.shapes {
                    if let egui::Shape::Text(t) = &shape.shape {
                        if t.galley.text() == "view subs" {
                            pos = t.visual_bounding_rect().center();
                        }
                    }
                }
            }
            asked
        };
        assert_eq!(clicked(&mut s, true).as_deref(), Some("M 42"));
        assert_eq!(clicked(&mut s, false), None, "not without a telescope");
        assert!(!s.asking());
    }

    #[test]
    fn stacks_are_kept_and_go_on_after_a_restart() {
        let temp = Temp::new("stacks");
        let mut s = Stacks::load(Some(&temp.0));
        s.see(T, &status("M 31 / M 32", Some(0)), None);
        s.write().unwrap();
        assert!(!temp.0.join("Stacks").exists(), "nothing to keep yet");
        s.add(T + 5, measured(Some(4.25), 900.5));
        s.add(T + 65, measured(None, 950.0));
        s.see(T + 90, &status("M 31 / M 32", Some(4)), Some("IR-cut".into()));
        s.write().unwrap();
        std::fs::write(temp.0.join("Stacks/other.json"), "[1]").unwrap();

        let mut again = Stacks::load(Some(&temp.0));
        assert_eq!(again.list, s.list);
        assert!(again.trend().is_none(), "not of this connection");
        assert!(!again.see(T + 600, &status("M 31 / M 32", Some(20)), None));
        assert_eq!(again.trend().unwrap().count(), 2);
        again.write().unwrap();
        assert_eq!(Stacks::load(Some(&temp.0)).summary(), [("M 31 / M 32", 20)]);
        again.disconnect();
        assert!(again.see(T + 700, &status("M 31 / M 32", Some(2)), None), "another");
        again.disconnect();
        let late = T + 700 + RESUME;
        assert!(again.see(late, &status("M 31 / M 32", Some(30)), None), "the next night");
        again.write().unwrap();
        assert_eq!(Stacks::load(Some(&temp.0)).summary().len(), 3);
    }

    #[test]
    fn deleting_a_stack_deletes_its_file_only() {
        let temp = Temp::new("deleting");
        let mut s = Stacks::load(Some(&temp.0));
        for (i, target) in ["M 1", "M 2", "M 3"].into_iter().enumerate() {
            s.see(T + 100 * i as i64, &status(target, Some(5)), None);
        }
        s.write().unwrap();
        let files: Vec<_> = s.list.iter().map(|s| s.file.clone()).collect();
        assert!(s.remove(&files[2]).is_err(), "still running");
        s.remove(&files[0]).unwrap();
        s.remove(&files[0]).unwrap();
        assert!(s.trend().is_some());
        assert_eq!(s.summary(), [("M 2", 5), ("M 3", 5)]);
        assert_eq!(Stacks::load(Some(&temp.0)).summary(), s.summary());
        s.pause();
        s.remove(&files[2]).unwrap();
        s.add(T + 900, measured(Some(4.0), 900.0));
        s.write().unwrap();
        assert!(s.trend().is_none() && s.list[0].trend.is_empty(), "not of M 2");
        assert_eq!(Stacks::load(Some(&temp.0)).summary(), [("M 2", 5)]);
    }

    #[test]
    fn phones_get_the_stacks_that_have_ended() {
        let mut s = Stacks::default();
        s.see(T, &status("M 1", Some(5)), None);
        s.add(T + 5, measured(Some(4.0), 900.0));
        s.see(T + 100, &status("M 2", Some(3)), None);
        let targets = |s: &Stacks, planned| {
            let stacks = s.completed(planned)["stacks"].as_array().unwrap().clone();
            stacks
                .iter()
                .map(|s| s["cells"][1][0].as_str().unwrap().into())
                .collect::<Vec<String>>()
        };
        assert_eq!(targets(&s, None), ["M 1"], "the other is running");
        s.pause();
        assert_eq!(targets(&s, Some("M 2")), ["M 1"], "only interrupted");
        assert_eq!(targets(&s, Some("M 3")), ["M 2", "M 1"]);
        assert_eq!(targets(&s, None), ["M 2", "M 1"]);
        let all = s.completed(None);
        assert_eq!(all["titles"].as_array().unwrap().len(), COLUMNS.len());
        assert!(all["stacks"][0]["trend"].is_null());
        assert_eq!(all["stacks"][1]["trend"]["points"], json!([[0, 0.0, 0.0, 0.0]]));
    }

    #[test]
    fn a_continuous_capture_is_recorded_apart_from_a_stack() {
        let saved = |n| Status { saved_frames: Some(n), ..status("M 42", None) };
        let mut s = Stacks::default();
        assert!(s.see(T, &status("M 42", Some(5)), None));
        // Of the same target, and with more frames.
        assert!(s.see(T + 60, &saved(6), None));
        assert!(!s.see(T + 80, &saved(9), None));
        assert_eq!(s.summary(), [("M 42", 5), ("M 42", 9)]);
        let read = Stack::from_json("file", &s.list[1].to_json()).unwrap();
        let cells = read.cells();
        assert_eq!(cells[2], ("9".into(), "not stacked".into()));
        assert_eq!(cells[3].0, "00:03:00");
        assert!(s.see(T + 90, &status("M 42", Some(9)), None));
    }

    #[test]
    fn cells_are_readable() {
        let mut s = Stacks::default();
        let mut now = status("M 42", Some(180));
        (now.target_ra, now.target_dec, now.dropped_frames) = (Some(5.588), Some(-5.39), Some(2));
        s.see(T, &now, None);
        let cells = s.list[0].cells();
        assert!(cells[0].1.ends_with(&format!(" - {}", night::clock(T))), "{cells:?}");
        assert_eq!(integration(3, 2_000.0), "00:00:06");
        assert_eq!(integration(6001, 60_000.0), "100:01:00");
        assert_eq!(cells[1], ("M 42".into(), "05h 35m, -5.4°".into()));
        assert_eq!(cells[2], ("180".into(), "2 dropped".into()));
        assert_eq!([3, 4, 5].map(|i| cells[i].0.as_str()), ["01:00:00", "20 s", "-"]);
    }
}
