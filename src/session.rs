//! One connection to a telescope and the threads that serve it.
//!
//! Nothing here blocks the window: every request runs on its own thread and
//! answers through a channel.

use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui;
use seestar::{
    DeviceInfo, Discovered, Error, Event, Folder, Notice, Options, Outcome, OutcomeState,
    RemoteFile, Seestar, SigningKey, Status, Tilt,
};

use seestar::plan::Plan;
use seestar::stars::{measure_exposure, Measurement};

use crate::align::Gyro;
use crate::live::lock;
use crate::scripts::{self, AfterPlan, Placeholders, Running, Step, Verdict as Script};
use crate::sky::Site;
use crate::weather::{self, Weather};
use crate::web;

/// Of a picture to show, in pixels.
const LARGEST_SIDE: u32 = 8192;

/// Answers from background threads. `u64` is the session they belong to, so
/// that late answers from a previous connection can be ignored.
pub enum Msg {
    Found(Result<Vec<Discovered>, String>),
    Connected(u64, Box<Ready>),
    ConnectFailed(u64, seestar::Error),
    /// Latitude and longitude, if the telescope knows them.
    Location(u64, Option<(f64, f64)>),
    Status(u64, Box<Status>),
    /// The level, or nothing if it could not be read.
    Level(u64, Option<Tilt>),
    /// Session, stack, Unix time, and what was measured in a new exposure, if
    /// there was one.
    Measured(u64, u64, i64, Result<Option<Measurement>, String>),
    Weather(Site, Result<Weather, String>),
    Notice(u64, Notice),
    /// A command finished. `op` is set for the long, exclusive ones.
    Done {
        session: u64,
        op: Option<u64>,
        name: String,
        result: Result<String, String>,
    },
    Progress(u64, u64, String),
    ScriptStarted(Arc<Running>),
    /// Something a script has printed, with its name.
    Printed(String, String),
    /// A script has ended, or did not run. Not about a session: it goes on without one.
    ScriptDone(String, Result<String, String>),
    ScriptEnded(Arc<Running>),
    /// The telescope refused an exposure; `actual` is the one it still uses.
    ExposureRejected {
        session: u64,
        wanted: u32,
        actual: Option<u32>,
    },
    Folders(u64, Result<Vec<Folder>, String>),
    /// The folder from which images were deleted, and how many.
    Deleted(u64, String, Result<usize, String>),
    /// The path of a JPEG on the telescope, and the picture if there is one.
    Picture(u64, String, Option<Arc<egui::ColorImage>>),
    Files(u64, String, Result<Vec<RemoteFile>, String>),
    Download(u64, DownloadState),
}

/// What the window needs right after connecting.
pub struct Ready {
    /// The address that was used.
    pub host: String,
    pub scope: Seestar,
    pub status: Status,
    pub exposure_s: Option<u32>,
    /// Whether it saves every exposure instead of stacking, if it can.
    pub continuous: Option<bool>,
    pub heater: Option<bool>,
    pub debayer_pattern: String,
}

#[derive(Clone)]
pub struct DownloadState {
    pub done: usize,
    pub total: usize,
    pub skipped: usize,
    pub finished: Option<Result<PathBuf, String>>,
}

/// Sends messages to the window and wakes it up.
#[derive(Clone)]
pub struct Outbox {
    pub tx: Sender<Msg>,
    pub ctx: egui::Context,
}

impl Outbox {
    pub fn send(&self, msg: Msg) {
        let _ = self.tx.send(msg);
        self.ctx.request_repaint();
    }
}

/// Run scripts of this folder one after the other, and report their output and how it went.
/// One that fails does not keep the next from running, but one that the user stops does.
/// `telescope` is its address, and `device` what is known about it.
pub fn run_scripts(
    folder: PathBuf,
    steps: Vec<Step>,
    telescope: Option<IpAddr>,
    device: &DeviceInfo,
    out: &Outbox,
) {
    let out = out.clone();
    let name = device.name.as_ref().or(device.model.as_ref()).filter(|_| telescope.is_some());
    let name = name.map(|n| scripts::plain_name(n));
    thread::spawn(move || {
        let values = Placeholders { telescope, name, computer: web::own_address(telescope) };
        let begin = |step: &Step| {
            let running = Arc::new(Running::new(&step.script));
            out.send(Msg::ScriptStarted(running.clone()));
            running
        };
        let mut next = steps.first().map(begin);
        for (i, step) in steps.iter().enumerate() {
            let Some(running) = next.take() else { return };
            let name = &step.script;
            let print = |line| out.send(Msg::Printed(name.clone(), line));
            let result =
                scripts::run(&folder.join(name), &step.parameters, &values, &running, print);
            out.send(Msg::ScriptDone(name.clone(), result));
            let rest = &steps[i + 1..];
            if !running.stopped() {
                // Before this one is gone, so that the app does not exit in between.
                next = rest.first().map(begin);
            } else if !rest.is_empty() {
                let text = format!("did not run, as {name} was stopped");
                out.send(Msg::ScriptDone(scripts::names(rest), Err(text)));
            }
            out.send(Msg::ScriptEnded(running));
        }
    });
}

/// Run the scripts of the plan if that has completed.
fn apply_script(after: &AfterPlan, status: &Status, telescope: IpAddr, out: &Outbox) {
    let (script, text) = match after.check(status) {
        Script::Wait => return,
        Script::Run(folder, steps) => {
            return run_scripts(folder, steps, Some(telescope), &status.device, out)
        }
        Script::NotCompleted(script) => (script, "did not run, as the plan did not complete"),
        Script::Missed(script) => {
            (script, "did not run, as the plan ended while Scopsy was not connected")
        }
    };
    out.send(Msg::ScriptDone(script, Err(text.into())));
}

pub fn find(out: &Outbox) {
    let out = out.clone();
    thread::spawn(move || {
        let found = seestar::discover(Duration::from_secs(2)).map_err(|e| e.to_string());
        out.send(Msg::Found(found));
    });
}

pub fn load_weather(site: Site, out: &Outbox) {
    let out = out.clone();
    thread::spawn(move || out.send(Msg::Weather(site, weather::fetch(site))));
}

pub fn connect(id: u64, host: String, key: PathBuf, out: &Outbox) {
    let out = out.clone();
    thread::spawn(move || match open(&host, &key) {
        Ok(ready) => out.send(Msg::Connected(id, Box::new(ready))),
        Err(e) => out.send(Msg::ConnectFailed(id, e)),
    });
}

/// Connect to the telescope with this serial number, wherever it is on the
/// network now. `host` is where it was the last time.
pub fn connect_last(id: u64, serial: Option<String>, host: String, key: PathBuf, out: &Outbox) {
    let out = out.clone();
    thread::spawn(move || {
        let search = || seestar::discover(Duration::from_secs(2));
        match open_last(serial.as_deref(), &host, &key, search) {
            Ok(ready) => out.send(Msg::Connected(id, Box::new(ready))),
            Err(e) => out.send(Msg::ConnectFailed(id, e)),
        }
    });
}

fn open_last(
    serial: Option<&str>,
    host: &str,
    key: &Path,
    search: impl FnOnce() -> seestar::Result<Vec<Discovered>>,
) -> seestar::Result<Ready> {
    let Some(serial) = serial else { return open(host, key) };
    // Not every network lets the search through, so a failure is no answer.
    let found = search().unwrap_or_default();
    if let Some(d) = found.iter().find(|d| d.serial == serial) {
        return open(&d.ip.to_string(), key);
    }
    let ready = open(host, key)?;
    // Another telescope may have that address by now.
    if ready.status.device.serial.as_deref().is_some_and(|s| s != serial) {
        ready.scope.close();
        return Err(seestar::Error::NotFound(format!(
            "the last telescope did not answer, and another one is at {host}"
        )));
    }
    Ok(ready)
}

/// Older firmware works without a key, so a missing file is not an error here.
fn open(host: &str, key: &Path) -> seestar::Result<Ready> {
    let key = match key.is_file() {
        true => Some(SigningKey::from_file(key)?),
        false => None,
    };
    let scope = Seestar::connect_with(host, Options { key, ..Options::default() })?;
    let setting = scope.get_setting()?;
    let camera = scope.get_device_state(&["camera"])?;
    Ok(Ready {
        host: host.into(),
        status: scope.status()?,
        exposure_s: setting["exp_ms"]["stack_l"].as_u64().map(|ms| (ms / 1000) as u32),
        continuous: setting["stack"]["cont_capt"].as_bool(),
        heater: setting["heater_enable"].as_bool(),
        debayer_pattern: camera["camera"]["debayer_pattern"].as_str().unwrap_or("GR").into(),
        scope,
    })
}

/// Ends a continuous capture after a number of frames. Scopsy does it: the telescope
/// goes on until it is told to stop.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameLimit {
    pub frames: i64,
    /// The capture was seen running. Before that, a status may be from before it.
    seen: bool,
}

#[derive(Debug, PartialEq)]
enum Verdict {
    Wait,
    Reached,
    /// The capture has ended in another way, so the next one is not limited.
    Over,
}

impl FrameLimit {
    pub fn new(frames: i64) -> Self {
        FrameLimit { frames, seen: false }
    }

    fn check(&mut self, status: &Status) -> Verdict {
        match status.running_stage() {
            Some("Stack") => {
                self.seen = true;
                match status.saved_frames.is_some_and(|n| n >= self.frames) {
                    true => Verdict::Reached,
                    false => Verdict::Wait,
                }
            }
            None | Some("ContinuousExposure") if self.seen => Verdict::Over,
            _ => Verdict::Wait,
        }
    }
}

pub type SharedLimit = Arc<Mutex<Option<FrameLimit>>>;

/// Stop the capture if it has its frames. Returns what to tell the user.
fn apply_limit(
    scope: &Seestar,
    limit: &SharedLimit,
    status: &Status,
) -> Option<Result<String, String>> {
    let frames = {
        let mut limit = lock(limit);
        let l = limit.as_mut()?;
        match l.check(status) {
            Verdict::Wait => return None,
            Verdict::Over => {
                *limit = None;
                return None;
            }
            Verdict::Reached => l.frames,
        }
    };
    // If this fails, the next status tries again.
    Some(match scope.iscope_stop_view(Some("Stack")) {
        Ok(_) => {
            *lock(limit) = None;
            Ok(format!("finished, all {frames} frames are saved"))
        }
        Err(e) => Err(format!("could not stop after {frames} frames: {e}")),
    })
}

/// After going to a target, make sure that the capture runs. The telescope may start
/// it by itself (its setting `stack_after_goto`), a few seconds after it has arrived.
pub fn capture_on_arrival(scope: &Seestar, stopped: &AtomicBool) -> seestar::Result<()> {
    let by_itself = scope.get_setting()?["stack_after_goto"] != false;
    let patience = Duration::from_secs(if by_itself { 15 } else { 0 });
    let arrived = Instant::now();
    loop {
        let status = scope.status()?;
        if stopped.load(Ordering::Acquire) {
            return Err(seestar::Error::Protocol("stopped".into()));
        }
        match status.running_stage() {
            Some("Stack") => return Ok(()),
            Some("ContinuousExposure") if arrived.elapsed() >= patience => {
                return scope.iscope_start_stack(true).map(drop);
            }
            _ if arrived.elapsed() > patience + Duration::from_secs(10) => {
                let text = "it arrived, but the camera is off, so there is no capture";
                return Err(seestar::Error::Protocol(text.into()));
            }
            _ => thread::sleep(Duration::from_secs(1)),
        }
    }
}

/// Listen to the results of the gyro, until the alignment has to be measured again or it
/// is `stopped`. Returns how it ended if the telescope, or another app, has ended it.
fn follow_gyro(
    events: &Receiver<Notice>,
    stopped: &AtomicBool,
    gyro: &mut Gyro,
    on_event: &mut dyn FnMut(&Event),
) -> seestar::Result<Option<Outcome>> {
    while !stopped.load(Ordering::Acquire) && !gyro.due(Instant::now()) {
        let event = match events.recv_timeout(Duration::from_millis(200)) {
            Ok(Notice::Event(event)) => event,
            // The telescope ends it then.
            Ok(Notice::Disconnected(reason)) => {
                return Err(Error::Protocol(format!("connection lost: {reason}")));
            }
            Ok(Notice::Connected) | Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => return Err(Error::Closed),
        };
        on_event(&event);
        gyro.event(&event, Instant::now());
        match (event.name.as_str(), event.state()) {
            ("EqModePA", Some("cancel")) if !stopped.load(Ordering::Acquire) => {
                let (state, detail) = (OutcomeState::Cancelled, event.data);
                return Ok(Some(Outcome { state, detail }));
            }
            // Without its gyro it can still measure.
            ("EqModePA", Some("fail")) => {
                thread::sleep(Duration::from_secs(1));
                break;
            }
            _ => {}
        }
    }
    Ok(None)
}

/// The end of an alignment that was stopped. The telescope reports it up to some seconds
/// later, and a new alignment would take that for its own end.
#[derive(Default)]
pub struct AlignStop(AtomicBool);

impl AlignStop {
    /// Without a report it has ended, too.
    const PATIENCE: Duration = Duration::from_secs(6);

    /// Run `stop`, which sends the commands, and notice the end in the background.
    pub fn send(
        self: Arc<Self>,
        scope: &Seestar,
        stop: impl FnOnce() -> seestar::Result<String>,
    ) -> seestar::Result<String> {
        let events = scope.subscribe();
        let result = stop();
        thread::spawn(move || {
            let until = Instant::now() + Self::PATIENCE;
            while let Ok(notice) =
                events.recv_timeout(until.saturating_duration_since(Instant::now()))
            {
                match notice {
                    Notice::Event(e) if e.name == "EqModePA" && e.state() == Some("cancel") => {
                        break
                    }
                    Notice::Disconnected(_) => break,
                    _ => {}
                }
            }
            self.0.store(true, Ordering::Release);
        });
        result
    }

    /// Before the next alignment, unless that is `stopped` as well.
    pub fn wait(&self, stopped: &AtomicBool) {
        // Longer than the commands and the report can take.
        let until = Instant::now() + Duration::from_secs(30);
        while !self.0.load(Ordering::Acquire)
            && !stopped.load(Ordering::Acquire)
            && Instant::now() < until
        {
            thread::sleep(Duration::from_millis(50));
        }
    }
}

/// Keep the polar alignment error up to date, without moving the arm, until it is
/// `stopped`. With `restart` from the beginning, which moves the arm. Starting a
/// measurement ends the results of the gyro, which come much faster, so that is only
/// done when [`Gyro`] says so.
pub fn keep_aligning(
    scope: &Seestar,
    stopped: &AtomicBool,
    restart: bool,
    on_event: &mut dyn FnMut(&Event),
) -> seestar::Result<Outcome> {
    // While the tripod is being moved a measurement can fail.
    const PATIENCE: Duration = Duration::from_secs(120);
    let ended = || Error::Protocol("stopped".into());
    let mut from_start = restart;
    let mut good = Instant::now();
    let mut gyro = Gyro::new(good);
    loop {
        let result = scope.run_until("EqModePA", Duration::from_secs(300), &mut *on_event, |s| {
            if stopped.load(Ordering::Acquire) {
                return Err(ended());
            }
            let answer = s.start_polar_align(from_start, Some(3))?;
            // The stop may have been sent just before this start.
            if stopped.load(Ordering::Acquire) {
                drop(s.stop_polar_align());
                return Err(ended());
            }
            Ok(answer)
        });
        let again = match &result {
            Ok(o) if o.state == OutcomeState::Complete => {
                good = Instant::now();
                true
            }
            Ok(o) => o.state == OutcomeState::Failed && !from_start,
            Err(Error::Command { .. }) => !from_start,
            // Never again after a lost connection.
            Err(_) => false,
        };
        if stopped.load(Ordering::Acquire) || !again || good.elapsed() > PATIENCE {
            return result;
        }
        from_start = false;
        match &result {
            Ok(o) if o.state == OutcomeState::Complete => {
                let events = scope.subscribe();
                gyro.measured(&o.detail, Instant::now());
                if let Some(end) = follow_gyro(&events, stopped, &mut gyro, on_event)? {
                    return Ok(end);
                }
                if stopped.load(Ordering::Acquire) {
                    return result;
                }
                good = Instant::now();
            }
            _ => thread::sleep(Duration::from_secs(1)),
        }
    }
}

pub struct Session {
    pub id: u64,
    pub scope: Seestar,
    out: Outbox,
    cancel_download: Arc<AtomicBool>,
    /// Of the continuous capture that is running, if it has one.
    pub limit: SharedLimit,
    after_plan: Arc<AfterPlan>,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.cancel_download();
        self.scope.close();
    }
}

impl Session {
    pub fn new(id: u64, scope: Seestar, out: Outbox, after_plan: Arc<AfterPlan>) -> Self {
        after_plan.connected();
        let (notices, o) = (scope.subscribe(), out.clone());
        thread::spawn(move || {
            for notice in notices {
                o.send(Msg::Notice(id, notice));
            }
        });
        let limit = SharedLimit::default();
        let (s, o, l) = (scope.clone(), out.clone(), limit.clone());
        let after = after_plan.clone();
        // The limit and the scripts are applied here because the window may not draw while minimized.
        thread::spawn(move || loop {
            match s.status() {
                Ok(status) => {
                    if let Some(result) = apply_limit(&s, &l, &status) {
                        let name = "Continuous capture".into();
                        o.send(Msg::Done { session: id, op: None, name, result });
                    }
                    apply_script(&after, &status, s.ip(), &o);
                    o.send(Msg::Status(id, Box::new(status)))
                }
                Err(seestar::Error::Closed) => return,
                Err(_) => {} // reported through the connection notices
            }
            thread::sleep(Duration::from_secs(3));
        });
        Session { id, scope, out, cancel_download: Default::default(), limit, after_plan }
    }

    /// Run a command in the background and report how it went.
    pub fn run<F>(&self, op: Option<u64>, name: &str, job: F)
    where
        F: FnOnce(&Seestar, &dyn Fn(String)) -> seestar::Result<String> + Send + 'static,
    {
        let (scope, out, session, name) =
            (self.scope.clone(), self.out.clone(), self.id, name.to_owned());
        thread::spawn(move || {
            let progress = |text: String| {
                if let Some(op) = op {
                    out.send(Msg::Progress(session, op, text));
                }
            };
            let result = job(&scope, &progress).map_err(|e| e.to_string());
            out.send(Msg::Done { session, op, name, result });
        });
    }

    /// Read the level, which the status has only every few seconds.
    pub fn read_level(&self) {
        let (scope, out, id) = (self.scope.clone(), self.out.clone(), self.id);
        thread::spawn(move || out.send(Msg::Level(id, scope.tilt().ok().flatten())));
    }

    /// Set the exposure. If that fails, also report the one still in use.
    pub fn set_exposure(&self, wanted: u32) {
        let (out, session) = (self.out.clone(), self.id);
        self.run(None, &format!("Exposure {wanted} s"), move |scope, _| {
            let result = scope.set_exposure(wanted);
            if result.is_err() {
                let ms = scope.exposure_ms().ok().flatten();
                let actual = ms.map(|ms| (ms / 1000) as u32);
                out.send(Msg::ExposureRejected { session, wanted, actual });
            }
            result.map(|_| "changed".into())
        });
    }

    /// Start a plan with one `exposure` for all its targets, or with the one
    /// that is set. With `save_frames` every exposure is saved, not only the stacks.
    pub fn start_plan(&self, plan: Plan, exposure: Option<u32>, save_frames: bool) {
        let (out, session) = (self.out.clone(), self.id);
        let after = self.after_plan.clone();
        self.run(None, "Plan", move |scope, _| {
            // The plan's times are read against the telescope's own clock.
            scope.pi_set_time_now()?;
            // It ignores the exposures in the plan. Rather no plan than one
            // that wastes the night with a wrong exposure.
            if let Some(wanted) = exposure {
                if let Err(e) = scope.set_exposure(wanted) {
                    let ms = scope.exposure_ms().ok().flatten();
                    let actual = ms.map(|ms| (ms / 1000) as u32);
                    out.send(Msg::ExposureRejected { session, wanted, actual });
                    return Err(e);
                }
            }
            if let (Some(refocus), Some(park)) = (plan.refocus, plan.park_at_end) {
                scope.set_plan_options(refocus, park)?;
            }
            // Not worth losing the night for, but the user has to know.
            let refused = match scope.set_save_frames(save_frames) {
                Ok(()) => false,
                Err(seestar::Error::Command { .. } | seestar::Error::Protocol(_)) => true,
                Err(e) => return Err(e),
            };
            let result = scope.set_view_plan(&plan);
            let kept = after.answered(result.is_ok());
            result?;
            let mut sent = String::from("sent, the telescope starts it now");
            if let Err(problem) = kept {
                sent += &format!(". {problem}");
            }
            if refused {
                let wanted = if save_frames { "on" } else { "off" };
                sent += &format!(". It did not let Scopsy switch {wanted} saving each frame");
            }
            Ok(match scope.continuous_capture() {
                Ok(Some(true)) => {
                    format!("{sent}. Continuous capture is on, so it may not stack anything")
                }
                _ => sent,
            })
        });
    }

    /// Measure the newest exposure of a stack that began `age` ago.
    pub fn measure(&self, stack: u64, age: Duration) {
        let (scope, out, id) = (self.scope.clone(), self.out.clone(), self.id);
        thread::spawn(move || {
            let at = chrono::Utc::now().timestamp();
            // Never one of an earlier stack.
            let result = scope.newest_exposure(age.min(Duration::from_secs(300)));
            let measured = result.map(|image| image.and_then(|i| measure_exposure(&i)));
            out.send(Msg::Measured(id, stack, at, measured.map_err(|e| e.to_string())));
        });
    }

    pub fn load_location(&self) {
        let (scope, out, id) = (self.scope.clone(), self.out.clone(), self.id);
        thread::spawn(move || {
            out.send(Msg::Location(id, scope.location().ok().flatten()));
        });
    }

    pub fn load_folders(&self) {
        let (scope, out, id) = (self.scope.clone(), self.out.clone(), self.id);
        thread::spawn(move || {
            out.send(Msg::Folders(id, scope.folders().map_err(|e| e.to_string())))
        });
    }

    pub fn load_files(&self, folder: String) {
        let (scope, out, id) = (self.scope.clone(), self.out.clone(), self.id);
        thread::spawn(move || {
            let files = scope.list_files(&folder).map_err(|e| e.to_string());
            out.send(Msg::Files(id, folder, files));
        });
    }

    /// Permanent.
    pub fn delete_files(&self, folder: String, names: Vec<String>) {
        let (scope, out, id) = (self.scope.clone(), self.out.clone(), self.id);
        thread::spawn(move || {
            let result = scope.delete_files(&folder, &names).map(|()| names.len());
            out.send(Msg::Deleted(id, folder, result.map_err(|e| e.to_string())));
        });
    }

    pub fn load_picture(&self, path: String) {
        let (scope, out, id) = (self.scope.clone(), self.out.clone(), self.id);
        thread::spawn(move || {
            let file = scope.picture(&path).ok();
            let picture = file.and_then(|f| image::load_from_memory(&f).ok()).map(|i| {
                // A mosaic could be too much for the graphics card.
                let i = match i.width().max(i.height()) > LARGEST_SIDE {
                    true => i.thumbnail(LARGEST_SIDE, LARGEST_SIDE),
                    false => i,
                };
                let size = [i.width() as usize, i.height() as usize];
                Arc::new(egui::ColorImage::from_rgb(size, &i.to_rgb8()))
            });
            out.send(Msg::Picture(id, path, picture));
        });
    }

    pub fn cancel_download(&self) {
        self.cancel_download.store(true, Ordering::Release);
    }

    /// Fetch files into a folder of the same name inside `dest`, skipping the
    /// ones that are already there.
    pub fn download(&mut self, folder: String, names: Vec<String>, dest: &Path) {
        self.cancel_download = Default::default();
        let (scope, out, id, cancel) =
            (self.scope.clone(), self.out.clone(), self.id, self.cancel_download.clone());
        let dir = dest.join(local_name(&folder));
        thread::spawn(move || {
            let mut state =
                DownloadState { done: 0, total: names.len(), skipped: 0, finished: None };
            out.send(Msg::Download(id, state.clone()));
            for name in names {
                if cancel.load(Ordering::Acquire) {
                    state.finished = Some(Err("download cancelled".into()));
                    break;
                }
                // Partial downloads carry a .part suffix, so an existing file
                // is a complete one.
                if dir.join(&name).is_file() {
                    state.skipped += 1;
                } else if let Err(e) = scope.download_file(&folder, &name, &dir) {
                    state.finished = Some(Err(format!("{name}: {e}")));
                    break;
                }
                state.done += 1;
                out.send(Msg::Download(id, state.clone()));
            }
            state.finished.get_or_insert(Ok(dir));
            out.send(Msg::Download(id, state));
        });
    }
}

/// A folder name that Windows accepts and that cannot leave `dest`.
fn local_name(folder: &str) -> String {
    let name: String = folder
        .chars()
        .map(|c| if c.is_control() || r#"/\:*?"<>|"#.contains(c) { '_' } else { c })
        .collect();
    let name = name.trim_matches([' ', '.']);
    if name.is_empty() {
        "seestar".into()
    } else {
        name.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(windows)]
    fn scripts_run_one_after_the_other_until_one_is_stopped() {
        let t = crate::store::tests::Temp::new("session-scripts");
        for (name, text) in [
            ("fail.bat", "@exit /b 3"),
            ("say.bat", "@echo %1"),
            ("long.bat", "@ping -n 60 127.0.0.1 >nul"),
        ] {
            crate::store::write_file(&t.0.join(name), text).unwrap();
        }
        let step = |script: &str, parameters: &str| Step {
            script: script.into(),
            parameters: parameters.into(),
        };
        let steps = vec![
            step("fail.bat", ""),
            step("say.bat", "%SCOPEIP%-%SCOPENAME%"),
            step("long.bat", ""),
            step("say.bat", "never"),
        ];
        let (tx, rx) = std::sync::mpsc::channel();
        let out = Outbox { tx, ctx: egui::Context::default() };
        let device = DeviceInfo { name: Some("S50_1".into()), ..Default::default() };
        run_scripts(t.0.clone(), steps, Some(IpAddr::from([10, 0, 0, 5])), &device, &out);
        drop(out);
        let (mut said, mut running) = (Vec::new(), 0);
        for msg in rx {
            match msg {
                Msg::ScriptStarted(r) => {
                    running += 1;
                    if r.name == "long.bat" {
                        r.stop_for_tests();
                    }
                }
                Msg::ScriptEnded(_) => {
                    running -= 1;
                    assert!(running > 0 || said.len() == 5, "the app could exit in between");
                }
                Msg::Printed(name, text) => said.push(format!("{name}: {text}")),
                Msg::ScriptDone(name, r) => {
                    said.push(format!("{name}: {}", r.unwrap_or_else(|e| e)));
                }
                _ => unreachable!(),
            }
        }
        assert_eq!(
            said,
            [
                "fail.bat: ended with the exit code 3",
                "say.bat: 10.0.0.5-S50_1",
                "say.bat: finished",
                "long.bat: stopped",
                "say.bat: did not run, as long.bat was stopped"
            ]
        );
        assert_eq!(running, 0);
    }

    #[test]
    fn a_limit_ends_only_its_own_capture() {
        let status = |stage: &str, state: &str, frames| Status {
            stage: Some(stage.into()),
            state: Some(state.into()),
            saved_frames: frames,
            ..Default::default()
        };
        let mut limit = FrameLimit::new(10);
        // Those from before it started, one with the count of the capture before.
        assert_eq!(limit.check(&status("ContinuousExposure", "working", None)), Verdict::Wait);
        assert_eq!(limit.check(&status("Stack", "cancel", Some(50))), Verdict::Wait);
        assert_eq!(limit.check(&status("Stack", "working", None)), Verdict::Wait);
        assert_eq!(limit.check(&status("Stack", "working", Some(9))), Verdict::Wait);
        assert_eq!(limit.check(&status("AutoFocus", "working", None)), Verdict::Wait);
        let mut stopped = limit;
        assert_eq!(stopped.check(&status("Stack", "cancel", Some(9))), Verdict::Over);
        assert_eq!(limit.check(&status("Stack", "working", Some(11))), Verdict::Reached);
        // Tried again if it could not be stopped.
        assert_eq!(limit.check(&status("Stack", "working", Some(12))), Verdict::Reached);
    }

    #[test]
    fn local_names_stay_inside() {
        assert_eq!(local_name("IC 434_sub"), "IC 434_sub");
        assert_eq!(local_name("../x"), "_x");
        assert_eq!(local_name(".."), "seestar");
        assert_eq!(local_name("a:b?"), "a_b_");
    }

    /// Run `cargo run -p seestar --example simulator -- --fast` first.
    #[test]
    #[ignore = "needs the simulator"]
    fn finds_the_last_telescope_by_its_serial_number() {
        let address = "127.0.0.1";
        let at = |serial: &str, ip: &str| Discovered {
            serial: serial.into(),
            ip: ip.parse().unwrap(),
            model: String::new(),
            ssid: None,
            clients: None,
        };
        let open = |serial, host, found| open_last(serial, host, Path::new(""), || found);
        // It has moved: nobody is at the old address.
        let found = vec![at("other", "127.0.0.250"), at("simulator", address)];
        let ready = open(Some("simulator"), "127.0.0.251", Ok(found)).unwrap();
        assert_eq!(ready.host, address);
        ready.scope.close();
        // The search fails, or the serial number is not known.
        let failed = Err(seestar::Error::Closed);
        open(Some("simulator"), address, failed).unwrap().scope.close();
        open(None, address, Ok(vec![])).unwrap().scope.close();
        let other = open(Some("other"), address, Ok(vec![]));
        assert!(matches!(other, Err(seestar::Error::NotFound(_))), "not that one");
    }

    #[test]
    #[ignore = "needs the simulator, started with --fast"]
    fn a_plan_runs_to_its_end_and_parks() {
        use seestar::plan::{schedule, Slot};
        let scope = Seestar::connect_with("127.0.0.1", Options::default()).unwrap();
        let slot = |name, start| Slot { name, ra: 1.0, dec: 50.0, start, lp_filter: false };
        let slots = [slot("first", "22:00"), slot("second", "22:08")];
        let mut plan = schedule("test", &slots, "22:16").unwrap();
        plan.park_at_end = Some(true);
        scope.set_view_plan(&plan).unwrap();
        let mut seen = Vec::new();
        for _ in 0..100 {
            let status = scope.status().unwrap();
            if let Some(name) = status.target_name.filter(|n| !seen.contains(n)) {
                seen.push(name);
            }
            if status.plan_state.as_deref() == Some("complete") {
                break;
            }
            assert_eq!(status.plan_state.as_deref(), Some("working"));
            thread::sleep(Duration::from_millis(400));
        }
        assert_eq!(seen, ["first", "second"]);
        thread::sleep(Duration::from_secs(4));
        let status = scope.status().unwrap();
        assert_eq!((status.plan_state.as_deref(), status.parked), (Some("complete"), Some(true)));
    }

    /// Run `cargo run -p seestar --example simulator` first.
    #[test]
    #[ignore = "needs the simulator"]
    fn download_skips_existing_files_and_can_be_cancelled() {
        let (tx, rx) = std::sync::mpsc::channel();
        let out = Outbox { tx, ctx: egui::Context::default() };
        let scope = Seestar::connect_with("127.0.0.1", Options::default()).unwrap();
        let mut s = Session::new(1, scope, out, Default::default());
        let dest = std::env::temp_dir().join(format!("scopsy-{}", std::process::id()));
        let names = |n: usize| (0..n).map(|i| format!("{i}.fit")).collect::<Vec<_>>();
        let finish = || loop {
            if let Msg::Download(_, d) = rx.recv_timeout(Duration::from_secs(20)).unwrap() {
                if d.finished.is_some() {
                    return d;
                }
            }
        };
        s.download("M 42_sub".into(), names(2), &dest);
        let d = finish();
        assert_eq!((d.done, d.skipped), (2, 0));
        assert_eq!(dest.join("M 42_sub/1.fit").metadata().unwrap().len(), 2_097_152);
        s.download("M 42_sub".into(), names(3), &dest);
        assert_eq!(finish().skipped, 2);
        s.download("M 42_sub".into(), names(50), &dest);
        thread::sleep(Duration::from_millis(500));
        s.cancel_download();
        assert!(finish().finished.unwrap().is_err());
        std::fs::remove_dir_all(dest).unwrap();
    }
}
