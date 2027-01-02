use std::collections::VecDeque;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::viewport::ResizeDirection;
use eframe::egui::{self, Color32, Pos2, Rect, RichText, Sense, Vec2};
use seestar::stars::Measurement;
use seestar::stream::Image;
use seestar::{azimuth_to_compass, Camera, Discovered, Error, Event, Notice, Outcome};
use seestar::{Filter, Indicator, OutcomeState, Status, Volume};

use serde_json::{json, Value};

use crate::about::About;
use crate::align::{self, Alignment};
use crate::align_dialog::{self, Page};
use crate::catalog::{self, Catalog};
use crate::connect::{Action, ConnectDialog};
use crate::dome::{self, LastScope, SkyView, WEB_VIEW};
use crate::exe_dir_file;
use crate::files::{self, Files};
use crate::live::{lock, Latest, Live, Picture, Shared};
use crate::logfile::LogFile;
use crate::night;
use crate::review::{self, Stacks};
use crate::scripts::{self, AfterPlan, Running, Scripts, Step};
use crate::search::{self, Search};
use crate::session::{self, AlignStop, DownloadState, Msg, Outbox, Ready, Session};
use crate::settings;
use crate::sky;
use crate::store;
use crate::style::{
    self, header, primary, Icon, View, WindowButton, DIM, GREEN, IMAGE_BG, PANEL_TEXT, RED,
};
use crate::temperatures::{self, Change, Temperatures};
use crate::tip::Tip;
use crate::tonight::{self, Tonight};
use crate::tracking::{self, Trend};
use crate::weather::Reports;
use crate::web::{self, Access, Ask, Mount};
use crate::window::Place;

pub const EXPOSURES: [u32; 6] = [2, 5, 10, 20, 30, 60];
const SPEEDS: [(&str, u32); 3] = [("Slow", 60), ("Medium", 240), ("Fast", 960)];
/// Refuse to slew this close to the Sun without a confirmation.
const SUN_LIMIT_DEG: f64 = 20.0;
const LOG_LINES: usize = 300;
const IR_CUT_TIP: &str = "Best for galaxies, reflection & dark nebulae, and star clusters.";
const LP_TIP: &str = "Best for emission & planetary nebulae, supernova remnants.";
const HEATER: &str = "Dew heater";
const STEALTH: &str = "Stealth";
/// In percent, as the phone app has it.
const USUAL_HEAT: u8 = 90;
/// How long the slider for it is.
const HEAT_SLIDER: f32 = 200.0;
const VOLUME: &str = "Volume";
const INDICATOR: &str = "Indicator brightness";
const CAMERA: &str = "Camera";
const MOVE: &str = "Move";
const CAMERA_TIP: &str = "Live view of wherever the telescope is pointing now";
const STACKING: &str = "Stacking";
const ALIGNING: &str = "Polar alignment";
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

const GITHUB: &str = "https://github.com/kumbach/Scopsy";
const ISSUES: &str = "https://github.com/kumbach/Scopsy/issues";
const USER_GUIDE: &str = "https://github.com/kumbach/Scopsy/wiki";
/// Of the name in the bar: a quiet blue that still stands out from the grey.
const TITLE: Color32 = Color32::from_rgb(110, 160, 215);

const TEST_NOTICE: &str = "This is a test version";

/// The preferences as chosen in the dialog, not saved yet.
#[derive(Default)]
struct Preferences {
    /// The live preview's stacked images: raw, or else JPEG. `None` until the
    /// telescope has told.
    raw_images: Option<bool>,
    star_minutes: Option<u64>,
    phone: Option<Phone>,
    /// As typed.
    web_view: Option<String>,
    show_log: Option<bool>,
}

/// The web page, as in the dialog.
struct Phone {
    on: bool,
    ask_pin: bool,
    /// As typed, so it may be too short.
    pin: String,
    /// Where to find it.
    address: String,
}

#[derive(PartialEq, Clone, Copy)]
enum Tab {
    Live,
    Tonight,
    Sky,
    Review,
    Files,
}

/// What is shown, its value if known, and the colour.
type Reading = (&'static str, Option<String>, Color32);

fn degrees(celsius: f64) -> String {
    format!("{celsius:.1} °C")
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
    PlanNearSun(f64, Box<seestar::plan::Plan>),
    /// Seconds to use for all targets of a plan that wants different ones.
    OneExposure(u32, Box<seestar::plan::Plan>),
    PowerOff,
    Restart,
    StopCapture,
}

pub struct App {
    out: Outbox,
    inbox: Receiver<Msg>,

    link: Link,
    /// Id of the newest connection attempt.
    next_id: u64,
    /// Number of long operations so far, used as their ids.
    operations: u64,
    /// Address of the telescope last connected to, or being connected to.
    host: String,
    /// Serial number of the telescope last connected to.
    serial: Option<String>,
    /// The telescope that was connected last. Its frame is also there without it.
    last_scope: LastScope,
    /// Connect to that telescope when the app starts.
    auto_connect: bool,
    found: Option<Vec<Discovered>>,
    searching: bool,
    /// Set while Seestar / Connect... is open.
    connect_dialog: Option<ConnectDialog>,
    /// Set while Preferences... is open.
    preferences: Option<Preferences>,
    about: Option<About>,
    /// The reminder after starting that this is a test version.
    test_notice: bool,
    align_dialog: Option<Page>,
    /// Set by STOP, for operations of more than one step.
    stopped: Arc<AtomicBool>,
    /// Of the alignment that was stopped last.
    align_stop: Option<Arc<AlignStop>>,
    /// The window title as last set.
    title: String,
    window: Place,
    /// Still to be done, as eframe cannot open this window maximized.
    maximize: bool,
    /// The settings as in their file, and when they were last compared.
    written: Value,
    saved_at: Instant,
    /// The web page is wanted. `web` is missing if it could not be started.
    web_on: bool,
    web: Option<web::Server>,
    access: Access,

    status: Status,
    /// The connection is down and being re-established.
    reconnecting: bool,
    operation: Option<Operation>,
    confirm: Option<Confirm>,
    log: VecDeque<(String, Color32, String)>,
    message: Option<(Color32, String)>,
    /// The same log on disk. `None` without the app's folder.
    log_file: Option<LogFile>,
    show_log: bool,
    view: View,

    target: String,
    ra: String,
    dec: String,
    lp_filter: bool,
    /// Knows the coordinates of targets.
    catalog: Catalog,
    search: Search,
    target_dialog: bool,
    capture_dialog: bool,
    /// When stacking was asked for, until the telescope reports it.
    stack_asked: Option<Instant>,
    /// The same for the camera.
    camera_asked: Option<Instant>,
    /// The window to focus by hand is open.
    focus_window: bool,
    /// The window with the controls of the mount is open.
    mount_window: bool,

    exposure_s: Option<u32>,
    /// The choice in the capture dialog, which is sent on starting. `None` if the
    /// telescope does not have it.
    continuous: Option<bool>,
    /// How many frames a continuous capture takes, as typed. Empty for no limit.
    capture_frames: String,
    heater: Option<bool>,
    /// What the switch of the heater uses: the power that was last chosen, in percent. The
    /// telescope has no temperature to choose.
    heat: u8,
    /// Where its slider is held. It is sent when it is let go.
    heat_held: Option<u8>,
    /// It is on with that power. The telescope tells only whether it is on.
    heat_known: bool,
    temperatures: Temperatures,
    alignment: Alignment,
    /// When the user last switched it. A status from just before that must not
    /// switch it back.
    heater_set: Option<Instant>,
    /// The same for the volume and the indicator light.
    device_set: Option<Instant>,
    weather: Reports,
    speed: usize,
    /// The direction button held in this frame.
    held: Option<i64>,
    last_nudge: Option<Instant>,
    /// Since when it is held.
    held_since: Option<Instant>,
    /// A move did not work, so the button has to be pressed again.
    move_failed: bool,
    /// When STOP was last pressed, here or on a phone.
    stop_pressed: Option<Instant>,

    tab: Tab,
    sky: SkyView,
    tonight: Tonight,
    /// The app's folder.
    home: Option<PathBuf>,
    /// Why plans cannot be saved, once the user has been told.
    save_problem: Option<String>,
    live: Option<Live>,
    scripts: Scripts,
    running_scripts: Vec<Arc<Running>>,
    /// The user wanted to exit while a script was running, and is told why not.
    exit_refused: bool,
    /// What runs when the plan completes.
    after_plan: Arc<AfterPlan>,
    stacks: Stacks,
    /// Name, start and end of the targets of the plan that was sent last.
    sent: Vec<(String, i64, i64)>,
    measuring: tracking::Schedule,
    /// Minutes between two measurements of the stars.
    star_minutes: u64,
    pattern: String,
    texture: Option<egui::TextureHandle>,
    /// When the image on screen arrived.
    image_at: Option<Instant>,
    image: Option<(Image, bool)>,
    /// Relative to the size at which the whole image fits.
    zoom: f32,
    /// Keep the image covering the view, also when the view changes its size.
    fill: bool,
    offset: Vec2,

    files: Files,
    save_dir: Option<PathBuf>,
    download: Option<DownloadState>,
}

impl App {
    /// Settings, plans, targets and the signing key are in `folder`.
    pub fn new(ctx: &egui::Context, saved: Option<&Value>, folder: Option<PathBuf>) -> Self {
        style::apply(ctx);
        let (tx, inbox) = channel();
        let saved = saved.cloned().unwrap_or_default();
        let text = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(str::to_owned);
        if let Some(zoom) = saved["window"]["zoom"].as_f64() {
            ctx.set_zoom_factor(zoom.clamp(0.5, 3.0) as f32);
        }
        for (panel, group, key) in PANELS {
            if let Some(size) = saved[group][key].as_f64() {
                let rect = Rect::from_min_size(Pos2::ZERO, Vec2::splat(size as f32));
                let state = egui::containers::panel::PanelState { rect };
                ctx.data_mut(|d| d.insert_persisted(egui::Id::new(panel), state));
            }
        }
        let mut app = App {
            out: Outbox { tx, ctx: ctx.clone() },
            inbox,
            link: Link::Offline,
            next_id: 1,
            operations: 0,
            host: text(&saved["telescope"]["address"]).unwrap_or_default(),
            serial: text(&saved["telescope"]["serial"]),
            last_scope: LastScope::load(&saved["telescope"]),
            auto_connect: saved["telescope"]["connect_at_start"] == true,
            found: None,
            searching: false,
            connect_dialog: None,
            preferences: None,
            about: None,
            test_notice: false,
            align_dialog: None,
            stopped: Default::default(),
            align_stop: None,
            title: String::new(),
            window: Place::load(&saved["window"]),
            maximize: saved["window"]["maximized"] == true,
            written: saved.clone(),
            saved_at: Instant::now(),
            web_on: saved["phone_page"]["on"] == true,
            web: None,
            access: Access::load(&saved["phone_page"]).unwrap_or_else(Access::new),
            status: Status::default(),
            reconnecting: false,
            operation: None,
            confirm: None,
            log: VecDeque::new(),
            log_file: folder.as_deref().map(LogFile::new),
            message: None,
            show_log: saved["log"]["show"] != false,
            view: View::from_name(saved["theme"].as_str().unwrap_or_default()),
            target: String::new(),
            ra: String::new(),
            dec: String::new(),
            lp_filter: false,
            // Tests have no exe with a catalog next to it.
            catalog: Catalog::open(&match cfg!(test) {
                true => Path::new(env!("CARGO_MANIFEST_DIR")).join(catalog::FILE),
                false => exe_dir_file(catalog::FILE),
            }),
            search: Search::default(),
            target_dialog: false,
            capture_dialog: false,
            stack_asked: None,
            camera_asked: None,
            focus_window: false,
            mount_window: false,
            exposure_s: None,
            continuous: None,
            capture_frames: String::new(),
            heater: None,
            heat: saved["dew_heater"]["power"]
                .as_u64()
                .filter(|p| (10..=100).contains(p))
                .map_or(USUAL_HEAT, |p| (p / 10 * 10) as u8),
            heat_held: None,
            heat_known: false,
            temperatures: Temperatures::default(),
            alignment: Alignment::default(),
            heater_set: None,
            device_set: None,
            weather: Reports::default(),
            speed: 1,
            held: None,
            last_nudge: None,
            held_since: None,
            move_failed: false,
            stop_pressed: None,
            tab: Tab::Live,
            scripts: Scripts::new(folder.as_deref()),
            running_scripts: Vec::new(),
            exit_refused: false,
            after_plan: Arc::new(AfterPlan::load(folder.as_deref())),
            stacks: Stacks::load(folder.as_deref()),
            sent: Vec::new(),
            sky: SkyView::load(&saved["sky"]),
            tonight: Tonight::load(&saved["plan"], folder.clone()),
            home: folder,
            save_problem: None,
            live: None,
            measuring: Default::default(),
            star_minutes: saved["star_measurement_minutes"]
                .as_u64()
                .filter(|m| tracking::MINUTES.contains(m))
                .unwrap_or(tracking::DEFAULT_MINUTES),
            pattern: "GR".into(),
            texture: None,
            image_at: None,
            image: None,
            zoom: 1.0,
            fill: false,
            offset: Vec2::ZERO,
            files: Files::default(),
            save_dir: text(&saved["captures"]["download_to"])
                .map(PathBuf::from)
                .filter(|p| p.is_dir()),
            download: None,
        };
        if let Some(file) = &mut app.log_file {
            // A problem with the file shows with the first message.
            let _ = file.write(false, concat!("Scopsy ", env!("CARGO_PKG_VERSION"), " started"));
        }
        if app.web_on {
            app.start_web();
        }
        if app.auto_connect && !app.host.is_empty() {
            app.connect_last();
        }
        app
    }

    /// Remind the user after starting that this is a test version.
    pub fn show_test_notice(&mut self) {
        self.test_notice = true;
    }

    /// Tell the user about a problem from before there was a window.
    pub fn warn(&mut self, problem: String) {
        self.say(RED, problem);
    }

    /// Let phones on the network watch.
    fn start_web(&mut self) {
        // Tests stay on this computer, or Windows would ask about its firewall.
        let at = match cfg!(test) {
            true => (Ipv4Addr::LOCALHOST, 0),
            false => (Ipv4Addr::UNSPECIFIED, web::PORT),
        };
        match web::Server::start(at.into(), self.access.clone(), self.out.ctx.clone()) {
            Ok(server) => {
                self.say(GREEN, format!("Phone page is on at {}", self.web_address(server.port)));
                self.web = Some(server);
            }
            Err(e) => self.say(RED, format!("Could not start the phone page: {e}")),
        }
    }

    fn web_address(&self, port: u16) -> String {
        let own = web::own_address(self.session().map(|s| s.scope.ip()));
        let own = own.map_or("<this computer's address>".into(), |ip| ip.to_string());
        format!("http://{own}:{port}")
    }

    /// Do what phones have asked for.
    fn answer_phones(&mut self) {
        for question in self.web.as_ref().map(|w| w.questions()).unwrap_or_default() {
            match question.ask {
                Ask::Stop if self.session().is_none() => question.answer(409, "not connected"),
                Ask::Stop => {
                    self.note(PANEL_TEXT, "Stop was pressed on a phone");
                    self.stop();
                    question.answer(200, "ok");
                }
                Ask::Review => {
                    let planned = self.planned_target();
                    question.answer(200, self.stacks.completed(planned.as_deref()).to_string());
                }
                Ask::Level => {
                    question.answer(200, self.level_now().to_string());
                }
                Ask::Plans => {
                    let now = chrono::Utc::now().timestamp();
                    let old = self.status.device.firmware_int.is_some_and(|v| v < 2900);
                    let exposure = self.exposure_s.filter(|_| self.session().is_some());
                    let plans = self.tonight.for_phones(now, exposure, old);
                    question.answer(200, plans.to_string());
                }
                Ask::StartPlan { ref name, ref agreed } => {
                    let (status, text) = self.start_from_phone(name, agreed);
                    question.answer(status, text);
                }
                Ask::Mount(mount) => match self.mount_problem(mount) {
                    Some(problem) => question.answer(409, problem),
                    None => {
                        self.mount(mount);
                        question.answer(200, "ok");
                    }
                },
            }
        }
    }

    /// Start a saved plan, or answer with a question. `agreed` are those the user has said
    /// yes to, word for word.
    fn start_from_phone(&mut self, name: &str, agreed: &[String]) -> (u16, String) {
        if let Some(problem) = self.goto_blocked() {
            return (409, problem.into());
        }
        let now = chrono::Utc::now().timestamp();
        let options = self.status.device.firmware_int.is_some_and(|v| v >= 2900);
        let tonight::Ready { mut plan, sun, save_frames, scripts } =
            match self.tonight.ready_plan(name, now, options) {
                Ok(ready) => ready,
                Err(problem) => return (409, problem),
            };
        let asks = |question: &String| !agreed.contains(question);
        if let Some(question) = Some(plan_near_sun(sun)).filter(|q| sun < SUN_LIMIT_DEG && asks(q))
        {
            return (428, question);
        }
        let exposure = match self.exposure_for(&plan) {
            Ok(exposure) => exposure,
            Err(seconds) => {
                let question = one_exposure(seconds);
                if asks(&question) {
                    return (428, question);
                }
                plan.targets.iter_mut().for_each(|t| t.set_exposure(seconds));
                Some(seconds)
            }
        };
        self.note(PANEL_TEXT, format!("The plan {name} was started on a phone"));
        self.send_plan(plan, exposure, save_frames, scripts);
        (200, "ok".into())
    }

    /// The level as it is known, and a newer one is on its way if it is due.
    fn level_now(&mut self) -> Value {
        let now = Instant::now();
        let online = self.session().is_some() && !self.reconnecting;
        if online && self.alignment.ask_level(now) {
            if let Some(s) = self.session() {
                s.read_level();
            }
        }
        self.alignment.level(now)
    }

    /// How the polar alignment is, for the web page and the dialogs.
    fn alignment_state(&self) -> Value {
        let usable = self.session().is_some() && !self.reconnecting;
        json!({
            "eq": self.status.eq_mode.filter(|_| usable),
            "tilt_for_pole": self.tonight.site().map(|s| align::tilt_for_pole(s.lat)),
            "running": self.aligning(),
            "measured": self.alignment.measured(self.aligning(), Instant::now()),
            "accepted": self.alignment.accepted(),
        })
    }

    /// Why a phone cannot do this now. The window locks its own buttons.
    fn mount_problem(&self, mount: Mount) -> Option<&'static str> {
        // Someone else may still hold a button.
        let stopped = self.stop_pressed.is_some_and(|t| t.elapsed() < Duration::from_secs(2));
        match () {
            _ if self.session().is_none() => Some("Not connected to a telescope"),
            _ if self.reconnecting => Some("The connection to the telescope is down"),
            _ if matches!(mount, Mount::Heater(_) | Mount::Volume(_) | Mount::Indicator(_)) => None,
            // These end whatever it is doing, and the phone has said so.
            _ if matches!(mount, Mount::Restart | Mount::PowerOff) => None,
            _ if matches!(mount, Mount::EndAlign { .. }) => match self.aligning() {
                false => Some("No alignment is running"),
                true if mount == (Mount::EndAlign { accept: true })
                    && !self.alignment.repeats() =>
                {
                    Some("The error is not known yet")
                }
                true => None,
            },
            _ if !self.idle() => Some("The telescope is busy"),
            _ if stopped && matches!(mount, Mount::Move { .. }) => Some("Stopped"),
            _ if mount == Mount::Camera && self.camera_on() => Some("The camera is already on"),
            _ => None,
        }
    }

    /// What the web page shows.
    fn web_state(&self) -> serde_json::Value {
        let color = |c: Color32| format!("#{:02x}{:02x}{:02x}", c.r(), c.g(), c.b());
        let online = self.session().is_some();
        let device = &self.status.device;
        let model = device.model.as_deref().unwrap_or("Seestar");
        let progress = match (&self.operation, &self.link) {
            (Some(o), _) => Some(format!("{}: {}", o.name, o.progress)),
            (_, Link::Connecting) => Some("Connecting...".into()),
            _ => self.message.as_ref().map(|m| m.1.clone()),
        };
        let problem = match () {
            _ if self.reconnecting => Some("The connection to the telescope is down"),
            _ if !online => Some("Not connected to a telescope"),
            _ => None,
        };
        // The page has buttons for what makes up stealth.
        let readings = self.readings().into_iter().filter(|r| r.0 != STEALTH);
        let readings = readings.chain(self.weather_readings());
        let (scope, sensor) = self.temperatures.changes(Instant::now());
        let readings: Vec<_> = readings
            .map(|(label, value, c)| {
                let change = match label {
                    "Scope temp" => scope,
                    "Sensor temp" => sensor,
                    _ => None,
                };
                json!([label, value, color(c), change.map(Change::name)])
            })
            .collect();
        let log = self.log.iter().rev().take(50);
        let trend = (self.star_minutes > 0).then(|| {
            let running = self.stacking();
            json!({
                "chart": self.stacks.trend().and_then(Trend::for_web),
                "problem": self.trend_problem(),
                "empty": tracking::nothing_yet(running),
                "running": running,
            })
        });
        let usable = online && !self.reconnecting;
        json!({
            "name": online.then(|| device.name.as_deref().unwrap_or(model)),
            "model": model,
            "online": online,
            "camera": self.camera_on(),
            "progress": progress,
            "trend": trend,
            "mount": {
                "ready": usable && self.idle(),
                "tracking": self.status.tracking.unwrap_or(false),
                "eq": self.status.eq_mode == Some(true),
                "heater": self.heater_text().filter(|_| usable),
                "heat": self.heat,
                "volume": self.status.volume.filter(|_| usable).map(Volume::name),
                "indicator": self.status.indicator.filter(|_| usable).map(Indicator::name),
            },
            "alignment": self.alignment_state(),
            "plan_blocked": self.goto_blocked(),
            "problem": problem,
            "readings": readings,
            "details": self.details(),
            "times": self.target_times(chrono::Utc::now().timestamp()),
            "log": log.map(|(time, c, text)| json!([time, text, color(*c)])).collect::<Vec<_>>(),
        })
    }

    /// The web page shows no image either once the camera is off.
    fn web_images(&self) -> Option<Arc<Shared>> {
        self.live.as_ref().filter(|_| self.camera_on()).map(|l| l.shared.clone())
    }

    fn session(&self) -> Option<&Session> {
        match &self.link {
            Link::Online(s) => Some(s),
            _ => None,
        }
    }

    fn stacking(&self) -> bool {
        self.status.running_stage() == Some("Stack")
    }

    /// Stacking, or about to: the telescope reports it only every few seconds.
    fn capturing(&self) -> bool {
        self.stacking() || self.stack_asked.is_some_and(|t| t.elapsed() < Duration::from_secs(8))
    }

    /// The camera is in use, so there are images or there will be soon.
    fn camera_on(&self) -> bool {
        let views = ["Autofocus", ALIGNING];
        self.status.running_stage().is_some()
            || self.plan_running()
            || self.camera_asked.is_some_and(|t| t.elapsed() < Duration::from_secs(8))
            || self.operation.as_ref().is_some_and(|o| views.contains(&o.name.as_str()))
    }

    fn aligning(&self) -> bool {
        self.operation.as_ref().is_some_and(|o| o.name == ALIGNING)
    }

    /// Nothing is running that a slew or focus change would spoil.
    fn idle(&self) -> bool {
        self.operation.is_none() && !self.capturing() && !self.plan_running()
    }

    /// The telescope is working through a plan, moving by itself.
    fn plan_running(&self) -> bool {
        self.status.plan_state.as_deref() == Some("working")
    }

    /// What the plan that is running is working on.
    fn planned_target(&self) -> Option<String> {
        self.plan_running().then(|| self.status.target_name.clone().unwrap_or_default())
    }

    /// When the target of the plan starts and ends, and how long that still takes.
    /// Without a plan only the start is known.
    fn target_times(&self, now: i64) -> Option<String> {
        let planned = self.planned_target().and_then(|name| {
            let sent = self.sent.iter().filter(|t| t.0 == name).map(|t| (t.1, t.2));
            // After a restart of the app, the plan that is open may be the one.
            sent.chain(self.tonight.times(&name, now)).find(|t| (t.0..t.1).contains(&now))
        });
        match planned {
            Some((start, end)) => {
                // The last minute counts until it is over.
                let left = tonight::hours_minutes(end - now + 59);
                Some(format!("{} to {}, {left} left", night::clock(start), night::clock(end)))
            }
            None => {
                let start = self.stacks.started().filter(|_| self.stacking())?;
                Some(format!("Started {}", night::clock(start)))
            }
        }
    }

    fn note(&mut self, color: Color32, text: impl Into<String>) {
        let text = text.into();
        let time = chrono::Local::now().format("%H:%M:%S").to_string();
        let written = self.log_file.as_mut().map_or(Ok(()), |f| f.write(color == RED, &text));
        self.log.push_back((time.clone(), color, text));
        if let Err(e) = written {
            // Said once: without the file until the next start.
            self.log_file = None;
            self.log.push_back((time, RED, format!("Could not write the log file: {e}")));
        }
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

    fn open_connect_dialog(&mut self) {
        self.connect_dialog = Some(ConnectDialog::new(&self.host));
        // A pending question must not end up applying to another telescope.
        self.confirm = None;
        self.search_afresh();
    }

    /// Search without showing earlier results, which may be out of date.
    fn search_afresh(&mut self) {
        self.found = None;
        if !self.searching {
            self.searching = true;
            session::find(&self.out);
        }
    }

    fn key_file(&self) -> PathBuf {
        store::key_file(self.home.as_deref(), exe_dir_file("seestar.pem"))
    }

    fn connect(&mut self, host: String) {
        self.disconnect();
        self.host = host.clone();
        self.next_id += 1;
        self.link = Link::Connecting;
        self.message = None;
        session::connect(self.next_id, host, self.key_file(), &self.out);
    }

    /// To the same telescope as the last time, also if its address changed.
    fn connect_last(&mut self) {
        self.next_id += 1;
        self.link = Link::Connecting;
        let (serial, host) = (self.serial.clone(), self.host.clone());
        session::connect_last(self.next_id, serial, host, self.key_file(), &self.out);
    }

    fn disconnect(&mut self) {
        self.next_id += 1; // whatever is still in flight is now out of date
        self.link = Link::Offline;
        self.live = None;
        self.stacks.disconnect();
        self.write_files();
        self.status = Status::default();
        self.reconnecting = false;
        self.operation = None;
        self.files = Files::default();
        self.download = None;
        self.exposure_s = None;
        self.continuous = None;
        self.stack_asked = None;
        self.camera_asked = None;
        self.measuring.restart();
        self.heater = None;
        self.heat_known = false;
        self.temperatures = Temperatures::default();
        self.alignment = Alignment::default();
    }

    fn connected(&mut self, id: u64, ready: Ready) {
        let ip = ready.scope.ip();
        self.exposure_s = ready.exposure_s;
        self.continuous = ready.continuous;
        self.heater = ready.heater;
        self.heater_set = None;
        self.device_set = None;
        self.pattern = ready.debayer_pattern;
        self.status = ready.status;
        self.host = ready.host;
        self.serial = self.status.device.serial.clone();
        self.link =
            Link::Online(Session::new(id, ready.scope, self.out.clone(), self.after_plan.clone()));
        let model = self.status.device.model.clone().unwrap_or("telescope".into());
        let firmware = self.status.device.firmware.clone().unwrap_or("unknown".into());
        self.say(GREEN, format!("Connected to {model} at {ip}, firmware {firmware}"));
        self.start_live();
        if let Some(s) = self.session() {
            s.load_location();
        }
        self.tab = Tab::Live;
    }

    fn start_live(&mut self) {
        self.live = None;
        if let Some(s) = self.session() {
            let (ip, pattern) = (s.scope.ip(), self.pattern.clone());
            self.live = Some(Live::start(ip, Camera::Tele, pattern, self.out.ctx.clone()));
        }
    }

    fn reset_live(&self) {
        if let Some(live) = &self.live {
            live.reset();
        }
    }

    // ── messages from the background ────────────────────────────────────

    fn receive(&mut self) {
        // A script can print without end, and the window has to go on: STOP is in it.
        let began = Instant::now();
        loop {
            if began.elapsed() > Duration::from_millis(50) {
                self.out.ctx.request_repaint();
                break;
            }
            let Ok(msg) = self.inbox.try_recv() else { break };
            let current = self.session().map(|s| s.id);
            match msg {
                Msg::Found(result) => {
                    self.searching = false;
                    match result {
                        Ok(found) => self.found = Some(found),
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
                        let reason = match e {
                            Error::KeyRequired => format!(
                                "this firmware needs a signing key, expected at {}",
                                self.key_file().display()
                            ),
                            e => e.to_string(),
                        };
                        self.say(RED, format!("Could not connect: {reason}"));
                    }
                }
                Msg::Location(id, Some((lat, lon))) if current == Some(id) => {
                    self.tonight.telescope_at(lat, lon);
                }
                Msg::Status(id, status) if current == Some(id) => {
                    let before = (self.status.volume, self.status.indicator);
                    self.status = *status;
                    if self.device_set.is_some_and(|t| t.elapsed() < Duration::from_secs(6)) {
                        (self.status.volume, self.status.indicator) = before;
                    }
                    let s = &self.status;
                    let (scope, sensor) = (s.temperature_c, s.sensor_temperature_c);
                    self.temperatures.add(Instant::now(), scope, sensor);
                    if self.stacking() {
                        self.stack_asked = None;
                    }
                    if self.heater_set.is_none_or(|t| t.elapsed() > Duration::from_secs(6)) {
                        self.heater = self.status.dew_heater.or(self.heater);
                        self.heat_known &= self.heater == Some(true);
                    }
                }
                Msg::Measured(id, stack, at, result) if current == Some(id) => {
                    if stack == self.measuring.stack {
                        self.measured(at, result);
                    }
                }
                Msg::Level(id, tilt) if current == Some(id) => {
                    self.alignment.level_answered(Instant::now(), tilt);
                }
                Msg::Weather(site, result) => {
                    if let Some(e) = self.weather.answer(site, Instant::now(), result) {
                        self.note(DIM, format!("No weather from Open-Meteo: {e}"));
                    }
                }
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
                        Err(text) => {
                            if name == STACKING {
                                self.stack_asked = None;
                            }
                            if name == MOVE {
                                self.move_failed = true;
                            }
                            if name == CAMERA {
                                self.camera_asked = None;
                            }
                            if [VOLUME, INDICATOR, STEALTH].contains(&name.as_str()) {
                                self.device_set = None; // the next status has the real one
                            }
                            if name == HEATER {
                                self.heater_set = None;
                                self.heater = self.status.dew_heater;
                                self.heat_known = false;
                            }
                            self.say(RED, format!("{name}: {text}"));
                        }
                    }
                }
                Msg::ScriptStarted(script) => {
                    self.note(PANEL_TEXT, format!("{}: started", script.name));
                    self.running_scripts.push(script);
                }
                Msg::ScriptEnded(script) => {
                    self.running_scripts.retain(|s| !Arc::ptr_eq(s, &script));
                }
                Msg::Printed(name, text) => self.note(PANEL_TEXT, format!("{name}: {text}")),
                Msg::ScriptDone(name, Ok(text)) => self.say(GREEN, format!("{name}: {text}")),
                Msg::ScriptDone(name, Err(text)) => self.say(RED, format!("{name}: {text}")),
                Msg::ExposureRejected { session, wanted, actual } if current == Some(session) => {
                    // Leave it alone if another one was picked meanwhile.
                    if self.exposure_s == Some(wanted) {
                        self.exposure_s = actual;
                    }
                }
                Msg::Folders(id, result) if current == Some(id) => match result {
                    Ok(folders) => {
                        let actions = self.files.folders_loaded(folders);
                        self.files_actions(actions);
                    }
                    Err(e) => {
                        self.files.folders_loaded(Vec::new());
                        self.say(RED, format!("Folders: {e}"));
                    }
                },
                Msg::Files(id, folder, result) if current == Some(id) => {
                    let files = result.unwrap_or_else(|e| {
                        self.say(RED, format!("{folder}: {e}"));
                        Vec::new()
                    });
                    self.files.files_loaded(&folder, files);
                }
                Msg::Deleted(id, folder, result) if current == Some(id) => {
                    let ok = result.is_ok();
                    match result {
                        Ok(n) => self.say(GREEN, format!("{folder}: {} deleted", files::images(n))),
                        Err(e) => self.say(RED, format!("Could not delete from {folder}: {e}")),
                    }
                    // Some may be gone even after an error.
                    let actions = self.files.deleted(&folder, ok);
                    self.files_actions(actions);
                }
                Msg::Picture(id, path, picture) if current == Some(id) => {
                    let texture = picture.map(|p| {
                        let picture = egui::ImageData::Color(self.view.picture(p));
                        self.out.ctx.load_texture(&path, picture, Default::default())
                    });
                    self.files.picture_loaded(path, texture);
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
                // The telescope ends it when the connection is lost.
                if self.aligning() {
                    self.stopped.store(true, Ordering::Release);
                    self.operation = None;
                }
                self.say(RED, format!("Connection lost ({reason}). Reconnecting..."));
            }
            Notice::Event(e) => {
                if let ("ViewPlan", Some(state)) = (e.name.as_str(), e.state()) {
                    self.status.plan_state = Some(state.to_owned());
                }
                let again = self.alignment.repeats() && self.aligning();
                self.alignment.event(&e, Instant::now());
                let fresh = e.state() != Some("working")
                    && !(again && ["EqModePA", "3PPA", "PlateSolve"].contains(&e.name.as_str()));
                let result = e.name == "EqModePA" || e.state().and_then(align::step).is_some();
                if let Some(file) = self.log_file.as_mut().filter(|_| again && result) {
                    // If this fails, the next note says so.
                    drop(file.write(false, &measuring(&e)));
                }
                if (fresh || e.error().is_some() && !again) && !QUIET.contains(&e.name.as_str()) {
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

    fn quick<F>(&self, name: &str, done: impl Into<String>, job: F)
    where
        F: FnOnce(&seestar::Seestar) -> seestar::Result<()> + Send + 'static,
    {
        let done = done.into();
        if let Some(s) = self.session() {
            s.run(None, name, move |scope, _| job(scope).map(|_| done));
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
        self.stopped = Default::default();
        let (stopped, continuous) = (self.stopped.clone(), self.continuous);
        let (frames, limit) = self.limit_wanted();
        self.operate(&format!("Go to {name}"), move |s, on_event| {
            // Of an earlier capture.
            *lock(&limit) = None;
            // Before going there: the telescope may start capturing when it arrives.
            if let Some(on) = continuous {
                s.set_continuous_capture(on)?;
            }
            if stopped.load(Ordering::Acquire) {
                return Err(Error::Protocol("stopped".into()));
            }
            *lock(&limit) = frames;
            let result = s.goto_target(&name, ra, dec, lp, on_event).and_then(|outcome| {
                if continuous == Some(true) && outcome.is_complete() {
                    session::capture_on_arrival(s, &stopped)?;
                }
                Ok(outcome)
            });
            // Not if only the answer is lost: it may capture all the same.
            let refused = matches!(&result, Err(Error::Command { .. } | Error::Protocol(_)));
            if refused || result.as_ref().is_ok_and(|o| !o.is_complete()) {
                *lock(&limit) = None;
            }
            result
        });
    }

    /// What the general exposure has to be for a plan, if it matters: the telescope uses
    /// one for all targets. If they want different ones, the error is the first of them.
    fn exposure_for(&self, plan: &seestar::plan::Plan) -> Result<Option<u32>, u32> {
        let chosen: Vec<_> = plan.targets.iter().map(|t| t.exposure()).collect();
        let used: Vec<_> = chosen.iter().map(|&e| e.or(self.exposure_s)).collect();
        let first = used.iter().flatten().next().copied();
        match first {
            Some(first) if chosen.iter().any(|e| e.is_some()) => {
                match used.iter().all(|&e| e == Some(first)) {
                    true => Ok(Some(first)),
                    false => Err(first),
                }
            }
            _ => Ok(None),
        }
    }

    /// Start a plan, or ask first if its targets want different exposures.
    fn start_plan(&mut self, plan: seestar::plan::Plan) {
        match self.exposure_for(&plan) {
            Ok(exposure) => {
                let scripts = self.tonight.scripts.clone();
                self.send_plan(plan, exposure, self.tonight.save_frames, scripts)
            }
            Err(first) => self.confirm = Some(Confirm::OneExposure(first, Box::new(plan))),
        }
    }

    /// `scripts` are what runs when the plan completes.
    fn send_plan(
        &mut self,
        plan: seestar::plan::Plan,
        exposure: Option<u32>,
        save_frames: bool,
        scripts: Vec<Step>,
    ) {
        if self.session().is_none() {
            return;
        }
        for Step { script: name, .. } in &scripts {
            if !self.scripts.path(name).is_some_and(|p| p.is_file()) {
                let text = format!("The script {name} is not there to run after the plan");
                self.note(style::AMBER, text);
            }
        }
        self.after_plan.set(&plan.plan_name, scripts, plan.park_at_end == Some(true));
        let Some(s) = self.session() else { return };
        let times = night::planned_times(&plan, chrono::Utc::now().timestamp());
        s.start_plan(plan, exposure, save_frames);
        self.sent = times;
        self.reset_live();
        // Locks moving and focusing at once; the next status corrects it if
        // the telescope refuses.
        self.status.plan_state = Some("working".into());
        self.exposure_s = exposure.or(self.exposure_s);
    }

    fn stop(&mut self) {
        self.stop_pressed = Some(Instant::now());
        self.stopped.store(true, Ordering::Release);
        if let Some(s) = self.session() {
            *lock(&s.limit) = None;
        }
        self.stack_asked = None;
        self.camera_asked = None;
        let was = self.operation.take().map(|o| o.name);
        let plan = self.plan_running();
        self.reset_live();
        self.say(style::PANEL_TEXT, "Stopping...");
        let align_stop = was.as_deref().filter(|name| *name == ALIGNING);
        let align_stop = align_stop.map(|_| Arc::new(AlignStop::default()));
        if align_stop.is_some() {
            self.align_stop = align_stop.clone();
        }
        if let Some(s) = self.session() {
            let stop = move |scope: &seestar::Seestar| {
                // First, or the plan could carry on with its next target.
                if plan {
                    drop(scope.stop_view_plan());
                }
                // These two are not views, so they have their own commands.
                match was.as_deref() {
                    Some("Autofocus") => drop(scope.stop_auto_focuse()),
                    Some(ALIGNING) => drop(scope.stop_polar_align()),
                    _ => {}
                }
                scope.iscope_stop_view(None).map(|_| "done".to_owned())
            };
            s.run(None, "Stop", move |scope, _| match align_stop {
                Some(a) => a.send(scope, || stop(scope)),
                None => stop(scope),
            });
        }
    }

    /// Move while a direction button is held. Each command lasts one second,
    /// so the telescope stops by itself soon after the button is released.
    /// After STOP, here or on a phone, or a problem it has to be pressed again.
    fn nudge(&mut self, angle: i64) {
        let since = *self.held_since.get_or_insert_with(Instant::now);
        let over = self.move_failed || self.stop_pressed.is_some_and(|t| t > since);
        let due = self.last_nudge.is_none_or(|t| t.elapsed() > Duration::from_millis(700));
        if due && !over {
            self.last_nudge = Some(Instant::now());
            self.mount(Mount::Move { angle, speed: self.speed });
        }
        self.out.ctx.request_repaint_after(Duration::from_millis(100));
    }

    /// Use the mount, from the window or from a phone.
    fn mount(&mut self, mount: Mount) {
        match mount {
            Mount::OpenArm => self.operate("Open arm", |s, e| s.open_arm(e)),
            Mount::Park => self.operate("Park", |s, e| s.park(e)),
            Mount::Track(on) => {
                self.status.tracking = Some(on);
                self.quick("Tracking", "changed", move |s| s.scope_set_track_state(on).map(drop));
            }
            Mount::Heater(power) => self.set_heater(power),
            Mount::Volume(volume) => self.set_volume(volume),
            Mount::Indicator(indicator) => self.set_indicator(indicator),
            Mount::Camera => self.start_camera(),
            Mount::Restart => self.restart_telescope(),
            Mount::PowerOff => self.power_off(),
            Mount::PolarAlign { restart, live } => {
                self.alignment.start(live);
                self.stopped = Default::default();
                let stopped = self.stopped.clone();
                let before = self.align_stop.clone();
                self.operate(ALIGNING, move |s, e| {
                    if let Some(before) = before {
                        before.wait(&stopped);
                    }
                    match live {
                        true => session::keep_aligning(s, &stopped, restart, e),
                        false if stopped.load(Ordering::Acquire) => {
                            Err(Error::Protocol("stopped".into()))
                        }
                        false => s.polar_align(restart, 3, e),
                    }
                })
            }
            Mount::EndAlign { accept } => {
                let total = self.alignment.accept().filter(|_| accept);
                self.stop();
                if let Some(total) = total {
                    self.say(GREEN, format!("Polar alignment done, total error {total:.2}°"));
                } else {
                    self.alignment.start(false);
                }
            }
            Mount::Move { angle, speed } => {
                let speed = SPEEDS[speed].1;
                if let Some(s) = self.session() {
                    s.run(None, MOVE, move |scope, _| {
                        scope.scope_speed_move(angle, speed, 1).map(|_| String::new())
                    });
                }
            }
        }
    }

    fn restart_telescope(&self) {
        self.quick("Restart", "the telescope is restarting", |s| gone(s.pi_reboot()));
    }

    fn power_off(&self) {
        self.quick("Power off", "shutting down", |s| gone(s.pi_shutdown()));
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

/// After a restart or power off the telescope may be gone before it answers.
fn gone(answer: seestar::Result<Value>) -> seestar::Result<()> {
    match answer {
        Err(Error::ConnectionLost { .. }) => Ok(()),
        other => other.map(drop),
    }
}

/// For the log file only: what came after the first result of a polar alignment.
fn measuring(e: &Event) -> String {
    let mut text = format!("Alignment update: {} {}", e.name, e.state().unwrap_or("-"));
    if let Some(ms) = e.data["lapse_ms"].as_f64() {
        text += &format!(" after {:.1} s", ms / 1000.0);
    }
    let total = e.data["total"].as_f64().or(e.data["pa_error"]["total"].as_f64());
    if let Some(total) = total {
        text += &format!(", error {total:.3}°");
    }
    text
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
        "ViewPlan" => "Plan",
        "EqModePA" | "3PPA" => "Polar alignment",
        other => other,
    };
    let state = e.state().unwrap_or("");
    let state = align::step(state).filter(|_| e.name == "3PPA").unwrap_or(state);
    let mut text = format!("{name} {state}").trim_end().to_owned();
    if let Some(error) = e.error() {
        text += &format!(": {error}");
    }
    text
}

/// A menu to choose one of a few. Returns a new choice.
fn choice<T: Copy + PartialEq, const N: usize>(
    ui: &mut egui::Ui,
    name: &str,
    enabled: bool,
    current: Option<T>,
    choices: [(&str, T); N],
) -> Option<T> {
    let mut chosen = None;
    ui.add_enabled_ui(enabled, |ui| {
        ui.menu_button(name, |ui| {
            for (text, value) in choices {
                if ui.radio(current == Some(value), text).clicked() {
                    ui.close_menu();
                    chosen = (current != Some(value)).then_some(value);
                }
            }
        });
    });
    chosen
}

/// Panels that the user can resize, and where the settings have their size.
const PANELS: [(&str, &str, &str); 2] =
    [("log", "log", "height"), ("folders", "captures", "folders_width")];
const SAVE_EVERY: Duration = Duration::from_secs(30);

/// In the corner where Windows has them, and as there above every dialog.
fn window_buttons(ctx: &egui::Context) {
    let corner = ctx.screen_rect().right_top();
    let area = egui::Area::new(egui::Id::new("window_buttons")).order(egui::Order::Tooltip);
    let area = area.fixed_pos(corner - egui::vec2(3.0 * style::WINDOW_BUTTON.x, 0.0));
    area.fade_in(false).show(ctx, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            let maximized = ui.input(|i| i.viewport().maximized).unwrap_or(false);
            let size = if maximized { WindowButton::Restore } else { WindowButton::Maximize };
            for button in [WindowButton::Minimize, size, WindowButton::Close] {
                if style::window_button(ui, button).clicked() {
                    ui.ctx().send_viewport_cmd(match button {
                        WindowButton::Minimize => egui::ViewportCommand::Minimized(true),
                        WindowButton::Maximize => egui::ViewportCommand::Maximized(true),
                        WindowButton::Restore => egui::ViewportCommand::Maximized(false),
                        WindowButton::Close => egui::ViewportCommand::Close,
                    });
                }
            }
        });
    });
}

/// Which edge or corner of the window this is, if any.
fn edge(window: Rect, at: Pos2) -> Option<ResizeDirection> {
    if !window.contains(at) || window.shrink(4.0).contains(at) {
        return None;
    }
    // The corners are easier to hit than they are thick.
    let corner = window.shrink(14.0);
    let (west, east) = (at.x < corner.left(), at.x > corner.right());
    let (north, south) = (at.y < corner.top(), at.y > corner.bottom());
    Some(match (north, south, west, east) {
        (true, _, true, _) => ResizeDirection::NorthWest,
        (true, _, _, true) => ResizeDirection::NorthEast,
        (_, true, true, _) => ResizeDirection::SouthWest,
        (_, true, _, true) => ResizeDirection::SouthEast,
        (true, ..) => ResizeDirection::North,
        (_, true, ..) => ResizeDirection::South,
        (_, _, true, _) => ResizeDirection::West,
        _ => ResizeDirection::East,
    })
}

/// A finished operation as text, or the reason it did not finish.
fn mode_name(eq: bool) -> &'static str {
    if eq {
        "EQ"
    } else {
        "ALT/AZ"
    }
}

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

/// A window that leaves everything else usable. It stays within the `view`, so
/// that it cannot cover STOP.
fn floating(
    ui: &egui::Ui,
    view: egui::Rect,
    title: &str,
    right: f32,
    open: &mut bool,
    contents: impl FnOnce(&mut egui::Ui),
) {
    egui::Window::new(title)
        .open(open)
        .collapsible(false)
        .resizable(false)
        .default_pos(view.min + egui::vec2(right, 84.0))
        .constrain_to(view)
        .enabled(ui.is_enabled())
        .show(ui.ctx(), contents);
}

// ── the window ──────────────────────────────────────────────────────────

impl App {
    fn show_target_dialog(&mut self, ctx: &egui::Context, below_menu: f32) {
        if !self.target_dialog {
            return;
        }
        let (mut go, mut close) = (false, ctx.input(|i| i.key_pressed(egui::Key::Escape)));
        let continuous = self.continuous == Some(true);
        let height = if continuous { 488.0 } else { 460.0 };
        style::dialog(ctx, below_menu, egui::vec2(400.0, height), "Goto Target", |ui| {
            self.target_fields(ui);
            ui.add_space(6.0);
            let online = self.session().is_some() && !self.reconnecting;
            ui.add_enabled_ui(online && !self.capturing(), |ui| self.capture_fields(ui));
            ui.add_space(6.0);
            let filled = !self.ra.trim().is_empty() && !self.dec.trim().is_empty();
            let problem = sky::parse_target(&self.ra, &self.dec).err().filter(|_| filled);
            // Keeps its place, so that the buttons do not jump.
            ui.label(RichText::new(problem.unwrap_or(" ")).size(12.0).color(RED));
            ui.add_space(6.0);
            let ready = filled && problem.is_none() && self.idle() && !self.reconnecting;
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let text = if continuous { "Go and capture" } else { "Go to target" };
                go = ui
                    .add_enabled(ready, primary(text))
                    .disabled_tip("Needs coordinates, and nothing else running")
                    .clicked();
                close |= ui.button("Close").clicked();
            });
        });
        if go || close {
            self.target_dialog = false;
        }
        if go {
            self.goto(false);
        }
    }

    fn target_fields(&mut self, ui: &mut egui::Ui) {
        let mut chosen = None;
        let r = search::field(ui, &mut self.target, f32::INFINITY);
        if r.changed() {
            // Never slew to the previous target's position.
            self.ra.clear();
            self.dec.clear();
        }
        self.search.update(&self.catalog, &self.target);
        if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            chosen = self.search.only();
        }
        ui.add_space(4.0);
        chosen = self.search.list(ui, 132.0).or(chosen);
        ui.add_space(6.0);
        if let Some(o) = chosen {
            self.target = o.title();
            self.ra = sky::format_ra(o.ra);
            self.dec = sky::format_dec(o.dec);
            self.lp_filter = o.lp_filter;
        }
        egui::Grid::new("target").num_columns(2).show(ui, |ui| {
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
            ui.label("Filter");
            style::filter_list(ui, "target_filter", &mut self.lp_filter);
            ui.end_row();
        });
        let tip = if self.lp_filter { LP_TIP } else { IR_CUT_TIP };
        ui.scope(|ui| {
            // Room for two lines, so that the buttons do not jump.
            ui.set_min_height(30.0);
            ui.label(RichText::new(tip).size(12.0).color(DIM));
        });
    }

    fn capture_button(&mut self, ui: &mut egui::Ui) {
        let ready = self.session().is_some() && !self.reconnecting;
        let capturing = self.capturing();
        ui.add_enabled_ui(ready, |ui| {
            let icon = Icon::Capture { running: capturing };
            if style::icon_button(ui, icon).clicked() {
                if capturing {
                    self.confirm = Some(Confirm::StopCapture);
                } else {
                    self.confirm = None;
                    self.capture_dialog = true;
                }
            }
        });
    }

    fn stop_capture(&mut self) {
        let capturing = self.capturing();
        self.stack_asked = None;
        if self.plan_running() {
            // It would only go on to its next target.
            self.stop();
        } else if capturing {
            self.quick(STACKING, "stopped", |s| s.iscope_stop_view(Some("Stack")).map(drop));
        } else {
            self.say(PANEL_TEXT, "Nothing to stop: the telescope is not stacking");
        }
    }

    fn show_capture_dialog(&mut self, ctx: &egui::Context, below_menu: f32) {
        if !self.capture_dialog {
            return;
        }
        let mut close = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        let mut start = false;
        let height = if self.continuous == Some(true) { 184.0 } else { 156.0 };
        style::dialog(ctx, below_menu, egui::vec2(340.0, height), "Capture", |ui| {
            let ready = self.session().is_some() && !self.reconnecting;
            let idle = ready && self.idle();
            let viewing = self.status.running_stage() == Some("ContinuousExposure");
            ui.add_enabled_ui(ready && !self.capturing(), |ui| self.capture_fields(ui));
            ui.add_space(16.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let text = match self.continuous {
                    Some(true) => "Start capture",
                    _ => "Start stacking",
                };
                start = ui
                    .add_enabled(viewing && idle, primary(text))
                    .disabled_tip("Go to a target or start the camera first")
                    .clicked();
                if ui
                    .add_enabled(!viewing && idle, egui::Button::new("Start camera"))
                    .tip(CAMERA_TIP)
                    .clicked()
                {
                    self.start_camera();
                }
                close |= ui.button("Close").clicked();
            });
        });
        if start {
            self.stack_asked = Some(Instant::now());
            let continuous = self.continuous;
            let done = match continuous {
                Some(true) => "started continuous capture: every exposure is saved, none stacked",
                _ => "started",
            };
            if continuous == Some(true) {
                self.reset_live(); // there will be no new stack to show, only exposures
            }
            let (frames, limit) = self.limit_wanted();
            self.quick(STACKING, done, move |s| {
                // Of an earlier capture.
                *lock(&limit) = None;
                // Rather not start than lose the exposures that would be rejected.
                if let Some(on) = continuous {
                    s.set_continuous_capture(on)?;
                }
                // Before starting, in case only the answer to that is lost.
                *lock(&limit) = frames;
                let started = s.iscope_start_stack(true).map(drop);
                if let Err(seestar::Error::Command { .. }) = started {
                    *lock(&limit) = None;
                }
                started
            });
        }
        if start || close {
            self.capture_dialog = false;
        }
    }

    /// Start the live view without going anywhere.
    fn start_camera(&mut self) {
        let lp = self.lp_filter;
        self.reset_live();
        self.camera_asked = Some(Instant::now());
        self.quick(CAMERA, "started", move |s| {
            s.iscope_start_view(None, "Unknown", lp, "star", None).map(drop)
        });
    }

    fn capture_fields(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label("Exposure");
            let text = self.exposure_s.map_or("-".into(), |s| format!("{s} s"));
            egui::ComboBox::from_id_salt("exposure").width(70.0).selected_text(text).show_ui(
                ui,
                |ui| {
                    for s in EXPOSURES {
                        let label = format!("{s} s");
                        if ui.selectable_value(&mut self.exposure_s, Some(s), label).changed() {
                            if let Some(session) = self.session() {
                                session.set_exposure(s);
                            }
                        }
                    }
                },
            );
        });
        let tip = "Saves every exposure, also those that would be rejected, and stacks none of \
                   them. That leaves less time between exposures. The telescope keeps this \
                   setting and shares it with the phone app.";
        let mut on = self.continuous.unwrap_or(false);
        let r = ui
            .add_enabled(
                self.continuous.is_some(),
                egui::Checkbox::new(&mut on, "Continuous capture"),
            )
            .tip(tip)
            .disabled_tip(match self.session().is_some() {
                true if self.continuous.is_none() => "This telescope does not have it",
                _ => tip,
            });
        if r.changed() {
            self.continuous = Some(on);
        }
        if on {
            ui.horizontal(|ui| {
                ui.label("Frames");
                let edit = egui::TextEdit::singleline(&mut self.capture_frames);
                let tip = "The capture stops after this many. Scopsy has to stay open and \
                           connected for that. Empty: it goes on until you stop it.";
                if ui.add(edit.desired_width(70.0).hint_text("no limit")).tip(tip).changed() {
                    self.capture_frames.retain(|c| c.is_ascii_digit());
                    self.capture_frames.truncate(5);
                }
                let total = self.frames_wanted().zip(self.exposure_s);
                let text = match total {
                    Some((n, s)) => {
                        format!("Integration {}", review::integration(n, f64::from(s) * 1000.0))
                    }
                    None => "Until you stop it".into(),
                };
                ui.label(RichText::new(text).color(DIM));
            });
        }
    }

    /// The limit for the next capture, and where to put it.
    fn limit_wanted(&self) -> (Option<session::FrameLimit>, session::SharedLimit) {
        let frames = self.frames_wanted().filter(|_| self.continuous == Some(true));
        let limit = self.session().map(|s| s.limit.clone()).unwrap_or_default();
        (frames.map(session::FrameLimit::new), limit)
    }

    /// The number typed in the capture dialog. `None` for no limit.
    fn frames_wanted(&self) -> Option<i64> {
        self.capture_frames.parse().ok().filter(|n| *n > 0)
    }

    fn mount_controls(&mut self, ui: &mut egui::Ui) {
        let idle = self.idle();
        ui.add_enabled_ui(idle, |ui| {
            ui.horizontal(|ui| {
                if ui.button("Open arm").clicked() {
                    self.mount(Mount::OpenArm);
                }
                if ui.button("Park").clicked() {
                    self.mount(Mount::Park);
                }
                let mut tracking = self.status.tracking.unwrap_or(false);
                if ui.checkbox(&mut tracking, "Tracking").changed() {
                    self.mount(Mount::Track(tracking));
                }
            });
            let mut held = None;
            // As on the web page, also over when the window is left.
            let down = ui.is_enabled() && ui.input(|i| i.focused && i.pointer.primary_down());
            ui.horizontal(|ui| {
                egui::Grid::new("pad").spacing([4.0, 4.0]).show(ui, |ui| {
                    style::move_buttons(ui);
                    let mut pad = |ui: &mut egui::Ui, text: &str, angle: i64| {
                        // Not for clicks: those are over after 0.8 seconds.
                        let b = egui::Button::new(text).sense(egui::Sense::drag());
                        let b = b.min_size(egui::vec2(34.0, 28.0));
                        if ui.add(b).is_pointer_button_down_on() && down {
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
            self.held = held.or(self.held);
            if self.status.eq_mode == Some(true) {
                ui.horizontal(|ui| {
                    if ui.button("Polar align").clicked() {
                        self.mount(Mount::PolarAlign { restart: true, live: false });
                    }
                    let tip = "Measure again in place, after adjusting the tripod";
                    if ui.button("Re-measure").tip(tip).clicked() {
                        self.mount(Mount::PolarAlign { restart: false, live: false });
                    }
                });
            }
        });
    }

    /// Autofocus, and the button for the window to focus by hand.
    fn focus_buttons(&mut self, ui: &mut egui::Ui) {
        let ready = self.session().is_some() && !self.reconnecting;
        let idle = self.idle();
        ui.add_enabled_ui(ready && idle, |ui| {
            if style::icon_button(ui, Icon::AutoFocus).clicked() {
                self.operate("Autofocus", |s, e| s.autofocus(e));
            }
        });
        ui.add_enabled_ui(ready, |ui| {
            if style::icon_button(ui, Icon::ManualFocus).clicked() {
                self.focus_window = !self.focus_window;
            }
        });
    }

    fn mount_button(&mut self, ui: &mut egui::Ui) {
        let ready = self.session().is_some() && !self.reconnecting;
        ui.add_enabled_ui(ready, |ui| {
            if style::icon_button(ui, Icon::Mount).clicked() {
                self.mount_window = !self.mount_window;
            }
        });
    }

    fn show_mount_window(&mut self, ui: &egui::Ui, view: egui::Rect) {
        let ready = self.session().is_some() && !self.reconnecting;
        let mut open = self.mount_window;
        // Beside the other window.
        floating(ui, view, "Mount", 306.0, &mut open, |ui| {
            ui.add_enabled_ui(ready, |ui| self.mount_controls(ui));
        });
        self.mount_window = open;
    }

    /// Focus by hand, while watching the image.
    fn show_focus_window(&mut self, ui: &egui::Ui, view: egui::Rect) {
        let ready = self.session().is_some() && !self.reconnecting;
        let usable = ready && self.idle();
        let position = self.status.focus_position;
        let mut open = self.focus_window;
        let mut step = None;
        floating(ui, view, "Manual Focus", 84.0, &mut open, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Position").color(DIM));
                let text = position.map_or("-".into(), |p| p.to_string());
                ui.label(RichText::new(text).size(22.0));
            });
            ui.add_space(4.0);
            ui.add_enabled_ui(usable && position.is_some(), |ui| {
                ui.horizontal(|ui| {
                    for by in [-10, -1, 1, 10] {
                        let b = egui::Button::new(format!("{by:+}"));
                        let r = ui.add(b.min_size(egui::vec2(44.0, 28.0)));
                        let tip = "Cannot be moved while the telescope is busy";
                        if r.disabled_tip(tip).clicked() {
                            step = Some(by);
                        }
                    }
                });
            });
        });
        self.focus_window = open;
        if let (Some(by), Some(p)) = (step, position) {
            self.status.focus_position = Some(p + by);
            self.quick("Focus", "moved", move |s| s.move_focuser(p + by).map(drop));
        }
    }

    /// In percent, also while it is on. 0 is off.
    fn set_heater(&mut self, power: u8) {
        let on = power > 0;
        self.heater = Some(on);
        self.heater_set = Some(Instant::now());
        self.heat_known = on;
        if on {
            self.heat = power;
        }
        let done = match on {
            true => format!("switched on at {power}%"),
            false => "switched off".into(),
        };
        self.quick(HEATER, done, move |s| s.set_dew_heater(power));
    }

    /// Off, its power, or only that it is on.
    fn heater_text(&self) -> Option<String> {
        Some(match self.heater? {
            false => "Off".into(),
            true if self.heat_known => format!("{}%", self.heat),
            true => "On".into(),
        })
    }

    /// Silent and dark. Nothing if the telescope has not told.
    fn stealth(&self) -> Option<bool> {
        let (volume, indicator) = self.status.volume.zip(self.status.indicator)?;
        Some(volume == Volume::Mute && indicator == Indicator::Off)
    }

    fn set_stealth(&mut self, on: bool) {
        let (volume, indicator, done) = match on {
            true => (Volume::Mute, Indicator::Off, "on, volume and indicator are off"),
            false => (Volume::Low, Indicator::Low, "off, volume and indicator are low"),
        };
        (self.status.volume, self.status.indicator) = (Some(volume), Some(indicator));
        self.device_set = Some(Instant::now());
        self.quick(STEALTH, done, move |s| {
            s.set_volume(volume)?;
            s.set_indicator(indicator)
        });
    }

    fn set_volume(&mut self, volume: Volume) {
        self.status.volume = Some(volume);
        self.device_set = Some(Instant::now());
        let done = match volume {
            Volume::Loud => "set to loud",
            Volume::Low => "set to low",
            Volume::Mute => "muted",
        };
        self.quick(VOLUME, done, move |s| s.set_volume(volume));
    }

    fn set_indicator(&mut self, indicator: Indicator) {
        self.status.indicator = Some(indicator);
        self.device_set = Some(Instant::now());
        let done = match indicator {
            Indicator::High => "set to high",
            Indicator::Low => "set to low",
            Indicator::Off => "switched off",
        };
        self.quick(INDICATOR, done, move |s| s.set_indicator(indicator));
    }

    /// Ask for the weather if it is time. Not in tests, which must not depend
    /// on the internet.
    fn update_weather(&mut self, ctx: &egui::Context) {
        let Some(site) = self.tonight.site() else { return };
        if !cfg!(test) && self.weather.due(site, Instant::now()) {
            session::load_weather(site, &self.out);
        }
        ctx.request_repaint_after(Duration::from_secs(60));
    }

    /// What the telescope is doing. `None` without a connection.
    fn activity(&self) -> Option<String> {
        let Link::Online(_) = self.link else { return None };
        Some(match (self.status.running_stage(), self.status.parked) {
            (Some("ContinuousExposure"), _) => "Live view".into(),
            (Some("Stack"), _) if self.status.saved_frames.is_some() => "Continuous capture".into(),
            (Some("Stack"), _) => "Stacking".into(),
            (Some("AutoGoto"), _) => "Going to target".into(),
            (Some(other), _) => other.into(),
            _ if self.plan_running() => "Running a plan".into(),
            (_, Some(true)) => "Parked".into(),
            _ => "Idle".into(),
        })
    }

    /// The state of the telescope at a glance.
    fn readings(&self) -> [Reading; 8] {
        let s = &self.status;
        let mount = s.eq_mode.map(|eq| {
            let mode = mode_name(eq);
            match (s.parked, s.tracking) {
                (Some(true), _) => format!("{mode}, parked"),
                (_, Some(true)) => format!("{mode}, tracking"),
                _ => mode.into(),
            }
        });
        let battery = s.battery_percent.map(|b| match s.charging {
            Some(true) => format!("{b:.0}%, charging"),
            _ => format!("{b:.0}%"),
        });
        let on_off = |on| if on { "On" } else { "Off" }.to_owned();
        let low = s.battery_percent.is_some_and(|b| b < 20.0) && s.charging != Some(true);
        [
            ("Activity", self.activity(), PANEL_TEXT),
            ("Mount", mount, PANEL_TEXT),
            ("Scope temp", s.temperature_c.map(degrees), PANEL_TEXT),
            ("Sensor temp", s.sensor_temperature_c.map(degrees), PANEL_TEXT),
            (HEATER, self.heater_text(), PANEL_TEXT),
            (STEALTH, self.stealth().map(on_off), PANEL_TEXT),
            ("Battery", battery, if low { RED } else { PANEL_TEXT }),
            ("Free space", s.free_mb.map(|v| format!("{:.1} GB", v as f64 / 1024.0)), PANEL_TEXT),
        ]
    }

    /// The weather at the observing site.
    fn weather_readings(&self) -> [Reading; 2] {
        let weather = self.tonight.site().and_then(|s| self.weather.current(s, Instant::now()));
        let dew = weather.is_some_and(|w| w.dew_is_near());
        [
            ("Outside temp", weather.map(|w| degrees(w.temperature)), PANEL_TEXT),
            (
                "Dew point",
                weather.map(|w| degrees(w.dew_point)),
                if dew { style::AMBER } else { PANEL_TEXT },
            ),
        ]
    }

    /// When the planned target starts and ends, and below it the time that is left, in the
    /// top right corner of the image. Returns the width it takes.
    fn show_times(&self, ui: &mut egui::Ui, view: egui::Rect) -> f32 {
        let Some(times) = self.target_times(chrono::Utc::now().timestamp()) else { return 0.0 };
        let layout = egui::Layout::top_down(egui::Align::Max);
        let area = egui::UiBuilder::new().max_rect(view.shrink(8.0)).layout(layout);
        let shown = ui.allocate_new_ui(area, |ui| {
            egui::Frame::none().inner_margin(egui::Margin::symmetric(10.0, 6.0)).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                for line in times.split(", ") {
                    let line = RichText::new(line).size(15.0).color(Color32::WHITE);
                    style::label_on_image(ui, line);
                }
            });
        });
        shown.response.rect.width()
    }

    /// The readings across the window. Some can be changed there.
    fn summary(&mut self, ui: &mut egui::Ui) {
        // The weather is between the temperatures and the heater, which depends on it.
        let mut items = self.readings().to_vec();
        let heater = items.iter().position(|r| r.0 == HEATER).unwrap_or(items.len());
        let weather = self.weather_readings();
        let dew = weather[1].2 == style::AMBER;
        items.splice(heater..heater, weather);
        let online = matches!(self.link, Link::Online(_));
        let (heater, stealth) = (self.heater, self.stealth());
        let heat = self.heat;
        let power = self.heater_text();
        let mut switched = None;
        let now = Instant::now();
        // The temperatures need room for their lines, the mount for its long text.
        let shares = [0.12, 0.13, 0.115, 0.115, 0.09, 0.075, 0.09, 0.08, 0.11, 0.075];
        let mut rect = ui.available_rect_before_wrap();
        let width = rect.width();
        for ((label, value, color), share) in items.into_iter().zip(shares) {
            rect.set_width(width * share - 8.0);
            ui.allocate_new_ui(egui::UiBuilder::new().max_rect(rect), |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                let title = RichText::new(label).size(12.0).color(DIM);
                if [HEATER, STEALTH].contains(&label) {
                    let on = if label == HEATER { heater } else { stealth };
                    let tip = match (label, on) {
                        (STEALTH, Some(true)) => {
                            "Set the volume and the indicator light to low".into()
                        }
                        (STEALTH, _) => "Turn off the volume and the indicator light".into(),
                        (_, Some(true)) => "Switch it off".into(),
                        _ => format!(
                            "Switch it on at {heat}% power. Another power is under ☰ / Device \
                             Management / Dew Heater"
                        ),
                    };
                    ui.add_enabled_ui(online && on.is_some(), |ui| {
                        let title = egui::Label::new(title).selectable(false);
                        let title = ui.add(title.sense(egui::Sense::click()));
                        if style::switch(
                            ui,
                            on,
                            if label == HEATER { power.as_deref() } else { None },
                        )
                        .tip(tip)
                        .clicked()
                            || title.clicked()
                        {
                            switched = Some((label, on != Some(true)));
                        }
                    });
                    return;
                }
                ui.label(title);
                let text = value.clone().unwrap_or_default();
                let (value, color) = value.map_or(("-".into(), DIM), |v| (v, color));
                let value = RichText::new(value).size(15.0).color(color);
                let r = ui.add(egui::Label::new(value).truncate());
                let (lines, tip) = match label {
                    "Scope temp" => (self.temperatures.scope(now), "Inside the telescope"),
                    "Sensor temp" => (self.temperatures.sensor(now), "The main camera's sensor"),
                    "Outside temp" | "Dew point" => {
                        let source = "Weather data by Open-Meteo.com, for your observing site";
                        let near = "Close to the outside temperature: dew is likely";
                        r.tip(if dew { format!("{near}\n{source}") } else { source.into() });
                        return;
                    }
                    _ => return,
                };
                // The label is as wide as the column, unlike its text.
                let font = egui::FontId::proportional(15.0);
                let used = ui.painter().layout_no_wrap(text, font, DIM).size().x;
                // Right beside the value, and well clear of the next one.
                let mut area = r.rect.expand2(egui::vec2(0.0, 2.0));
                area.min.x += used + 6.0;
                area.max.x = (area.min.x + 90.0).min(ui.max_rect().right() - 8.0);
                r.tip(format!("{tip}. The line shows the last 60 minutes."));
                if area.width() > 20.0 {
                    temperatures::draw(ui.painter(), area, &lines);
                }
            });
            rect = rect.translate(egui::vec2(width * share, 0.0));
        }
        match switched {
            Some((STEALTH, on)) => self.set_stealth(on),
            Some((_, on)) => self.set_heater(if on { heat } else { 0 }),
            None => {}
        }
    }

    fn frames(&self) -> Option<String> {
        let s = &self.status;
        if let (None, Some(n)) = (s.stacked_frames, s.saved_frames) {
            let limit = self.session().and_then(|s| *lock(&s.limit));
            return Some(match limit.filter(|_| self.stacking()) {
                Some(limit) => format!("{n} of {} saved", limit.frames),
                None => format!("{n} saved"),
            });
        }
        s.stacked_frames.map(|n| match s.dropped_frames {
            Some(d) if d > 0 => format!("{n} stacked, {d} dropped"),
            _ => format!("{n} stacked"),
        })
    }

    /// Of the capture that is running, or else of the next one.
    fn exposure(&self) -> Option<String> {
        let running = self.status.exposure_ms.map(|ms| ms / 1000.0);
        let next = self.exposure_s.map(f64::from);
        let seconds = if self.stacking() { running.or(next) } else { next.or(running) };
        seconds.map(|s| format!("{s} s"))
    }

    /// The exposure of all stacked or saved frames together.
    fn integration(&self) -> Option<String> {
        let s = &self.status;
        let (frames, ms) = s.stacked_frames.or(s.saved_frames).zip(s.exposure_ms)?;
        Some(review::integration(frames, ms))
    }

    /// For the phone page, besides the readings.
    fn details(&self) -> [(&'static str, Option<String>); 6] {
        let s = &self.status;
        [
            ("Target", s.target_name.clone()),
            ("Exposure", self.exposure()),
            ("Filter", self.filter()),
            ("Gain", self.gain()),
            ("Frames", self.frames()),
            ("Integration", self.integration()),
        ]
    }

    /// Save plans, targets, stacks and settings, and say so if that fails.
    fn write_files(&mut self) {
        let (plans, stacks) = (self.tonight.write_files(), self.stacks.write());
        let problem = plans.and(stacks).and(self.write_settings()).err();
        if let Some(text) = problem.clone().filter(|_| problem != self.save_problem) {
            self.say(RED, text);
        }
        self.save_problem = problem;
    }

    fn settings(&self) -> Value {
        let ctx = &self.out.ctx;
        let folder = self.save_dir.as_ref().map(|p| p.to_string_lossy());
        let mut phones = self.access.settings();
        phones["on"] = json!(self.web_on);
        let mut window = self.window.settings();
        if ctx.zoom_factor() != 1.0 {
            window["zoom"] = json!((ctx.zoom_factor() as f64 * 100.0).round() / 100.0);
        }
        let mut all = json!({
            "captures": {"download_to": folder},
            "dew_heater": {"power": self.heat},
            "log": {"show": self.show_log},
            "phone_page": phones,
            "plan": self.tonight.settings(),
            "sky": self.sky.settings(),
            "star_measurement_minutes": self.star_minutes,
            "telescope": {
                "address": Some(&self.host).filter(|h| !h.is_empty()),
                "connect_at_start": self.auto_connect,
                "serial": self.serial,
                "model": self.last_scope.device.model,
                "focal_length": self.last_scope.device.focal_length_mm,
                "eq_mode": self.last_scope.eq_mode,
            },
            "theme": self.view.name(),
            "window": window,
        });
        for (panel, group, key) in PANELS {
            if let Some(state) = egui::containers::panel::PanelState::load(ctx, panel.into()) {
                let size = if panel == "log" { state.size().y } else { state.size().x };
                all[group][key] = json!(size.round() as i64);
            }
        }
        settings::tidy(all)
    }

    /// After the plans, as the settings have those that could not be written.
    fn write_settings(&mut self) -> Result<(), String> {
        self.saved_at = Instant::now();
        let Some(home) = &self.home else { return Ok(()) };
        let settings = self.settings();
        if settings != self.written {
            store::write_json(&settings::path(home), &settings)
                .map_err(|e| format!("Could not save the settings: {e}"))?;
            self.written = settings;
        }
        Ok(())
    }

    /// Collect the measurements, whichever screen is shown.
    fn track(&mut self) {
        self.last_scope.see(&self.status);
        let stacking = self.stacking();
        let now = chrono::Utc::now().timestamp();
        let new = stacking && self.stacks.see(now, &self.status, self.filter());
        if !stacking && self.stacks.pause() {
            self.write_files();
        }
        if new {
            // In a plan, the picture of the previous target is still there.
            self.reset_live();
            self.measuring.restart();
        }
        // Tests cannot wait for minutes.
        let every = Duration::from_secs(if cfg!(test) { 3 } else { self.star_minutes * 60 });
        let age = Duration::from_secs(self.stacks.age(now).max(0) as u64);
        if let (true, Some(s)) = (stacking && self.star_minutes > 0, self.session()) {
            if self.measuring.due(every) {
                s.measure(self.measuring.stack, age);
                self.measuring.busy = true;
            }
        }
    }

    fn measured(&mut self, at: i64, result: Result<Option<Measurement>, String>) {
        let problem = match result {
            Ok(Some(m)) => {
                self.stacks.add(at, m);
                // Try again soon if it was cloudy, say.
                m.stars.is_none().then(String::new)
            }
            // The first ones take a while.
            Ok(None) if self.stacks.age(at) < 180 => Some(String::new()),
            Ok(None) => Some("Nothing to measure: the telescope saves no single exposures".into()),
            Err(e) => Some(format!("Could not measure: {e}")),
        };
        self.measuring.done(problem);
    }

    /// Why the stack that is running cannot be measured.
    fn trend_problem(&self) -> Option<&str> {
        self.measuring.problem.as_deref().filter(|p| self.stacking() && !p.is_empty())
    }

    /// Of the stack that is running, or else the last one of this connection.
    fn trend(&self, ui: &mut egui::Ui) {
        let every = Duration::from_secs(self.star_minutes * 60);
        let (note, running) = (self.trend_problem(), self.stacking());
        match self.stacks.trend() {
            Some(trend) => trend.show(ui, every, note, running),
            None => Trend::default().show(ui, every, note, running),
        }
        ui.ctx().request_repaint_after(Duration::from_secs(30));
    }

    fn log_panel(&mut self, ui: &mut egui::Ui) {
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
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            // First, so that a long message is cut off and not the times.
            let now = chrono::Utc::now();
            let local = now.with_timezone(&chrono::Local);
            ui.label(format!("UTC {}", now.format("%H:%M:%S")));
            ui.add_space(12.0);
            ui.label(format!("Local {}", local.format("%H:%M:%S")));
            ui.add_space(12.0);
            if self.session().is_some() {
                ui.label(self.status.device.model.as_deref().unwrap_or("Seestar"));
                ui.add_space(12.0);
            }
            scripts::stop_buttons(ui, &self.running_scripts);
            // When the next second starts.
            let rest = 1000 - now.timestamp_subsec_millis().min(999);
            ui.ctx().request_repaint_after(Duration::from_millis(rest.into()));
            let layout = egui::Layout::left_to_right(egui::Align::Center);
            ui.with_layout(layout, |ui| self.progress(ui));
        });
    }

    /// What is going on, or the last message.
    fn progress(&self, ui: &mut egui::Ui) {
        if let Some(o) = &self.operation {
            ui.add(egui::Spinner::new().size(16.0));
            ui.label(RichText::new(&o.name).strong());
            ui.label(format!("{} s", o.started.elapsed().as_secs()));
            ui.add(egui::Label::new(RichText::new(&o.progress).color(DIM)).truncate());
            ui.ctx().request_repaint_after(Duration::from_millis(500));
        } else if matches!(self.link, Link::Connecting) {
            ui.add(egui::Spinner::new().size(16.0));
            ui.label(format!("Connecting to {}...", self.host));
        } else if let Some((color, text)) = &self.message {
            ui.add(egui::Label::new(RichText::new(text).color(*color)).truncate());
        }
    }

    /// Where the telescope points, in the coordinates its mount follows.
    fn position(&self) -> [(&'static str, Option<String>); 2] {
        let s = &self.status;
        if s.eq_mode == Some(false) {
            let az = s.az.map(|az| format!("{az:.1}° {}", azimuth_to_compass(az)));
            return [("Alt", s.alt.map(|alt| format!("{alt:.1}°"))), ("Az", az)];
        }
        [("RA", s.ra.map(sky::format_ra)), ("Dec", s.dec.map(sky::format_dec))]
    }

    /// The filter in front of the camera, unless it is the dark one.
    fn filter(&self) -> Option<String> {
        match self.status.filter {
            Some(Filter::Open) => Some("IR-cut".into()),
            Some(Filter::Narrowband) => Some("LP".into()),
            Some(Filter::Dark) | None => None,
        }
    }

    fn gain(&self) -> Option<String> {
        self.status.gain.map(|g| format!("{g:.0}"))
    }

    /// Below the image, in the style of the readings above it.
    fn image_bar(&self, ui: &mut egui::Ui) {
        let [first, second] = self.position();
        let frames = ("Frames", self.frames());
        let gain = ("Gain", self.gain());
        let exposure = ("Exposure", self.exposure());
        let items = [exposure, ("Filter", self.filter()), gain, first, second, frames];
        let items = items.into_iter().chain([("Integration", self.integration())]);
        // The frames need the most room, for the dropped ones.
        let shares = [0.1, 0.09, 0.07, 0.16, 0.16, 0.27, 0.15];
        let mut rect = ui.available_rect_before_wrap();
        let width = rect.width();
        for ((label, value), share) in items.zip(shares) {
            rect.set_width(width * share - 8.0);
            ui.allocate_new_ui(egui::UiBuilder::new().max_rect(rect), |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.label(RichText::new(label).size(12.0).color(DIM));
                let (value, color) = value.map_or(("-".into(), DIM), |v| (v, PANEL_TEXT));
                let value = RichText::new(value).size(15.0).color(color);
                ui.add(egui::Label::new(value).truncate());
            });
            rect = rect.translate(egui::vec2(width * share, 0.0));
        }
    }

    /// The name of the current target, and the button to select another.
    fn target_title(&mut self, ui: &mut egui::Ui) {
        let name = self.status.target_name.as_deref().filter(|n| !n.is_empty());
        // Always there, so that the buttons below keep their places.
        let (name, color) = name.map_or(("No target", PANEL_TEXT), |n| (n, Color32::WHITE));
        egui::Frame::none().inner_margin(egui::Margin::symmetric(10.0, 4.0)).show(ui, |ui| {
            style::label_on_image(ui, RichText::new(name).size(24.0).color(color));
        });
        let ready = self.session().is_some() && !self.reconnecting;
        ui.add_enabled_ui(ready, |ui| {
            if style::icon_button(ui, Icon::Target).clicked() {
                self.target_dialog = true;
            }
        });
    }

    /// Once the camera is off, its last image is no longer shown. It can still
    /// be saved.
    fn forget_old_images(&mut self) {
        if self.camera_on() {
            return;
        }
        self.texture = None;
        // The first image can be here before the status says that the camera is
        // on, so a new one waits. The others are from before it went off.
        if let Some(live) = &self.live {
            let old = |l: &Latest| l.at.elapsed() > Duration::from_secs(10);
            if lock(&live.shared.latest).as_ref().is_some_and(old) {
                if let Some(p) = lock(&live.shared.picture).take() {
                    self.image = Some((p.image, p.stacked));
                }
                // Or the web page would show it when the camera is on again.
                *lock(&live.shared.latest) = None;
            }
        }
    }

    fn live_tab(&mut self, ui: &mut egui::Ui) {
        let live = self.live.as_ref().filter(|_| self.camera_on());
        let new: Option<Picture> = live.and_then(|l| lock(&l.shared.picture).take());
        if let Some(p) = new {
            // It may have come while another tab was open.
            self.image_at = live.and_then(|l| lock(&l.shared.latest).as_ref().map(|l| l.at));
            self.show_image(p.view);
            self.image = Some((p.image, p.stacked));
        }

        let rect = ui.available_rect_before_wrap();
        let resp = ui.allocate_rect(rect, egui::Sense::click_and_drag());
        ui.painter().rect_filled(rect, 0.0, IMAGE_BG);
        if let Some((tex, size)) = self.texture.as_ref().map(|t| (t.id(), t.size_vec2())) {
            let (across, down) = (rect.width() / size.x, rect.height() / size.y);
            let fit = across.min(down);
            if self.fill {
                self.zoom = across.max(down) / fit;
            }
            // Wheel zooms around the pointer, drag pans, double-click resets.
            let scroll = ui.input(|i| i.smooth_scroll_delta.y);
            if let (true, Some(p)) = (scroll != 0.0, resp.hover_pos()) {
                let zoom = (self.zoom * (scroll * 0.002).exp()).clamp(0.05, 100.0);
                let centre = rect.center() + self.offset;
                self.offset = p - (p - centre) * (zoom / self.zoom) - rect.center();
                self.zoom = zoom;
                self.fill = false;
            }
            self.offset += resp.drag_delta();
            if resp.double_clicked() {
                self.show_all(false);
            }
            let area =
                egui::Rect::from_center_size(rect.center() + self.offset, size * fit * self.zoom);
            let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
            ui.painter_at(rect).image(tex, area, uv, Color32::WHITE);
        } else {
            let text = match self.link {
                Link::Online(_) if self.camera_on() => "Waiting for an image",
                Link::Online(_) => "The camera is off",
                _ => "Not connected",
            };
            let font = egui::FontId::proportional(18.0);
            ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, text, font, DIM);
            if self.session().is_some() && !self.camera_on() {
                let usable = !self.reconnecting && self.idle();
                let at = rect.center() + egui::vec2(0.0, 42.0);
                let place = egui::Rect::from_center_size(at, egui::vec2(150.0, 34.0));
                let button =
                    ui.add_enabled_ui(usable, |ui| ui.put(place, primary("Turn on camera")));
                let button = button.inner.tip(CAMERA_TIP);
                if button.disabled_tip("The telescope is busy").clicked() {
                    self.start_camera();
                }
            }
        }

        if let (Some(at), true) = (self.image_at, self.texture.is_some()) {
            // The clock in the bottom bar redraws this every second.
            image_age(&ui.painter_at(rect), rect, at.elapsed());
        }
        let taken = self.show_times(ui, rect);
        let bar = egui::Rect::from_min_size(
            rect.min + egui::vec2(8.0, 8.0),
            egui::vec2(rect.width() - 24.0 - taken, 214.0),
        );
        ui.allocate_new_ui(egui::UiBuilder::new().max_rect(bar), |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            self.target_title(ui);
            ui.horizontal(|ui| {
                for (icon, fill) in [(Icon::Fit, false), (Icon::Fill, true)] {
                    if style::icon_button(ui, icon).clicked() {
                        self.show_all(fill);
                        ui.ctx().request_repaint();
                    }
                }
            });
            ui.horizontal(|ui| self.focus_buttons(ui));
            self.mount_button(ui);
            self.capture_button(ui);
        });
        self.show_focus_window(ui, rect);
        self.show_mount_window(ui, rect);
    }

    /// Centre the image, as large as fits or, to `fill` the view, larger.
    fn show_all(&mut self, fill: bool) {
        self.fill = fill;
        self.zoom = 1.0;
        self.offset = Vec2::ZERO;
    }

    fn files_tab(&mut self, ui: &mut egui::Ui) {
        if self.session().is_none() {
            ui.centered_and_justified(|ui| ui.label(RichText::new("Not connected").color(DIM)));
            return;
        }
        // It tells its free space only while it can use the storage.
        let storage = self.status.free_mb.is_some();
        // Files may be in use while it takes images.
        let busy = self.capturing() || self.plan_running();
        let actions = self.files.show(ui, self.download.as_ref(), storage, busy);
        self.files_actions(actions);
    }

    fn show_subs(&mut self, target: String) {
        self.tab = Tab::Files;
        let actions = self.files.seek(target);
        self.files_actions(actions);
    }

    fn files_actions(&mut self, actions: Vec<files::Action>) {
        for action in actions {
            let Link::Online(s) = &mut self.link else { return };
            match action {
                files::Action::LoadFolders => s.load_folders(),
                files::Action::LoadFiles(folder) => s.load_files(folder),
                files::Action::LoadPicture(path) => s.load_picture(path),
                files::Action::Delete(folder, names) => s.delete_files(folder, names),
                files::Action::Cancel => s.cancel_download(),
                files::Action::Explore(folder) => {
                    // It looks for the share itself, so this does not wait for the network.
                    let share = files::share(s.scope.ip(), folder.as_deref());
                    if let Err(e) = std::process::Command::new("explorer").arg(&share).spawn() {
                        self.say(RED, format!("Could not open {share}: {e}"));
                    }
                }
                files::Action::Download(folder, names) => {
                    let mut dialog = rfd::FileDialog::new()
                        .set_title(format!("Where should the \"{folder}\" folder go?"));
                    if let Some(dir) = &self.save_dir {
                        dialog = dialog.set_directory(dir);
                    }
                    if let Some(dest) = dialog.pick_folder() {
                        self.save_dir = Some(dest.clone());
                        s.download(folder, names, &dest);
                    }
                }
            }
        }
    }

    fn main_menu(&mut self, ui: &mut egui::Ui) {
        ui.menu_button("Seestar", |ui| self.telescope_menu(ui));
        ui.menu_button("Device Management", |ui| self.device_menu(ui));
        ui.menu_button("Tele Camera", |ui| self.camera_menu(ui));
        ui.menu_button("Theme", |ui| {
            for view in View::ALL {
                if ui.radio(self.view == view, view.name()).clicked() {
                    ui.close_menu();
                    self.set_view(view);
                }
            }
        });
        ui.separator();
        if ui.add_enabled(self.home.is_some(), egui::Button::new("Scripts...")).clicked() {
            ui.close_menu();
            self.close_dialogs();
            self.scripts.open = true;
        }
        ui.separator();
        if ui.button("Preferences...").clicked() {
            ui.close_menu();
            self.close_dialogs();
            self.preferences = Some(Preferences::default());
        }
        ui.separator();
        ui.menu_button("Help", |ui| {
            for (name, url) in [("Scopsy User Guide", USER_GUIDE), ("Scopsy Project Home", GITHUB)]
            {
                if ui.button(name).clicked() {
                    ui.close_menu();
                    ui.ctx().open_url(egui::OpenUrl::new_tab(url));
                }
            }
            ui.separator();
            if ui.button("About").clicked() {
                ui.close_menu();
                self.close_dialogs();
                self.about = Some(About::default());
            }
        });
        ui.separator();
        if ui.button("Exit").clicked() {
            ui.close_menu();
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    /// Before opening another one.
    fn close_dialogs(&mut self) {
        self.target_dialog = false;
        self.capture_dialog = false;
        self.preferences = None;
        self.about = None;
        self.scripts.close();
        self.test_notice = false;
        self.close_align_dialog();
        self.confirm = None;
    }

    fn set_view(&mut self, view: View) {
        self.view = view;
        self.files.forget_pictures();
        // The image on screen was prepared for the previous view.
        let latest = self.live.as_ref().and_then(|l| {
            let latest = lock(&l.shared.latest);
            latest.as_ref().map(|l| l.view.clone())
        });
        if let (Some(image), true) = (latest, self.texture.is_some()) {
            self.show_image(image);
        }
    }

    /// Hand an image to the graphics card.
    fn show_image(&mut self, image: Arc<egui::ColorImage>) {
        let image = egui::ImageData::Color(self.view.picture(image));
        let options = egui::TextureOptions::LINEAR;
        match &mut self.texture {
            Some(t) if t.size() == image.size() => t.set(image, options),
            _ => self.texture = Some(self.out.ctx.load_texture("live", image, options)),
        }
    }

    fn telescope_menu(&mut self, ui: &mut egui::Ui) {
        if ui.button("Connect...").clicked() {
            ui.close_menu();
            self.target_dialog = false;
            self.capture_dialog = false;
            self.preferences = None;
            self.about = None;
            self.test_notice = false;
            self.close_align_dialog();
            self.open_connect_dialog();
        }
        // Stays available while connecting or reconnecting, as the way to
        // give up.
        let linked = !matches!(self.link, Link::Offline);
        if ui.add_enabled(linked, egui::Button::new("Disconnect")).clicked() {
            ui.close_menu();
            self.disconnect();
            self.say(style::PANEL_TEXT, "Disconnected");
        }
        let tip = match (self.host.as_str(), &self.serial) {
            ("", _) => "When Scopsy starts, once you have connected to a telescope".into(),
            (_, Some(serial)) => {
                format!("When Scopsy starts, to serial number {serial}, whatever its address")
            }
            (host, None) => format!("When Scopsy starts, to {host}"),
        };
        let auto = ui.checkbox(&mut self.auto_connect, "Auto-connect to last scope");
        if auto.tip(tip).clicked() {
            ui.close_menu();
        }
        ui.separator();
        let online = self.session().is_some();
        for (name, confirm) in
            [("Restart...", Confirm::Restart), ("Power off...", Confirm::PowerOff)]
        {
            if ui.add_enabled(online, egui::Button::new(name)).clicked() {
                ui.close_menu();
                self.close_dialogs();
                self.confirm = Some(confirm);
            }
        }
    }

    /// What the telescope keeps by itself. All of it can be changed while it is busy.
    fn device_menu(&mut self, ui: &mut egui::Ui) {
        let online = self.session().is_some();
        let heater = self.heater.filter(|_| online);
        ui.add_enabled_ui(heater.is_some(), |ui| {
            ui.menu_button("Dew Heater", |ui| self.heater_slider(ui));
        });
        let volumes = Volume::ALL.map(|v| (v.name(), v));
        let current = self.status.volume.filter(|_| online);
        if let Some(volume) = choice(ui, "Volume", online, current, volumes) {
            self.set_volume(volume);
        }
        let levels = Indicator::ALL.map(|i| (i.name(), i));
        let current = self.status.indicator.filter(|_| online);
        if let Some(indicator) = choice(ui, "Indicator Brightness", online, current, levels) {
            self.set_indicator(indicator);
        }
        ui.separator();
        ui.menu_button("Alignment", |ui| {
            for page in Page::ALL {
                if ui.button(page.name()).clicked() {
                    ui.close_menu();
                    self.close_dialogs();
                    self.align_dialog = Some(page);
                }
            }
        });
        let tip = "Set the telescope's clock from this computer";
        let set_clock = ui.add_enabled(online, egui::Button::new("Set Clock"));
        if set_clock.tip(tip).clicked() {
            ui.close_menu();
            self.quick("Set clock", "set from this computer", |s| s.pi_set_time_now().map(drop));
        }
    }

    /// From off to full power, in steps of 10%.
    fn heater_slider(&mut self, ui: &mut egui::Ui) {
        // The menu may have closed while it was held.
        if ui.input(|i| !i.pointer.any_down() && !i.pointer.any_released()) {
            self.heat_held = None;
        }
        let on = self.heater == Some(true);
        let mut power = self.heat_held.unwrap_or(if on { self.heat } else { 0 });
        let text = match self.heat_held {
            Some(0) => "Off".into(),
            Some(held) => format!("{held}%"),
            None => self.heater_text().unwrap_or_default(),
        };
        ui.horizontal(|ui| {
            ui.spacing_mut().slider_width = HEAT_SLIDER;
            let slider = egui::Slider::new(&mut power, 0..=100).step_by(10.0).show_value(false);
            let slider = ui.add(slider);
            // As wide as the longest, or the menu would change its size.
            let size = egui::vec2(44.0, ui.spacing().interact_size.y);
            let left = egui::Layout::left_to_right(egui::Align::Center);
            ui.allocate_ui_with_layout(size, left, |ui| {
                ui.set_min_width(size.x);
                ui.label(text);
            });
            if slider.dragged() {
                self.heat_held = Some(power);
            } else if slider.drag_stopped() || slider.changed() {
                self.heat_held = None;
                self.set_heater(power);
            }
        });
    }

    fn camera_menu(&mut self, ui: &mut egui::Ui) {
        let usable = self.session().is_some() && !self.reconnecting && self.idle();
        let on = self.camera_on();
        let start = ui.add_enabled(usable && !on, egui::Button::new("Turn on"));
        if start.tip(CAMERA_TIP).clicked() {
            ui.close_menu();
            self.start_camera();
        }
        // Not while stacking: that would end the stack without a question.
        let stop = ui.add_enabled(usable && on, egui::Button::new("Turn off"));
        let tip = "Only while the camera is on and the telescope is not stacking or busy";
        if stop.disabled_tip(tip).clicked() {
            ui.close_menu();
            self.camera_asked = None;
            self.quick(CAMERA, "stopped", |s| s.iscope_stop_view(None).map(drop));
        }
        ui.separator();
        // Also possible when the camera is off or the connection is gone.
        let save = egui::Button::new("Save image...");
        if ui.add_enabled(self.image.is_some(), save).clicked() {
            ui.close_menu();
            self.save_image();
        }
    }

    fn menu_bar(&mut self, ui: &mut egui::Ui) {
        // The whole height of the bar, so that everything is centred in it.
        ui.spacing_mut().interact_size.y = 34.0;
        egui::menu::bar(ui, |ui| {
            style::hamburger(ui, |ui| self.main_menu(ui));
            ui.separator();
            ui.spacing_mut().button_padding.x = 14.0;
            for (tab, name) in [
                (Tab::Live, "Live View"),
                (Tab::Tonight, "Plan"),
                (Tab::Sky, "Sky"),
                (Tab::Review, "Observations"),
                (Tab::Files, "Captures"),
            ] {
                let on = self.tab == tab;
                let b = egui::Button::new(name).min_size(egui::vec2(0.0, 32.0));
                let b = b.fill(if on { style::TAB } else { Color32::TRANSPARENT });
                if ui.add(b).clicked() {
                    self.tab = tab;
                    if let (Tab::Files, true, Some(s)) =
                        (tab, self.files.is_empty(), self.session())
                    {
                        s.load_folders();
                    }
                }
            }
            // On every screen, so that it can always be reached.
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                // For the buttons of the window, well apart from STOP.
                ui.add_space(3.0 * style::WINDOW_BUTTON.x + 16.0);
                let text = RichText::new("STOP").size(16.0).strong().color(Color32::WHITE);
                let button = egui::Button::new(text)
                    .fill(Color32::from_rgb(170, 40, 40))
                    .min_size(egui::vec2(90.0, 34.0));
                let tip = "Stop the plan, slewing, focusing and stacking";
                let online = self.session().is_some();
                if ui.add_enabled(online, button).tip(tip).clicked() {
                    self.stop();
                }
                if !online {
                    ui.label(RichText::new("Not connected").color(DIM));
                }
                self.move_window(ui);
            });
        });
    }

    /// The free part of the menu bar stands in for the title bar, which the window does not have.
    fn move_window(&self, ui: &mut egui::Ui) {
        let free = ui.available_rect_before_wrap();
        let name = self.status.device.name.as_deref().filter(|_| self.session().is_some());
        app_title(ui, free, name);
        let free = ui.interact(free, ui.id().with("move"), Sense::click_and_drag());
        if free.double_clicked() {
            let maximized = ui.input(|i| i.viewport().maximized).unwrap_or(false);
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
        } else if free.drag_started_by(egui::PointerButton::Primary) {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
    }

    /// Without a title bar, the window has no border to change its size either.
    fn resize_window(&self, ctx: &egui::Context) {
        let maximized = ctx.input(|i| i.viewport().maximized).unwrap_or(false);
        if maximized {
            return;
        }
        let (at, pressed, down) = ctx
            .input(|i| (i.pointer.latest_pos(), i.pointer.primary_pressed(), i.pointer.any_down()));
        let Some(edge) = at.and_then(|at| edge(ctx.screen_rect(), at)) else { return };
        if pressed {
            ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(edge));
        }
        if pressed || !down {
            ctx.set_cursor_icon(match edge {
                ResizeDirection::North | ResizeDirection::South => egui::CursorIcon::ResizeVertical,
                ResizeDirection::East | ResizeDirection::West => egui::CursorIcon::ResizeHorizontal,
                ResizeDirection::NorthEast | ResizeDirection::SouthWest => {
                    egui::CursorIcon::ResizeNeSw
                }
                ResizeDirection::NorthWest | ResizeDirection::SouthEast => {
                    egui::CursorIcon::ResizeNwSe
                }
            });
        }
    }

    /// Why neither a plan nor a goto can start now, if so.
    fn goto_blocked(&self) -> Option<&'static str> {
        match () {
            _ if self.session().is_none() => Some("Connect to the telescope first"),
            _ if self.reconnecting => Some("The connection is down"),
            _ if !self.idle() => Some("The telescope is busy"),
            _ => None,
        }
    }

    fn sky_screen(&mut self, ctx: &egui::Context, enabled: bool) {
        let now = chrono::Utc::now().timestamp();
        let blocked = self.goto_blocked();
        let min_altitude = self.tonight.min_altitude;
        // The plan can change while the night is drawn.
        let night = self.tonight.night(now).cloned();
        let night = night.as_ref();
        let scope = self.last_scope.scope();
        let scope = scope.as_ref();
        let context =
            dome::Context { catalog: &self.catalog, night, min_altitude, now, scope, blocked };
        match self.sky.show(ctx, &context, &mut self.tonight, enabled) {
            Some(dome::Action::Goto(o)) => {
                self.close_dialogs();
                (self.ra, self.dec) = (sky::format_ra(o.ra), sky::format_dec(o.dec));
                (self.target, self.lp_filter) = (o.designation, o.lp_filter);
                self.target_dialog = true;
            }
            Some(dome::Action::Plan(o, at)) => match self.tonight.plan_object(&o, at, now) {
                Ok(text) => self.say(GREEN, text),
                Err(text) => self.say(style::AMBER, text),
            },
            Some(dome::Action::Note(text)) => self.say(style::AMBER, text),
            None => {}
        }
        // It follows the time.
        ctx.request_repaint_after(Duration::from_secs(30));
    }

    /// Use the scripts that were chosen in Plan also for the plan that is running, if it is
    /// the same one.
    fn scripts_changed(&mut self) {
        let t = &self.tonight;
        let now = chrono::Utc::now().timestamp();
        // Not known by its name, it has to have the target of the moment.
        let fits = self.planned_target().is_some_and(|target| {
            t.times(&target, now).iter().any(|&(start, end)| (start..end).contains(&now))
        });
        let chosen = scripts::names(&t.scripts);
        match self.after_plan.change(t.plan_name(), t.scripts.clone(), fits) {
            Ok(true) => {
                self.say(GREEN, format!("{chosen} will run when the running plan completes"));
            }
            Ok(false) if self.plan_running() => self.say(
                style::AMBER,
                "Another plan is running, so these scripts count from the next start of this plan",
            ),
            Ok(false) => {}
            Err(problem) => self.say(RED, problem),
        }
    }

    fn tonight_screen(&mut self, ctx: &egui::Context, enabled: bool) {
        let blocked = self.goto_blocked();
        let exposure = self.exposure_s.filter(|_| self.session().is_some());
        let firmware = self.status.device.firmware_int;
        let context = tonight::Context {
            now: chrono::Utc::now().timestamp(),
            blocked,
            running: self.plan_running(),
            plan_options: firmware.is_some_and(|v| v >= 2900),
            old_firmware: firmware.is_some_and(|v| v < 2900),
            exposure_s: exposure,
            catalog: &self.catalog,
            scripts: self.scripts.list(),
        };
        match self.tonight.show(ctx, &context, enabled) {
            Some(tonight::Action::Start(plan, sun)) if sun < SUN_LIMIT_DEG => {
                self.confirm = Some(Confirm::PlanNearSun(sun, plan));
            }
            Some(tonight::Action::Start(plan, _)) => self.start_plan(*plan),
            Some(tonight::Action::Problem(text)) => self.say(RED, text),
            Some(tonight::Action::Scripts) => self.scripts_changed(),
            None => {}
        }
        if let Some((old, new)) = self.tonight.renamed.take() {
            self.after_plan.rename(&old, &new);
        }
        // The line that shows the time has to move.
        ctx.request_repaint_after(Duration::from_secs(30));
    }

    fn show_connect_dialog(&mut self, ctx: &egui::Context) {
        let current = self.session().map(|s| s.scope.ip());
        let Some(dialog) = &mut self.connect_dialog else { return };
        match dialog.show(ctx, self.found.as_deref(), self.searching, current) {
            Some(Action::Search) => self.search_afresh(),
            Some(Action::Connect(host)) => {
                self.connect_dialog = None;
                self.connect(host);
            }
            Some(Action::Cancel) => self.connect_dialog = None,
            None => {}
        }
    }

    /// "Scopsy", with the name of the telescope while there is one.
    /// Whichever way the user exits. A script could not be seen or stopped any more.
    fn keep_open_for_scripts(&mut self, ctx: &egui::Context) {
        if self.running_scripts.is_empty() {
            self.exit_refused = false;
        } else if ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            // It can be closed from the taskbar.
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            self.exit_refused = true;
            ctx.request_repaint();
        }
    }

    fn show_exit_refused(&mut self, ctx: &egui::Context, below_menu: f32) {
        if !self.exit_refused {
            return;
        }
        let escape =
            |i: &mut egui::InputState| i.consume_key(Default::default(), egui::Key::Escape);
        let mut close = ctx.input_mut(escape);
        let size = egui::vec2(460.0, 170.0);
        style::dialog(ctx, below_menu, size, "A script is running", |ui| {
            ui.label(
                "Scopsy can't exit while a script is running. Click Stop script to end it, or wait \
                 until it has finished. Then exit again.",
            );
            let text = "Stop script is also at the bottom of the window.";
            ui.label(RichText::new(text).size(12.0).color(DIM));
            ui.add_space(8.0);
            for script in &self.running_scripts {
                ui.horizontal(|ui| {
                    let layout = egui::Layout::right_to_left(egui::Align::Center);
                    ui.with_layout(layout, |ui| {
                        scripts::stop_buttons(ui, std::slice::from_ref(script));
                    });
                });
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                close |= ui.button("Keep running").clicked();
            });
        });
        self.exit_refused = !close;
    }

    fn update_title(&mut self, ctx: &egui::Context) {
        let device = &self.status.device;
        let title = match device.name.as_ref().or(device.model.as_ref()) {
            Some(name) if self.session().is_some() => format!("Scopsy - {name}"),
            _ => "Scopsy".into(),
        };
        if title != self.title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.title = title;
        }
    }

    /// An alignment ends with its dialog, or it would go on measuring unseen.
    fn close_align_dialog(&mut self) {
        if self.align_dialog.take() == Some(Page::Polar) && self.aligning() {
            self.mount(Mount::EndAlign { accept: false });
        }
    }

    fn show_align_dialog(&mut self, ctx: &egui::Context, below_menu: f32) {
        let Some(page) = self.align_dialog else { return };
        let mut close = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        let level = if page == Page::Leveling { self.level_now() } else { Value::Null };
        let state = self.alignment_state();
        let note = match &self.operation {
            Some(o) => Some((DIM, format!("{}: {}", o.name, o.progress))),
            None => self.message.clone(),
        };
        let mut chosen = None;
        style::dialog(ctx, below_menu, page.size(), page.title(), |ui| {
            match page {
                Page::Leveling => align_dialog::leveling(ui, &level, &state),
                Page::Polar => {
                    let can = |mount| self.mount_problem(mount).is_none();
                    chosen = align_dialog::polar(ui, &state, note, can);
                }
            }
            ui.add_space(8.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                close |= ui.button("Close").clicked();
            });
        });
        if let Some(mount) = chosen {
            self.mount(mount);
        }
        if close {
            self.close_align_dialog();
        }
        // For the next level, and the age of the result.
        ctx.request_repaint_after(Duration::from_millis(250));
    }

    fn show_about(&mut self, ctx: &egui::Context, below_menu: f32) {
        let Some(about) = &mut self.about else { return };
        if about.show(ctx, below_menu, self.view, GITHUB) {
            self.about = None;
        }
    }

    fn test_notice_dialog(&mut self, ctx: &egui::Context, below_menu: f32) {
        if !self.test_notice {
            return;
        }
        let mut close =
            ctx.input(|i| i.key_pressed(egui::Key::Escape) || i.key_pressed(egui::Key::Enter));
        style::dialog(ctx, below_menu, egui::vec2(440.0, 250.0), TEST_NOTICE, |ui| {
            let version = concat!("Scopsy ", env!("CARGO_PKG_VERSION"), " is still being tested,");
            ui.label(format!("{version} and may not always do what you expect."));
            ui.add_space(10.0);
            let near = "Stay near your telescope while you use Scopsy, so that you can step in \
                        if it moves in a way it should not.";
            ui.label(RichText::new(near).size(15.0).color(style::AMBER));
            ui.add_space(10.0);
            ui.label("STOP at the top of the window stops the telescope.");
            ui.add_space(10.0);
            ui.label("Please report any issues, also small ones:");
            ui.hyperlink(ISSUES);
            ui.add_space(14.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                close |= ui.add(primary("I understand")).clicked();
            });
        });
        if close {
            self.test_notice = false;
        }
    }

    fn show_preferences(&mut self, ctx: &egui::Context, below_menu: f32) {
        let Some(mut prefs) = self.preferences.take() else { return };
        let current = self.session().and(self.status.raw_images);
        prefs.raw_images = prefs.raw_images.or(current);
        let star_minutes = prefs.star_minutes.get_or_insert(self.star_minutes);
        let show_log = prefs.show_log.get_or_insert(self.show_log);
        let web_view = prefs.web_view.get_or_insert_with(|| self.sky.web_view.clone());
        let phone = prefs.phone.get_or_insert_with(|| Phone {
            on: self.web_on,
            ask_pin: self.access.ask_pin,
            pin: self.access.pin.clone(),
            address: self.web_address(self.web.as_ref().map_or(web::PORT, |w| w.port)),
        });
        let (mut save, mut cancel) = (false, ctx.input(|i| i.key_pressed(egui::Key::Escape)));
        let mut pin_missing = false;
        style::dialog(ctx, below_menu, egui::vec2(420.0, 476.0), "Preferences", |ui| {
            ui.add_enabled_ui(current.is_some(), |ui| {
                ui.horizontal(|ui| {
                    ui.label("Live Preview");
                    ui.add_space(12.0);
                    ui.radio_value(&mut prefs.raw_images, Some(false), "JPG");
                    ui.add_space(8.0);
                    ui.radio_value(&mut prefs.raw_images, Some(true), "FIT (raw)");
                });
            });
            ui.add_space(6.0);
            let text = match (self.session(), prefs.raw_images) {
                (None, _) => "Connect to a telescope to see and change its image format.",
                (_, None) => "This telescope does not offer a choice of image format.",
                (_, Some(false)) => {
                    "Stacked images arrive quickly, already stretched by the telescope."
                }
                (_, Some(true)) => {
                    "Stacked images arrive as unstretched 16-bit data. They are about 50 MB \
                     each, and may take half a minute over Wi-Fi."
                }
            };
            ui.label(RichText::new(text).size(12.0).color(DIM));
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                let name = |m: u64| match m {
                    0 => "Off".into(),
                    1 => "1 minute".into(),
                    _ => format!("{m} minutes"),
                };
                ui.label("Measure stars and luminance every");
                ui.add_space(4.0);
                egui::ComboBox::from_id_salt("star_minutes")
                    .selected_text(name(*star_minutes))
                    .show_ui(ui, |ui| {
                        for m in tracking::MINUTES {
                            ui.selectable_value(star_minutes, m, name(m));
                        }
                    });
            });
            ui.add_space(6.0);
            let text = "Shown as a trend while stacking. Each time takes about 16 MB over Wi-Fi.";
            ui.label(RichText::new(text).size(12.0).color(DIM));
            ui.add_space(14.0);
            ui.checkbox(&mut phone.on, "Let phones on this network watch and move the mount");
            ui.add_space(6.0);
            if phone.on {
                ui.label(format!("Open {}", phone.address));
                ui.horizontal(|ui| {
                    ui.checkbox(&mut phone.ask_pin, "Ask for a PIN");
                    if !phone.ask_pin {
                        ui.label(
                            RichText::new("Anyone on this network gets in").color(style::AMBER),
                        );
                        return;
                    }
                    ui.add_space(4.0);
                    let field = egui::TextEdit::singleline(&mut phone.pin).desired_width(64.0);
                    let field = ui.add(field.char_limit(web::LONGEST_PIN));
                    field.tip("Another PIN signs out every phone");
                    phone.pin.retain(|c| c.is_ascii_digit());
                    pin_missing = !web::is_pin(&phone.pin);
                    let color = if pin_missing { RED } else { DIM };
                    ui.label(RichText::new("2 to 6 digits").size(12.0).color(color));
                });
            }
            let text = "They also see past stacks, and can start plans and stop the telescope. \
                        The page is not encrypted: use it on your own network only.";
            ui.label(RichText::new(text).size(12.0).color(DIM));
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                ui.label("Object Web View URL");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let usual = ui.add_enabled(web_view != WEB_VIEW, egui::Button::new("Default"));
                    if usual.clicked() {
                        *web_view = WEB_VIEW.to_owned();
                    }
                });
            });
            ui.add_space(2.0);
            ui.add(egui::TextEdit::singleline(web_view).desired_width(f32::INFINITY));
            let url_wrong = !dome::is_web_view(web_view.trim());
            let (text, color) = match url_wrong {
                true => ("Needs to start with https:// or http://, and to have %ID% in it", RED),
                false => ("For View on Web... in Sky. %ID% becomes the designation.", DIM),
            };
            ui.label(RichText::new(text).size(12.0).color(color));
            ui.add_space(14.0);
            ui.checkbox(show_log, "Show Log");
            ui.add_space(12.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                save = ui.add_enabled(!pin_missing && !url_wrong, primary("Save")).clicked();
                cancel |= ui.button("Cancel").clicked();
            });
        });
        if cancel {
            return;
        }
        if !save {
            self.preferences = Some(prefs);
            return;
        }
        if let (Some(raw), true) = (prefs.raw_images, prefs.raw_images != current) {
            // The next status report corrects this if it fails.
            self.status.raw_images = Some(raw);
            let done = if raw { "FIT (raw)" } else { "JPG" };
            self.quick("Live preview format", done, move |s| s.set_raw_images(raw));
        }
        self.star_minutes = prefs.star_minutes.unwrap_or(self.star_minutes);
        self.show_log = prefs.show_log.unwrap_or(self.show_log);
        if let Some(url) = prefs.web_view {
            self.sky.web_view = url.trim().to_owned();
        }
        let Some(phone) = prefs.phone else { return };
        self.access = self.access.change(&phone.pin, phone.ask_pin);
        self.web_on = phone.on;
        match &self.web {
            Some(_) if !phone.on => {
                self.web = None;
                self.say(PANEL_TEXT, "Phone page is off");
            }
            Some(server) => server.set_access(self.access.clone()),
            None if phone.on => self.start_web(),
            None => {}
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
            Confirm::PlanNearSun(degrees, _) => {
                ("Close to the Sun", plan_near_sun(*degrees), "Start anyway")
            }
            Confirm::OneExposure(seconds, _) => {
                ("One exposure for all targets?", one_exposure(*seconds), "Start plan")
            }
            Confirm::PowerOff => (
                "Power off the telescope?",
                "It has to be switched on again by hand. Park it first.".into(),
                "Power off",
            ),
            Confirm::Restart => (
                "Restart the telescope?",
                "This ends whatever it is doing, also a stack or a plan. Scopsy reconnects when \
                 the telescope is back, which can take a few minutes."
                    .into(),
                "Restart",
            ),
            Confirm::StopCapture => (
                "Stop the current capture?",
                match (self.plan_running(), self.frames()) {
                    (true, _) => "This also ends the plan that is running.".into(),
                    (_, Some(frames)) if self.status.saved_frames.is_some() => {
                        format!("This ends the continuous capture, with {frames}.")
                    }
                    (_, Some(frames)) => {
                        format!("This ends the stack, with {frames}. It cannot be continued.")
                    }
                    _ => "This ends the stack. It cannot be continued.".into(),
                },
                "Stop capture",
            ),
        };
        let cancel = match confirm {
            Confirm::StopCapture => "Keep going",
            _ => "Cancel",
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
                    if ui.button(cancel).clicked() {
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
                (true, Some(Confirm::PlanNearSun(_, plan))) => match self.goto_blocked() {
                    None => self.start_plan(*plan),
                    // A phone may have started something while the question was open.
                    Some(problem) => self.say(RED, format!("The plan was not started: {problem}")),
                },
                (true, Some(Confirm::Restart)) => self.restart_telescope(),
                (true, Some(Confirm::OneExposure(seconds, mut plan))) => {
                    // Something may have started while the question was open.
                    if self.idle() {
                        plan.targets.iter_mut().for_each(|t| t.set_exposure(seconds));
                        let scripts = self.tonight.scripts.clone();
                        let save_frames = self.tonight.save_frames;
                        self.send_plan(*plan, Some(seconds), save_frames, scripts);
                    } else {
                        self.say(RED, "The plan was not started: the telescope is busy");
                    }
                }
                (true, Some(Confirm::PowerOff)) => self.power_off(),
                (true, Some(Confirm::StopCapture)) => self.stop_capture(),
                _ => {}
            }
        }
    }
}

fn plan_near_sun(degrees: f64) -> String {
    format!(
        "This plan has a target {degrees:.0}° from the Sun. Pointing there without a solar filter \
         can destroy the camera."
    )
}

fn one_exposure(seconds: u32) -> String {
    format!(
        "The targets in this plan have different exposures, but the telescope uses one for the \
         whole plan. Start with {seconds} s for all of them? To use another one, cancel and choose \
         it for every target in the Plan tab."
    )
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        // It is hidden during the first frame.
        if !self.maximize {
            self.window.see(&ctx.input(|i| i.viewport().clone()), ctx.zoom_factor());
        } else if ctx.cumulative_pass_nr() > 0 {
            self.maximize = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(true));
        } else {
            ctx.request_repaint();
        }
        self.draw(ctx);
        if self.saved_at.elapsed() > SAVE_EVERY {
            self.write_files();
        }
    }

    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        self.write_files();
    }
}

impl App {
    fn draw(&mut self, ctx: &egui::Context) {
        self.receive();
        if let Some(live) = &self.live {
            let s = &self.status;
            let frames = s.stacked_frames.or(s.saved_frames).filter(|_| self.stacking());
            live.set_frames(frames.unwrap_or(0), s.saved_frames.is_none());
        }
        self.track();
        self.forget_old_images();
        self.update_title(ctx);
        self.answer_phones();
        if let Some(web) = &self.web {
            web.publish(&self.web_state(), self.web_images());
        }
        self.keep_open_for_scripts(ctx);
        // Far below the smallest size of the window: not a real one.
        if ctx.screen_rect().width() < 400.0 {
            return;
        }
        // One question at a time, and only where it was asked.
        if self.tab != Tab::Review
            || self.connect_dialog.is_some()
            || self.preferences.is_some()
            || self.about.is_some()
            || self.confirm.is_some()
        {
            self.stacks.stop_asking();
        }
        if self.tab != Tab::Review || ctx.input(|i| i.viewport().close_requested()) {
            self.stacks.finish_note();
        }
        if self.stacks.take_noted() {
            self.write_files();
        }
        if self.tab != Tab::Files
            || self.connect_dialog.is_some()
            || self.preferences.is_some()
            || self.about.is_some()
            || self.confirm.is_some()
        {
            self.files.stop_asking();
        }
        // Keeps the keyboard, too, away from what is behind the dialog.
        let modal = self.connect_dialog.is_some()
            || self.preferences.is_some()
            || self.about.is_some()
            || self.scripts.open
            || self.exit_refused
            || self.test_notice
            || self.align_dialog.is_some()
            || self.target_dialog
            || self.capture_dialog
            || self.stacks.asking()
            || self.files.is_asking();
        let block = |ui: &mut egui::Ui| {
            if modal {
                ui.disable();
            }
        };
        egui::TopBottomPanel::top("menu").frame(style::panel_frame(ctx)).show(ctx, |ui| {
            // The other dialogs leave STOP within reach.
            if self.connect_dialog.is_some() {
                ui.disable();
            }
            self.menu_bar(ui);
        });
        let below_menu = ctx.available_rect().top();
        egui::TopBottomPanel::bottom("bar")
            .exact_height(27.0)
            .frame(style::panel_frame(ctx))
            .show(ctx, |ui| self.bottom_bar(ui));
        if self.show_log {
            egui::TopBottomPanel::bottom("log")
                .resizable(true)
                .default_height(130.0)
                .height_range(70.0..=300.0)
                .frame(style::panel_frame(ctx))
                .show(ctx, |ui| {
                    block(ui);
                    self.log_panel(ui);
                });
        }
        if self.tab == Tab::Tonight {
            self.tonight_screen(ctx, !modal);
        } else if self.tab == Tab::Sky {
            self.sky_screen(ctx, !modal);
        } else {
            self.telescope_screen(ctx, modal);
        }
        match self.held.take() {
            Some(angle) => self.nudge(angle),
            None => (self.last_nudge, self.held_since, self.move_failed) = (None, None, false),
        }
        self.confirm_dialog(ctx);
        self.show_connect_dialog(ctx);
        self.show_preferences(ctx, below_menu);
        self.show_about(ctx, below_menu);
        // Before the others, as Escape is for this one.
        self.show_exit_refused(ctx, below_menu);
        if let Some(step) = self.scripts.show(ctx, below_menu, &self.running_scripts) {
            if let Some(folder) = self.scripts.folder() {
                let telescope = self.session().map(|s| s.scope.ip());
                let device = &self.status.device;
                session::run_scripts(folder, vec![step], telescope, device, &self.out);
            }
        }
        self.test_notice_dialog(ctx, below_menu);
        self.show_align_dialog(ctx, below_menu);
        self.show_target_dialog(ctx, below_menu);
        self.show_capture_dialog(ctx, below_menu);
        if let Err(e) = self.stacks.removing_dialog(ctx, below_menu) {
            self.say(RED, e);
        }
        let busy = self.capturing() || self.plan_running();
        let actions = self.files.delete_dialog(ctx, below_menu, busy);
        self.files_actions(actions);
        window_buttons(ctx);
        self.resize_window(ctx);
        // After everything has been drawn.
        self.view.apply(ctx, tonight::drag_layer());
    }

    /// Live view, Observations or Captures.
    fn telescope_screen(&mut self, ctx: &egui::Context, modal: bool) {
        let block = |ui: &mut egui::Ui| {
            if modal {
                ui.disable();
            }
        };
        if self.tab == Tab::Live {
            self.update_weather(ctx);
            let frame = style::panel_frame(ctx).inner_margin(egui::Margin::symmetric(12.0, 8.0));
            egui::TopBottomPanel::top("summary").frame(frame).show(ctx, |ui| {
                block(ui);
                self.summary(ui);
            });
            // From the bottom up.
            if self.star_minutes > 0 {
                egui::TopBottomPanel::bottom("trend").frame(frame).show(ctx, |ui| {
                    block(ui);
                    self.trend(ui);
                });
            }
            egui::TopBottomPanel::bottom("image_bar").frame(frame).show(ctx, |ui| {
                block(ui);
                self.image_bar(ui);
            });
        }
        let back = if self.tab == Tab::Review { style::PANEL_BG } else { IMAGE_BG };
        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(back).inner_margin(egui::Margin::same(4.0)))
            .show(ctx, |ui| {
                block(ui);
                match self.tab {
                    Tab::Files => self.files_tab(ui),
                    Tab::Review => {
                        let planned = self.planned_target();
                        let online = self.session().is_some();
                        if let Some(target) = self.stacks.show(ui, planned.as_deref(), online) {
                            self.show_subs(target);
                        }
                    }
                    _ => self.live_tab(ui),
                }
            });
    }
}

/// The name of the app and of the `telescope`, in the middle of the window or as near to
/// it as the `free` part of the bar allows. A long name is cut off.
fn app_title(ui: &egui::Ui, free: Rect, telescope: Option<&str>) {
    let font = egui::FontId::proportional(17.0);
    let p = ui.painter();
    let (app, margin) = ("Scopsy for Seestar", 12.0);
    let room = free.width() - 2.0 * margin;
    if room < p.layout_no_wrap(app.into(), font.clone(), TITLE).size().x {
        return;
    }
    let text = telescope.map_or(app.into(), |name| format!("{app} - {name}"));
    let mut text = egui::text::LayoutJob::simple_singleline(text, font, TITLE);
    text.wrap = egui::text::TextWrapping::truncate_at_width(room);
    let text = ui.fonts(|f| f.layout_job(text));
    let half = text.size() / 2.0;
    let (left, right) = (free.left() + margin + half.x, free.right() - margin - half.x);
    let x = ui.ctx().screen_rect().center().x.clamp(left, right);
    let at = Pos2::new(x, free.center().y) - half;
    // There is no bold font: drawn twice, a little apart, it looks like one.
    p.galley(at, text.clone(), TITLE);
    p.galley(at + egui::vec2(0.8, 0.0), text, TITLE);
}

/// How long ago the image was updated, at the bottom right of the preview.
fn image_age(p: &egui::Painter, view: Rect, age: Duration) {
    let text = match age.as_secs() {
        s @ 0..60 => format!("Updated {s} s ago"),
        s => format!("Updated {} min ago", s / 60),
    };
    let text = p.layout_no_wrap(text, egui::FontId::proportional(13.0), PANEL_TEXT);
    let size = text.size() + egui::vec2(16.0, 8.0);
    let place = Rect::from_min_size(view.max - size - egui::vec2(8.0, 8.0), size);
    style::text_on_image(p, place.min + egui::vec2(8.0, 4.0), &text);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::weather::Weather;
    use eframe::egui::{pos2, Event as Input, PointerButton, Pos2, RawInput, Rect};

    struct Bench {
        ctx: egui::Context,
        app: App,
    }

    impl Bench {
        fn frame(&mut self, events: Vec<Input>) -> egui::FullOutput {
            let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1400.0, 850.0)));
            let input = RawInput { screen_rect, events, ..Default::default() };
            self.ctx.clone().run(input, |ctx| self.app.draw(ctx))
        }

        /// Ask the window to close.
        fn exit_is_refused(&mut self) -> bool {
            let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1400.0, 850.0)));
            let mut input = RawInput { screen_rect, ..Default::default() };
            let window = input.viewports.entry(egui::ViewportId::ROOT).or_default();
            window.events.push(egui::ViewportEvent::Close);
            let out = self.ctx.clone().run(input, |ctx| self.app.draw(ctx));
            let commands = &out.viewport_output[&egui::ViewportId::ROOT].commands;
            commands.contains(&egui::ViewportCommand::CancelClose)
        }

        /// The last text drawn that is exactly `text`.
        fn find(&mut self, text: &str) -> Option<Pos2> {
            self.frame(vec![]).shapes.iter().rev().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == text => {
                    Some(t.visual_bounding_rect().center())
                }
                _ => None,
            })
        }

        fn drag(&mut self, from: Pos2, to: Pos2) {
            let button = |pos, pressed| Input::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            };
            self.frame(vec![Input::PointerMoved(from)]);
            self.frame(vec![button(from, true)]);
            if from != to {
                self.frame(vec![Input::PointerMoved(from.lerp(to, 0.5))]);
                self.frame(vec![Input::PointerMoved(to)]);
            }
            self.frame(vec![button(to, false)]);
            self.frame(vec![]);
        }

        /// The button to select a target: two rows above the autofocus.
        fn target_icon(&mut self) -> Pos2 {
            self.find("AF").unwrap() - egui::vec2(0.0, 68.0)
        }

        fn click(&mut self, text: &str) {
            let pos = self.find(text).unwrap_or_else(|| panic!("{text:?} is not shown"));
            self.drag(pos, pos);
        }

        /// Open the menu behind the icon, and go through it.
        fn menu(&mut self, items: &[&str]) {
            let pos = pos2(24.0, self.find("Plan").unwrap().y);
            self.drag(pos, pos);
            items.iter().for_each(|item| self.click(item));
        }

        fn wait(&mut self, what: &str, done: impl Fn(&App) -> bool) {
            let started = Instant::now();
            while !done(&self.app) {
                let log: Vec<_> = self.app.log.iter().map(|l| &l.2).collect();
                assert!(started.elapsed() < Duration::from_secs(25), "waiting for {what}: {log:?}");
                std::thread::sleep(Duration::from_millis(50));
                self.frame(vec![]);
            }
        }
    }

    #[test]
    fn the_log_is_on_every_tab_until_hidden() {
        let ctx = egui::Context::default();
        let mut b = Bench { app: App::new(&ctx, None, None), ctx };
        b.app.note(DIM, "something happened");
        for tab in ["Live View", "Plan", "Captures"] {
            b.click(tab);
            assert!(b.find("something happened").is_some(), "{tab}");
        }
        for shown in [false, true] {
            b.menu(&["Preferences..."]);
            b.click("Show Log");
            b.click("Save");
            for tab in ["Live View", "Plan", "Captures"] {
                b.click(tab);
                assert_eq!(b.find("something happened").is_some(), shown, "{tab}");
            }
        }
    }

    #[test]
    fn the_sky_has_a_filter_and_a_time() {
        let ctx = egui::Context::default();
        let mut b = Bench { app: App::new(&ctx, None, None), ctx };
        b.click("Sky");
        assert!(b.find("Where are you observing from?").is_some());
        b.app.tonight = Tonight::load(&json!({"lat": "53.5", "lon": "-113.5"}), None);
        b.frame(vec![]);
        for text in ["Galaxies", "Open clusters", "Object Details", "N", "NE", "W"] {
            assert!(b.find(text).is_some(), "{text}");
        }
        b.click("Galaxies");
        assert_eq!(b.app.settings()["sky"], json!({"hidden": ["Galaxy"]}));
        b.click("All");
        assert!(b.app.settings()["sky"].is_null());
        // A click selects what is there, and one on nothing ends that.
        let hint = "Click an object in the sky to see it here.";
        assert!(b.find("Object Details").is_some() && b.find(hint).is_some());
        let label = b.frame(vec![]).shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text().starts_with("M ") => {
                Some(t.visual_bounding_rect().left_center() - egui::vec2(8.0, 0.0))
            }
            _ => None,
        });
        let label = label.expect("there is always one of Messier");
        b.drag(label, label);
        for text in ["RA", "Dec", "Best filter", "Position", "Highest"] {
            assert!(b.find(text).is_some() && b.find(hint).is_none(), "{text}");
        }
        // The buttons at the top left of the sky.
        let icon = |b: &mut Bench, i: usize| {
            let night = b.app.tonight.night(chrono::Utc::now().timestamp()).unwrap().darkness();
            let row = b.find(&night).unwrap().y;
            let gap = b.ctx.style().spacing.item_spacing.y;
            let pos = pos2(300.0, row + 32.0 + 2.0 * gap + 32.0 * i as f32);
            b.drag(pos, pos);
        };
        // On the slider, above the hours and right of this one.
        let slider = |b: &mut Bench| b.find("02:00").unwrap() + egui::vec2(200.0, -21.0);
        // Without a zoom there is nothing to reset.
        icon(&mut b, 0);
        b.drag(label, label);
        // The wheel zooms in there, and out again to the whole sky.
        let (selected, north) = (b.app.sky.selected(), b.find("N").unwrap());
        assert!(selected.is_some());
        let wheel = |b: &mut Bench, lines: f32| {
            let unit = egui::MouseWheelUnit::Line;
            let delta = egui::vec2(0.0, lines);
            b.frame(vec![Input::MouseWheel { unit, delta, modifiers: Default::default() }]);
            (0..60).for_each(|_| drop(b.frame(vec![])));
        };
        wheel(&mut b, 5.0);
        assert!(b.app.sky.zoomed(), "closer");
        b.drag(label, label);
        assert_eq!(b.app.sky.selected(), selected);
        // Dragging takes the sky along and selects nothing else.
        let middle = slider(&mut b) - egui::vec2(80.0, 295.0);
        let to = middle + (middle - label).normalized() * 90.0;
        b.drag(middle, to);
        assert_eq!(b.app.sky.selected(), selected);
        b.drag(label, label);
        assert_ne!(b.app.sky.selected(), selected, "it is elsewhere");
        b.drag(to, middle);
        wheel(&mut b, -20.0);
        b.drag(label, label);
        assert_eq!(b.app.sky.selected(), selected);
        assert!(b.find("N").unwrap().distance(north) < 1.0);
        // So do the button, and a double click where there is nothing.
        // Not by where the N is: it can stay there if what is in the middle is in the north.
        let zoomed = |b: &mut Bench| {
            b.frame(vec![]);
            b.app.sky.zoomed()
        };
        for button in [true, false] {
            b.drag(label, label);
            wheel(&mut b, 5.0);
            assert!(zoomed(&mut b));
            if button {
                icon(&mut b, 0);
            } else {
                b.app.sky.hide_all(true);
                b.drag(middle, middle);
                assert!(zoomed(&mut b), "not with one click");
                b.drag(middle, middle);
                b.app.sky.hide_all(false);
            }
            assert!(!zoomed(&mut b), "{button}");
        }
        // One on the name of a constellation shows all of it. Ursa Minor is always up here.
        b.app.sky.hide_all(true);
        (0..60).for_each(|_| drop(b.frame(vec![]))); // or it would be a third click
        let name = b.find("URSA MINOR").expect("nothing is in its way");
        b.drag(name, name);
        b.drag(name, name);
        assert!(zoomed(&mut b));
        icon(&mut b, 0);
        b.app.sky.hide_all(false);
        b.drag(label, label);
        assert_eq!(b.app.sky.selected(), selected);
        b.click("Goto");
        assert!(b.app.operation.is_none() && b.app.target.is_empty(), "not without a telescope");
        // The menu is the same, and only for objects.
        let count = |b: &mut Bench, text: &str| {
            let shapes = b.frame(vec![]).shapes;
            let is = |s: &egui::epaint::ClippedShape| match &s.shape {
                egui::Shape::Text(t) => t.galley.text() == text,
                _ => false,
            };
            shapes.iter().filter(|s| is(s)).count()
        };
        let right_click = |b: &mut Bench, pos| {
            for pressed in [true, false] {
                let button = PointerButton::Secondary;
                let modifiers = Default::default();
                b.frame(vec![
                    Input::PointerMoved(pos),
                    Input::PointerButton { pos, button, pressed, modifiers },
                ]);
            }
        };
        let nothing = b.find("NE").unwrap() - egui::vec2(40.0, 0.0);
        right_click(&mut b, nothing);
        assert_eq!(count(&mut b, "Add to Plan"), 1);
        right_click(&mut b, label);
        assert_eq!(["View on Web...", "Goto", "Add to Plan"].map(|t| count(&mut b, t)), [2; 3]);
        // The title of the menu, above its first button.
        let shapes = b.frame(vec![]).shapes;
        let places = |text: &str| -> Vec<Rect> {
            let found = shapes.iter().filter_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text().starts_with(text) => {
                    Some(t.visual_bounding_rect())
                }
                _ => None,
            });
            found.collect()
        };
        let titled = places("View on Web...").iter().any(|button| {
            places("M ").iter().any(|t| {
                (t.left() - button.left()).abs() < 12.0
                    && (5.0..40.0).contains(&(button.top() - t.bottom()))
            })
        });
        assert!(titled);
        assert!(b.app.tonight.targets.is_empty());
        b.click("Add to Plan");
        assert_eq!((b.app.tonight.targets.len(), count(&mut b, "Add to Plan")), (1, 1));
        b.click("Add to Plan");
        assert!(b.app.tonight.targets.len() == 1, "only once in the list");
        let nothing = b.find("NE").unwrap() - egui::vec2(40.0, 0.0);
        b.drag(nothing, nothing);
        assert!(b.find(hint).is_some());
        // The slider reaches from the first to the last hour of the chart.
        let night = b.app.tonight.night(chrono::Utc::now().timestamp()).unwrap();
        let (start, end) = (crate::night::clock(night.start), crate::night::clock(night.end));
        let bar = slider(&mut b);
        for (by, time) in [(-3000.0, start), (3000.0, end)] {
            b.drag(bar, bar + egui::vec2(by, 0.0));
            // Above the dome, not on the bar.
            let shown = b.frame(vec![]).shapes.iter().any(|s| match &s.shape {
                egui::Shape::Text(t) => t.galley.text() == time && t.pos.y < 200.0,
                _ => false,
            });
            assert!(shown, "{time}");
        }
        // The plan gets an object at the time of the slider.
        b.app.tonight.blocks.clear();
        b.drag(bar, bar);
        let at = b.app.sky.time_of_slider().unwrap();
        b.app.sky.select("NGC 188"); // always up
        b.click("Add to Plan");
        assert_eq!(b.app.tonight.blocks[0].start, at, "also if it has passed");
        b.click("Add to Plan");
        let blocks = &b.app.tonight.blocks;
        assert!(blocks.len() == 2 && blocks[1].start == blocks[0].end, "once more");
        assert_eq!(blocks[0].target, blocks[1].target);
        // The plan is below the slider, where it can be changed.
        assert_eq!(b.app.tonight.blocks.len(), 2);
        b.app.tonight.blocks.pop();
        // An hour has no room for more than the name.
        let name = "NGC 188";
        let block = b.find(name).unwrap();
        assert!(block.y > slider(&mut b).y);
        b.app.sky.select("M 31");
        let before = b.app.sky.selected();
        b.drag(block, block);
        assert_ne!(b.app.sky.selected(), before, "clicking it selects the object");
        assert_eq!(
            (b.app.tonight.blocks[0].start, b.app.sky.time_of_slider()),
            (at, Some(at)),
            "nothing moves"
        );
        let by = egui::vec2(if block.x > 800.0 { -150.0 } else { 150.0 }, 0.0);
        b.drag(block, block + by);
        assert_ne!(b.app.tonight.blocks[0].start, at, "dragged");
        assert_eq!(b.app.sky.time_of_slider(), Some(at), "the slider stays");
        b.app.tonight.blocks[0].end += at - b.app.tonight.blocks[0].start;
        b.app.tonight.blocks[0].start = at;
        // Another night, at the same hour.
        let date = |t: i64| crate::night::local(t).format("%-d %B %Y").to_string();
        let noon = crate::night::noon_before(chrono::Utc::now().timestamp());
        let (tonight, next) = (date(noon), date(noon + 24 * 3600));
        let (day, time) = (b.find(&tonight).unwrap(), b.find(&crate::night::clock(at)).unwrap());
        assert!(day.y < time.y && (day.x - time.x).abs() < 150.0, "above the time");
        b.drag(day + egui::vec2(110.0, 0.0), day + egui::vec2(110.0, 0.0));
        assert!(b.find(&next).is_some() && b.find(&crate::night::clock(at)).is_some());
        let there = b.find(name).unwrap();
        assert!((there.x - block.x).abs() < 15.0, "the plan has the same hours there");
        b.app.tonight.blocks.clear();
        b.click("Add to Plan");
        assert_eq!(b.app.tonight.blocks[0].start, at, "the plan is for tonight");
        b.click(&next);
        b.click("Tonight");
        assert!(b.find(&tonight).is_some() && b.find("Tonight").is_none());
        // The months and years of the calendar.
        let month = |months: u32| {
            let first = chrono::Datelike::with_day(&crate::night::local(noon).date_naive(), 1);
            let then = first.unwrap() + chrono::Months::new(months);
            then.format("%B %Y").to_string()
        };
        b.click(&tonight);
        for (at, sign, to) in [(0, "⏵", 1), (1, "⏩", 13), (13, "⏪", 1), (1, "⏴", 0)] {
            // The arrows beside the date are the same.
            let head = b.find(&month(at)).unwrap();
            let x = [("⏪", -108.0), ("⏴", -78.0), ("⏵", 82.0), ("⏩", 112.0)];
            let x = x.iter().find(|x| x.0 == sign).unwrap().1;
            b.drag(head + egui::vec2(x, 0.0), head + egui::vec2(x, 0.0));
            assert!(b.find(&month(to)).is_some(), "{sign}");
        }
        b.click("15");
        let shown = date(noon).split_once(' ').map(|d| format!("15 {}", d.1)).unwrap();
        assert!(b.find(&shown).is_some());
        // The clock beside the time.
        let date = b.find(&shown).unwrap();
        let now = pos2(date.x + 50.0, time.y);
        b.drag(now, now);
        assert_eq!(b.app.sky.time_of_slider(), None);
        assert!(b.find(&tonight).is_some());
        // Finding an object.
        icon(&mut b, 1);
        assert!(b.find("Designation or name").is_some());
        b.frame(vec![Input::Text("NGC 188".into())]);
        b.frame(vec![]);
        let enter = |pressed| Input::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Default::default(),
        };
        b.frame(vec![enter(true), enter(false)]);
        b.frame(vec![]);
        assert!(b.find("Best filter").is_some() && zoomed(&mut b), "selected and in view");
        b.app.sky.select("M 31");
        assert_ne!(b.app.sky.selected(), None);
        b.click("Live View");
        assert!(b.find("Galaxies").is_none());
    }

    #[test]
    fn the_summary_is_above_the_live_view() {
        let ctx = egui::Context::default();
        let mut b = Bench { app: App::new(&ctx, None, None), ctx };
        b.app.status = Status {
            eq_mode: Some(true),
            tracking: Some(true),
            balance_angle: Some(0.4),
            temperature_c: Some(41.46),
            sensor_temperature_c: Some(21.19),
            battery_percent: Some(81.0),
            charging: Some(true),
            ..Default::default()
        };
        b.app.heater = Some(true);
        b.app.tonight = Tonight::load(&json!({"lat": "51.5", "lon": "0"}), None);
        let site = b.app.tonight.site().unwrap();
        assert!(b.app.weather.due(site, Instant::now()));
        let weather = Weather { temperature: -3.2, dew_point: -4.0 };
        b.app.out.send(Msg::Weather(site, Ok(weather)));
        b.frame(vec![]);
        let shown =
            ["EQ, tracking", "41.5 °C", "21.2 °C", "-3.2 °C", "-4.0 °C", "On", "81%, charging"];
        let at = shown.map(|text| b.find(text).unwrap_or_else(|| panic!("{text}")));
        assert!(at.windows(2).all(|p| p[0].x < p[1].x && (p[0].y - p[1].y).abs() < 3.0), "{at:?}");
        assert!(at[0].y < b.target_icon().y);
        assert!(b.find("Tilt").is_none(), "only on the Alignment page");
        // The times of the target are on the image, in the top right corner.
        let now = chrono::Utc::now().timestamp();
        b.app.status.plan_state = Some("working".into());
        b.app.status.target_name = Some("M 31".into());
        b.app.sent = vec![("M 31".into(), now - 600, now + 7500)];
        let shapes = b.frame(vec![]).shapes;
        let times = format!("{} to {}", night::clock(now - 600), night::clock(now + 7500));
        let times = [times.as_str(), "2h 05m left"].map(|text| {
            let found = shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == text => Some(t.visual_bounding_rect()),
                _ => None,
            });
            found.unwrap_or_else(|| panic!("{text}"))
        });
        assert!(times[0].max.y <= times[1].min.y + 1.0, "{times:?}");
        assert!(times.iter().all(|r| r.min.y > at[0].y && (1370.0..1390.0).contains(&r.max.x)));
        // After a restart, from the plan that is open, before its tab is.
        let hour = |t: i64| night::local(t).format("%H:00").to_string();
        let (start, end) = (now.div_euclid(3600) * 3600, now.div_euclid(3600) * 3600 + 3600);
        let block = json!({"name": "M 31", "ra": 0.7, "dec": 41.3, "start": hour(start),
            "end": hour(end)});
        let plan = json!({"plans": [{"name": "a", "plan": {"blocks": [block]}}]});
        let before = std::mem::take(&mut b.app.sent);
        let open = std::mem::replace(&mut b.app.tonight, Tonight::load(&plan, None));
        let times = b.app.target_times(now);
        let hours = format!("{} to {}, ", hour(start), hour(end));
        assert!(times.as_ref().is_some_and(|t| t.starts_with(&hours)), "{times:?} {hours}");
        (b.app.sent, b.app.tonight) = (before, open);
        // In the smallest window, nothing in the bar runs into the next one.
        (b.app.status.eq_mode, b.app.status.parked) = (Some(false), Some(false));
        let size = egui::vec2(1000.0, 600.0);
        let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, size));
        let input = RawInput { screen_rect, ..Default::default() };
        drop(b.ctx.run(input.clone(), |ctx| b.app.draw(ctx)));
        let out = b.ctx.run(input, |ctx| b.app.draw(ctx));
        let mut bar: Vec<_> = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) if (40.0..85.0).contains(&t.pos.y) => {
                    Some((t.visual_bounding_rect(), t.galley.elided, t.galley.text().to_owned()))
                }
                _ => None,
            })
            .collect();
        assert!(bar.len() >= 20, "{bar:?}");
        bar.sort_by(|a, b| a.0.left().total_cmp(&b.0.left()));
        for (i, (r, cut, text)) in bar.iter().enumerate() {
            assert!(!cut && r.right() < 1000.0, "{text}");
            let same_line = |o: &&(Rect, bool, String)| (o.0.center().y - r.center().y).abs() < 6.0;
            if let Some(next) = bar[i + 1..].iter().find(same_line) {
                assert!(r.right() + 3.0 < next.0.left(), "{text} and {}", next.2);
            }
        }
        b.app.status.plan_state = None;
        b.click("Captures");
        assert!(b.find("Scope temp").is_none());
        for panel in ["No target", "AF", "Mount"] {
            assert!(b.find(panel).is_none(), "{panel}");
        }
    }

    #[test]
    fn the_image_fits_or_fills_the_view() {
        let ctx = egui::Context::default();
        let mut b = Bench { app: App::new(&ctx, None, None), ctx };
        let image = egui::ColorImage::new([108, 192], Color32::WHITE);
        b.app.texture = Some(b.ctx.load_texture("test", image, Default::default()));
        let texture = b.app.texture.as_ref().unwrap().id();
        b.app.status.stage = Some("ContinuousExposure".into());
        b.app.star_minutes = 0; // no trend
                                // Where the image is, and the part of the window it may be drawn in.
        let area = |b: &mut Bench| {
            let shapes = b.frame(vec![]).shapes;
            let mut found = shapes.iter().filter_map(|s| match &s.shape {
                egui::Shape::Mesh(m) if m.texture_id == texture => {
                    Some((m.calc_bounds(), s.clip_rect))
                }
                egui::Shape::Rect(r) if r.fill_texture_id == texture => Some((r.rect, s.clip_rect)),
                _ => None,
            });
            found.next().expect("an image")
        };
        let press = |b: &mut Bench, x: f32| {
            let (_, view) = area(b);
            let at = pos2(view.min.x + x, b.find("AF").unwrap().y - 34.0);
            b.drag(at, at);
        };
        area(&mut b);
        press(&mut b, 52.0);
        let (image, view) = area(&mut b);
        assert!((image.width() - view.width()).abs() < 1.0, "{image:?} {view:?}");
        assert!(image.height() > view.height() && (image.center() - view.center()).length() < 1.0);
        // The trend makes the view smaller, but not the image narrower.
        b.app.star_minutes = 2;
        b.frame(vec![]);
        let (image, less) = area(&mut b);
        assert!(less.height() < view.height() && (image.width() - less.width()).abs() < 1.0);
        press(&mut b, 20.0);
        let (image, view) = area(&mut b);
        assert!((image.height() - view.height()).abs() < 1.0 && image.width() < view.width());
        // Stopped: `stage` stays, and the image goes.
        b.app.status.state = Some("cancel".into());
        b.frame(vec![]);
        assert!(b.app.texture.is_none());
    }

    #[test]
    fn focus_is_on_the_image() {
        let ctx = egui::Context::default();
        let mut b = Bench { app: App::new(&ctx, None, None), ctx };
        b.app.status.focus_position = Some(1580);
        let (af, mf) = (b.find("AF").unwrap(), b.find("MF").unwrap());
        assert!(af.x < 50.0 && af.x < mf.x && (af.y - mf.y).abs() < 1.0);
        assert!(b.find("Autofocus").is_none() && b.find("1580").is_none());
        b.click("AF");
        b.click("MF");
        assert!(b.app.operation.is_none() && !b.app.focus_window, "not without a telescope");
        b.app.focus_window = true;
        b.frame(vec![]);
        for text in ["Manual Focus", "1580", "-10", "-1", "+1", "+10"] {
            assert!(b.find(text).is_some(), "{text}");
        }
        b.click("+10");
        assert_eq!(b.app.status.focus_position, Some(1580), "not without a telescope");
        // It can be moved, but not over the menu bar with STOP.
        let title = b.find("Manual Focus").unwrap();
        b.drag(title, pos2(700.0, 5.0));
        let moved = b.find("Manual Focus").unwrap();
        assert!(moved.x > title.x + 50.0 && moved.y > 80.0, "{moved:?}");
        // What is behind it still works.
        let icon = b.target_icon();
        b.drag(icon, icon);
        b.click("Plan");
        assert!(b.app.tab == Tab::Tonight && b.find("Manual Focus").is_none());
        b.click("Live View");
        assert!(b.find("Manual Focus").is_some());
    }

    #[test]
    fn the_mount_has_a_window() {
        let ctx = egui::Context::default();
        let mut b = Bench { app: App::new(&ctx, None, None), ctx };
        b.app.status.eq_mode = Some(true);
        let controls = ["Open arm", "Park", "Tracking", "⏶", "⏴", "⏷", "⏵", "Slow", "Fast"];
        let controls = controls.into_iter().chain(["Polar align", "Re-measure"]);
        // Below the focus buttons, and like them useless without a telescope.
        let button = b.find("AF").unwrap() + egui::vec2(0.0, 34.0);
        b.drag(button, button);
        assert!(!b.app.mount_window);
        assert!(controls.clone().all(|text| b.find(text).is_none()));
        b.app.mount_window = true;
        b.app.focus_window = true;
        b.frame(vec![]);
        for text in controls {
            assert!(b.find(text).unwrap().x > 310.0, "{text}");
        }
        assert!(b.find("+10").unwrap().x < b.find("Open arm").unwrap().x);
        // A held button counts for one frame.
        b.app.held = Some(90);
        b.frame(vec![]);
        assert!(b.app.held.is_none() && b.app.last_nudge.is_some());
        b.frame(vec![]);
        assert!(b.app.last_nudge.is_none());
    }

    #[test]
    fn restarting_the_telescope_asks_first() {
        let ctx = egui::Context::default();
        let mut b = Bench { app: App::new(&ctx, None, None), ctx };
        b.menu(&["Seestar", "Restart..."]);
        assert!(b.app.confirm.is_none(), "not without a telescope");
        b.app.confirm = Some(Confirm::Restart);
        b.frame(vec![]);
        assert!(b.find("Restart the telescope?").is_some() && b.find("Restart").is_some());
        b.click("Cancel");
        assert!(b.app.confirm.is_none() && b.app.log.is_empty());
    }

    #[test]
    fn connects_at_the_start_if_wanted() {
        let mut saved = Value::Null;
        let start = |saved: &Value| {
            let ctx = egui::Context::default();
            Bench { app: App::new(&ctx, Some(saved), None), ctx }
        };
        for on in [true, false] {
            let mut b = start(&saved);
            b.app.disconnect();
            b.app.host = "127.0.0.1".into();
            b.menu(&["Seestar", "Auto-connect to last scope"]);
            assert_eq!(b.app.auto_connect, on);
            assert!(matches!(b.app.link, Link::Offline), "only at the next start");
            (b.app.target, b.app.ra, b.app.dec) = ("M 31".into(), "0.7".into(), "41".into());
            saved = b.app.settings();
            let b = start(&saved);
            assert_eq!([&b.app.target, &b.app.ra, &b.app.dec], [""; 3], "not kept");
            assert_eq!(matches!(b.app.link, Link::Connecting), on);
            assert_eq!(b.app.host, "127.0.0.1");
        }
        saved["telescope"] = json!({"connect_at_start": true, "address": ""});
        assert!(matches!(start(&saved).app.link, Link::Offline), "no telescope yet");
    }

    #[test]
    fn the_view_colours_everything() {
        let ctx = egui::Context::default();
        let mut b = Bench { app: App::new(&ctx, None, None), ctx };
        b.app.tonight = Tonight::load(&json!({"lat": "51.5", "lon": "0"}), None);
        b.app.tonight.add("M 31".into(), 0.7123, 41.269, false);
        b.app.note(RED, "something happened");
        // Whether any red, green and blue is on the screen.
        let colours = |b: &mut Bench, events| {
            let out = b.frame(events);
            let mut seen = [false; 3];
            for p in b.ctx.tessellate(out.shapes, out.pixels_per_point) {
                let egui::epaint::Primitive::Mesh(mesh) = p.primitive else { panic!() };
                for v in mesh.vertices {
                    let c = v.color;
                    seen = [seen[0] | (c.r() > 0), seen[1] | (c.g() > 0), seen[2] | (c.b() > 0)];
                }
            }
            seen
        };
        for (name, expected) in
            [("Red", [true, false, false]), ("Green", [false, true, false]), ("Scopsy", [true; 3])]
        {
            b.menu(&["Theme", name]);
            assert_eq!(b.app.view.name(), name);
            for tab in ["Live View", "Plan", "Observations", "Captures"] {
                b.click(tab);
                assert_eq!(colours(&mut b, vec![]), expected, "{name}, {tab}");
            }
            // Menus, dialogs, and a target on its way to the chart.
            b.menu(&["Seestar"]);
            assert_eq!(colours(&mut b, vec![]), expected, "{name}, menu");
            b.menu(&[]);
            b.app.preferences = Some(Preferences::default());
            assert_eq!(colours(&mut b, vec![]), expected, "{name}, dialog");
            b.app.preferences = None;
            b.click("Plan");
            // The names are on the chart too; the list is on the left.
            let shapes = b.frame(vec![]).shapes;
            let row = shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == "M 31" && t.pos.x < 270.0 => {
                    Some(t.pos + egui::vec2(5.0, 5.0))
                }
                _ => None,
            });
            let row = row.unwrap();
            let button = |pos, pressed| Input::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            };
            b.frame(vec![Input::PointerMoved(row)]);
            b.frame(vec![button(row, true)]);
            let to = pos2(700.0, 300.0);
            b.frame(vec![Input::PointerMoved(to)]);
            assert_eq!(colours(&mut b, vec![]), expected, "{name}, dragging");
            let drawn = b.ctx.graphics(|g| g.get(tonight::drag_layer()).is_some());
            assert!(drawn, "dragging");
            b.frame(vec![button(pos2(700.0, 5.0), false)]);
        }
        // All of a picture is used, not only its red.
        let blue = egui::ColorImage::new([1, 1], Color32::from_rgb(0, 0, 200));
        let shown = View::Red.picture(Arc::new(blue)).pixels[0];
        assert!(shown.r() > 0 && shown.r() == shown.b(), "{shown:?}");
    }

    #[test]
    fn the_camera_has_a_menu() {
        let ctx = egui::Context::default();
        let mut b = Bench { app: App::new(&ctx, None, None), ctx };
        assert!(b.find("Save image...").is_none());
        b.menu(&["Tele Camera"]);
        for text in ["Turn on", "Turn off", "Save image..."] {
            assert!(b.find(text).is_some(), "{text}");
        }
        b.click("Turn on");
        assert!(b.app.camera_asked.is_none(), "not without a telescope");
    }

    #[test]
    fn the_capture_icon_opens_the_dialog_or_asks_to_stop() {
        let ctx = egui::Context::default();
        let mut b = Bench { app: App::new(&ctx, None, None), ctx };
        let red = |b: &mut Bench| {
            let shapes = b.frame(vec![]).shapes;
            shapes.iter().any(|s| match &s.shape {
                // Greyed out here, for lack of a telescope.
                egui::Shape::Rect(r) => {
                    r.stroke.width == 2.0 && r.stroke.color.r() > 2 * r.stroke.color.g()
                }
                _ => false,
            })
        };
        assert!(!red(&mut b) && b.find("Start stacking").is_none());
        b.app.stack_asked = Some(Instant::now());
        assert!(red(&mut b) && !b.app.idle(), "at once");
        b.app.stack_asked = None;
        b.app.status.stage = Some("Stack".into());
        assert!(red(&mut b));
        // How the telescope reports a stack that was stopped.
        b.app.status.state = Some("cancel".into());
        assert!(!red(&mut b) && b.app.idle());
        b.app.status.state = None;
        b.app.status.stage = None;
        b.app.capture_dialog = true;
        b.frame(vec![]);
        for text in ["Capture", "Exposure", "Continuous capture", "Start stacking", "Start camera"]
        {
            assert!(b.find(text).is_some(), "{text}");
        }
        b.click("Start stacking");
        assert!(b.app.capture_dialog && b.app.stack_asked.is_none(), "not without a telescope");
        assert!(b.find("no limit").is_none(), "only if continuous");
        (b.app.continuous, b.app.exposure_s) = (Some(true), Some(60));
        for (typed, text) in [
            ("", "Until you stop it"),
            ("0", "Until you stop it"),
            ("90", "Integration 01:30:00"),
            ("6001", "Integration 100:01:00"),
        ] {
            b.app.capture_frames = typed.into();
            b.frame(vec![]);
            assert!(b.find(text).is_some(), "{typed:?}");
        }
        (b.app.continuous, b.app.exposure_s) = (None, None);
        b.app.capture_frames.clear();
        b.frame(vec![]);
        b.click("Close");
        assert!(!b.app.capture_dialog && b.find("Start stacking").is_none());

        b.app.confirm = Some(Confirm::StopCapture);
        b.app.status.stacked_frames = Some(12);
        b.frame(vec![]);
        let text = "This ends the stack, with 12 stacked. It cannot be continued.";
        assert!(b.find(text).is_some());
        b.app.status.plan_state = Some("working".into());
        b.frame(vec![]);
        assert!(b.find("This also ends the plan that is running.").is_some());
        b.click("Keep going");
        assert!(b.app.confirm.is_none());
    }

    #[test]
    fn a_target_is_selected_in_a_dialog() {
        let ctx = egui::Context::default();
        let mut b = Bench { app: App::new(&ctx, None, None), ctx };
        (b.app.ra, b.app.dec) = ("5.5".into(), "-95".into());
        let icon = b.target_icon();
        b.drag(icon, icon);
        assert!(!b.app.target_dialog, "not without a telescope");
        assert!(b.find("Go to target").is_none());
        b.app.target_dialog = true;
        b.frame(vec![]);
        let problem = sky::parse_target("5.5", "-95").unwrap_err();
        for text in ["RA", "Dec", "Filter", "IR-cut", IR_CUT_TIP, problem, "Continuous capture"] {
            assert!(b.find(text).is_some(), "{text}");
        }
        (b.app.continuous, b.app.exposure_s) = (Some(true), Some(60));
        b.app.capture_frames = "90".into();
        b.frame(vec![]);
        for text in ["Integration 01:30:00", "Go and capture"] {
            assert!(b.find(text).is_some(), "{text}");
        }
        let y = |b: &mut Bench, text| b.find(text).unwrap().y;
        let height = y(&mut b, "Go and capture") - y(&mut b, "Goto Target");
        assert!(height < 500.0, "too high for the smallest window: {height}");
        (b.app.continuous, b.app.exposure_s) = (None, None);
        b.app.lp_filter = true;
        b.frame(vec![]);
        assert!(b.find("LP").is_some() && b.find(LP_TIP).is_some());
        assert!(b.find(IR_CUT_TIP).is_none());
        b.click("Go to target");
        assert!(b.app.target_dialog && b.app.operation.is_none(), "not there");
        b.app.dec = "-5".into();
        b.frame(vec![]);
        assert!(b.find(problem).is_none());
        b.click("Close");
        assert!(!b.app.target_dialog && b.find("Go to target").is_none());
        assert_eq!(b.app.ra, "5.5", "kept for the next time");
        b.app.target_dialog = true;
        // Found by name, with the position and the filter.
        b.app.lp_filter = false;
        b.app.target = "eagle neb".into();
        b.click("M 16Eagle Nebula");
        assert_eq!((b.app.target.as_str(), b.app.lp_filter), ("M 16 - Eagle Nebula", true));
        let (ra, dec) = sky::parse_target(&b.app.ra, &b.app.dec).unwrap();
        assert!((ra - 18.31).abs() < 0.02 && (dec + 13.8).abs() < 0.1, "{ra} {dec}");
        assert!(b.find("Not in the catalog").is_none(), "its title is found, too");
        b.click("✖");
        assert!(b.app.target.is_empty() && b.app.ra.is_empty() && b.app.dec.is_empty());
        assert!(b.find("✖").is_none());
        b.app.target = "no such thing".into();
        assert!(b.find("Not in the catalog").is_some());
        b.menu(&["Preferences..."]);
        assert!(!b.app.target_dialog && b.app.preferences.is_some(), "one at a time");
    }

    #[test]
    fn the_times_are_at_the_bottom_right() {
        let ctx = egui::Context::default();
        let mut b = Bench { app: App::new(&ctx, None, None), ctx };
        b.app.say(RED, "a long message ".repeat(40));
        for tab in ["Live View", "Plan", "Observations", "Captures"] {
            b.click(tab);
            let before = chrono::Utc::now().timestamp();
            let shapes = b.frame(vec![]).shapes;
            let after = chrono::Utc::now().timestamp();
            // In the bar: the log above it has the message too.
            let text = |wanted: &dyn Fn(&str) -> bool| {
                shapes.iter().rev().find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if wanted(t.galley.text()) && t.pos.y > 820.0 => {
                        Some(t.visual_bounding_rect())
                    }
                    _ => None,
                })
            };
            let time = |utc: bool| {
                (before..=after).find_map(|t| {
                    let t = chrono::DateTime::from_timestamp(t, 0).unwrap();
                    let local = t.with_timezone(&chrono::Local);
                    text(&|s| match utc {
                        true => s == t.format("UTC %H:%M:%S").to_string(),
                        false => s == local.format("Local %H:%M:%S").to_string(),
                    })
                })
            };
            let (local, utc) = (time(false).expect("local"), time(true).expect("UTC"));
            assert!(utc.right() > 1380.0 && utc.top() > 820.0, "{tab}: {utc:?}");
            assert!(local.right() < utc.left());
            let message = text(&|s| s.starts_with("a long message")).unwrap();
            assert!(message.left() < 20.0 && message.right() < local.left(), "{message:?}");
        }
    }

    #[test]
    fn buttons_stand_in_for_those_of_the_title_bar() {
        use egui::ViewportCommand::{self as Command, Close, Maximized, Minimized};
        let ctx = egui::Context::default();
        let mut b = Bench { app: App::new(&ctx, None, None), ctx };
        b.frame(vec![]);
        let click = |b: &mut Bench, x: f32, maximized: bool| {
            let pos = pos2(x, 20.0);
            let button = |pressed| Input::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            };
            let mut asked: Vec<Command> = Vec::new();
            for event in [Input::PointerMoved(pos), button(true), button(false)] {
                let mut input = RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1400.0, 850.0))),
                    events: vec![event],
                    ..Default::default()
                };
                input.viewports.entry(input.viewport_id).or_default().maximized = Some(maximized);
                let out = b.ctx.clone().run(input, |ctx| b.app.draw(ctx));
                asked.extend(out.viewport_output.into_values().flat_map(|v| v.commands));
            }
            asked
        };
        let (minimize, size, close) = (1285.0, 1331.0, 1377.0);
        assert!(b.find("STOP").unwrap().x < minimize - 60.0, "makes room");
        // Also while a dialog has the menu bar disabled.
        for dialog in [false, true] {
            if dialog {
                b.app.open_connect_dialog();
            }
            assert_eq!(click(&mut b, minimize, false), [Minimized(true)]);
            assert_eq!(click(&mut b, size, false), [Maximized(true)]);
            assert_eq!(click(&mut b, size, true), [Maximized(false)]);
            assert_eq!(click(&mut b, close, true), [Close]);
        }
    }

    #[test]
    fn the_window_moves_and_resizes_without_a_title_bar() {
        use egui::ViewportCommand as Command;
        let ctx = egui::Context::default();
        let mut b = Bench { app: App::new(&ctx, None, None), ctx };
        // What a press, a move and a release ask of the window.
        let drag = |b: &mut Bench, from: Pos2, to: Pos2| {
            let button = |pos, pressed| Input::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            };
            let steps = [
                Input::PointerMoved(from),
                button(from, true),
                Input::PointerMoved(to),
                button(to, false),
            ];
            let mut asked = Vec::new();
            for step in steps {
                let out = b.frame(vec![step]).viewport_output;
                asked.extend(out.into_values().flat_map(|v| v.commands));
            }
            asked
        };
        b.frame(vec![]); // sets the title
        let (free, corner) = (pos2(800.0, 20.0), pos2(1398.0, 848.0));
        let inside = pos2(700.0, 60.0);
        assert_eq!(drag(&mut b, free, inside), [Command::StartDrag]);
        let resize = Command::BeginResize(ResizeDirection::SouthEast);
        assert_eq!(drag(&mut b, corner, inside), [resize]);
        // Not from the buttons in the same bar.
        let plan = b.find("Plan").unwrap();
        assert_eq!(drag(&mut b, plan, inside), []);

        let window = Rect::from_min_size(Pos2::ZERO, egui::vec2(1000.0, 600.0));
        for (x, y, expected) in [
            (500.0, 1.0, Some(ResizeDirection::North)),
            (1.0, 300.0, Some(ResizeDirection::West)),
            (999.0, 300.0, Some(ResizeDirection::East)),
            (500.0, 599.0, Some(ResizeDirection::South)),
            (10.0, 1.0, Some(ResizeDirection::NorthWest)),
            (999.0, 9.0, Some(ResizeDirection::NorthEast)),
            (1.0, 590.0, Some(ResizeDirection::SouthWest)),
            (10.0, 10.0, None),
        ] {
            assert_eq!(edge(window, pos2(x, y)), expected, "{x} {y}");
        }
    }

    #[test]
    fn the_log_is_also_a_file() {
        let temp = store::tests::Temp::new("app-log");
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, None, Some(temp.0.clone()));
        app.note(DIM, "a note");
        app.say(RED, "a problem");
        let text = std::fs::read_to_string(temp.0.join("logs/scopsy.log")).unwrap();
        let ends = [" started", "INFO  a note", "ERROR a problem"];
        assert_eq!(text.lines().count(), 3);
        assert!(text.lines().zip(ends).all(|(line, end)| line.ends_with(end)), "{text}");
        assert_eq!(app.log.len(), 2);
        // Where there cannot be a folder, the app goes on without the file.
        let blocked = temp.0.join("blocked");
        std::fs::create_dir(&blocked).unwrap();
        std::fs::write(blocked.join("logs"), "").unwrap();
        let mut app = App::new(&ctx, None, Some(blocked));
        app.note(DIM, "one");
        app.note(DIM, "two");
        let log: Vec<_> = app.log.iter().map(|l| l.2.as_str()).collect();
        assert!(log.len() == 3 && log[1].starts_with("Could not write"), "{log:?}");
    }

    #[test]
    fn about_shows_the_version_and_a_link() {
        let ctx = egui::Context::default();
        let mut b = Bench { app: App::new(&ctx, None, None), ctx };
        b.menu(&["Preferences..."]);
        b.menu(&["Help", "About"]);
        assert!(b.app.about.is_some() && b.app.preferences.is_none(), "one at a time");
        let version = format!("Version {}", env!("CARGO_PKG_VERSION"));
        let subtitle = "A desktop application for Seestar telescopes";
        for text in ["Scopsy", subtitle, "Acknowledgements", "seestarpy", "Stellarium"] {
            assert!(b.find(text).is_some(), "{text}");
        }
        assert!(b.find(&version).is_some());
        let pos = b.find(GITHUB).expect("a link");
        let button = |pressed| Input::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        b.frame(vec![Input::PointerMoved(pos)]);
        b.frame(vec![button(true)]);
        let opened = b.frame(vec![button(false)]).platform_output.open_url;
        assert_eq!(opened.map(|o| o.url).as_deref(), Some(GITHUB));
        b.click("Close");
        assert!(b.app.about.is_none() && b.find(GITHUB).is_none());
    }

    #[test]
    fn stacks_are_reviewed_in_a_table() {
        use crate::review::tests::status;
        let temp = store::tests::Temp::new("review");
        let ctx = egui::Context::default();
        let mut b = Bench { app: App::new(&ctx, None, Some(temp.0.clone())), ctx };
        b.click("Observations");
        assert!(b.app.tab == Tab::Review && b.find("Integration").is_none());
        let (plan, files) = (b.find("Plan").unwrap(), b.find("Captures").unwrap());
        assert!((plan.x..files.x).contains(&b.find("Observations").unwrap().x));
        for (target, frames) in [("M 42", 90), ("M 31", 12)] {
            for n in [0, frames] {
                b.app.status = status(target, Some(n));
                b.app.status.stage = Some("Stack".into());
                b.frame(vec![]);
                let size = tracking::tests::measured(Some(4.0 + n as f64 / 100.0), 900.0);
                b.app.stacks.add(chrono::Utc::now().timestamp(), size);
            }
        }
        b.frame(vec![]);
        for text in ["Integration", "Star size", "Luminance", "00:30:00", "20 s", "0%"] {
            assert!(b.find(text).is_some(), "{text}");
        }
        assert!(b.find("M 42").is_some() && b.find("M 31").is_none(), "still running");
        // In a plan, it may only be interrupted.
        b.app.status.stage = None;
        b.app.status.plan_state = Some("working".into());
        assert!(b.find("M 31").is_none());
        // Phones see when a target ends, if it is in the plan.
        let now = chrono::Utc::now().timestamp();
        let clock = night::clock;
        let name = b.app.status.target_name.clone().unwrap();
        assert_eq!(b.app.target_times(now), None);
        b.app.sent = vec![
            (name.clone(), now - 7200, now - 3600),
            ("another".into(), now - 600, now + 600),
            (name, now - 600, now + 7500),
        ];
        let times = format!("{} to {}, 2h 05m left", clock(now - 600), clock(now + 7500));
        assert_eq!(b.app.target_times(now), Some(times));
        assert_eq!(b.app.target_times(now + 7500), None, "it is over");
        b.app.status.plan_state = None;
        assert!(b.find("M 31").unwrap().y < b.find("M 42").unwrap().y, "the newest first");
        // Written as soon as the stack is over.
        let saved = Stacks::load(Some(&temp.0));
        let mut saved = saved.summary();
        saved.sort(); // both started in the same second
        assert_eq!(saved, [("M 31", 12), ("M 42", 90)]);

        // The pencil of the lowest row, below its date.
        let write = |b: &mut Bench, events: Vec<Input>| {
            let mut pencil = b.find("M 42").unwrap();
            let left = b.find("Started").unwrap().x;
            (pencil.x, pencil.y) = (left - 8.0, pencil.y + 43.0);
            b.drag(pencil, pencil);
            for event in events {
                b.frame(vec![event]);
            }
        };
        let key = |key| Input::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        };
        let kept = |folder: &Path| {
            let files = store::read_json(&folder.join("Stacks"));
            let m42 = files.into_iter().find(|(_, v)| v["target"] == "M 42").unwrap();
            m42.1["note"].as_str().unwrap().to_owned()
        };
        write(&mut b, vec![Input::Text("thin clouds ".into()), key(egui::Key::Enter)]);
        assert!(b.find("thin clouds").is_some());
        assert_eq!(kept(&temp.0), "thin clouds", "written at once");
        write(&mut b, vec![Input::Text("no".into()), key(egui::Key::Escape)]);
        assert!(b.find("thin clouds").is_some());
        write(&mut b, vec![Input::Text("!".into())]);
        b.click("M 31"); // anywhere else
        assert!(b.find("thin clouds!").is_some());
        write(&mut b, vec![Input::Text("!".into())]);
        b.click("Live View");
        b.click("Observations");
        assert_eq!(kept(&temp.0), "thin clouds!!");

        b.click("✖"); // the lowest row
        let kept = "Only the summary is deleted. The images on the telescope are kept.";
        assert!(b.find("Delete summary").is_some() && b.find(kept).is_some());
        b.click("Cancel");
        assert_eq!(b.app.stacks.summary().len(), 2);
        b.click("✖");
        b.click("Live View");
        b.click("Observations");
        assert!(!b.app.stacks.asking());
        b.click("✖");
        b.click("Delete");
        assert_eq!(b.app.stacks.summary(), [("M 31", 12)]);
        assert_eq!(Stacks::load(Some(&temp.0)).summary(), [("M 31", 12)]);
    }

    #[test]
    fn the_power_of_the_heater_is_kept() {
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, None, None);
        assert_eq!((app.heat, app.heater_text()), (90, None), "as the phone app");
        app.heater = Some(true);
        assert_eq!(app.heater_text().unwrap(), "On", "by something else");
        app.set_heater(30);
        assert_eq!(app.heater_text().unwrap(), "30%");
        app.set_heater(0);
        assert_eq!((app.heat, app.heater_text().unwrap().as_str()), (30, "Off"));
        let mut settings = app.settings();
        let again = App::new(&ctx, Some(&settings), None);
        assert_eq!((again.heat, again.heat_known), (30, false));
        for (saved, used) in [(json!(100), 100), (json!(0), 90), (json!(300), 90), (json!("a"), 90)]
        {
            settings["dew_heater"]["power"] = saved;
            assert_eq!(App::new(&ctx, Some(&settings), None).heat, used);
        }
    }

    #[test]
    fn device_management_needs_a_telescope() {
        let ctx = egui::Context::default();
        let mut b = Bench { app: App::new(&ctx, None, None), ctx };
        b.menu(&["Device Management"]);
        for item in ["Dew Heater", "Volume", "Indicator Brightness", "Alignment", "Set Clock"] {
            assert!(b.find(item).is_some(), "{item}");
        }
        b.click("Volume");
        assert!(b.find("Loud").is_none());
    }

    #[test]
    fn the_alignment_dialogs_open_without_a_telescope() {
        let ctx = egui::Context::default();
        let mut b = Bench { app: App::new(&ctx, None, None), ctx };
        b.menu(&["Device Management", "Alignment", "Leveling"]);
        assert!(b.find("Device Management").is_none(), "the menu closes");
        assert!(b.find("The level is not known").is_some());
        b.menu(&["Device Management", "Alignment", "Polar"]);
        assert!(b.find("The level is not known").is_none(), "one at a time");
        for text in ["Azimuth", "Altitude", "Total error: -"] {
            assert!(b.find(text).is_some(), "{text}");
        }
        b.click("Polar align");
        assert!(b.app.operation.is_none() && b.app.align_dialog.is_some());
        b.click("Close");
        assert!(b.app.align_dialog.is_none() && b.find("Azimuth").is_none());
    }

    /// Run `cargo run -p seestar --example simulator -- --fast` first.
    #[test]
    #[ignore = "needs the simulator, started with --fast"]
    fn levels_and_aligns_in_the_dialogs() {
        let ctx = egui::Context::default();
        let mut b = Bench { app: App::new(&ctx, None, None), ctx };
        b.app.connect("127.0.0.1".into());
        b.wait("the connection", |a| a.session().is_some() && a.idle());
        b.menu(&["Device Management", "Alignment", "Leveling"]);
        b.wait("the level", |a| !a.alignment.level(Instant::now()).is_null());
        assert!(b.find("0.40°").is_some() && b.find("Level").is_some());
        b.click("Close");
        b.wait("the mode", |a| a.status.eq_mode.is_some());
        b.menu(&["Device Management", "Alignment", "Polar"]);
        if b.app.status.eq_mode == Some(false) {
            b.click("Polar align");
            assert!(b.app.operation.is_none(), "only in EQ mode");
            b.app.status.eq_mode = Some(true);
        }
        let total = |a: &App| a.alignment_state()["measured"]["total"].as_f64();
        assert!(b.find("Cancel").is_none(), "closing it does that");
        for start in ["Polar align", "Re-measure"] {
            b.app.status.eq_mode = Some(true);
            b.click(start);
            assert!(b.app.aligning());
            b.click("Done");
            assert!(b.app.aligning(), "the error is not known yet");
            b.wait("a result", |a| total(a) == Some(0.21));
            assert!(b.find("Total error: 0.21°, good enough").is_some());
            b.click("Done");
            b.wait("the end", |a| a.idle());
            assert!(b.find("Total error: 0.21°, accepted").is_some());
        }
        // Closing the dialog ends it too, also by opening another one.
        for other in [false, true] {
            b.app.status.eq_mode = Some(true);
            b.click("Re-measure");
            b.wait("a result", |a| total(a) == Some(0.21));
            match other {
                false => b.click("Close"),
                true => b.menu(&["Device Management", "Alignment", "Leveling"]),
            }
            assert!(!b.app.aligning() && b.find("Azimuth").is_none());
            let at = Instant::now();
            b.wait("the stop", |a| a.idle() && at.elapsed() > Duration::from_secs(2));
            b.menu(&["Device Management", "Alignment", "Polar"]);
            assert!(b.find("Total error: -").is_some());
        }
        let failed: Vec<_> = b.app.log.iter().filter(|l| l.1 == RED).map(|l| &l.2).collect();
        assert!(failed.is_empty(), "{failed:?}");
    }

    #[test]
    #[ignore = "needs the simulator"]
    fn manages_the_device_from_the_menu() {
        let ctx = egui::Context::default();
        let mut b = Bench { app: App::new(&ctx, None, None), ctx };
        b.app.connect("127.0.0.1".into());
        b.wait("the connection", |a| a.session().is_some() && a.heater.is_some());
        let device = ["Device Management"];
        let choose = |b: &mut Bench, item: &str, value: &str| {
            b.menu(&[&device[..], &[item, value]].concat());
            assert!(b.find("Device Management").is_none(), "the menu closes");
        };
        for (level, volume) in
            [("Loud", Volume::Loud), ("Mute", Volume::Mute), ("Low", Volume::Low)]
        {
            choose(&mut b, "Volume", level);
            assert_eq!(b.app.status.volume, Some(volume));
            let scope = b.app.session().unwrap().scope.clone();
            b.wait("the volume", |_| scope.status().unwrap().volume == Some(volume));
        }
        for (level, light) in
            [("High", Indicator::High), ("Off", Indicator::Off), ("Low", Indicator::Low)]
        {
            choose(&mut b, "Indicator Brightness", level);
            let scope = b.app.session().unwrap().scope.clone();
            b.wait("the light", |_| scope.status().unwrap().indicator == Some(light));
        }
        let slide = |b: &mut Bench, power: u8| {
            b.menu(&["Device Management", "Dew Heater"]);
            b.frame(vec![]);
            let now = b.app.heater_text().unwrap();
            // The one in the menu is the lowest, left of it is the slider.
            let texts = b.frame(vec![]).shapes;
            let label = texts.iter().filter_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == now => Some(t.visual_bounding_rect()),
                _ => None,
            });
            let label = label.max_by(|a, b| a.top().total_cmp(&b.top())).unwrap();
            let x = label.left() - 8.0 - HEAT_SLIDER + 8.0;
            let at = |p: f32| pos2(x + p / 100.0 * (HEAT_SLIDER - 16.0), label.center().y);
            let lines = b.app.log.len();
            b.frame(vec![Input::PointerMoved(at(40.0))]);
            let button = |pos, pressed| Input::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            };
            b.frame(vec![button(at(40.0), true)]);
            for p in [50.0, 80.0, power as f32] {
                b.frame(vec![Input::PointerMoved(at(p))]);
                b.frame(vec![]);
                assert_eq!(b.app.heater_text().unwrap(), now, "not before it is let go");
            }
            assert_eq!(b.app.heat_held, Some(power));
            b.frame(vec![button(at(power as f32), false)]);
            b.frame(vec![]);
            assert!(b.app.heat_held.is_none() && b.app.log.len() <= lines + 1);
            assert!(b.find("Device Management").is_some(), "for another try");
            b.frame(vec![Input::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Default::default(),
            }]);
            b.frame(vec![]);
            assert!(b.find("Device Management").is_none());
        };
        for power in [10, 100, 60, 0] {
            let text = if power == 0 { "Off".to_owned() } else { format!("{power}%") };
            slide(&mut b, power);
            assert_eq!(b.app.heater_text().as_ref(), Some(&text));
            let sent = match power {
                0 => "Dew heater: switched off".to_owned(),
                _ => format!("Dew heater: switched on at {text}"),
            };
            b.wait("the heater", |a| a.log.iter().any(|l| l.2 == sent));
            b.wait("the report", |a| a.status.dew_heater == Some(power > 0));
            assert_eq!(b.app.heater_text(), Some(text));
        }
        assert_eq!(b.app.settings()["dew_heater"]["power"], 60, "for the switch");
        // By the phone app: its power is not known.
        b.app.session().unwrap().scope.set_dew_heater(50).unwrap();
        b.wait("the report", |a| a.heater_text().as_deref() == Some("On"));
        slide(&mut b, 0);
        b.wait("the heater", |a| a.status.dew_heater == Some(false));
        // Both at once, with the switch beside the dew heater.
        assert_eq!(b.app.stealth(), Some(false));
        for (on, volume, light) in
            [(true, Volume::Mute, Indicator::Off), (false, Volume::Low, Indicator::Low)]
        {
            b.click(STEALTH);
            assert_eq!(b.app.stealth(), Some(on));
            let scope = b.app.session().unwrap().scope.clone();
            b.wait("both", |_| {
                let s = scope.status().unwrap();
                s.volume == Some(volume) && s.indicator == Some(light)
            });
        }
        b.app.status.volume = Some(Volume::Mute);
        assert_eq!(b.app.stealth(), Some(false), "the light is still on");
        b.menu(&[&device[..], &["Set Clock"]].concat());
        b.wait("the clock", |a| a.log.iter().any(|l| l.2.starts_with("Set clock: set")));
        let failed: Vec<_> = b.app.log.iter().filter(|l| l.1 == RED).map(|l| &l.2).collect();
        assert!(failed.is_empty(), "{failed:?}");
    }

    #[test]
    fn preferences_need_a_telescope() {
        let ctx = egui::Context::default();
        let mut b = Bench { app: App::new(&ctx, None, None), ctx };
        b.app.status.raw_images = Some(true); // left over
        b.app.status.device.name = Some("Old".into());
        b.frame(vec![]);
        assert_eq!(b.app.title, "Scopsy");
        b.menu(&["Preferences..."]);
        b.click("JPG");
        assert_eq!(b.app.preferences.as_ref().unwrap().raw_images, None);
        b.click("Plan"); // the menu bar stays in reach, with STOP
        assert!(b.app.tab == Tab::Tonight && b.app.preferences.is_some());
        b.click("Save");
        assert!(b.app.preferences.is_none() && b.app.operation.is_none());
    }

    #[test]
    fn starts_with_a_reminder_that_it_is_a_test_version() {
        let ctx = egui::Context::default();
        let mut b = Bench { app: App::new(&ctx, None, None), ctx };
        b.app.show_test_notice();
        b.frame(vec![]);
        assert!(b.find(TEST_NOTICE).is_some() && b.find(ISSUES).is_some());
        b.drag(pos2(30.0, 160.0), pos2(30.0, 160.0));
        assert!(b.app.test_notice, "only its button closes it");
        b.click("I understand");
        assert!(!b.app.test_notice && b.find(TEST_NOTICE).is_none());
        // Another dialog takes its place.
        b.app.show_test_notice();
        b.menu(&["Preferences..."]);
        assert!(!b.app.test_notice && b.app.preferences.is_some());
    }

    #[test]
    fn the_web_view_can_be_another_page() {
        let ctx = egui::Context::default();
        let mut b = Bench { app: App::new(&ctx, None, None), ctx };
        b.app.tonight = Tonight::load(&json!({"lat": "53.5", "lon": "-113.5"}), None);
        b.menu(&["Preferences..."]);
        assert!(b.find(WEB_VIEW).is_some());
        for (url, saved) in [("https://a.b/none", false), (" https://a.b/%ID%.html ", true)] {
            b.app.preferences.as_mut().unwrap().web_view = Some(url.into());
            b.click("Save");
            assert_eq!(b.app.preferences.is_none(), saved, "{url}");
        }
        assert_eq!(b.app.settings()["sky"]["web_view_url"], "https://a.b/%ID%.html");
        b.click("Sky");
        b.app.sky.select("NGC 188");
        let button = b.find("View on Web...").unwrap();
        let press = |pressed| Input::PointerButton {
            pos: button,
            button: PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        b.frame(vec![Input::PointerMoved(button)]);
        b.frame(vec![press(true)]);
        let out = b.frame(vec![press(false)]);
        let opened = out.platform_output.open_url.expect("a page");
        assert_eq!(opened.url, "https://a.b/NGC%20188.html");
        b.menu(&["Preferences..."]);
        b.click("Default");
        b.click("Save");
        assert!(b.app.settings()["sky"].is_null());
    }

    #[test]
    fn a_double_click_on_the_plan_brings_the_object_into_view() {
        let ctx = egui::Context::default();
        let mut b = Bench { app: App::new(&ctx, None, None), ctx };
        b.app.tonight = Tonight::load(&json!({"lat": "53.5", "lon": "-113.5"}), None);
        // It never sets there.
        b.app.tonight.add("M 81".into(), 9.926, 69.07, false);
        let (start, _) = b.app.tonight.night(chrono::Utc::now().timestamp()).unwrap().usable();
        let block = crate::night::Block { target: 0, start: start + 3600, end: start + 10_800 };
        b.app.tonight.blocks.push(block);
        // This one is always below the horizon.
        b.app.tonight.add("NGC 3372".into(), 10.75, -59.87, false);
        let south = crate::night::Block { target: 1, start: block.end, end: block.end + 7200 };
        b.app.tonight.blocks.push(south);
        b.click("Sky");
        (0..60).for_each(|_| drop(b.frame(vec![]))); // or the next one would be the second
        let bar = b.find("M 81, 2 h").unwrap();
        b.drag(bar, bar);
        assert!(b.app.sky.selected().is_some() && !b.app.sky.zoomed(), "one only selects");
        assert_eq!(b.app.sky.time_of_slider(), None);
        b.drag(bar, bar);
        assert!(b.app.sky.selected().is_some() && b.app.sky.zoomed());
        assert_eq!(b.app.sky.time_of_slider(), Some(block.start));
        assert_eq!(b.app.tonight.blocks[0], block, "it was not moved");

        (0..60).for_each(|_| drop(b.frame(vec![])));
        let bar = b.find("NGC 3372, 2 h").unwrap();
        b.drag(bar, bar);
        b.drag(bar, bar);
        assert_eq!(b.app.sky.time_of_slider(), Some(south.start));
        let note = format!("NGC 3372 is not up at {}", crate::night::clock(south.start));
        assert!(b.find(&note).is_some());
    }

    #[test]
    fn the_sky_has_the_frame_of_the_last_telescope() {
        let ctx = egui::Context::default();
        let mut b = Bench { app: App::new(&ctx, None, None), ctx };
        b.app.tonight = Tonight::load(&json!({"lat": "53.5", "lon": "-113.5"}), None);
        b.click("Sky");
        // The checkbox is further down.
        let scroll = |b: &mut Bench| {
            b.frame(vec![Input::PointerMoved(pos2(100.0, 150.0))]);
            let (unit, delta) = (egui::MouseWheelUnit::Line, egui::vec2(0.0, -50.0));
            b.frame(vec![Input::MouseWheel { unit, delta, modifiers: Default::default() }]);
            (0..60).for_each(|_| drop(b.frame(vec![])));
        };
        scroll(&mut b);
        assert!(b.find("Frame of the telescope").is_some());
        let device = &mut b.app.status.device;
        (device.model, device.focal_length_mm) = (Some("Seestar S50 Pro".into()), Some(260.0));
        b.app.status.eq_mode = Some(true);
        b.frame(vec![]);
        assert!(b.find("Frame of the S50 Pro").is_some() && b.find("1.4° × 2.5°").is_some());
        // It is around the selected object, if that is zoomed in.
        let amber = |b: &mut Bench| {
            let shapes = b.frame(vec![]).shapes;
            let lines = shapes.iter().filter(|s| match &s.shape {
                egui::Shape::LineSegment { stroke, .. } => {
                    stroke.color == egui::epaint::ColorMode::Solid(style::AMBER)
                }
                _ => false,
            });
            lines.count()
        };
        let label = b.frame(vec![]).shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text().starts_with("M ") => {
                Some(t.visual_bounding_rect().left_center() - egui::vec2(8.0, 0.0))
            }
            _ => None,
        });
        let label = label.expect("there is always one of Messier");
        b.drag(label, label);
        let before = amber(&mut b);
        let (unit, delta) = (egui::MouseWheelUnit::Line, egui::vec2(0.0, 20.0));
        b.frame(vec![Input::MouseWheel { unit, delta, modifiers: Default::default() }]);
        (0..60).for_each(|_| drop(b.frame(vec![])));
        assert_eq!(amber(&mut b), before + 32);
        // Also at the next start, without a telescope.
        let saved = b.app.settings();
        let ctx = egui::Context::default();
        let mut b = Bench { app: App::new(&ctx, Some(&saved), None), ctx };
        b.click("Sky");
        scroll(&mut b);
        assert!(b.find("Frame of the S50 Pro").is_some());
        assert!(b.app.last_scope.scope().unwrap().eq_mode);
        b.click("Frame of the S50 Pro");
        assert_eq!(b.app.settings()["sky"], json!({"camera_frame": false}));
    }

    #[test]
    fn settings_are_short_and_survive_a_restart() {
        let temp = store::tests::Temp::new("app-settings");
        let read = || settings::read(&temp.0, &temp.0).0;
        let ctx = egui::Context::default();
        let mut b = Bench { app: App::new(&ctx, None, Some(temp.0.clone())), ctx };
        b.app.host = "192.0.2.5".into();
        b.app.save_dir = Some(temp.0.clone());
        b.app.view = View::Red;
        b.app.show_log = true;
        b.frame(vec![]);
        b.app.write_files();
        let saved = read();
        assert_eq!(
            (&saved["telescope"]["address"], &saved["theme"]),
            (&json!("192.0.2.5"), &json!("Red"))
        );
        assert_eq!(saved["log"]["height"], 130);
        assert!(saved.to_string().len() < 1000, "{saved}");

        let mut edited = saved;
        edited["log"]["height"] = json!(200);
        edited["window"] = json!({"x": 5, "y": 6, "width": 1100, "height": 700, "maximized": true,
                                  "zoom": 1.2});
        store::write_json(&settings::path(&temp.0), &edited).unwrap();
        let ctx = egui::Context::default();
        let mut b = Bench { app: App::new(&ctx, Some(&edited), Some(temp.0.clone())), ctx };
        b.frame(vec![]);
        b.app.write_files();
        assert_eq!(read(), edited);
        assert_eq!(b.app.save_dir.as_ref(), Some(&temp.0));
    }

    #[test]
    fn the_time_between_star_measurements_is_a_preference() {
        let ctx = egui::Context::default();
        let mut b = Bench { app: App::new(&ctx, None, None), ctx };
        assert_eq!(b.app.star_minutes, 2);
        let mut shown = "2 minutes".to_owned();
        for (choice, button, kept) in
            [("10 minutes", "Cancel", 2), ("1 minute", "Save", 1), ("15 minutes", "Save", 15)]
        {
            b.menu(&["Preferences..."]);
            b.click(&shown);
            for m in ["Off", "1 minute", "2 minutes", "5 minutes", "10 minutes", "15 minutes"] {
                assert!(b.find(m).is_some(), "{m}");
            }
            b.click(choice);
            b.click(button);
            assert_eq!(b.app.star_minutes, kept);
            if button == "Save" {
                shown = choice.into();
            }
        }
        let mut settings = b.app.settings();
        assert_eq!(App::new(&b.ctx, Some(&settings), None).star_minutes, 15);
        for (saved, used) in [(json!(0), 0), (json!(3), 2), (json!(""), 2)] {
            settings["star_measurement_minutes"] = saved;
            assert_eq!(App::new(&b.ctx, Some(&settings), None).star_minutes, used);
        }
    }

    #[test]
    fn phones_can_watch_once_allowed() {
        let ctx = egui::Context::default();
        let mut b = Bench { app: App::new(&ctx, None, None), ctx };
        let allow = "Let phones on this network watch and move the mount";
        let set = |b: &mut Bench, button: &str| {
            b.menu(&["Preferences..."]);
            b.click(allow);
            b.click(button);
        };
        set(&mut b, "Cancel");
        assert!(b.app.web.is_none(), "off unless saved");
        set(&mut b, "Save");
        b.app.status.battery_percent = Some(12.0);
        b.frame(vec![]);
        let port = b.app.web.as_ref().unwrap().port;
        let old = b.app.access.clone();
        let (status, state) = web::tests::get(port, "/state", Some(&old));
        let state: serde_json::Value = serde_json::from_slice(&state).unwrap();
        let state = &state["state"];
        assert_eq!(status, 200);
        assert_eq!(state["problem"], "Not connected to a telescope");
        assert_eq!(state["readings"][5], json!(["Battery", "12%", "#ff6e6e", null]));
        assert_eq!(state["details"][0], json!(["Target", null]));
        assert!(!state.to_string().contains(&old.pin), "the PIN stays in the app");
        assert_eq!(state["online"], false);

        let phone = old.clone();
        let asked = std::thread::spawn(move || {
            let review = web::tests::get(port, "/review", Some(&phone));
            let post = |path, body| web::tests::post(port, path, body, Some(&phone), true);
            (review, [post("/stop", ""), post("/mount", "park"), post("/mount", "move 90 1")])
        });
        while !asked.is_finished() {
            b.frame(vec![]);
            std::thread::sleep(Duration::from_millis(5));
        }
        let ((status, review), stop) = asked.join().unwrap();
        let review: serde_json::Value = serde_json::from_slice(&review).unwrap();
        assert_eq!((status, &review["stacks"]), (200, &json!([])));
        assert_eq!(stop, [409; 3], "nothing to stop or move without a telescope");
        assert!(b.app.operation.is_none());
        assert_eq!(b.app.web_state()["mount"]["ready"], false);
        assert_eq!(b.app.web_state()["plan_blocked"], "Connect to the telescope first");

        b.menu(&["Preferences..."]);
        assert!(b.find("123456").is_some() && b.find("New PIN").is_none());
        // Over what is there.
        let write = |b: &mut Bench, old: &str, new: &str| {
            b.click(old);
            for pressed in [true, false] {
                b.frame(vec![egui::Event::Key {
                    key: egui::Key::A,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers: egui::Modifiers::COMMAND,
                }]);
            }
            b.frame(vec![egui::Event::Text(new.into())]);
            b.frame(vec![]);
        };
        write(&mut b, "123456", "9876543");
        assert!(b.find("987654").is_some(), "no longer than six");
        write(&mut b, "987654", "4x");
        b.click("Save");
        assert!(b.app.preferences.is_some() && b.app.access == old, "one digit is too short");
        write(&mut b, "4", "42");
        b.click("Save");
        assert_eq!(b.app.access.pin, "42");
        assert_eq!(web::tests::get(port, "/state", Some(&old)).0, 401);
        assert_eq!(web::tests::get(port, "/state", Some(&b.app.access)).0, 200);
        for status in [200, 401] {
            b.menu(&["Preferences..."]);
            b.click("Ask for a PIN");
            assert_eq!(b.find("42").is_some(), status == 401);
            b.click("Save");
            assert_eq!(web::tests::get(port, "/state", None).0, status);
        }
        set(&mut b, "Save");
        assert!(b.app.web.is_none() && !b.app.web_on);
    }

    /// Run `cargo run -p seestar --example simulator -- --fast` first.
    #[test]
    #[ignore = "needs the simulator, started with --fast"]
    fn a_phone_moves_and_stops_the_mount() {
        let ctx = egui::Context::default();
        let mut b = Bench { app: App::new(&ctx, None, None), ctx };
        b.app.connect("127.0.0.1".into());
        b.wait("the connection", |a| a.session().is_some());
        b.app.start_web();
        let (port, access) = (b.app.web.as_ref().unwrap().port, b.app.access.clone());
        let post = |b: &mut Bench, path: &'static str, body: &str| {
            let (phone, body) = (access.clone(), body.to_owned());
            let asked =
                std::thread::spawn(move || web::tests::post(port, path, &body, Some(&phone), true));
            while !asked.is_finished() {
                b.frame(vec![]);
                std::thread::sleep(Duration::from_millis(5));
            }
            asked.join().unwrap()
        };
        assert_eq!(post(&mut b, "/mount", "open"), 200);
        assert_eq!(post(&mut b, "/mount", "move 90 1"), 409, "busy with the arm");
        b.wait("the arm", |a| a.operation.is_none() && a.status.parked == Some(false));
        assert_eq!(post(&mut b, "/mount", "move 90 1"), 200);
        assert_eq!(post(&mut b, "/stop", ""), 200);
        assert_eq!(post(&mut b, "/mount", "move 90 1"), 409, "still held somewhere");
        b.wait("the stop", |a| a.log.iter().any(|l| l.2 == "Stop: done"));
        assert_eq!(post(&mut b, "/mount", "park"), 200);
        let heater = b.app.heater.unwrap();
        let switch = if heater { "heater 0" } else { "heater 40" };
        assert!(!b.app.idle());
        assert_eq!(post(&mut b, "/mount", switch), 200, "also while busy");
        assert_eq!(b.app.web_state()["mount"]["heater"], if heater { "Off" } else { "40%" });
        b.wait("the heater", |a| a.status.dew_heater == Some(!heater));
        let scope = b.app.session().unwrap().scope.clone();
        for volume in Volume::ALL {
            let ask = format!("volume {}", volume.name());
            assert_eq!(post(&mut b, "/mount", ask.as_str()), 200);
            assert_eq!(b.app.web_state()["mount"]["volume"], volume.name());
            b.wait("the volume", |_| scope.status().unwrap().volume == Some(volume));
        }
        for light in Indicator::ALL {
            let ask = format!("indicator {}", light.name());
            assert_eq!(post(&mut b, "/mount", ask.as_str()), 200);
            assert_eq!(b.app.web_state()["mount"]["indicator"], light.name());
            b.wait("the light", |_| scope.status().unwrap().indicator == Some(light));
        }
        // The simulator only says yes to these.
        for (ask, done) in [
            ("restart", "Restart: the telescope is restarting"),
            ("poweroff", "Power off: shutting down"),
        ] {
            assert_eq!(post(&mut b, "/mount", ask), 200, "also while busy");
            b.wait(ask, |a| a.log.iter().any(|l| l.2 == done));
        }
        b.wait("parking", |a| a.operation.is_none() && a.status.parked == Some(true));
        // The level, and an alignment with its result.
        let level = |b: &mut Bench| {
            let phone = access.clone();
            let asked = std::thread::spawn(move || web::tests::get(port, "/level", Some(&phone)));
            while !asked.is_finished() {
                b.frame(vec![]);
                std::thread::sleep(Duration::from_millis(5));
            }
            serde_json::from_slice::<Value>(&asked.join().unwrap().1).unwrap()
        };
        assert!(level(&mut b).is_null(), "only asked for now");
        b.wait("the level", |a| !a.alignment.level(Instant::now()).is_null());
        let l = level(&mut b);
        let near = |v: &Value, to: f64| (v.as_f64().unwrap() - to).abs() < 1e-6;
        assert!(near(&l["angle"], 0.4) && near(&l["x"], 0.24) && near(&l["y"], -0.32), "{l}");
        // It measures again until it is ended.
        assert_eq!(post(&mut b, "/mount", "cancel"), 409, "nothing to end");
        let total = |a: &App| a.web_state()["alignment"]["measured"]["total"].as_f64();
        for (ask, end) in [("align", "aligned"), ("measure", "cancel"), ("align", "cancel")] {
            assert_eq!(post(&mut b, "/mount", ask), 200);
            let state = b.app.web_state()["alignment"].clone();
            assert!(state["running"] == true && state["measured"].is_null(), "{state}");
            assert!(state["accepted"].is_null());
            assert_eq!(post(&mut b, "/mount", "aligned"), 409, "not known yet");
            if ask == "align" {
                b.wait("the first result", |a| total(a) == Some(0.42));
            }
            b.wait("a second one", |a| total(a) == Some(0.21));
            let (lines, at) = (b.app.log.len(), Instant::now());
            b.wait("more of them", |_| at.elapsed() > Duration::from_secs(3));
            assert!(b.app.aligning() && b.app.log.len() == lines, "not in the log every time");
            assert_eq!(post(&mut b, "/mount", end), 200);
            let state = b.app.web_state()["alignment"].clone();
            assert!(state["running"] == false && state["measured"].is_null(), "{state}");
            assert_eq!(state["accepted"].as_f64(), (end == "aligned").then_some(0.21));
            let at = Instant::now();
            b.wait("the stop", |_| at.elapsed() > Duration::from_secs(3));
            assert!(b.app.idle(), "it stays ended");
        }
        b.wait("the camera to be off", |a| !a.camera_on());
        assert_eq!(post(&mut b, "/mount", "camera"), 200);
        assert_eq!(b.app.web_state()["camera"], true);
        assert_eq!(post(&mut b, "/mount", "camera"), 409, "already on");
        b.wait("the camera", |a| a.status.running_stage() == Some("ContinuousExposure"));
        assert_eq!(post(&mut b, "/stop", ""), 200);
        b.wait("the camera to be off again", |a| !a.camera_on());
        let failed: Vec<_> = b.app.log.iter().filter(|l| l.1 == RED).map(|l| &l.2).collect();
        assert!(failed.is_empty(), "{failed:?}");
    }

    /// Run `cargo run -p seestar --example simulator -- --fast` first.
    #[test]
    #[ignore = "needs the simulator, started with --fast"]
    fn a_phone_starts_a_plan() {
        let ctx = egui::Context::default();
        let mut b = Bench { app: App::new(&ctx, None, None), ctx };
        b.app.tonight.add("M 31".into(), 0.7123, 41.269, false);
        b.app.tonight.add("M 81".into(), 9.926, 69.07, false);
        b.app.connect("127.0.0.1".into());
        b.wait("the connection", |a| a.session().is_some());
        b.wait("the site", |a| a.tonight.settings()["lat"] == "53.500");
        b.wait("the exposure", |a| a.exposure_s.is_some());
        b.app.start_web();
        let (port, access) = (b.app.web.as_ref().unwrap().port, b.app.access.clone());
        let now = chrono::Utc::now().timestamp();
        b.app.tonight.night(now);
        let start = now.div_euclid(60) * 60;
        for (target, from) in [(0, 0), (1, 1800)] {
            let (start, end) = (start + from, start + from + 1800);
            b.app.tonight.blocks.push(crate::night::Block { target, start, end });
        }
        b.app.tonight.targets[0].exposure_s = Some(5);
        b.app.tonight.save_frames = false;
        let phone = |b: &mut Bench, body: Option<String>| {
            let access = access.clone();
            let asked = std::thread::spawn(move || match body {
                Some(body) => web::tests::post_text(port, "/plan", &body, Some(&access)),
                None => web::tests::get(port, "/plans", Some(&access)),
            });
            while !asked.is_finished() {
                b.frame(vec![]);
                std::thread::sleep(Duration::from_millis(5));
            }
            let (status, body) = asked.join().unwrap();
            (status, String::from_utf8(body).unwrap())
        };
        let (status, plans) = phone(&mut b, None);
        let plans: Value = serde_json::from_str(&plans).unwrap();
        assert_eq!((status, plans[0]["targets"].as_array().unwrap().len()), (200, 2));
        let name = plans[0]["name"].as_str().unwrap().to_owned();
        let ask = |name: &str, agreed: &[String]| {
            Some(json!({"name": name, "agreed": agreed}).to_string())
        };
        assert_eq!(phone(&mut b, ask("another", &[])).0, 409);
        // It asks what the window would ask. By day, the Sun can be near as well.
        let mut agreed = Vec::new();
        let status = loop {
            let (status, text) = phone(&mut b, ask(&name, &agreed));
            assert!(b.app.confirm.is_none(), "nothing is asked in the window");
            if status != 428 || agreed.len() > 2 {
                break status;
            }
            assert!(!b.app.plan_running());
            agreed.push(text);
        };
        assert!(agreed.contains(&one_exposure(5)), "{agreed:?}");
        assert!(status == 200 && b.app.plan_running(), "{status}");
        assert_eq!(phone(&mut b, ask(&name, &agreed)).0, 409, "only once");
        b.wait("stacking", |a| a.stacking());
        assert_eq!(b.app.status.target_name.as_deref(), Some("M 31"));
        assert_eq!(b.app.status.exposure_ms, Some(5000.0));
        let times = b.app.target_times(chrono::Utc::now().timestamp()).unwrap();
        let (from, to) = (crate::night::clock(start), crate::night::clock(start + 1800));
        assert!(times.starts_with(&format!("{from} to {to}, 0h ")), "{times}");
        let scope = b.app.session().unwrap().scope.clone();
        assert_eq!(scope.saves_frames().unwrap(), Some(false));
        b.click("STOP");
        b.wait("the stop", |a| !a.plan_running() && !a.stacking());
    }

    /// Run `cargo run -p seestar --example simulator -- --fast` first.
    #[test]
    #[ignore = "needs the simulator, started with --fast"]
    fn turns_on_the_camera_from_the_preview() {
        let ctx = egui::Context::default();
        let mut b = Bench { app: App::new(&ctx, None, None), ctx };
        assert!(b.find("Turn on camera").is_none(), "not without a telescope");
        b.app.connect("127.0.0.1".into());
        b.wait("the connection", |a| a.session().is_some());
        assert_eq!(b.app.serial.as_deref(), Some("simulator"));
        b.click("STOP"); // whatever another test has left on
        b.wait("the camera to be off", |a| !a.camera_on());
        b.frame(vec![]);
        b.click("Turn on camera");
        b.frame(vec![]);
        assert!(b.find("Turn on camera").is_none() && b.find("Waiting for an image").is_some());
        b.wait("an image", |a| a.texture.is_some());
        b.frame(vec![]);
        assert!(b.app.image_at.is_some_and(|t| t.elapsed() < Duration::from_secs(10)));
        b.wait("the status", |a| a.status.running_stage() == Some("ContinuousExposure"));
        assert!(b.app.web_images().is_some_and(|l| lock(&l.latest).is_some()));
        assert_eq!(b.app.web_state()["camera"], true);
        b.click("STOP");
        b.wait("the end", |a| !a.camera_on());
        b.frame(vec![]);
        assert!(b.app.web_images().is_none(), "nor on the web page");
        assert_eq!(b.app.web_state()["camera"], false);
        let latest = |a: &App| lock(&a.live.as_ref().unwrap().shared.latest).is_some();
        b.wait("the old image to be forgotten", |a| !latest(a));
        assert!(b.app.texture.is_none() && b.find("Turn on camera").is_some());
        b.menu(&["Tele Camera", "Turn on"]);
        b.wait("the status", |a| a.status.running_stage() == Some("ContinuousExposure"));
        b.menu(&["Tele Camera", "Turn off"]);
        b.wait("the end", |a| !a.camera_on());
        // The folders as a tree and as tiles, and the images in one.
        b.click("Captures");
        b.wait("the folders", |a| !a.files.is_empty());
        b.frame(vec![]);
        for text in ["All folders", "Deep sky", "M 42  (2)", "Single exposures  (12)"] {
            assert!(b.find(text).is_some(), "{text}");
        }
        // As from the Observations tab.
        b.click("Observations");
        b.app.show_subs("M 42".into());
        b.wait("the folder", |a| a.files.count() == Some(12));
        assert!(b.find("M 42_sub").is_some());
        assert!(b.find("Select all").is_some());
        b.click("Single exposures  (12)");
        b.wait("thumbnails", |a| a.files.ready() == 12);
        assert!(b.find("Download 0 files...").is_some());
        b.click("Not stacked");
        b.frame(vec![]);
        assert!(b.find("Download 0 files...").is_some(), "one click only highlights");
        b.click("Not stacked");
        b.wait("the large image", |a| a.files.large_ready());
        assert!(b.find("12 of 12").is_some() && b.find("Download 0 files...").is_none());
        b.click("Select");
        b.click("Back");
        b.frame(vec![]);
        assert!(b.find("Download 1 file...").is_some());
        // Only after asking.
        b.click("Delete 1 image...");
        b.click("Cancel");
        b.frame(vec![]);
        assert!(b.find("Not stacked").is_some());
        b.click("Delete 1 image...");
        b.click("Delete");
        b.wait("the end of deleting", |a| a.files.count() == Some(11));
        b.wait("the new number", |a| !a.files.is_empty());
        b.frame(vec![]);
        assert!(b.find("Not stacked").is_none());
        assert!(b.find("Download 0 files...").is_some());
        b.click("Download 0 files..."); // would open a dialog if it were enabled
        b.click("Select none");
        b.click("Delete 0 images...");
        assert!(!b.app.files.is_asking(), "there is nothing to delete");
        b.click("Select all");
        b.frame(vec![]);
        assert!(b.find("Download 11 files...").is_some());
    }

    #[test]
    #[ignore = "needs the simulator, started with --fast"]
    fn changes_the_format_of_the_live_preview() {
        use seestar::stream::Pixels;
        let ctx = egui::Context::default();
        let mut b = Bench { app: App::new(&ctx, None, None), ctx };
        b.app.connect("127.0.0.1".into());
        b.wait("the connection", |a| a.session().is_some());
        let scope = b.app.session().unwrap().scope.clone();
        b.frame(vec![]);
        assert_eq!(b.app.title, "Scopsy - S50-Simulator");
        // Its name is in the title, and its model left of the times at the bottom.
        let (name, stop) = (b.find("Scopsy for Seestar - S50-Simulator"), b.find("STOP").unwrap());
        assert!(name.is_some_and(|n| n.x < stop.x && (n.y - stop.y).abs() < 3.0), "{name:?}");
        let model = b.app.status.device.model.clone().unwrap();
        let (model, filter) = (b.find(&model).unwrap(), b.find("Filter").unwrap());
        assert!(model.x > 900.0 && model.x < 1250.0 && model.y > filter.y, "{model:?}");

        scope.set_raw_images(false).unwrap();
        scope.goto_target("M 42", 5.588, -5.39, true, |_| {}).unwrap();
        scope.iscope_start_stack(true).unwrap();
        let shows = |a: &App, raw: bool| {
            a.image.as_ref().is_some_and(|(image, stacked)| {
                *stacked && matches!(image.pixels, Pixels::Rgb16(_)) == raw
            })
        };
        b.wait("a JPEG stack", |a| shows(a, false) && a.status.raw_images == Some(false));
        // The stars are measured all the same, and swell in the simulator.
        b.wait("star sizes", |a| a.stacks.trend().is_some_and(|t| t.count() > 2));
        assert!(shows(&b.app, false), "the stack stays on screen");
        b.frame(vec![]);
        for text in ["Star size", "Star count", "Luminance", "0%"] {
            assert!(b.find(text).is_some(), "{text}");
        }
        let latest = b.app.stacks.trend().unwrap().latest();
        assert!(latest[2].is_some(), "the stars are counted");
        let [stars, luminance, _] = latest.map(Option::unwrap);
        assert!(stars > 0.0 && stars < 40.0 && luminance > 0.0, "{stars} {luminance}");
        assert_eq!(b.app.status.filter, Some(Filter::Narrowband));
        // Works while stacking, and leaves the mount alone.
        for (name, raw) in [("FIT (raw)", true), ("JPG", false)] {
            b.menu(&["Preferences..."]);
            b.click(name);
            b.click("Save");
            assert!(b.app.preferences.is_none() && b.app.operation.is_none());
            b.wait("the other format", |a| shows(a, raw) && a.status.raw_images == Some(raw));
            assert!(b.app.log.iter().any(|l| l.2.ends_with(&format!("format: {name}"))));
        }
        scope.iscope_stop_view(None).unwrap();
        scope.park(|_| {}).unwrap(); // as the other tests expect it
    }

    /// Run `cargo run -p seestar --example simulator -- --fast` first.
    #[test]
    #[ignore = "needs the simulator, started with --fast"]
    fn goes_to_an_object_of_the_sky() {
        let ctx = egui::Context::default();
        let mut b = Bench { app: App::new(&ctx, None, None), ctx };
        b.app.tonight =
            Tonight::load(&json!({"lat": "53.5", "lon": "-113.5", "own_site": true}), None);
        b.app.connect("127.0.0.1".into());
        b.wait("the connection", |a| a.session().is_some() && a.idle());
        b.click("Sky");
        b.app.sky.select("NGC 5139");
        b.click("Goto");
        assert!(!b.app.target_dialog && b.app.operation.is_none(), "never up there");
        b.app.sky.select("NGC 188");
        b.click("Goto");
        assert!(b.app.target_dialog && b.app.operation.is_none(), "it asks first");
        assert_eq!(b.app.target, "NGC 188");
        b.click("Close");
        assert!(!b.app.target_dialog && b.app.operation.is_none());
        b.click("Goto");
        b.click("Go to target");
        assert!(!b.app.target_dialog);
        assert_eq!(b.app.operation.as_ref().unwrap().name, "Go to NGC 188");
        b.wait("the target", |a| {
            a.operation.is_none() && a.status.target_name.as_deref() == Some("NGC 188")
        });
        let failed: Vec<_> = b.app.log.iter().filter(|l| l.1 == RED).map(|l| &l.2).collect();
        assert!(failed.is_empty(), "{failed:?}");
    }

    /// Run `cargo run -p seestar --example simulator -- --fast` first.
    #[test]
    #[ignore = "needs the simulator, started with --fast"]
    fn goes_to_the_target_selected_in_the_dialog() {
        let ctx = egui::Context::default();
        let mut b = Bench { app: App::new(&ctx, None, None), ctx };
        b.app.connect("127.0.0.1".into());
        b.wait("the connection", |a| a.session().is_some());
        b.wait("the arm", |a| a.status.parked == Some(true));
        b.frame(vec![]);
        let icon = b.target_icon();
        b.drag(icon, icon);
        assert!(b.app.target_dialog);
        (b.app.target, b.app.ra, b.app.dec) = ("Test".into(), "2.5".into(), "70".into());
        b.frame(vec![]);
        b.click("Go to target");
        assert!(!b.app.target_dialog && b.app.operation.is_some());
        b.wait("the target", |a| {
            a.operation.is_none() && a.status.target_name.as_deref() == Some("Test")
        });
        b.wait("the live view", |a| a.status.stage.as_deref() == Some("ContinuousExposure"));
        let icon = b.find("AF").unwrap() + egui::vec2(0.0, 68.0);
        b.drag(icon, icon);
        assert!(b.app.capture_dialog && b.app.confirm.is_none());
        b.click("Start stacking");
        assert!(!b.app.capture_dialog && b.app.capturing());
        b.wait("stacking", |a| a.stacking());
        for (answer, runs) in [("Keep going", true), ("Stop capture", false)] {
            b.drag(icon, icon);
            assert!(!b.app.capture_dialog && b.app.confirm.is_some());
            b.click(answer);
            assert!(b.app.confirm.is_none());
            if !runs {
                b.wait("the end", |a| !a.capturing());
            }
            assert_eq!(b.app.stacking(), runs);
        }
        // The choice is sent on starting, in both directions.
        let scope = b.app.session().unwrap().scope.clone();
        for (on, start) in [(true, "Start capture"), (false, "Start stacking")] {
            b.wait("the live view", |a| {
                a.idle() && a.status.running_stage() == Some("ContinuousExposure")
            });
            b.drag(icon, icon);
            b.click("Continuous capture");
            assert_eq!(b.app.continuous, Some(on));
            assert_eq!(scope.continuous_capture().unwrap(), Some(!on), "not yet");
            if on {
                b.click("no limit");
                b.frame(vec![Input::Text("2x".into())]);
                b.frame(vec![]);
                assert_eq!(b.app.capture_frames, "2", "only digits");
            }
            b.click(start);
            b.wait("stacking", |a| a.stacking());
            assert_eq!(scope.continuous_capture().unwrap(), Some(on));
            b.wait("two frames", |a| a.integration().is_some_and(|i| i.as_str() > "00:00:20"));
            let kind = if on { " saved" } else { " stacked" };
            assert!(b.app.frames().unwrap().ends_with(kind), "{:?}", b.app.frames());
            if !on {
                scope.iscope_stop_view(Some("Stack")).unwrap();
            }
            b.wait("the end", |a| !a.capturing()); // by itself if it has a limit
            let said = "Continuous capture: finished, all 2 frames are saved";
            assert!(b.app.log.iter().any(|l| l.2 == said));
        }
        // Straight from the dialog for the target, whether the telescope starts it or not.
        for by_itself in [false, true] {
            b.wait("the live view", |a| a.idle());
            scope.set_setting(serde_json::json!({"stack_after_goto": by_itself})).unwrap();
            let icon = b.target_icon();
            b.drag(icon, icon);
            if !by_itself {
                b.click("Continuous capture");
            }
            b.click("Go and capture");
            b.wait("the capture", |a| a.operation.is_none() && a.stacking());
            assert_eq!(scope.continuous_capture().unwrap(), Some(true));
            let done = b.app.log.iter().filter(|l| l.2 == "Go to Test: done").count();
            assert_eq!(done, if by_itself { 3 } else { 2 }, "without an error");
            if by_itself {
                b.click("STOP");
                assert!(lock(&b.app.session().unwrap().limit).is_none());
            }
            b.wait("the end", |a| !a.capturing());
        }
        scope.set_setting(serde_json::json!({"stack_after_goto": false})).unwrap();
        scope.set_continuous_capture(false).unwrap();
        b.app.session().unwrap().scope.clone().park(|_| {}).unwrap();
        b.wait("the arm", |a| a.status.parked == Some(true));
    }

    #[test]
    fn the_mount_is_only_shown() {
        let ctx = egui::Context::default();
        let mut b = Bench { app: App::new(&ctx, None, None), ctx };
        let s = &mut b.app.status;
        (s.eq_mode, s.parked, s.tracking) = (Some(false), Some(false), Some(true));
        // There is room for the longest text.
        let fits = b.frame(vec![]).shapes.iter().any(|s| match &s.shape {
            egui::Shape::Text(t) => t.galley.text() == "ALT/AZ, tracking" && !t.galley.elided,
            _ => false,
        });
        assert!(fits);
        b.click("ALT/AZ, tracking");
        b.frame(vec![]);
        assert!(b.find("EQ").is_none() && b.app.confirm.is_none());
    }

    #[test]
    fn the_last_hour_is_beside_the_temperatures() {
        let ctx = egui::Context::default();
        let mut b = Bench { app: App::new(&ctx, None, None), ctx };
        b.app.status.temperature_c = Some(-10.5);
        b.app.status.sensor_temperature_c = Some(-10.5);
        // The lines in the bar with the readings.
        let lines = |b: &mut Bench, width: f32, full: bool| {
            let size = egui::vec2(width, 700.0);
            let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, size));
            let input = RawInput { screen_rect, ..Default::default() };
            drop(b.ctx.run(input.clone(), |ctx| b.app.draw(ctx)));
            let out = b.ctx.run(input, |ctx| b.app.draw(ctx));
            let text = |text: &str| {
                out.shapes.iter().find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == text => {
                        Some(t.visual_bounding_rect())
                    }
                    _ => None,
                })
            };
            let titles = [text("Scope temp"), text("Sensor temp")];
            let next = [text("Sensor temp"), text("Outside temp")];
            let found: Vec<_> = out
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Path(p) if p.points.len() > 15 => {
                        Some(Rect::from_points(&p.points))
                    }
                    _ => None,
                })
                .collect();
            let value = text("-10.5 °C").unwrap();
            for ((line, title), next) in found.iter().zip(titles).zip(next) {
                let title = title.unwrap();
                let gap = line.left() - (title.left() + value.width());
                assert!((3.0..10.0).contains(&gap), "{gap} beside the value");
                assert!(line.top() > title.center().y && line.right() < next.unwrap().left());
                assert!(line.width() > if full { 20.0 } else { 5.0 }, "{line:?}");
            }
            found.len()
        };
        assert_eq!(lines(&mut b, 1400.0, false), 0);
        let now = Instant::now();
        // Also beside the value while it is short.
        for (seconds, full) in [(900, false), (3600, true)] {
            b.app.temperatures = Temperatures::default();
            for s in (0..=seconds).rev().step_by(30) {
                let t = Some(s as f64 / 600.0);
                b.app.temperatures.add(now.checked_sub(Duration::from_secs(s)).unwrap(), t, t);
            }
            for width in [1400.0, 1000.0] {
                assert_eq!(lines(&mut b, width, full), 2);
            }
        }
        let readings = b.app.web_state()["readings"].clone();
        assert_eq!(readings[2][0], "Scope temp");
        assert!(readings[2][3] == "down" && readings[3][3] == "down" && readings[0][3].is_null());
    }

    #[test]
    fn the_name_is_in_the_middle_of_the_bar() {
        let ctx = egui::Context::default();
        let mut b = Bench { app: App::new(&ctx, None, None), ctx };
        b.frame(vec![]);
        let middle = b.ctx.screen_rect().center().x;
        let (at, tab) = (b.find("Scopsy for Seestar").unwrap(), b.find("Captures").unwrap());
        assert!((at.x - middle).abs() < 2.0 && (at.y - tab.y).abs() < 3.0, "{at:?} {tab:?}");
        // The smallest window there can be, with a telescope that has a name.
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1000.0, 600.0))),
            ..Default::default()
        };
        drop(b.ctx.run(input.clone(), |ctx| b.app.draw(ctx)));
        let out = b.ctx.run(input, |ctx| b.app.draw(ctx));
        let place = |text: &str| {
            out.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == text => Some(t.visual_bounding_rect()),
                _ => None,
            })
        };
        let (title, tab) = (place("Scopsy for Seestar"), place("Captures").unwrap());
        let right = place("Not connected").unwrap();
        assert!(title.is_some_and(|t| t.left() > tab.right() && t.right() < right.left()));
        // The name of a telescope is cut off where the room ends.
        let free = Rect::from_min_size(pos2(500.0, 0.0), egui::vec2(260.0, 34.0));
        for (name, cut) in [("Bo", false), ("A very long name for a telescope", true)] {
            let out = b.ctx.run(RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| app_title(ui, free, Some(name)));
            });
            let title = out.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text().starts_with("Scopsy for Seestar - ") => {
                    Some((t.galley.elided, t.visual_bounding_rect()))
                }
                _ => None,
            });
            let (elided, at) = title.unwrap();
            assert!(
                elided == cut && free.expand2(egui::vec2(0.0, 9.0)).contains_rect(at),
                "{at:?}"
            );
        }
    }

    #[test]
    fn scripts_are_managed_in_their_dialog() {
        let temp = store::tests::Temp::new("scripts-dialog");
        let ctx = egui::Context::default();
        let mut b = Bench { app: App::new(&ctx, None, Some(temp.0.clone())), ctx };
        b.app.scripts.recycle_for_tests();
        b.menu(&["Scripts..."]);
        assert!(b.find("There are no scripts yet.").is_some());
        b.click("Add...");
        b.frame(vec![]);
        b.frame(vec![Input::Text("Good night".into())]);
        b.click("PowerShell");
        b.click("Batch");
        // Into the text, below the name.
        let text = b.find("Name").unwrap() + egui::vec2(100.0, 80.0);
        b.drag(text, text);
        b.frame(vec![Input::Text("@echo Sleep well".into())]);
        // Another dialog does not lose it.
        b.menu(&["Preferences..."]);
        b.click("Cancel");
        b.menu(&["Scripts..."]);
        b.click("Save");
        let file = temp.0.join("scripts").join("Good night.bat");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "@echo Sleep well");
        b.frame(vec![]);
        b.click("Edit...");
        b.frame(vec![]);
        b.frame(vec![Input::Text("@rem ".into())]);
        b.click("Cancel");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "@echo Sleep well");
        #[cfg(windows)]
        {
            b.click("Run now");
            b.wait("the script", |a| a.log.iter().any(|l| l.2 == "Good night.bat: finished"));
            assert!(b.app.log.iter().any(|l| l.2 == "Good night.bat: Sleep well"));
            // It can be stopped in the dialog and in the bottom bar.
            store::write_file(&file, "@ping -n 60 127.0.0.1 >nul").unwrap();
            for dialog in [true, false] {
                assert!(b.find("Stop script").is_none());
                b.app.log.clear();
                (0..60).for_each(|_| drop(b.frame(vec![])));
                b.click("Run now");
                b.wait("the script", |a| a.running_scripts.len() == 1);
                if !dialog {
                    b.click("Close");
                }
                assert!(b.find("Good night.bat is running").is_some());
                // Scopsy stays open until then.
                assert!(b.exit_is_refused());
                let why = "A script is running";
                assert!(b.find(why).is_some());
                b.click("Keep running");
                assert!(b.find(why).is_none() && b.app.scripts.open == dialog);
                assert!(b.exit_is_refused());
                b.click("Stop script");
                b.wait("its end", |a| a.log.iter().any(|l| l.2 == "Good night.bat: stopped"));
                assert!(b.app.running_scripts.is_empty());
                assert!(b.find(why).is_none() && !b.exit_is_refused());
                b.menu(&["Scripts..."]);
            }
        }
        // They can be chosen for a plan, and stay chosen when they are gone.
        b.click("Close");
        b.click("Plan");
        let other = temp.0.join("scripts").join("Last.bat");
        store::write_file(&other, "@echo %1").unwrap();
        b.app.scripts = Scripts::new(Some(&temp.0));
        b.app.scripts.recycle_for_tests();
        let add = |b: &mut Bench, name: &str| {
            b.click("Add a script");
            b.frame(vec![]);
            b.click(name);
            b.frame(vec![]);
        };
        let chosen = |b: &Bench| {
            let steps = b.app.tonight.scripts.iter();
            steps.map(|s| format!("{} {}", s.script, s.parameters)).collect::<Vec<_>>()
        };
        b.click("No script");
        b.frame(vec![]);
        add(&mut b, "Last.bat");
        b.click("Parameters");
        b.frame(vec![Input::Text("%PCIP%".into())]);
        add(&mut b, "Good night.bat");
        assert!(chosen(&b).is_empty(), "not before it is saved");
        b.click("⬆");
        b.click("Save");
        assert_eq!(chosen(&b), ["Good night.bat ", "Last.bat %PCIP%"]);
        let said =
            |b: &Bench, text: &str| b.app.message.as_ref().is_some_and(|m| m.1.starts_with(text));
        let both = "Good night.bat, Last.bat";
        assert!(b.find(both).is_some() && !said(&b, both), "no plan is running");
        // The plan that is running gets them at once.
        let clear = |b: &mut Bench| {
            b.click(both);
            b.frame(vec![]);
            (0..2).for_each(|_| {
                (0..60).for_each(|_| drop(b.frame(vec![])));
                b.click("✖");
                b.frame(vec![]);
            });
            b.click("Save");
            b.frame(vec![]);
        };
        let choose = |b: &mut Bench| {
            b.click("No script");
            b.frame(vec![]);
            add(b, "Good night.bat");
            add(b, "Last.bat");
            b.click("Save");
            b.frame(vec![]);
        };
        b.app.after_plan.set(b.app.tonight.plan_name(), Vec::new(), false);
        clear(&mut b);
        assert!(said(&b, "No script will run when"));
        choose(&mut b);
        assert!(said(&b, "Good night.bat, Last.bat will run when"));
        // Another one does not.
        b.app.after_plan.set("another", Vec::new(), false);
        b.app.status.plan_state = Some("working".into());
        clear(&mut b);
        assert!(said(&b, "Another plan is running"));
        b.app.status.plan_state = None;
        choose(&mut b);
        // Cancel keeps them.
        b.click(both);
        b.frame(vec![]);
        b.click("✖");
        b.click("Cancel");
        assert_eq!(b.app.tonight.scripts.len(), 2);
        b.menu(&["Scripts..."]);
        b.click("Good night.bat");
        b.click("Delete...");
        b.frame(vec![]);
        assert!(b.find("Delete Good night.bat?").is_some() && b.find("Add...").is_some());
        b.click("Cancel");
        assert!(file.exists() && b.app.scripts.open);
        (0..60).for_each(|_| drop(b.frame(vec![])));
        b.click("Delete...");
        b.frame(vec![]);
        assert!(file.exists(), "not before it is confirmed");
        b.click("Delete");
        assert!(!file.exists() && other.exists());
        b.click("Close");
        assert!(b.find("A script is no longer there").is_some());
    }

    /// Run `cargo run -p seestar --example simulator -- --fast` first.
    #[test]
    #[ignore = "needs the simulator, started with --fast"]
    fn a_script_runs_after_the_plan() {
        let temp = store::tests::Temp::new("script-after-plan");
        let ctx = egui::Context::default();
        let mut b = Bench { app: App::new(&ctx, None, Some(temp.0.clone())), ctx };
        let file = temp.0.join("scripts").join("end.bat");
        store::write_file(&file, "@echo Good night\r\n").unwrap();
        // The first one fails, and the last one is told the address.
        let first = temp.0.join("scripts").join("first.bat");
        store::write_file(&first, "@exit /b 3\r\n").unwrap();
        store::write_file(&temp.0.join("scripts").join("last.ps1"), "\"to $args\"").unwrap();
        let step = |name: &str, parameters: &str| Step {
            script: name.into(),
            parameters: parameters.into(),
        };
        let all = vec![
            step("first.bat", ""),
            step("end.bat", ""),
            step("last.ps1", "%ScopeIP% \"%SCOPENAME%\""),
        ];
        b.app.connect("127.0.0.1".into());
        b.wait("the connection", |a| a.session().is_some());
        let slot =
            |name, start| seestar::plan::Slot { name, ra: 1.0, dec: 50.0, start, lp_filter: false };
        let mut plan = seestar::plan::schedule("test", &[slot("M 31", "22:00")], "22:16").unwrap();
        plan.park_at_end = Some(true);
        let printed = |a: &App| a.log.iter().any(|l| l.2 == "end.bat: Good night");
        // Stopped, it does not run.
        b.app.send_plan(plan.clone(), None, true, scripts::tests::one("end.bat"));
        b.wait("stacking", |a| a.stacking());
        assert!(temp.0.join("script after plan.json").exists());
        b.click("STOP");
        b.wait("the note", |a| a.log.iter().any(|l| l.2.contains("the plan did not complete")));
        assert!(!printed(&b.app) && !temp.0.join("script after plan.json").exists());
        b.app.send_plan(plan, None, true, Vec::new());
        b.wait("stacking", |a| a.stacking());
        b.app.after_plan.change("test", all, false).unwrap();
        b.wait("the end of the plan", |a| !a.plan_running());
        b.wait("the script", printed);
        assert_eq!(b.app.status.parked, Some(true), "not before the arm is folded");
        b.wait("its end", |a| a.log.iter().any(|l| l.2 == "last.ps1: finished"));
        let place = |text: &str| b.app.log.iter().position(|l| l.2 == text);
        let failed = place("first.bat: ended with the exit code 3");
        assert!(failed.is_some() && failed < place("end.bat: Good night"));
        let to = format!("last.ps1: to {} S50-Simulator", b.app.session().unwrap().scope.ip());
        assert!(place("end.bat: finished") < place(&to));
    }

    #[test]
    fn the_help_menu_opens_the_pages() {
        let ctx = egui::Context::default();
        let mut b = Bench { app: App::new(&ctx, None, None), ctx };
        for (name, url) in [
            ("Scopsy User Guide", "https://github.com/kumbach/Scopsy/wiki"),
            ("Scopsy Project Home", "https://github.com/kumbach/Scopsy"),
        ] {
            b.menu(&["Help"]);
            let [theme, preferences, help, exit] =
                ["Theme", "Preferences...", "Help", "Exit"].map(|text| b.find(text).unwrap().y);
            assert!(theme < preferences && preferences < help && help < exit);
            let [guide, home, about] = ["Scopsy User Guide", "Scopsy Project Home", "About"]
                .map(|text| b.find(text).unwrap().y);
            assert!(guide < home && home < about);
            let pos = b.find(name).unwrap();
            let button = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            };
            b.frame(vec![egui::Event::PointerMoved(pos)]);
            b.frame(vec![button(true)]);
            let opened = b.frame(vec![button(false)]).platform_output.open_url;
            assert_eq!(opened.unwrap().url, url);
            b.frame(vec![]);
            assert!(b.find(name).is_none(), "the menu is closed");
        }
    }

    #[test]
    fn the_age_of_the_image_is_at_the_bottom_right() {
        let ctx = egui::Context::default();
        let mut b = Bench { app: App::new(&ctx, None, None), ctx };
        b.app.status.stage = Some("ContinuousExposure".into());
        for (age, text) in [(12, "Updated 12 s ago"), (150, "Updated 2 min ago")] {
            b.app.image_at = Instant::now().checked_sub(Duration::from_secs(age));
            b.app.texture = None;
            b.frame(vec![]);
            assert!(b.find(text).is_none(), "only with an image");
            let image = egui::ColorImage::new([40, 30], Color32::GRAY);
            b.app.texture = Some(b.ctx.load_texture("test", image, Default::default()));
            b.frame(vec![]);
            let (at, bar) = (b.find(text).unwrap(), b.find("Filter").unwrap());
            assert!(at.x > 1100.0 && (10.0..60.0).contains(&(bar.y - at.y)), "{at:?} {bar:?}");
        }
    }

    #[test]
    fn the_filter_position_and_frames_are_below_the_image() {
        let ctx = egui::Context::default();
        let mut b = Bench { app: App::new(&ctx, None, None), ctx };
        b.frame(vec![]);
        assert!(b.find("Filter").is_some(), "always there");
        b.app.status.gain = Some(80.0);
        b.app.status.filter = Some(Filter::Narrowband);
        let details = b.app.web_state()["details"].clone();
        assert_eq!(details[2], json!(["Filter", "LP"]));
        assert_eq!(details[3], json!(["Gain", "80"]));
        assert_eq!(details[1][0], "Exposure");
        b.app.status = Status::default();
        assert!(b.find("Status").is_none());
        for (minutes, stage) in [(2, None), (0, None), (2, Some("Stack")), (0, Some("Stack"))] {
            let shown = minutes > 0;
            b.app.star_minutes = minutes;
            b.app.status.stage = stage.map(str::to_owned);
            b.frame(vec![]);
            b.frame(vec![]);
            for text in ["Star size", "Star count", "Luminance"] {
                let at = b.find(text);
                assert_eq!(at.is_some(), shown);
                let bar = b.find("Filter").unwrap();
                assert!(at.is_none_or(|p| p.y > bar.y + 100.0), "{at:?} {bar:?}");
            }
            for running in [false, true] {
                let expected = shown && running == stage.is_some();
                assert_eq!(b.find(tracking::nothing_yet(running)).is_some(), expected);
            }
            let trend = &b.app.web_state()["trend"];
            assert_eq!(trend.is_null(), !shown);
            assert!(!shown || trend["running"] == stage.is_some());
        }
        b.app.status = Status {
            ra: Some(5.5),
            dec: Some(-5.4),
            alt: Some(31.2),
            az: Some(180.0),
            stacked_frames: Some(12),
            dropped_frames: Some(1),
            exposure_ms: Some(400_000.0),
            gain: Some(80.0),
            target_name: Some("NGC 7000".into()),
            free_mb: Some(2048),
            ..Default::default()
        };
        assert_eq!(b.app.exposure().as_deref(), Some("400 s"));
        b.app.exposure_s = Some(20);
        assert_eq!(b.app.exposure().as_deref(), Some("20 s"), "of the next capture");
        b.app.status.stage = Some("Stack".into());
        assert_eq!(b.app.exposure().as_deref(), Some("400 s"), "of the one that is running");
        let equatorial = ["05h 30m 00s", "-05° 24m 00s"];
        let alt_az = ["31.2°", "180.0° S"];
        for (eq, shown, hidden) in [(true, equatorial, alt_az), (false, alt_az, equatorial)] {
            for (filter, name) in [(Filter::Open, "IR-cut"), (Filter::Narrowband, "LP")] {
                b.app.status.eq_mode = Some(eq);
                b.app.status.filter = Some(filter);
                b.frame(vec![]);
                let at =
                    ["400 s", name, "80", shown[0], shown[1], "12 stacked, 1 dropped", "01:20:00"]
                        .map(|text| b.find(text).unwrap_or_else(|| panic!("{text}")));
                assert!(at.windows(2).all(|p| p[0].x < p[1].x && (p[0].y - p[1].y).abs() < 3.0));
                // Across the window, above the log.
                assert!(at[0].x < 100.0 && at[6].x > 1110.0 && at[0].y > 600.0, "{at:?}");
                assert!(at[0].y < b.find("Log").unwrap().y);
                assert!(hidden.iter().all(|text| b.find(text).is_none()));
            }
        }
        let shapes = b.frame(vec![]).shapes;
        let texts = shapes.iter().filter_map(|s| match &s.shape {
            egui::Shape::Text(t) => Some((t.galley.clone(), t.visual_bounding_rect())),
            _ => None,
        });
        let texts: Vec<_> = texts.collect();
        for text in ["12 stacked, 1 dropped", "180.0° S"] {
            assert!(texts.iter().any(|(g, _)| g.text() == text && !g.elided), "{text}");
        }
        // The target is on the image, top left, above its button, and larger than the rest.
        let target = texts.iter().filter(|(g, _)| g.text() == "NGC 7000").map(|t| t.1);
        let target = target.max_by(|a, b| a.height().total_cmp(&b.height())).unwrap();
        let button = b.target_icon();
        assert!(target.left() < 50.0, "{target:?}");
        assert!(target.bottom() < button.y && button.y < b.find("AF").unwrap().y);
        assert!(target.height() > 15.0, "{target:?}");
        assert!(b.find("2.0 GB").unwrap().y < 90.0);
        b.app.status.filter = Some(Filter::Dark);
        b.frame(vec![]);
        assert!(b.find("LP").is_none() && b.find("Dark").is_none());
    }

    /// Run `cargo run -p seestar --example simulator -- --fast` first.
    #[test]
    #[ignore = "needs the simulator, started with --fast"]
    fn plans_a_night_starts_it_and_stops_it() {
        let ctx = egui::Context::default();
        let mut b = Bench { app: App::new(&ctx, None, None), ctx };
        // Two coordinates typed in, so that the test does not need the internet.
        b.app.tonight.add("M 31".into(), 0.7123, 41.269, false);
        b.app.tonight.add("M 81".into(), 9.926, 69.07, false);
        b.click("Plan");
        assert!(b.find("Where are you observing from?").is_some());

        b.menu(&["Seestar", "Connect..."]);
        b.click("192.168.1.55"); // the hint
        b.frame(vec![Input::Text("127.0.0.1".into())]);
        b.click("Connect");
        b.wait("the connection", |a| a.session().is_some());
        assert!(b.app.tab == Tab::Live);
        b.wait("the dew heater", |a| a.heater == Some(false));
        for text in ["Dew heater", "21.5 °C", "18.4 °C", "Off", "EQ, parked"] {
            assert!(b.find(text).is_some(), "{text}");
        }
        // The switch in the panel; the first of that name is the topmost.
        for on in [true, false] {
            let shapes = b.frame(vec![]).shapes;
            let label = shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == HEATER => Some(t.pos),
                _ => None,
            });
            let switch = label.unwrap() + egui::vec2(10.0, 24.0);
            b.drag(switch, switch);
            assert_eq!(b.app.heater, Some(on));
            let done = if on { "switched on" } else { "switched off" };
            b.wait("the heater", |a| a.log.iter().any(|l| l.2.contains(done)));
            b.wait("the report", |a| a.status.dew_heater == Some(on));
            assert_eq!(b.app.heater, Some(on));
        }
        let start = b.app.status.focus_position.unwrap();
        b.click("MF");
        b.click("+10");
        b.wait("the focuser", |a| a.log.iter().any(|l| l.2.contains("Focus: moved")));
        assert_eq!(b.app.status.focus_position, Some(start + 10));
        b.click("MF");
        assert!(!b.app.focus_window);
        let button = b.find("AF").unwrap() + egui::vec2(0.0, 34.0);
        b.drag(button, button);
        assert!(b.app.mount_window);
        b.click("Fast");
        assert_eq!(b.app.speed, 2);
        let up = b.find("⏶").unwrap();
        let press = |pressed| Input::PointerButton {
            pos: up,
            button: PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        b.frame(vec![Input::PointerMoved(up)]);
        b.frame(vec![press(true)]);
        b.frame(vec![]);
        let first = b.app.last_nudge.expect("a move");
        b.frame(vec![]);
        assert_eq!(b.app.last_nudge, Some(first), "not again in every frame");
        // It goes on for as long as the button is held, until STOP.
        let hold = |b: &mut Bench| {
            let mut moves = std::collections::HashSet::new();
            for _ in 0..100 {
                std::thread::sleep(Duration::from_millis(20));
                b.frame(vec![]);
                moves.extend(b.app.last_nudge);
            }
            moves.len()
        };
        let before = b.app.session().unwrap().scope.coords().unwrap().alt;
        assert!(hold(&mut b) >= 3);
        assert!(b.app.session().unwrap().scope.coords().unwrap().alt > before);
        b.app.stop_pressed = Some(Instant::now());
        assert_eq!(hold(&mut b), 1, "only the last one before");
        b.frame(vec![press(false)]);
        b.frame(vec![]);
        assert!(b.app.last_nudge.is_none());
        b.drag(button, button);
        assert!(!b.app.mount_window);
        b.click("Plan");
        b.wait("the site", |a| a.tonight.settings()["lat"] == "53.500");

        // The night in progress, or the coming one, has room near its end.
        for (name, x) in [("M 31", 1150.0), ("M 81", 1250.0)] {
            let row = b.find(name).unwrap();
            // The names are on the chart too; the list is on the left.
            b.drag(pos2(80.0, row.y), pos2(80.0, row.y));
            let row = b.frame(vec![]).shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == name && t.pos.x < 270.0 => Some(t.pos),
                _ => None,
            });
            b.drag(row.unwrap() + egui::vec2(5.0, 5.0), pos2(x, 250.0));
        }
        assert_eq!(b.app.tonight.blocks.len(), 2, "{:?}", b.app.tonight.blocks);
        // Late in the night, times that have passed would be left out.
        let late = chrono::Utc::now().timestamp() + 600 - b.app.tonight.blocks[0].start;
        for block in &mut b.app.tonight.blocks {
            block.start += late.max(0);
            block.end += late.max(0);
        }

        b.app.tonight.targets[0].exposure_s = Some(5);
        // Whatever it was before, the plan changes it.
        let scope = b.app.session().unwrap().scope.clone();
        scope.set_save_frames(true).unwrap();
        b.click("Save each frame");
        assert!(!b.app.tonight.save_frames);
        // The other target has the general exposure, and there can be only one.
        for answer in ["Cancel", "Start plan"] {
            b.click("Start this plan");
            assert!(matches!(b.app.confirm, Some(Confirm::OneExposure(5, _))));
            assert!(!b.app.plan_running());
            b.click(answer);
        }
        assert!(b.app.plan_running() && !b.app.idle());
        assert_eq!(b.app.exposure_s, Some(5));
        b.wait("stacking", |a| a.stacking());
        assert_eq!(b.app.status.target_name.as_deref(), Some("M 31"));
        assert_eq!(b.app.status.exposure_ms, Some(5000.0));
        let setting = b.app.session().unwrap().scope.get_setting().unwrap();
        assert_eq!(
            (&setting["viewplan_gohome"], &setting["plan_target_af"]),
            (&false.into(), &true.into())
        );
        assert_eq!(scope.saves_frames().unwrap(), Some(false));
        assert!(b.app.plan_running());
        assert!(b
            .find("The telescope is running a plan.\nOnly the scripts can still change.")
            .is_some());

        b.click("New Plan"); // must not get in the way of STOP
        assert!(b.find("Create").is_some());
        b.click("STOP");
        b.wait("the stop", |a| !a.plan_running() && !a.stacking());
        // The plan must not go on to its next target.
        let until = Instant::now() + Duration::from_secs(8);
        while Instant::now() < until {
            std::thread::sleep(Duration::from_millis(100));
            b.frame(vec![]);
            assert!(!b.app.plan_running() && !b.app.stacking());
        }
        let status = &b.app.status;
        assert_eq!(
            (status.stage.as_deref(), status.state.as_deref()),
            (Some("Stack"), Some("cancel"))
        );
        assert!(status.running_stage().is_none() && !b.app.capturing());
    }
}
