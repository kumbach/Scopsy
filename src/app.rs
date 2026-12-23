use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, RichText, Vec2};
use seestar::stream::Image;
use seestar::{azimuth_to_compass, Camera, Discovered, Error, Event, Notice, Outcome};
use seestar::{OutcomeState, RemoteFile, Status};

use crate::live::{lock, Live, Picture};
use crate::session::{self, DownloadState, Msg, Outbox, Ready, Session};
use crate::sky;
use crate::style::{self, header, primary, row, BLUE, DIM, GREEN, IMAGE_BG, RED};

const EXPOSURES: [u32; 6] = [2, 5, 10, 20, 30, 60];
const SPEEDS: [(&str, u32); 3] = [("Slow", 60), ("Medium", 240), ("Fast", 960)];
/// Refuse to slew this close to the Sun without a confirmation.
const SUN_LIMIT_DEG: f64 = 20.0;
const LOG_LINES: usize = 300;
/// Housekeeping events that would drown out the interesting ones.
const QUIET: [&str; 10] = [
    "PiStatus",
    "Exposure",
    "ContinuousExposure",
    "BalanceSensor",
    "Setting",
    "SelectCamera",
    "GSensorMove",
    "Temp",
    "DiskSpace",
    "Stack",
];

#[derive(PartialEq, Clone, Copy)]
enum Tab {
    Live,
    Files,
}

enum Link {
    Offline,
    Connecting,
    Online(Session),
}

/// A long operation that needs the telescope to itself.
struct Operation {
    id: u64,
    name: String,
    progress: String,
    started: Instant,
}

/// Something to confirm before doing it.
enum Confirm {
    NearSun(f64),
    PowerOff,
}

pub struct App {
    out: Outbox,
    inbox: Receiver<Msg>,

    link: Link,
    /// Id of the newest connection attempt.
    next_id: u64,
    /// Number of long operations so far, used as their ids.
    operations: u64,
    host: String,
    key: Option<PathBuf>,
    key_problem: bool,
    found: Option<Vec<Discovered>>,
    searching: bool,

    status: Status,
    /// The connection is down and being re-established.
    reconnecting: bool,
    operation: Option<Operation>,
    confirm: Option<Confirm>,
    log: VecDeque<(String, Color32, String)>,
    message: Option<(Color32, String)>,

    target: String,
    ra: String,
    dec: String,
    lp_filter: bool,
    resolving: bool,

    exposure_s: Option<u32>,
    gain: i64,
    heater: Option<bool>,
    speed: usize,
    last_nudge: Option<Instant>,

    tab: Tab,
    live: Option<Live>,
    live_on: bool,
    pattern: String,
    texture: Option<egui::TextureHandle>,
    image: Option<(Image, bool)>,
    zoom: f32,
    offset: Vec2,

    folders: Option<Vec<(String, u64)>>,
    folder: Option<String>,
    files: Option<Vec<RemoteFile>>,
    fits_only: bool,
    save_dir: Option<PathBuf>,
    download: Option<DownloadState>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext) -> Self {
        style::apply(&cc.egui_ctx);
        let (tx, inbox) = channel();
        let saved = |key: &str| cc.storage.and_then(|s| s.get_string(key));
        let mut app = App {
            out: Outbox { tx, ctx: cc.egui_ctx.clone() },
            inbox,
            link: Link::Offline,
            next_id: 1,
            operations: 0,
            host: saved("host").unwrap_or_default(),
            key: saved("key").map(PathBuf::from).filter(|p| p.is_file()),
            key_problem: false,
            found: None,
            searching: false,
            status: Status::default(),
            reconnecting: false,
            operation: None,
            confirm: None,
            log: VecDeque::new(),
            message: None,
            target: saved("target").unwrap_or_default(),
            ra: saved("ra").unwrap_or_default(),
            dec: saved("dec").unwrap_or_default(),
            lp_filter: false,
            resolving: false,
            exposure_s: None,
            gain: 80,
            heater: None,
            speed: 1,
            last_nudge: None,
            tab: Tab::Live,
            live: None,
            live_on: true,
            pattern: "GR".into(),
            texture: None,
            image: None,
            zoom: 1.0,
            offset: Vec2::ZERO,
            folders: None,
            folder: None,
            files: None,
            fits_only: true,
            save_dir: saved("save_dir").map(PathBuf::from).filter(|p| p.is_dir()),
            download: None,
        };
        app.search();
        app
    }

    fn session(&self) -> Option<&Session> {
        match &self.link {
            Link::Online(s) => Some(s),
            _ => None,
        }
    }

    fn stacking(&self) -> bool {
        self.status.stage.as_deref() == Some("Stack")
    }

    /// Nothing is running that a slew or focus change would spoil.
    fn idle(&self) -> bool {
        self.operation.is_none() && !self.stacking()
    }

    fn note(&mut self, color: Color32, text: impl Into<String>) {
        let time = chrono::Local::now().format("%H:%M:%S").to_string();
        self.log.push_back((time, color, text.into()));
        while self.log.len() > LOG_LINES {
            self.log.pop_front();
        }
    }

    /// Log something and show it in the bottom bar.
    fn say(&mut self, color: Color32, text: impl Into<String>) {
        let text = text.into();
        self.message = Some((color, text.clone()));
        self.note(color, text);
    }

    // ── connection ──────────────────────────────────────────────────────

    fn search(&mut self) {
        self.searching = true;
        session::find(&self.out);
    }

    fn connect(&mut self) {
        let host = self.host.trim().to_owned();
        if host.is_empty() {
            return self.say(RED, "Enter the telescope's address, or pick one from the list");
        }
        self.disconnect();
        self.key_problem = false;
        self.next_id += 1;
        self.link = Link::Connecting;
        self.message = None;
        session::connect(self.next_id, host, self.key.clone(), &self.out);
    }

    fn disconnect(&mut self) {
        self.next_id += 1; // whatever is still in flight is now out of date
        self.link = Link::Offline;
        self.live = None;
        self.status = Status::default();
        self.reconnecting = false;
        self.operation = None;
        self.folders = None;
        self.folder = None;
        self.files = None;
        self.download = None;
        self.exposure_s = None;
        self.heater = None;
    }

    fn connected(&mut self, id: u64, ready: Ready) {
        let ip = ready.scope.ip();
        if let Some(gain) = ready.status.gain {
            self.gain = gain as i64;
        }
        self.exposure_s = ready.exposure_s;
        self.heater = ready.heater;
        self.pattern = ready.debayer_pattern;
        self.status = ready.status;
        self.link = Link::Online(Session::new(id, ready.scope, self.out.clone()));
        let model = self.status.device.model.clone().unwrap_or("telescope".into());
        self.say(GREEN, format!("Connected to {model} at {ip}"));
        self.start_live(Camera::Tele);
        if let (Tab::Files, Some(s)) = (self.tab, self.session()) {
            s.load_folders();
        }
    }

    fn start_live(&mut self, camera: Camera) {
        self.live = None;
        if let (true, Some(s)) = (self.live_on, self.session()) {
            let ip = s.scope.ip();
            self.live = Some(Live::start(ip, camera, self.pattern.clone(), self.out.ctx.clone()));
        }
    }

    fn reset_live(&self) {
        if let Some(live) = &self.live {
            live.reset();
        }
    }

    // ── messages from the background ────────────────────────────────────

    fn receive(&mut self) {
        while let Ok(msg) = self.inbox.try_recv() {
            let current = self.session().map(|s| s.id);
            match msg {
                Msg::Found(result) => {
                    self.searching = false;
                    match result {
                        Ok(found) => {
                            if let (true, [only]) = (self.host.is_empty(), &found[..]) {
                                self.host = only.ip.to_string();
                            }
                            self.found = Some(found);
                        }
                        Err(e) => self.say(RED, format!("Search failed: {e}")),
                    }
                }
                Msg::Connected(id, ready) => {
                    if id == self.next_id && matches!(self.link, Link::Connecting) {
                        self.connected(id, *ready);
                    } else {
                        ready.scope.close(); // cancelled meanwhile
                    }
                }
                Msg::ConnectFailed(id, e) => {
                    if id == self.next_id {
                        self.link = Link::Offline;
                        self.key_problem =
                            matches!(e, Error::KeyRequired | Error::Auth(_) | Error::Key(_));
                        self.say(RED, format!("Could not connect: {e}"));
                    }
                }
                Msg::Resolved(name, result) => {
                    self.resolving = false;
                    match result {
                        // Ignore the answer if the name was edited meanwhile.
                        Ok((ra, dec)) if name == self.target.trim() => {
                            self.ra = sky::format_ra(ra);
                            self.dec = sky::format_dec(dec);
                        }
                        Ok(_) => {}
                        Err(e) => self.say(RED, format!("Look up {name}: {e}")),
                    }
                }
                Msg::Status(id, status) if current == Some(id) => self.status = *status,
                Msg::Notice(id, notice) if current == Some(id) => self.notice(notice),
                Msg::Progress(id, op, text) if current == Some(id) => {
                    if let Some(o) = self.operation.as_mut().filter(|o| o.id == op) {
                        o.progress = text;
                    }
                }
                Msg::Done { session, op, name, result } if current == Some(session) => {
                    let live_op = self.operation.as_ref().is_some_and(|o| Some(o.id) == op);
                    if live_op {
                        self.operation = None;
                    } else if op.is_some() {
                        continue; // stopped by the user, who has been told
                    }
                    match result {
                        Ok(text) if text.is_empty() => {}
                        Ok(text) => self.say(GREEN, format!("{name}: {text}")),
                        Err(text) => self.say(RED, format!("{name}: {text}")),
                    }
                }
                Msg::Folders(id, result) if current == Some(id) => match result {
                    Ok(folders) => self.folders = Some(folders),
                    Err(e) => {
                        self.folders = Some(Vec::new());
                        self.say(RED, format!("Folders: {e}"));
                    }
                },
                Msg::Files(id, folder, result) if current == Some(id) => {
                    if self.folder.as_ref() == Some(&folder) {
                        match result {
                            Ok(files) => self.files = Some(files),
                            Err(e) => {
                                self.files = Some(Vec::new());
                                self.say(RED, format!("{folder}: {e}"));
                            }
                        }
                    }
                }
                Msg::Download(id, state) if current == Some(id) => {
                    match &state.finished {
                        Some(Ok(dir)) => {
                            let new = state.done - state.skipped;
                            let text = format!(
                                "Downloaded {new} files to {} ({} already there)",
                                dir.display(),
                                state.skipped
                            );
                            self.say(GREEN, text);
                        }
                        Some(Err(e)) => self.say(RED, format!("Download stopped: {e}")),
                        None => {}
                    }
                    self.download = Some(state);
                }
                _ => {} // from an earlier connection
            }
        }
    }

    fn notice(&mut self, notice: Notice) {
        match notice {
            Notice::Connected => {
                self.reconnecting = false;
                self.say(GREEN, "Reconnected");
            }
            Notice::Disconnected(reason) => {
                self.reconnecting = true;
                self.say(RED, format!("Connection lost ({reason}). Reconnecting..."));
            }
            Notice::Event(e) => {
                let fresh = e.state() != Some("working");
                if (fresh || e.error().is_some()) && !QUIET.contains(&e.name.as_str()) {
                    let color = match e.state() {
                        Some("fail") => RED,
                        _ if e.error().is_some() => RED,
                        _ => DIM,
                    };
                    self.note(color, describe(&e));
                }
            }
        }
    }

    // ── commands ────────────────────────────────────────────────────────

    fn quick<F>(&self, name: &str, done: &'static str, job: F)
    where
        F: FnOnce(&seestar::Seestar) -> seestar::Result<()> + Send + 'static,
    {
        if let Some(s) = self.session() {
            s.run(None, name, move |scope, _| job(scope).map(|_| done.into()));
        }
    }

    fn operate<F>(&mut self, name: &str, job: F)
    where
        F: FnOnce(&seestar::Seestar, &mut dyn FnMut(&Event)) -> seestar::Result<Outcome>
            + Send
            + 'static,
    {
        if self.operation.is_some() || self.session().is_none() {
            return;
        }
        self.operations += 1;
        let id = self.operations;
        self.operation = Some(Operation {
            id,
            name: name.into(),
            progress: String::new(),
            started: Instant::now(),
        });
        self.message = None;
        self.note(style::PANEL_TEXT, format!("{name}: started"));
        if let Some(s) = self.session() {
            s.run(Some(id), name, move |scope, progress| {
                let mut on_event = |e: &Event| {
                    if !QUIET.contains(&e.name.as_str()) {
                        progress(describe(e));
                    }
                };
                summarise(job(scope, &mut on_event)?)
            });
        }
    }

    fn goto(&mut self, sun_checked: bool) {
        let (ra, dec) = match sky::parse_target(&self.ra, &self.dec) {
            Ok(coords) => coords,
            Err(e) => return self.say(RED, e),
        };
        let now = chrono::Utc::now().timestamp() as f64;
        let distance = sky::separation((ra, dec), sky::sun_position(now));
        if distance < SUN_LIMIT_DEG && !sun_checked {
            self.confirm = Some(Confirm::NearSun(distance));
            return;
        }
        let name = match self.target.trim() {
            "" => format!("RA{ra:.3}_Dec{dec:+.2}"),
            name => name.to_owned(),
        };
        let lp = self.lp_filter;
        self.reset_live();
        self.operate(&format!("Go to {name}"), move |s, on_event| {
            s.goto_target(&name, ra, dec, lp, on_event)
        });
    }

    fn stop(&mut self) {
        let was = self.operation.take().map(|o| o.name);
        self.reset_live();
        self.say(style::PANEL_TEXT, "Stopping...");
        if let Some(s) = self.session() {
            s.run(None, "Stop", move |scope, _| {
                // These two are not views, so they have their own commands.
                match was.as_deref() {
                    Some("Autofocus") => drop(scope.stop_auto_focuse()),
                    Some("Polar alignment") => drop(scope.stop_polar_align()),
                    _ => {}
                }
                scope.iscope_stop_view(None).map(|_| "done".into())
            });
        }
    }

    /// Move while a direction button is held. Each command lasts one second,
    /// so the telescope stops by itself soon after the button is released.
    fn nudge(&mut self, angle: i64) {
        let due = self.last_nudge.is_none_or(|t| t.elapsed() > Duration::from_millis(700));
        if due {
            self.last_nudge = Some(Instant::now());
            let speed = SPEEDS[self.speed].1;
            if let Some(s) = self.session() {
                s.run(None, "Move", move |scope, _| {
                    scope.scope_speed_move(angle, speed, 1).map(|_| String::new())
                });
            }
        }
        self.out.ctx.request_repaint_after(Duration::from_millis(100));
    }

    fn save_image(&mut self) {
        let Some((image, _)) = &self.image else { return };
        let name = self.status.target_name.clone().unwrap_or("seestar".into());
        let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
        let mut dialog = rfd::FileDialog::new()
            .add_filter("FITS (unstretched)", &["fit"])
            .add_filter("PNG (as shown)", &["png"])
            .set_file_name(format!("{name}_{stamp}.fit"));
        if let Some(dir) = &self.save_dir {
            dialog = dialog.set_directory(dir);
        }
        let Some(path) = dialog.save_file() else { return };
        let png = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("png"));
        let result = match png {
            true => image.debayer(&self.pattern).as_ref().unwrap_or(image).save_png(&path),
            false => image.save_fits(&path),
        };
        match result {
            Ok(()) => self.say(GREEN, format!("Saved {}", path.display())),
            Err(e) => self.say(RED, format!("Could not save: {e}")),
        }
    }
}

fn describe(e: &Event) -> String {
    let name = match e.name.as_str() {
        "AutoGoto" | "AutoGotoStep" => "Go to",
        "ScopeGoto" => "Slew",
        "PlateSolve" => "Plate solve",
        "AutoFocus" => "Autofocus",
        "ScopeTrack" => "Tracking",
        "ScopeHome" => "Park",
        "ScopeMoveToHorizon" => "Open arm",
        "EqModePA" | "3PPA" => "Polar alignment",
        other => other,
    };
    let mut text = format!("{name} {}", e.state().unwrap_or("")).trim_end().to_owned();
    if let Some(error) = e.error() {
        text += &format!(": {error}");
    }
    text
}

/// A finished operation as text, or the reason it did not finish.
fn summarise(outcome: Outcome) -> seestar::Result<String> {
    let number = |key: &str| outcome.detail.get(key).and_then(|v| v.as_f64());
    let problem = |text: String| Err(Error::Protocol(text));
    match outcome.state {
        OutcomeState::Complete => Ok(match (number("total"), number("x"), number("y")) {
            (Some(total), Some(x), Some(y)) => format!(
                "error {:.1}' (azimuth {:+.1}', altitude {:+.1}')",
                total * 60.0,
                x * 60.0,
                y * 60.0
            ),
            _ => "done".into(),
        }),
        OutcomeState::Failed => problem(outcome.error().unwrap_or("failed").into()),
        OutcomeState::Cancelled => problem("cancelled".into()),
        OutcomeState::TimedOut => problem("no result in time; the telescope may be busy".into()),
    }
}

// ── the window ──────────────────────────────────────────────────────────

impl App {
    fn left_panel(&mut self, ui: &mut egui::Ui) {
        // The stop button stays in view however far the panel is scrolled.
        egui::TopBottomPanel::bottom("stop").resizable(false).show_inside(ui, |ui| {
            ui.add_space(6.0);
            let button =
                egui::Button::new(RichText::new("STOP").size(18.0).strong().color(Color32::WHITE))
                    .fill(Color32::from_rgb(170, 40, 40));
            let online = self.session().is_some();
            let tip = "Stop slewing, focusing and stacking";
            let size = egui::vec2(ui.available_width(), 38.0);
            let r = ui.add_enabled_ui(online, |ui| ui.add_sized(size, button)).inner;
            if r.on_hover_text(tip).clicked() {
                self.stop();
            }
            ui.add_space(4.0);
        });
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            self.telescope_section(ui);
            let ready = self.session().is_some() && !self.reconnecting;
            ui.add_enabled_ui(ready, |ui| {
                self.target_section(ui);
                self.capture_section(ui);
                self.mount_section(ui);
                self.focus_section(ui);
            });
        });
    }

    fn telescope_section(&mut self, ui: &mut egui::Ui) {
        let mut search = false;
        header(ui, "Telescope", |ui| {
            if self.searching {
                ui.add(egui::Spinner::new().size(14.0));
            } else if matches!(self.link, Link::Offline) {
                search = ui.small_button("Search").clicked();
            }
        });
        if search {
            self.search();
        }
        match &self.link {
            Link::Online(_) => {
                let d = &self.status.device;
                ui.label(d.model.as_deref().unwrap_or("Seestar"));
                let firmware = d.firmware.as_deref().unwrap_or("?");
                ui.label(
                    RichText::new(format!("{}  ·  firmware {firmware}", self.host)).color(DIM),
                );
                ui.horizontal(|ui| {
                    if ui.button("Disconnect").clicked() {
                        self.disconnect();
                        self.say(style::PANEL_TEXT, "Disconnected");
                    }
                    let tip = "Set the telescope's clock from this computer";
                    if ui.button("Set clock").on_hover_text(tip).clicked() {
                        self.quick("Set clock", "set from this computer", |s| {
                            s.pi_set_time_now().map(drop)
                        });
                    }
                    if ui.button("Power off...").clicked() {
                        self.confirm = Some(Confirm::PowerOff);
                    }
                });
            }
            Link::Connecting => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(format!("Connecting to {}...", self.host));
                    if ui.button("Cancel").clicked() {
                        self.disconnect();
                    }
                });
            }
            Link::Offline => {
                let mut chosen = None;
                match &self.found {
                    Some(found) if found.is_empty() && !self.searching => {
                        ui.label(RichText::new("None found on this network").color(DIM));
                    }
                    Some(found) => {
                        for d in found {
                            let ip = d.ip.to_string();
                            let text = format!("{}  ({ip})", d.model);
                            if ui.selectable_label(self.host == ip, text).clicked() {
                                chosen = Some(ip);
                            }
                        }
                    }
                    None => {}
                }
                if let Some(ip) = chosen {
                    self.host = ip;
                }
                let mut go = false;
                ui.horizontal(|ui| {
                    ui.label("Address");
                    let r = ui.add(
                        egui::TextEdit::singleline(&mut self.host)
                            .desired_width(130.0)
                            .hint_text("192.168.1.55"),
                    );
                    go = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    go |= ui.add(primary("Connect")).clicked();
                });
                if self.key_problem {
                    ui.label(
                        RichText::new("This firmware needs a signing key file (.pem).").color(RED),
                    );
                }
                ui.horizontal(|ui| {
                    if ui.button("Key file...").clicked() {
                        let picked =
                            rfd::FileDialog::new().add_filter("Key", &["pem", "key"]).pick_file();
                        if let Some(path) = picked {
                            self.key = Some(path);
                            self.key_problem = false;
                        }
                    }
                    let name = self.key.as_ref().and_then(|k| k.file_name());
                    match name {
                        Some(name) => ui.label(name.to_string_lossy()),
                        None => ui.label(RichText::new("default location").color(DIM)),
                    };
                });
                if go {
                    self.connect();
                }
            }
        }
    }

    fn target_section(&mut self, ui: &mut egui::Ui) {
        header(ui, "Target", |_| {});
        let mut look_up = false;
        egui::Grid::new("target").num_columns(2).show(ui, |ui| {
            ui.label("Name");
            ui.horizontal(|ui| {
                let r = ui.add(
                    egui::TextEdit::singleline(&mut self.target)
                        .desired_width(150.0)
                        .hint_text("M 42"),
                );
                if r.changed() {
                    // Never slew to the previous target's position.
                    self.ra.clear();
                    self.dec.clear();
                }
                look_up = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if self.resolving {
                    ui.spinner();
                } else {
                    look_up |= ui.button("Look up").clicked();
                }
            });
            ui.end_row();
            ui.label("RA");
            ui.add(
                egui::TextEdit::singleline(&mut self.ra).desired_width(150.0).hint_text("hours"),
            );
            ui.end_row();
            ui.label("Dec");
            ui.add(
                egui::TextEdit::singleline(&mut self.dec).desired_width(150.0).hint_text("degrees"),
            );
            ui.end_row();
        });
        if look_up && !self.resolving && !self.target.trim().is_empty() {
            self.resolving = true;
            session::resolve(self.target.trim().to_owned(), &self.out);
        }
        ui.checkbox(&mut self.lp_filter, "Light pollution filter");
        let filled = !self.ra.trim().is_empty() && !self.dec.trim().is_empty();
        let idle = self.idle();
        if ui
            .add_enabled(filled && idle, primary("Go to target"))
            .on_disabled_hover_text("Needs coordinates, and nothing else running")
            .clicked()
        {
            self.goto(false);
        }
    }

    fn capture_section(&mut self, ui: &mut egui::Ui) {
        header(ui, "Capture", |_| {});
        let stacking = self.stacking();
        ui.add_enabled_ui(!stacking, |ui| {
            ui.horizontal(|ui| {
                ui.label("Exposure");
                let text = self.exposure_s.map_or("-".into(), |s| format!("{s} s"));
                egui::ComboBox::from_id_salt("exposure").width(70.0).selected_text(text).show_ui(
                    ui,
                    |ui| {
                        for s in EXPOSURES {
                            let label = format!("{s} s");
                            if ui.selectable_value(&mut self.exposure_s, Some(s), label).changed() {
                                self.quick("Exposure", "changed", move |scope| {
                                    scope.set_exposure(s)
                                });
                            }
                        }
                    },
                );
                ui.label("Gain");
                let r = ui.add(egui::DragValue::new(&mut self.gain).range(0..=400));
                if r.drag_stopped() || r.lost_focus() {
                    let gain = self.gain;
                    self.quick("Gain", "changed", move |scope| scope.set_gain(gain).map(drop));
                }
            });
        });
        ui.horizontal(|ui| {
            let viewing = self.status.stage.as_deref() == Some("ContinuousExposure");
            let idle = self.idle();
            if stacking {
                if ui.button("Stop stacking").clicked() {
                    self.quick("Stacking", "stopped", |s| {
                        s.iscope_stop_view(Some("Stack")).map(drop)
                    });
                }
            } else if ui
                .add_enabled(viewing && idle, primary("Start stacking"))
                .on_disabled_hover_text("Go to a target or start the camera first")
                .clicked()
            {
                self.quick("Stacking", "started", |s| s.iscope_start_stack(true).map(drop));
            }
            let tip = "Live view of wherever the telescope is pointing now";
            if ui
                .add_enabled(!viewing && !stacking && idle, egui::Button::new("Start camera"))
                .on_hover_text(tip)
                .clicked()
            {
                let lp = self.lp_filter;
                self.reset_live();
                self.quick("Camera", "started", move |s| {
                    s.iscope_start_view(None, "Unknown", lp, "star", None).map(drop)
                });
            }
        });
    }

    fn mount_section(&mut self, ui: &mut egui::Ui) {
        header(ui, "Mount", |_| {});
        let idle = self.idle();
        ui.add_enabled_ui(idle, |ui| {
            ui.horizontal(|ui| {
                if ui.button("Open arm").clicked() {
                    self.operate("Open arm", |s, e| s.open_arm(e));
                }
                if ui.button("Park").clicked() {
                    self.operate("Park", |s, e| s.park(e));
                }
                let mut tracking = self.status.tracking.unwrap_or(false);
                if ui.checkbox(&mut tracking, "Tracking").changed() {
                    self.status.tracking = Some(tracking);
                    self.quick("Tracking", "changed", move |s| {
                        s.scope_set_track_state(tracking).map(drop)
                    });
                }
            });
            let mut held = None;
            ui.horizontal(|ui| {
                egui::Grid::new("pad").spacing([4.0, 4.0]).show(ui, |ui| {
                    let mut pad = |ui: &mut egui::Ui, text: &str, angle: i64| {
                        let b = egui::Button::new(text).min_size(egui::vec2(34.0, 28.0));
                        if ui.add(b).is_pointer_button_down_on() {
                            held = Some(angle);
                        }
                    };
                    ui.label("");
                    pad(ui, "⏶", 90);
                    ui.end_row();
                    pad(ui, "⏴", 180);
                    pad(ui, "⏷", 270);
                    pad(ui, "⏵", 0);
                });
                ui.vertical(|ui| {
                    ui.label(RichText::new("Hold to move").color(DIM));
                    ui.horizontal(|ui| {
                        for (i, (name, _)) in SPEEDS.iter().enumerate() {
                            ui.selectable_value(&mut self.speed, i, *name);
                        }
                    });
                });
            });
            match held {
                Some(angle) => self.nudge(angle),
                None => self.last_nudge = None,
            }
            if self.status.eq_mode == Some(true) {
                ui.horizontal(|ui| {
                    if ui.button("Polar align").clicked() {
                        self.operate("Polar alignment", |s, e| s.polar_align(true, 3, e));
                    }
                    let tip = "Measure again in place, after adjusting the tripod";
                    if ui.button("Re-measure").on_hover_text(tip).clicked() {
                        self.operate("Polar alignment", |s, e| s.polar_align(false, 3, e));
                    }
                });
            }
        });
    }

    fn focus_section(&mut self, ui: &mut egui::Ui) {
        header(ui, "Focus and dew", |_| {});
        let position = self.status.focus_position;
        ui.add_enabled_ui(self.idle(), |ui| {
            ui.horizontal(|ui| {
                if ui.button("Autofocus").clicked() {
                    self.operate("Autofocus", |s, e| s.autofocus(e));
                }
                for step in [-10, -1, 1, 10] {
                    let b = egui::Button::new(format!("{step:+}"));
                    if let (true, Some(p)) =
                        (ui.add_enabled(position.is_some(), b).clicked(), position)
                    {
                        self.status.focus_position = Some(p + step);
                        self.quick("Focus", "moved", move |s| s.move_focuser(p + step).map(drop));
                    }
                }
            });
        });
        let mut heater = self.heater.unwrap_or(false);
        if ui.checkbox(&mut heater, "Dew heater").changed() {
            self.heater = Some(heater);
            self.quick("Dew heater", "changed", move |s| {
                s.set_dew_heater(if heater { 90 } else { 0 })
            });
        }
    }

    fn right_panel(&mut self, ui: &mut egui::Ui) {
        let s = &self.status;
        header(ui, "Status", |_| {});
        egui::Grid::new("status").num_columns(2).striped(true).min_col_width(90.0).show(ui, |ui| {
            let online = matches!(self.link, Link::Online(_));
            let activity = match (s.stage.as_deref(), s.parked) {
                (Some("ContinuousExposure"), _) => Some("Live view".to_owned()),
                (Some("Stack"), _) => Some("Stacking".into()),
                (Some("AutoGoto"), _) => Some("Going to target".into()),
                (Some(other), _) if !other.is_empty() => Some(other.into()),
                (_, Some(true)) => Some("Parked".into()),
                _ => online.then(|| "Idle".into()),
            };
            row(ui, "Activity", activity);
            row(ui, "Target", s.target_name.clone());
            row(ui, "RA", s.ra.map(sky::format_ra));
            row(ui, "Dec", s.dec.map(sky::format_dec));
            row(ui, "Altitude", s.alt.map(|v| format!("{v:.1}°")));
            row(ui, "Azimuth", s.az.map(|v| format!("{v:.1}° {}", azimuth_to_compass(v))));
            row(ui, "Mount", s.eq_mode.map(|eq| if eq { "Equatorial" } else { "Alt-az" }.into()));
            row(
                ui,
                "Frames",
                s.stacked_frames.map(|n| match s.dropped_frames {
                    Some(d) if d > 0 => format!("{n} stacked, {d} dropped"),
                    _ => format!("{n} stacked"),
                }),
            );
            let total = s.stacked_frames.zip(s.exposure_ms).map(|(n, ms)| n as f64 * ms / 60_000.0);
            row(
                ui,
                "Integration",
                total.map(|m| match m >= 60.0 {
                    true => format!("{}h {:02}m", m as u64 / 60, m as u64 % 60),
                    false => format!("{m:.1} min"),
                }),
            );
            row(ui, "Gain", s.gain.map(|v| format!("{v:.0}")));
            row(ui, "Focus", s.focus_position.map(|v| v.to_string()));
            row(ui, "Tilt", s.balance_angle.map(|v| format!("{v:.2}°")));
            row(ui, "Battery", s.battery_percent.map(|v| format!("{v:.0}%")));
            row(ui, "Free space", s.free_mb.map(|v| format!("{:.1} GB", v as f64 / 1024.0)));
        });

        let mut clear = false;
        header(ui, "Log", |ui| clear = ui.small_button("Clear").clicked());
        if clear {
            self.log.clear();
        }
        egui::ScrollArea::vertical().auto_shrink(false).stick_to_bottom(true).show(ui, |ui| {
            for (time, color, text) in &self.log {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(time).color(DIM).monospace());
                    ui.label(RichText::new(text).color(*color));
                });
            }
        });
    }

    fn bottom_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_centered(|ui| {
            if let Some(o) = &self.operation {
                ui.add(egui::Spinner::new().size(16.0));
                ui.label(RichText::new(&o.name).strong());
                ui.label(format!("{} s", o.started.elapsed().as_secs()));
                ui.label(RichText::new(&o.progress).color(DIM));
                ui.ctx().request_repaint_after(Duration::from_millis(500));
            } else if let Some((color, text)) = &self.message {
                ui.add(egui::Label::new(RichText::new(text).color(*color)).truncate());
            }
        });
    }

    fn live_tab(&mut self, ui: &mut egui::Ui) {
        if let Some(live) = &self.live {
            let new: Option<Picture> = lock(&live.shared.picture).take();
            if let Some(p) = new {
                let resized = self.texture.as_ref().is_some_and(|t| t.size() != p.view.size);
                match &mut self.texture {
                    Some(t) if !resized => t.set(p.view, egui::TextureOptions::LINEAR),
                    _ => {
                        let options = egui::TextureOptions::LINEAR;
                        self.texture = Some(ui.ctx().load_texture("live", p.view, options));
                    }
                }
                self.image = Some((p.image, p.stacked));
            }
        }

        let rect = ui.available_rect_before_wrap();
        let resp = ui.allocate_rect(rect, egui::Sense::click_and_drag());
        ui.painter().rect_filled(rect, 0.0, IMAGE_BG);
        let mut scale = None;
        if let Some(tex) = &self.texture {
            let size = tex.size_vec2();
            let fit = (rect.width() / size.x).min(rect.height() / size.y);
            // Wheel zooms around the pointer, drag pans, double-click resets.
            let scroll = ui.input(|i| i.smooth_scroll_delta.y);
            if let (true, Some(p)) = (scroll != 0.0, resp.hover_pos()) {
                let zoom = (self.zoom * (scroll * 0.002).exp()).clamp(0.05, 100.0);
                let centre = rect.center() + self.offset;
                self.offset = p - (p - centre) * (zoom / self.zoom) - rect.center();
                self.zoom = zoom;
            }
            self.offset += resp.drag_delta();
            if resp.double_clicked() {
                self.zoom = 1.0;
                self.offset = Vec2::ZERO;
            }
            let area =
                egui::Rect::from_center_size(rect.center() + self.offset, size * fit * self.zoom);
            let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
            ui.painter_at(rect).image(tex.id(), area, uv, Color32::WHITE);
            scale = Some(fit * self.zoom * 100.0);
        } else {
            let text = match (&self.link, self.live_on) {
                (Link::Online(_), true) => "No image yet. Go to a target or start the camera.",
                (Link::Online(_), false) => "Live view is off",
                _ => "Not connected",
            };
            let font = egui::FontId::proportional(18.0);
            ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, text, font, DIM);
        }

        let bar = egui::Rect::from_min_size(
            rect.min + egui::vec2(8.0, 8.0),
            egui::vec2(rect.width() - 16.0, 26.0),
        );
        let mut camera = None;
        ui.allocate_new_ui(egui::UiBuilder::new().max_rect(bar), |ui| {
            ui.horizontal(|ui| {
                if ui.button("Reset view").clicked() {
                    self.zoom = 1.0;
                    self.offset = Vec2::ZERO;
                }
                let now = self.live.as_ref().map(|l| l.camera);
                if self.session().is_some() {
                    if ui.selectable_label(now == Some(Camera::Tele), "Telescope").clicked() {
                        camera = Some(Camera::Tele);
                    }
                    if ui.selectable_label(now == Some(Camera::Wide), "Wide").clicked() {
                        camera = Some(Camera::Wide);
                    }
                    if ui.selectable_label(!self.live_on, "Off").clicked() {
                        self.live_on = false;
                        self.live = None;
                    }
                }
                if self.image.is_some() && ui.button("Save image...").clicked() {
                    self.save_image();
                }
                if let (Some(scale), Some((_, stacked))) = (scale, &self.image) {
                    let kind = if *stacked { "Stacked" } else { "Single exposure" };
                    ui.label(
                        RichText::new(format!(" {kind}  {scale:.0}% "))
                            .color(Color32::WHITE)
                            .background_color(Color32::from_black_alpha(150)),
                    );
                }
            });
        });
        if let Some(camera) = camera {
            self.live_on = true;
            self.texture = None;
            self.image = None;
            self.start_live(camera);
        }
    }

    fn files_tab(&mut self, ui: &mut egui::Ui) {
        if self.session().is_none() {
            ui.centered_and_justified(|ui| ui.label(RichText::new("Not connected").color(DIM)));
            return;
        }
        let mut open = None;
        let mut refresh = false;
        egui::SidePanel::left("folders").default_width(260.0).show_inside(ui, |ui| {
            header(ui, "Folders", |ui| refresh = ui.small_button("Refresh").clicked());
            let Some(folders) = &self.folders else {
                ui.spinner();
                return;
            };
            if folders.is_empty() {
                ui.label(RichText::new("No images on the telescope").color(DIM));
            }
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                for (name, count) in folders {
                    let text = format!("{name}  ({count})");
                    if ui.selectable_label(self.folder.as_ref() == Some(name), text).clicked() {
                        open = Some(name.clone());
                    }
                }
            });
        });
        if refresh {
            self.folders = None;
            self.folder = None;
            self.files = None;
            if let Some(s) = self.session() {
                s.load_folders();
            }
        }
        if let Some(name) = open {
            self.folder = Some(name.clone());
            self.files = None;
            if let Some(s) = self.session() {
                s.load_files(name);
            }
        }

        let Some(folder) = self.folder.clone() else {
            ui.centered_and_justified(|ui| ui.label(RichText::new("Pick a folder").color(DIM)));
            return;
        };
        let mut start = false;
        let mut cancel = false;
        let names: Option<Vec<String>> = self.files.as_ref().map(|files| {
            let fits = |n: &str| n.to_ascii_lowercase().ends_with(".fit");
            let shown = files.iter().filter(|f| !self.fits_only || fits(&f.name));
            shown.map(|f| f.name.clone()).collect()
        });
        header(ui, &folder, |_| {});
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.fits_only, "FITS only");
            let running = self.download.as_ref().is_some_and(|d| d.finished.is_none());
            if let (true, Some(d)) = (running, &self.download) {
                let done = d.done as f32 / d.total.max(1) as f32;
                let text = format!("{} of {}", d.done, d.total);
                ui.add(egui::ProgressBar::new(done).desired_width(260.0).fill(BLUE).text(text));
                cancel = ui.button("Cancel").clicked();
            } else if let Some(names) = names.as_ref().filter(|n| !n.is_empty()) {
                start = ui.add(primary(&format!("Download {} files...", names.len()))).clicked();
            }
        });
        match &names {
            None => drop(ui.spinner()),
            Some(names) => {
                let height = ui.text_style_height(&egui::TextStyle::Body);
                egui::ScrollArea::vertical().auto_shrink(false).show_rows(
                    ui,
                    height,
                    names.len(),
                    |ui, rows| {
                        for name in &names[rows] {
                            ui.label(name);
                        }
                    },
                );
            }
        }
        if cancel {
            if let Some(s) = self.session() {
                s.cancel_download();
            }
        }
        if let (true, Some(names)) = (start, names) {
            let mut dialog = rfd::FileDialog::new()
                .set_title(format!("Where should the \"{folder}\" folder go?"));
            if let Some(dir) = &self.save_dir {
                dialog = dialog.set_directory(dir);
            }
            if let Some(dest) = dialog.pick_folder() {
                self.save_dir = Some(dest.clone());
                if let Link::Online(s) = &mut self.link {
                    s.download(folder, names, &dest);
                }
            }
        }
    }

    fn confirm_dialog(&mut self, ctx: &egui::Context) {
        let Some(confirm) = &self.confirm else { return };
        let (title, text, action) = match confirm {
            Confirm::NearSun(degrees) => (
                "Close to the Sun",
                format!(
                    "This target is {degrees:.0}° from the Sun. Pointing there without a solar \
                     filter can destroy the camera."
                ),
                "Slew anyway",
            ),
            Confirm::PowerOff => (
                "Power off the telescope?",
                "It has to be switched on again by hand. Park it first.".into(),
                "Power off",
            ),
        };
        let mut answer = None;
        egui::Window::new(title)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_max_width(340.0);
                ui.label(text);
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        answer = Some(false);
                    }
                    let red = egui::Button::new(RichText::new(action).color(Color32::WHITE))
                        .fill(Color32::from_rgb(170, 40, 40));
                    if ui.add(red).clicked() {
                        answer = Some(true);
                    }
                });
            });
        if let Some(yes) = answer {
            match (yes, self.confirm.take()) {
                (true, Some(Confirm::NearSun(_))) => self.goto(true),
                (true, Some(Confirm::PowerOff)) => {
                    self.quick("Power off", "shutting down", |s| s.pi_shutdown().map(drop))
                }
                _ => {}
            }
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.receive();
        egui::TopBottomPanel::bottom("bar")
            .exact_height(27.0)
            .frame(style::panel_frame(ctx))
            .show(ctx, |ui| self.bottom_bar(ui));
        egui::SidePanel::left("controls")
            .resizable(true)
            .default_width(310.0)
            .min_width(290.0)
            .frame(style::panel_frame(ctx))
            .show(ctx, |ui| self.left_panel(ui));
        egui::SidePanel::right("status")
            .resizable(true)
            .default_width(290.0)
            .frame(style::panel_frame(ctx))
            .show(ctx, |ui| self.right_panel(ui));
        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(IMAGE_BG).inner_margin(egui::Margin::same(4.0)))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.tab, Tab::Live, "Live view");
                    if ui.selectable_value(&mut self.tab, Tab::Files, "Files").clicked()
                        && self.folders.is_none()
                    {
                        if let Some(s) = self.session() {
                            s.load_folders();
                        }
                    }
                });
                match self.tab {
                    Tab::Live => self.live_tab(ui),
                    Tab::Files => self.files_tab(ui),
                }
            });
        self.confirm_dialog(ctx);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        let path = |p: &Option<PathBuf>| {
            p.as_ref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()
        };
        storage.set_string("host", self.host.clone());
        storage.set_string("key", path(&self.key));
        storage.set_string("save_dir", path(&self.save_dir));
        storage.set_string("target", self.target.clone());
        storage.set_string("ra", self.ra.clone());
        storage.set_string("dec", self.dec.clone());
    }
}
