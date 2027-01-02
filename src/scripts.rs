//! The user's scripts: the dialog to write them, running one, and which ones run when
//! the plan completes. They are files in `scripts` in the app's folder.

use std::io::{self, BufRead, BufReader, Read};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use std::{fs, thread};

use eframe::egui::{self, vec2, RichText};
use seestar::Status;
use serde_json::{json, Value};

use crate::live::lock;
use crate::store;
use crate::style::{self, primary, AMBER, DIM};
use crate::tip::Tip;

/// The kinds of a new script, with the ends of their file names.
const KINDS: [(&str, &str); 3] = [("PowerShell", "ps1"), ("Batch", "bat"), ("Python", "py")];
/// A program that a script has started and left running can hold on to its output.
const LINGER: Duration = Duration::from_secs(2);
/// The telescope reports the end of a plan before it has parked. The script may turn off
/// the power, so it waits for the arm, but not forever.
const PARKING: Duration = Duration::from_secs(5 * 60);
/// How old the list may get, as files can also be changed outside of the app.
const FRESH: Duration = Duration::from_secs(2);

// ── files ───────────────────────────────────────────────────────────────

fn kind(name: &str) -> Option<String> {
    let kind = Path::new(name).extension()?.to_str()?.to_lowercase();
    ["ps1", "bat", "cmd", "py"].contains(&kind.as_str()).then_some(kind)
}

fn read_list(folder: &Path) -> Vec<String> {
    let files = fs::read_dir(folder).into_iter().flatten().flatten();
    let files = files.filter(|f| f.path().is_file());
    let names = files.filter_map(|f| f.file_name().into_string().ok());
    let mut names: Vec<_> = names.filter(|n| kind(n).is_some()).collect();
    names.sort_by_key(|n| n.to_lowercase());
    names
}

fn read(path: &Path) -> Result<String, String> {
    let bytes = fs::read(path).map_err(|e| format!("Could not read it: {e}"))?;
    let text = String::from_utf8(bytes).map_err(|_| "It is not UTF-8 text, so edit it elsewhere");
    Ok(text?.trim_start_matches('\u{feff}').replace("\r\n", "\n"))
}

/// With the line ends of Windows, which batch files need.
fn write(path: &Path, text: &str) -> io::Result<()> {
    let text = text.replace("\r\n", "\n").replace('\n', "\r\n");
    // Without this mark, Windows PowerShell does not take it for UTF-8.
    let powershell = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("ps1"));
    let mark = if powershell { "\u{feff}" } else { "" };
    store::write_file(path, &format!("{mark}{text}"))
}

// ── what to run ─────────────────────────────────────────────────────────

/// A script to run, with its parameters as the user has typed them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Step {
    pub script: String,
    pub parameters: String,
}

/// Of a plan. Before there could be several, it had the name of one.
pub fn load_steps(plan: &Value) -> Vec<Step> {
    let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
    match (&plan["scripts"], &plan["script"]) {
        (Value::Array(steps), _) => steps
            .iter()
            .filter(|s| s["script"].is_string())
            .map(|s| Step { script: text(&s["script"]), parameters: text(&s["parameters"]) })
            .collect(),
        (_, Value::String(name)) => vec![Step { script: name.clone(), ..Default::default() }],
        _ => Vec::new(),
    }
}

pub fn save_steps(steps: &[Step]) -> Value {
    steps.iter().map(|s| json!({"script": s.script, "parameters": s.parameters})).collect()
}

pub fn names(steps: &[Step]) -> String {
    match steps {
        [] => "No script".into(),
        _ => steps.iter().map(|s| s.script.as_str()).collect::<Vec<_>>().join(", "),
    }
}

/// What the placeholders stand for, as far as it is known.
#[derive(Default)]
pub struct Placeholders {
    pub telescope: Option<IpAddr>,
    /// The name of the telescope, from `plain_name`.
    pub name: Option<String>,
    pub computer: Option<IpAddr>,
}

impl Placeholders {
    fn named(&self) -> [(&'static str, Option<String>, &'static str); 3] {
        let text = |ip: Option<IpAddr>| ip.map(|ip| ip.to_string());
        [
            ("SCOPEIP", text(self.telescope), "address of the telescope"),
            ("SCOPENAME", self.name.clone(), "name of the telescope"),
            ("PCIP", text(self.computer), "address of this computer"),
        ]
    }

    /// Put them in place of `%SCOPEIP%` and the others, in capitals or not.
    fn fill(&self, text: &str) -> Result<String, String> {
        let mut text = text.to_owned();
        for (name, value, of) in self.named() {
            let holder = format!("%{name}%");
            while let Some(at) = text.to_ascii_uppercase().find(&holder) {
                let Some(value) = &value else {
                    return Err(format!("{holder} is not known, as Scopsy does not have the {of}"));
                };
                text.replace_range(at..at + holder.len(), value);
            }
        }
        Ok(text)
    }
}

/// The name of a telescope without the characters that mean something to PowerShell or in a
/// batch file, as it becomes part of a command there.
pub fn plain_name(name: &str) -> String {
    let plain = |c: char| c.is_alphanumeric() || " -_.".contains(c);
    name.chars().map(|c| if plain(c) { c } else { '_' }).collect()
}

/// Divide parameters at the spaces that are not within double quotes.
fn split(text: &str) -> Vec<String> {
    let (mut words, mut word, mut quoted) = (Vec::new(), None::<String>, false);
    for c in text.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                word.get_or_insert_default();
            }
            c if c.is_whitespace() && !quoted => words.extend(word.take()),
            c => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    words
}

// ── running ─────────────────────────────────────────────────────────────

/// A script that is running.
#[derive(Default)]
pub struct Running {
    pub name: String,
    /// The user wants it to end.
    stop: AtomicBool,
}

impl Running {
    pub fn new(name: &str) -> Self {
        Running { name: name.into(), ..Default::default() }
    }

    #[cfg(test)]
    pub fn stop_for_tests(&self) {
        self.stop.store(true, Ordering::Release);
    }

    pub fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }
}

/// The names of the scripts that are running, each with a button to stop it. They go from
/// right to left.
pub fn stop_buttons(ui: &mut egui::Ui, running: &[Arc<Running>]) {
    for r in running {
        ui.push_id(Arc::as_ptr(r), |ui| {
            let stopping = r.stop.load(Ordering::Acquire);
            let text = if stopping { "Stopping..." } else { "Stop script" };
            let button = ui.add_enabled(!stopping, egui::Button::new(text).small());
            let tip = "Ends the script and the programs it has started. The telescope goes on";
            if button.tip(tip).clicked() {
                r.stop.store(true, Ordering::Release);
            }
        });
        ui.label(RichText::new(format!("{} is running", r.name)).color(style::GREEN));
        ui.add_space(12.0);
    }
}

fn hide_window(c: &mut Command) {
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std::os::windows::process::CommandExt::creation_flags(c, CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = c;
}

/// End a script together with the programs it has started.
fn end(child: &mut std::process::Child) {
    let mut c = Command::new("taskkill.exe");
    c.args(["/T", "/F", "/PID", &child.id().to_string()]);
    hide_window(&mut c);
    let _ = c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
    let _ = child.kill(); // in case that did not work
}

fn commands(path: &Path, parameters: &str) -> Vec<Command> {
    let text = path.to_string_lossy();
    match kind(&text).as_deref() {
        Some("ps1") => {
            // Not with -File, or only the letters of one language come through. So the
            // parameters are as on the command line of PowerShell.
            let run = format!(
                "[Console]::OutputEncoding = New-Object Text.UTF8Encoding $false; & '{}' {}\n\
                 if (-not $?) {{ if ($LASTEXITCODE) {{ exit $LASTEXITCODE }}; exit 1 }}",
                text.replace('\'', "''"),
                parameters.trim()
            );
            let mut c = Command::new("powershell.exe");
            c.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command"]);
            c.arg(run);
            vec![c]
        }
        Some("py") => {
            // The launcher of Python, or else Python itself.
            let python = |name| {
                let mut c = Command::new(name);
                c.arg(path).args(split(parameters));
                c.env("PYTHONIOENCODING", "utf-8").env("PYTHONUNBUFFERED", "1");
                c
            };
            vec![python("py.exe"), python("python.exe")]
        }
        _ => {
            let mut c = Command::new(path);
            c.args(split(parameters));
            vec![c]
        }
    }
}

/// The folders where Windows looks for programs, with that of `scopsy-cmd.exe` first.
fn search_path() -> Option<std::ffi::OsString> {
    let own = std::env::current_exe().ok()?.parent()?.to_owned();
    let others = std::env::var_os("PATH").unwrap_or_default();
    std::env::join_paths(std::iter::once(own).chain(std::env::split_paths(&others))).ok()
}

fn start(path: &Path, parameters: &str, values: &Placeholders) -> io::Result<std::process::Child> {
    if !path.is_file() {
        return Err(io::Error::new(io::ErrorKind::NotFound, "the file is not there"));
    }
    let mut result = Err(io::ErrorKind::NotFound.into());
    for mut c in commands(path, parameters) {
        hide_window(&mut c);
        if let Some(folders) = search_path() {
            c.env("PATH", folders);
        }
        // Scripts can use these too. In a batch file they look like the placeholders.
        for (name, value, _) in values.named() {
            match value {
                Some(value) => c.env(name, value),
                None => c.env_remove(name),
            };
        }
        if let Some(folder) = path.parent() {
            c.current_dir(folder);
        }
        result = c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn();
        if !matches!(&result, Err(e) if e.kind() == io::ErrorKind::NotFound) {
            break;
        }
    }
    result
}

fn forward(output: impl Read + Send + 'static, lines: Sender<String>) {
    thread::spawn(move || {
        let mut output = BufReader::new(output);
        let mut line = Vec::new();
        while output.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
            let text = String::from_utf8_lossy(&line);
            let text = text.trim_end();
            if !text.is_empty() && lines.send(text.to_owned()).is_err() {
                return;
            }
            line.clear();
        }
    });
}

/// Run a script until it ends or is stopped, and hand on each line that it prints. Returns what to
/// tell the user.
pub fn run(
    path: &Path,
    parameters: &str,
    values: &Placeholders,
    running: &Running,
    mut line: impl FnMut(String),
) -> Result<String, String> {
    let start = |parameters: String| {
        start(path, &parameters, values).map_err(|e| format!("could not start: {e}"))
    };
    let mut child = values.fill(parameters).and_then(start)?;
    let (tx, rx) = mpsc::channel();
    if let Some(out) = child.stdout.take() {
        forward(out, tx.clone());
    }
    if let Some(out) = child.stderr.take() {
        forward(out, tx);
    }
    let mut ended: Option<Instant> = None;
    let mut stopped = false;
    loop {
        // Not if it has just ended by itself.
        if ended.is_none() && !stopped && running.stop.load(Ordering::Acquire) {
            stopped = !matches!(child.try_wait(), Ok(Some(_)));
            if stopped {
                end(&mut child);
            }
        }
        let quiet = match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(text) => {
                line(text);
                false
            }
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => true,
        };
        if ended.is_none() && matches!(child.try_wait(), Ok(Some(_))) {
            ended = Some(Instant::now());
        }
        // Not while there is more, as the last lines matter most.
        let stop = running.stop.load(Ordering::Acquire);
        if ended.is_some_and(|t| t.elapsed() > LINGER && (quiet || stop)) {
            break;
        }
    }
    let status = child.wait().map_err(|e| format!("lost track of it: {e}"))?;
    match status.code() {
        _ if stopped => Ok("stopped".into()),
        Some(0) => Ok("finished".into()),
        Some(code) => Err(format!("ended with the exit code {code}")),
        None => Err("was ended".into()),
    }
}

// ── after a plan ────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq)]
struct Waiting {
    /// The name of the plan.
    plan: String,
    /// Also without any, as the user can still choose them while the plan runs.
    steps: Vec<Step>,
    /// The plan ends with parking, so that is waited for.
    parks: bool,
    /// The telescope has accepted the plan. Until then it may still report an earlier one.
    sent: bool,
    /// The plan was seen running on this connection.
    seen: bool,
    /// The plan was sent on an earlier connection, or before the app was started again.
    earlier: bool,
    completed: Option<Instant>,
}

#[derive(Debug, PartialEq)]
pub enum Verdict {
    Wait,
    /// Run these, which are in this folder, one after the other.
    Run(PathBuf, Vec<Step>),
    /// The plan was stopped or has failed.
    NotCompleted(String),
    /// The plan ended while the app was not connected. Too late now: nobody expects it
    /// to run when they connect the next evening.
    Missed(String),
}

/// The scripts that run when the plan completes. They are also in a file, as the app may be
/// started again during a plan.
#[derive(Default)]
pub struct AfterPlan {
    home: Option<PathBuf>,
    waiting: Mutex<Option<Waiting>>,
}

impl AfterPlan {
    fn file(home: &Path) -> PathBuf {
        home.join("script after plan.json")
    }

    pub fn load(home: Option<&Path>) -> Self {
        let saved = home.and_then(|h| fs::read_to_string(Self::file(h)).ok());
        let saved: Option<Value> = saved.and_then(|t| serde_json::from_str(&t).ok());
        let waiting = saved.map(|v| Waiting {
            plan: v["plan"].as_str().unwrap_or_default().to_owned(),
            steps: load_steps(&v),
            parks: v["parks"].as_bool().unwrap_or(false),
            sent: true,
            seen: false,
            earlier: true,
            completed: None,
        });
        AfterPlan { home: home.map(Path::to_owned), waiting: Mutex::new(waiting) }
    }

    /// For the plan that is being sent, in place of any earlier one.
    pub fn set(&self, plan: &str, steps: Vec<Step>, parks: bool) {
        let waiting = Waiting {
            plan: plan.into(),
            steps,
            parks,
            sent: false,
            seen: false,
            earlier: false,
            completed: None,
        };
        // Only kept once the telescope has accepted the plan.
        self.forget_file();
        *lock(&self.waiting) = Some(waiting);
    }

    /// Other scripts, or none, for the plan that was sent. Returns whether it is this
    /// `plan`. If it is not known which one is running, such as one that was started in
    /// the Seestar app, it is this one if it `fits`.
    pub fn change(&self, plan: &str, steps: Vec<Step>, fits: bool) -> Result<bool, String> {
        let mut waiting = lock(&self.waiting);
        match waiting.as_mut() {
            Some(w) if w.plan == plan => w.steps = steps,
            // From a version that did not keep the name.
            Some(w) if w.plan.is_empty() && fits => (w.plan, w.steps) = (plan.into(), steps),
            None if fits => {
                *waiting = Some(Waiting {
                    plan: plan.into(),
                    steps,
                    // The Seestar app may have asked for it.
                    parks: true,
                    sent: true,
                    seen: false,
                    earlier: true,
                    completed: None,
                });
            }
            _ => return Ok(false),
        }
        self.write(&waiting).map(|()| true)
    }

    pub fn rename(&self, old: &str, new: &str) {
        let mut waiting = lock(&self.waiting);
        if let Some(w) = waiting.as_mut().filter(|w| w.plan == old) {
            w.plan = new.into();
            let _ = self.write(&waiting); // it only matters if the app is started again
        }
    }

    /// Only once the telescope has the plan.
    fn write(&self, waiting: &Option<Waiting>) -> Result<(), String> {
        let (Some(home), Some(w)) = (&self.home, waiting.as_ref().filter(|w| w.sent)) else {
            return Ok(());
        };
        let content = json!({"plan": w.plan, "scripts": save_steps(&w.steps), "parks": w.parks});
        store::write_json(&Self::file(home), &content).map_err(|e| {
            format!("The scripts after the plan are forgotten if Scopsy is closed: {e}")
        })
    }

    /// Whether the telescope has accepted the plan.
    pub fn answered(&self, accepted: bool) -> Result<(), String> {
        let mut waiting = lock(&self.waiting);
        let Some(w) = waiting.as_mut().filter(|w| !w.sent) else { return Ok(()) };
        if !accepted {
            *waiting = None;
            return Ok(());
        }
        w.sent = true;
        self.write(&waiting)
    }

    /// The next status comes over another connection.
    pub fn connected(&self) {
        if let Some(w) = lock(&self.waiting).as_mut() {
            (w.seen, w.earlier) = (false, true);
        }
    }

    fn forget_file(&self) {
        if let Some(home) = &self.home {
            let _ = fs::remove_file(Self::file(home));
        }
    }

    /// What to do now. Anything but waiting is said only once.
    pub fn check(&self, status: &Status) -> Verdict {
        let mut waiting = lock(&self.waiting);
        let Some(w) = waiting.as_mut().filter(|w| w.sent) else { return Verdict::Wait };
        let steps = w.steps.clone();
        let some =
            |verdict: fn(String) -> Verdict| (!steps.is_empty()).then(|| verdict(names(&steps)));
        let verdict = match status.plan_state.as_deref() {
            Some("working") => {
                w.seen = true;
                return Verdict::Wait;
            }
            Some("complete") if w.seen => {
                let since = w.completed.get_or_insert_with(Instant::now);
                if w.parks && status.parked != Some(true) && since.elapsed() < PARKING {
                    return Verdict::Wait;
                }
                let home = self.home.as_deref().filter(|_| !steps.is_empty());
                home.map(|home| Verdict::Run(folder(home), steps))
            }
            Some("complete") | None if w.earlier && !w.seen => some(Verdict::Missed),
            _ if w.seen || w.earlier => some(Verdict::NotCompleted),
            // Still about an earlier plan.
            _ => return Verdict::Wait,
        };
        *waiting = None;
        // Before it runs, as it may shut the computer down.
        self.forget_file();
        verdict.unwrap_or(Verdict::Wait)
    }
}

pub fn folder(home: &Path) -> PathBuf {
    home.join("scripts")
}

/// A field for the parameters of a script.
pub fn parameters_edit(ui: &mut egui::Ui, text: &mut String, width: f32) -> egui::Response {
    let edit = egui::TextEdit::singleline(text).desired_width(width).hint_text("Parameters");
    ui.add(edit).tip(
        "%SCOPEIP% stands for the address of the telescope, %SCOPENAME% for its name and %PCIP% \
         for the address of this computer. Put a parameter with spaces in double quotes",
    )
}

// ── the dialog ──────────────────────────────────────────────────────────

struct Editor {
    /// Of a new script, without the end that tells its kind.
    name: String,
    kind: usize,
    /// The file that is being changed.
    existing: Option<String>,
    text: String,
    /// What the file contains.
    saved: String,
    /// Not drawn yet: a field still has to be focused.
    fresh: bool,
}

pub struct Scripts {
    folder: Option<PathBuf>,
    pub open: bool,
    list: Vec<String>,
    /// When the list was last read.
    read: Option<Instant>,
    selected: Option<String>,
    /// For Run now.
    parameters: String,
    /// Kept when the dialog is closed by opening another, so that no text is lost.
    editor: Option<Editor>,
    problem: Option<String>,
    /// The user is asked whether to delete the selected script.
    deleting: bool,
    /// Puts a file into the recycle bin. Another one in tests.
    recycle: fn(&Path) -> Result<(), String>,
}

impl Scripts {
    /// `home` is the app's folder. Without one there are no scripts.
    pub fn new(home: Option<&Path>) -> Self {
        Scripts {
            folder: home.map(folder),
            open: false,
            list: Vec::new(),
            read: None,
            selected: None,
            parameters: String::new(),
            editor: None,
            problem: None,
            deleting: false,
            recycle: |path| trash::delete(path).map_err(|e| e.to_string()),
        }
    }

    pub fn close(&mut self) {
        (self.open, self.deleting) = (false, false);
    }

    pub fn path(&self, name: &str) -> Option<PathBuf> {
        Some(self.folder.as_ref()?.join(name))
    }

    pub fn folder(&self) -> Option<PathBuf> {
        self.folder.clone()
    }

    /// The names of the files.
    pub fn list(&mut self) -> &[String] {
        if self.read.is_none_or(|t| t.elapsed() > FRESH) {
            self.list = self.folder.as_deref().map(read_list).unwrap_or_default();
            self.read = Some(Instant::now());
            self.selected.take_if(|s| !self.list.contains(s));
        }
        &self.list
    }

    /// Returns a script that the user wants to run now.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        below_menu: f32,
        running: &[Arc<Running>],
    ) -> Option<Step> {
        if !self.open {
            return None;
        }
        self.list();
        let mut run = None;
        let height = (ctx.screen_rect().bottom() - below_menu - 40.0).min(560.0);
        style::dialog(ctx, below_menu, vec2(680.0, height), "Scripts", |ui| {
            // Inside the margins of the dialog, below its title.
            let size = vec2(ui.available_width(), height - 75.0);
            ui.allocate_ui(size, |ui| {
                ui.set_min_size(size);
                match self.editor.is_some() {
                    true => self.edit(ui),
                    false => run = self.choose(ui, running),
                }
            });
        });
        self.ask_to_delete(ctx, below_menu);
        run
    }

    /// Over the dialog with the list.
    fn ask_to_delete(&mut self, ctx: &egui::Context, below_menu: f32) {
        let Some(name) = self.selected.clone().filter(|_| self.deleting) else {
            self.deleting = false;
            return;
        };
        let (mut delete, mut cancel) = (false, ctx.input(|i| i.key_pressed(egui::Key::Escape)));
        style::dialog(ctx, below_menu, vec2(380.0, 150.0), "Delete script", |ui| {
            ui.add(egui::Label::new(format!("Delete {name}?")).truncate());
            let text = "It is moved to the recycle bin.";
            ui.label(RichText::new(text).size(12.0).color(DIM));
            ui.add_space(8.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                delete = ui.add(primary("Delete")).clicked();
                cancel |= ui.button("Cancel").clicked();
            });
        });
        if let Some(path) = self.path(&name).filter(|_| delete) {
            self.problem = (self.recycle)(&path).err().map(|e| format!("Not deleted: {e}"));
            self.read = None;
        }
        self.deleting = !(delete || cancel);
    }

    fn choose(&mut self, ui: &mut egui::Ui, running: &[Arc<Running>]) -> Option<Step> {
        // While it asks whether to delete one, Escape is for that question.
        let mut close = !self.deleting && ui.input(|i| i.key_pressed(egui::Key::Escape));
        if self.deleting {
            ui.disable();
        }
        let (mut add, mut edit, mut run) = (false, false, false);
        let intro = "Scopsy can run these when a plan completes. Choose them in Plan.";
        ui.label(RichText::new(intro).size(12.0).color(DIM));
        egui::TopBottomPanel::bottom("script_buttons")
            .frame(egui::Frame::none())
            .show_separator_line(false)
            .show_inside(ui, |ui| {
                ui.add_space(8.0);
                if let Some(problem) = &self.problem {
                    ui.add(egui::Label::new(RichText::new(problem).color(AMBER)).truncate());
                    ui.add_space(4.0);
                }
                ui.horizontal(|ui| {
                    ui.label("Parameters for Run now");
                    parameters_edit(ui, &mut self.parameters, ui.available_width());
                });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    add = ui.button("Add...").clicked();
                    ui.add_enabled_ui(self.selected.is_some(), |ui| {
                        let why = "Select a script first";
                        edit = ui.button("Edit...").disabled_tip(why).clicked();
                        let button = ui.button("Delete...").disabled_tip(why);
                        if button.tip("Move it to the recycle bin").clicked() {
                            self.deleting = true;
                            self.problem = None;
                        }
                        let button = ui.button("Run now").disabled_tip(why);
                        run = button.tip("To try it. Its output is in the log").clicked();
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        close |= ui.button("Close").clicked();
                        ui.add_space(12.0);
                        // The bottom bar is behind the dialog.
                        stop_buttons(ui, running);
                    });
                });
            });
        egui::Frame::none().fill(style::SIDE_BG).inner_margin(6.0).show(ui, |ui| {
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                ui.with_layout(egui::Layout::top_down_justified(egui::Align::Min), |ui| {
                    for name in &self.list {
                        let r = ui.selectable_label(self.selected.as_ref() == Some(name), name);
                        if r.clicked() {
                            self.selected = Some(name.clone());
                            self.problem = None;
                        }
                        edit |= r.double_clicked();
                    }
                    if self.list.is_empty() {
                        ui.label(RichText::new("There are no scripts yet.").color(DIM));
                    }
                });
            });
        });
        if close {
            self.open = false;
            self.problem = None;
        }
        if add {
            self.problem = None;
            self.editor = Some(Editor {
                name: String::new(),
                kind: 0,
                existing: None,
                text: String::new(),
                saved: String::new(),
                fresh: true,
            });
        }
        let name = self.selected.clone().filter(|_| edit || run)?;
        if run {
            return Some(Step { script: name, parameters: self.parameters.clone() });
        }
        let path = self.path(&name)?;
        match read(&path) {
            Ok(text) => {
                self.problem = None;
                self.editor = Some(Editor {
                    name: String::new(),
                    kind: 0,
                    existing: Some(name),
                    saved: text.clone(),
                    text,
                    fresh: true,
                });
            }
            Err(e) => self.problem = Some(e),
        }
        None
    }

    fn edit(&mut self, ui: &mut egui::Ui) {
        let Some(e) = &mut self.editor else { return };
        let new = e.existing.is_none();
        // Not with changes: they would be lost.
        let untouched = e.text == e.saved && e.name.is_empty();
        let mut cancel = untouched && ui.input(|i| i.key_pressed(egui::Key::Escape));
        let mut save = false;
        ui.horizontal(|ui| match &e.existing {
            Some(name) => drop(ui.label(RichText::new(name).strong())),
            None => {
                ui.label("Name");
                let name = egui::TextEdit::singleline(&mut e.name).desired_width(300.0);
                let r = ui.add(name.hint_text("such as Shut down"));
                if std::mem::take(&mut e.fresh) {
                    r.request_focus();
                }
                let (title, _) = KINDS[e.kind];
                egui::ComboBox::from_id_salt("script_kind").selected_text(title).show_ui(
                    ui,
                    |ui| {
                        for (i, (title, _)) in KINDS.iter().enumerate() {
                            ui.selectable_value(&mut e.kind, i, *title);
                        }
                    },
                );
            }
        });
        ui.add_space(4.0);
        let file = match &e.existing {
            Some(name) => name.clone(),
            None => format!("{}.{}", store::file_stem(e.name.trim()), KINDS[e.kind].1),
        };
        let taken = new && self.list.iter().any(|n| n.to_lowercase() == file.to_lowercase());
        egui::TopBottomPanel::bottom("script_edit_buttons")
            .frame(egui::Frame::none())
            .show_separator_line(false)
            .show_inside(ui, |ui| {
                ui.add_space(8.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let ready = match new {
                        true => !e.name.trim().is_empty() && !taken,
                        false => e.text != e.saved,
                    };
                    let why = if new { "Enter another name" } else { "Nothing has changed" };
                    save = ui.add_enabled(ready, primary("Save")).disabled_tip(why).clicked();
                    cancel |= ui.button("Cancel").tip("Changes are not kept").clicked();
                    let problem = self.problem.as_deref();
                    let taken = taken.then_some("This name is already in use");
                    if let Some(problem) = problem.or(taken) {
                        ui.add(egui::Label::new(RichText::new(problem).color(AMBER)).truncate());
                    }
                });
            });
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            let rows = (ui.available_height() / 15.0) as usize;
            let text = egui::TextEdit::multiline(&mut e.text).code_editor();
            let r = ui.add(text.desired_width(f32::INFINITY).desired_rows(rows));
            if std::mem::take(&mut e.fresh) {
                r.request_focus();
            }
        });
        if save {
            let Some(folder) = &self.folder else { return };
            match write(&folder.join(&file), &e.text) {
                Ok(()) => {
                    self.selected = Some(file);
                    self.read = None;
                    cancel = true;
                }
                Err(e) => self.problem = Some(format!("Not saved: {e}")),
            }
        }
        if cancel {
            self.editor = None;
            self.problem = None;
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::store::tests::Temp;

    pub fn one(name: &str) -> Vec<Step> {
        vec![Step { script: name.into(), ..Default::default() }]
    }

    fn status(plan: Option<&str>, parked: bool) -> Status {
        let plan_state = plan.map(str::to_owned);
        Status { plan_state, parked: Some(parked), ..Default::default() }
    }

    #[test]
    fn scripts_are_written_read_and_listed() {
        let t = Temp::new("scripts");
        let folder = folder(&t.0);
        assert!(read_list(&folder).is_empty());
        for name in ["b.ps1", "A.bat", "c.PY", "notes.txt"] {
            write(&folder.join(name), "one é\ntwo\n").unwrap();
            assert_eq!(read(&folder.join(name)).unwrap(), "one é\ntwo\n");
        }
        assert_eq!(read_list(&folder), ["A.bat", "b.ps1", "c.PY"]);
        let bytes = fs::read(folder.join("b.ps1")).unwrap();
        assert!(bytes.starts_with(b"\xef\xbb\xbfone") && bytes.ends_with(b"\r\ntwo\r\n"));
        assert!(fs::read(folder.join("A.bat")).unwrap().starts_with(b"one"));
        fs::write(folder.join("b.ps1"), b"\xff\xfe").unwrap();
        assert!(read(&folder.join("b.ps1")).is_err(), "never damaged by saving it");
    }

    #[test]
    #[cfg(windows)]
    fn scripts_run_and_their_output_is_handed_on() {
        let t = Temp::new("scripts-run it's");
        let go = |name: &str, text: &str| {
            let path = t.0.join(name);
            write(&path, text).unwrap();
            let mut lines = Vec::new();
            let result =
                run(&path, "", &Placeholders::default(), &Running::default(), |l| lines.push(l));
            (result, lines)
        };
        let (result, lines) = go("a b.ps1", "Write-Output 'é one'\n\ncmd /c exit 3\n'two'\n");
        assert_eq!(result.as_deref(), Ok("finished"), "{lines:?}");
        assert_eq!(lines, ["é one", "two"]);
        let (result, _) = go("c.ps1", "exit 4");
        assert_eq!(result.unwrap_err(), "ended with the exit code 4");
        // It has no exit code if it did not even begin.
        let (result, lines) = go("p.ps1", "param([Parameter(Mandatory=$true)]$To)\n'never'");
        assert!(result.is_err() && lines.iter().all(|l| l != "never"), "{lines:?}");
        let (result, lines) = go("d.ps1", "throw 'bad luck'");
        assert!(result.is_err() && lines[0].contains("bad luck"), "{lines:?}");
        let (result, lines) = go("e.bat", "@echo off\necho out\necho err 1>&2\ncd\nexit /b 2\n");
        assert_eq!(result.unwrap_err(), "ended with the exit code 2");
        assert!(lines.contains(&"out".into()) && lines.contains(&"err".into()), "{lines:?}");
        assert!(lines.iter().any(|l| l.contains("scripts-run")), "in its folder: {lines:?}");
        // One that leaves a program behind, and one that says too much.
        let began = Instant::now();
        let (result, _) = go("f.bat", "@start /b ping -n 20 127.0.0.1\n");
        assert!(result.is_ok() && began.elapsed() < Duration::from_secs(12));
        let (_, lines) = go("g.ps1", "1..30000; 'x' * 5000");
        assert_eq!((lines.len(), lines[30_000].len()), (30_001, 5000), "all of it");
        assert!(run(
            &t.0.join("none.bat"),
            "",
            &Placeholders::default(),
            &Running::default(),
            drop
        )
        .is_err());
    }

    #[test]
    fn steps_are_read_from_old_and_new_plans() {
        assert_eq!(load_steps(&json!({"script": "a.ps1"})), one("a.ps1"));
        assert!(
            load_steps(&json!({"script": null})).is_empty() && load_steps(&json!({})).is_empty()
        );
        let mut steps = [one("b.bat"), one("a.ps1"), one("b.bat")].concat();
        steps[2].parameters = "-To \"C:\\My files\"".into();
        assert_eq!(load_steps(&json!({"scripts": save_steps(&steps)})), steps);
        assert_eq!(names(&steps), "b.bat, a.ps1, b.bat");
        // The file of an earlier version, during a plan.
        let t = Temp::new("after-plan-old");
        let old = json!({"plan": "plan", "script": "a.ps1", "parks": false});
        store::write_json(&AfterPlan::file(&t.0), &old).unwrap();
        let a = AfterPlan::load(Some(&t.0));
        a.check(&status(Some("working"), false));
        let run = Verdict::Run(folder(&t.0), one("a.ps1"));
        assert_eq!(a.check(&status(Some("complete"), false)), run);
    }

    #[test]
    fn parameters_are_divided_and_filled_in() {
        assert_eq!(split(r#" -a  "b c"  d"e f" "" "#), ["-a", "b c", "de f", ""]);
        assert_eq!(split(r"C:\x\ é"), [r"C:\x\", "é"]);
        assert!(split("  ").is_empty());
        let ip = |last| Some(IpAddr::from([10, 0, 0, last]));
        let name = Some(plain_name("S50-é \"$(x)%'’;&"));
        assert_eq!(name.as_deref(), Some("S50-é ___x______"));
        let both = Placeholders { telescope: ip(5), name, computer: ip(7) };
        assert_eq!(both.fill("-m \"%scopename%!\"").unwrap(), "-m \"S50-é ___x______!\"");
        let filled = both.fill(r"é \%SCOPEIP%\x %pcip% %SCOPEIP% 50%");
        assert_eq!(filled.as_deref(), Ok(r"é \10.0.0.5\x 10.0.0.7 10.0.0.5 50%"));
        let none = Placeholders::default();
        assert!(none.fill("%SCOPEIP%").unwrap_err().contains("telescope"));
        assert_eq!(none.fill("-a 1").as_deref(), Ok("-a 1"));
    }

    #[test]
    #[cfg(windows)]
    fn scripts_get_their_parameters() {
        let t = Temp::new("scripts parameters");
        let values = Placeholders {
            telescope: Some(IpAddr::from([10, 0, 0, 5])),
            name: Some("My S50".into()),
            computer: Some(IpAddr::from([10, 0, 0, 7])),
        };
        let go = |name: &str, text: &str, parameters: &str| {
            let path = t.0.join(name);
            write(&path, text).unwrap();
            let mut lines = Vec::new();
            let result = run(&path, parameters, &values, &Running::default(), |l| lines.push(l));
            assert_eq!(result.as_deref(), Ok("finished"), "{lines:?}");
            lines
        };
        let text = "param([string]$Ip, [string]$To, [switch]$All)\n\"$Ip|$To|$All|$env:PCIP\"";
        for to in [r#""C:\My é""#, r"'C:\My é'"] {
            let lines = go("a b.ps1", text, &format!("-All -To {to} -Ip %SCOPEIP%"));
            assert_eq!(lines, [r"10.0.0.5|C:\My é|True|10.0.0.7"]);
        }
        let lines =
            go("a b.bat", "@echo %~1/%~2/%SCOPEIP%/%SCOPENAME%", "\"%SCOPENAME% y\" %PCIP%");
        assert_eq!(lines, ["My S50 y/10.0.0.7/10.0.0.5/My S50"]);
        // The program that commands the telescope is found first.
        let own = std::env::current_exe().unwrap();
        let lines = go("c.bat", "@echo %PATH%", "");
        assert!(lines[0].starts_with(own.parent().unwrap().to_str().unwrap()), "{lines:?}");
        // Not known, so it does not run.
        let path = t.0.join("c.bat");
        let none = Placeholders::default();
        assert!(run(&path, "%SCOPEIP%", &none, &Running::default(), |_| panic!()).is_err());
    }

    #[test]
    #[cfg(windows)]
    fn a_script_is_stopped_with_what_it_has_started() {
        let t = Temp::new("scripts-stop");
        // The program it starts would write the file after a few seconds.
        let text = "@echo begun\n@cmd /c \"ping -n 5 127.0.0.1 >nul & echo late > late.txt\"\n";
        for name in ["a.bat", "b.ps1"] {
            let text = match name {
                "a.bat" => text.to_owned(),
                _ => text
                    .replace("@echo begun", "'begun'")
                    .replace("@cmd /c \"", "cmd /c '")
                    .replace("late.txt\"", "late.txt'"),
            };
            let path = t.0.join(name);
            write(&path, &text).unwrap();
            let running = Running::default();
            let began = Instant::now();
            let result = run(&path, "", &Placeholders::default(), &running, |l| {
                assert_eq!(l, "begun");
                running.stop.store(true, Ordering::Release);
            });
            assert_eq!(result.as_deref(), Ok("stopped"));
            assert!(began.elapsed() < Duration::from_secs(4), "{name}");
        }
        thread::sleep(Duration::from_secs(5));
        assert!(!t.0.join("late.txt").exists());
    }

    #[test]
    fn a_script_waits_for_its_own_plan() {
        let t = Temp::new("after-plan");
        let it = || Verdict::Run(folder(&t.0), one("a.ps1"));
        let begin = |parks| {
            let a = AfterPlan::load(Some(&t.0));
            a.set("plan", one("a.ps1"), parks);
            // The plan of yesterday is still reported.
            assert_eq!(a.check(&status(Some("complete"), true)), Verdict::Wait);
            a.answered(true).unwrap();
            assert_eq!(a.check(&status(Some("complete"), true)), Verdict::Wait);
            assert_eq!(a.check(&status(Some("working"), false)), Verdict::Wait);
            a
        };
        let a = begin(false);
        assert_eq!(a.check(&status(Some("complete"), false)), it());
        assert_eq!(a.check(&status(Some("complete"), false)), Verdict::Wait, "only once");
        assert!(!AfterPlan::file(&t.0).exists());
        // It waits for the arm.
        let a = begin(true);
        assert_eq!(a.check(&status(Some("complete"), false)), Verdict::Wait);
        assert_eq!(a.check(&status(Some("complete"), true)), it());
        // Stopped.
        let a = begin(true);
        let cancel = status(Some("cancel"), true);
        assert_eq!(a.check(&cancel), Verdict::NotCompleted("a.ps1".into()));
        // The app is started again during the plan, or only after it.
        for (running, then) in [(true, it()), (false, Verdict::Missed("a.ps1".into()))] {
            begin(false);
            let a = AfterPlan::load(Some(&t.0));
            a.connected();
            if running {
                assert_eq!(a.check(&status(Some("working"), false)), Verdict::Wait);
            }
            assert_eq!(a.check(&status(Some("complete"), false)), then);
            assert!(!AfterPlan::file(&t.0).exists());
        }
        // The telescope did not take the plan, or the next one has no script.
        let a = begin(false);
        a.set("plan", one("b.ps1"), false);
        a.answered(false).unwrap();
        assert!(lock(&a.waiting).is_none() && !AfterPlan::file(&t.0).exists());
        let a = begin(false);
        a.set("plan", Vec::new(), false);
        a.answered(true).unwrap();
        for plan in ["working", "complete"] {
            assert_eq!(a.check(&status(Some(plan), false)), Verdict::Wait);
        }
        assert!(lock(&a.waiting).is_none() && !AfterPlan::file(&t.0).exists());
    }

    #[test]
    fn the_script_can_change_while_the_plan_runs() {
        let t = Temp::new("after-plan-change");
        let run = |name: &str| Verdict::Run(folder(&t.0), one(name));
        let (working, complete) = (status(Some("working"), false), status(Some("complete"), false));
        let begin = |script: Option<&str>| {
            let a = AfterPlan::load(Some(&t.0));
            a.set("plan", script.map(one).unwrap_or_default(), false);
            a.answered(true).unwrap();
            a.check(&working);
            a
        };
        // From none to one, and to another after the app was started again.
        let a = begin(None);
        assert_eq!(a.change("another", one("x.ps1"), true), Ok(false));
        assert_eq!(a.change("plan", one("a.ps1"), false), Ok(true));
        a.rename("plan", "new name");
        let a = AfterPlan::load(Some(&t.0));
        assert_eq!(a.change("new name", one("b.ps1"), false), Ok(true));
        let a = AfterPlan::load(Some(&t.0));
        a.check(&working);
        assert_eq!(a.check(&complete), run("b.ps1"));
        // From one to none.
        let a = begin(Some("a.ps1"));
        assert_eq!(a.change("plan", Vec::new(), false), Ok(true));
        assert_eq!(a.check(&complete), Verdict::Wait);
        // A plan that the app did not send, or has forgotten.
        assert_eq!(a.change("plan", one("c.ps1"), false), Ok(false));
        assert_eq!(a.change("plan", one("c.ps1"), true), Ok(true));
        a.check(&working);
        assert_eq!(a.check(&complete), Verdict::Wait, "it may be parking");
        assert_eq!(a.check(&status(Some("complete"), true)), run("c.ps1"));
    }

    impl Scripts {
        /// Tests leave the recycle bin alone.
        pub fn recycle_for_tests(&mut self) {
            self.recycle = |path| fs::remove_file(path).map_err(|e| e.to_string());
        }
    }
}
