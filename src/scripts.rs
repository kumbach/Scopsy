//! The user's scripts: the dialog to write them, running one, and which one runs when
//! the plan completes. They are files in `scripts` in the app's folder.

use std::io::{self, BufRead, BufReader, Read};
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

fn commands(path: &Path) -> Vec<Command> {
    let text = path.to_string_lossy();
    match kind(&text).as_deref() {
        Some("ps1") => {
            // Not with -File, or only the letters of one language come through.
            let run = format!(
                "[Console]::OutputEncoding = New-Object Text.UTF8Encoding $false; & '{}'; \
                 if (-not $?) {{ exit $LASTEXITCODE }}",
                text.replace('\'', "''")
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
                c.arg(path).env("PYTHONIOENCODING", "utf-8").env("PYTHONUNBUFFERED", "1");
                c
            };
            vec![python("py.exe"), python("python.exe")]
        }
        _ => vec![Command::new(path)],
    }
}

fn start(path: &Path) -> io::Result<std::process::Child> {
    if !path.is_file() {
        return Err(io::Error::new(io::ErrorKind::NotFound, "the file is not there"));
    }
    let mut result = Err(io::ErrorKind::NotFound.into());
    for mut c in commands(path) {
        hide_window(&mut c);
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
pub fn run(path: &Path, running: &Running, mut line: impl FnMut(String)) -> Result<String, String> {
    let mut child = start(path).map_err(|e| format!("could not start: {e}"))?;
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
    /// Also without one, as the user can still choose it while the plan runs.
    script: Option<String>,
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
    Run(PathBuf),
    /// The plan was stopped or has failed.
    NotCompleted(String),
    /// The plan ended while the app was not connected. Too late now: nobody expects it
    /// to run when they connect the next evening.
    Missed(String),
}

/// The script that runs when the plan completes. It is also in a file, as the app may be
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
        let waiting = saved.and_then(|v| {
            Some(Waiting {
                plan: v["plan"].as_str()?.to_owned(),
                script: v["script"].as_str().map(str::to_owned),
                parks: v["parks"].as_bool().unwrap_or(false),
                sent: true,
                seen: false,
                earlier: true,
                completed: None,
            })
        });
        AfterPlan { home: home.map(Path::to_owned), waiting: Mutex::new(waiting) }
    }

    /// For the plan that is being sent, in place of any earlier one.
    pub fn set(&self, plan: &str, script: Option<String>, parks: bool) {
        let waiting = Waiting {
            plan: plan.into(),
            script,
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

    /// Another script, or none, for the plan that was sent. Returns whether it is this
    /// `plan`. If it is not known which one is running, such as one that was started in
    /// the Seestar app, it is this one if it `fits`.
    pub fn change(
        &self,
        plan: &str,
        script: Option<String>,
        fits: bool,
        parks: bool,
    ) -> Result<bool, String> {
        let mut waiting = lock(&self.waiting);
        match waiting.as_mut() {
            Some(w) if w.plan == plan => w.script = script,
            None if fits => {
                *waiting = Some(Waiting {
                    plan: plan.into(),
                    script,
                    parks,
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
        let content = json!({"plan": w.plan, "script": w.script, "parks": w.parks});
        store::write_json(&Self::file(home), &content)
            .map_err(|e| format!("The script after the plan is forgotten if Scopsy is closed: {e}"))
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
        let script = w.script.clone();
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
                let path = self.home.as_deref().zip(script);
                path.map(|(home, script)| Verdict::Run(folder(home).join(script)))
            }
            Some("complete") | None if w.earlier && !w.seen => script.map(Verdict::Missed),
            _ if w.seen || w.earlier => script.map(Verdict::NotCompleted),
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
    ) -> Option<PathBuf> {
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

    fn choose(&mut self, ui: &mut egui::Ui, running: &[Arc<Running>]) -> Option<PathBuf> {
        // While it asks whether to delete one, Escape is for that question.
        let mut close = !self.deleting && ui.input(|i| i.key_pressed(egui::Key::Escape));
        if self.deleting {
            ui.disable();
        }
        let (mut add, mut edit, mut run) = (false, false, false);
        let intro = "Scopsy can run one of these when a plan completes. Choose it in Plan.";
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
        let path = self.path(&name)?;
        if run {
            return Some(path);
        }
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
            let result = run(&path, &Running::default(), |l| lines.push(l));
            (result, lines)
        };
        let (result, lines) = go("a b.ps1", "Write-Output 'é one'\n\ncmd /c exit 3\n'two'\n");
        assert_eq!(result.as_deref(), Ok("finished"), "{lines:?}");
        assert_eq!(lines, ["é one", "two"]);
        let (result, _) = go("c.ps1", "exit 4");
        assert_eq!(result.unwrap_err(), "ended with the exit code 4");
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
        assert!(run(&t.0.join("none.bat"), &Running::default(), drop).is_err());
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
            let result = run(&path, &running, |l| {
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
        let path = folder(&t.0).join("a.ps1");
        let begin = |parks| {
            let a = AfterPlan::load(Some(&t.0));
            a.set("plan", Some("a.ps1".into()), parks);
            // The plan of yesterday is still reported.
            assert_eq!(a.check(&status(Some("complete"), true)), Verdict::Wait);
            a.answered(true).unwrap();
            assert_eq!(a.check(&status(Some("complete"), true)), Verdict::Wait);
            assert_eq!(a.check(&status(Some("working"), false)), Verdict::Wait);
            a
        };
        let a = begin(false);
        assert_eq!(a.check(&status(Some("complete"), false)), Verdict::Run(path.clone()));
        assert_eq!(a.check(&status(Some("complete"), false)), Verdict::Wait, "only once");
        assert!(!AfterPlan::file(&t.0).exists());
        // It waits for the arm.
        let a = begin(true);
        assert_eq!(a.check(&status(Some("complete"), false)), Verdict::Wait);
        assert_eq!(a.check(&status(Some("complete"), true)), Verdict::Run(path.clone()));
        // Stopped.
        let a = begin(true);
        let cancel = status(Some("cancel"), true);
        assert_eq!(a.check(&cancel), Verdict::NotCompleted("a.ps1".into()));
        // The app is started again during the plan, or only after it.
        for (running, then) in
            [(true, Verdict::Run(path)), (false, Verdict::Missed("a.ps1".into()))]
        {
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
        a.set("plan", Some("b.ps1".into()), false);
        a.answered(false).unwrap();
        assert!(lock(&a.waiting).is_none() && !AfterPlan::file(&t.0).exists());
        let a = begin(false);
        a.set("plan", None, false);
        a.answered(true).unwrap();
        for plan in ["working", "complete"] {
            assert_eq!(a.check(&status(Some(plan), false)), Verdict::Wait);
        }
        assert!(lock(&a.waiting).is_none() && !AfterPlan::file(&t.0).exists());
    }

    #[test]
    fn the_script_can_change_while_the_plan_runs() {
        let t = Temp::new("after-plan-change");
        let run = |name: &str| Verdict::Run(folder(&t.0).join(name));
        let (working, complete) = (status(Some("working"), false), status(Some("complete"), false));
        let begin = |script: Option<&str>| {
            let a = AfterPlan::load(Some(&t.0));
            a.set("plan", script.map(str::to_owned), false);
            a.answered(true).unwrap();
            a.check(&working);
            a
        };
        // From none to one, and to another after the app was started again.
        let a = begin(None);
        assert_eq!(a.change("another", Some("x.ps1".into()), true, false), Ok(false));
        assert_eq!(a.change("plan", Some("a.ps1".into()), false, false), Ok(true));
        a.rename("plan", "new name");
        let a = AfterPlan::load(Some(&t.0));
        assert_eq!(a.change("new name", Some("b.ps1".into()), false, false), Ok(true));
        let a = AfterPlan::load(Some(&t.0));
        a.check(&working);
        assert_eq!(a.check(&complete), run("b.ps1"));
        // From one to none.
        let a = begin(Some("a.ps1"));
        assert_eq!(a.change("plan", None, false, false), Ok(true));
        assert_eq!(a.check(&complete), Verdict::Wait);
        // A plan that the app did not send, or has forgotten.
        assert_eq!(a.change("plan", Some("c.ps1".into()), false, false), Ok(false));
        assert_eq!(a.change("plan", Some("c.ps1".into()), true, false), Ok(true));
        a.check(&working);
        assert_eq!(a.check(&complete), run("c.ps1"));
    }

    impl Scripts {
        /// Tests leave the recycle bin alone.
        pub fn recycle_for_tests(&mut self) {
            self.recycle = |path| fs::remove_file(path).map_err(|e| e.to_string());
        }
    }
}
