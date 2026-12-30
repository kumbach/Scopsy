//! The Captures tab: the folders on the telescope as a tree, and thumbnails of
//! what is in them.

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::NaiveDateTime;
use eframe::egui::{self, vec2, Align2, Color32, FontId, Rect, RichText, Sense};
use seestar::{Folder, RemoteFile};

use crate::session::DownloadState;
use crate::style::{
    self, header, header_row, header_text, icon_button, primary, refresh_button, Icon, BLUE, DIM,
    IMAGE_BG, PANEL_TEXT, RED,
};

/// Ends the names of folders with the single exposures of a target.
const SUBS: &str = "_sub";
const TILE: egui::Vec2 = vec2(136.0, 266.0);
/// The part of a tile for the picture, which is upright.
const PICTURE: egui::Vec2 = vec2(124.0, 220.0);
const GAP: f32 = 8.0;
/// Fetched at the same time. The telescope may be busy stacking.
const AT_ONCE: usize = 3;
/// Beyond this, the ones that are not on the screen are forgotten.
const KEPT: usize = 300;

/// What the grid shows.
#[derive(Clone, Debug, PartialEq)]
enum Shown {
    /// The folders of one group, or all of them.
    Folders(Option<String>),
    /// The images in one folder.
    Images(String),
}

/// The image that is open, in place of the grid.
struct Viewing {
    /// In the list of files.
    index: usize,
    /// 1 when the whole image fits.
    zoom: f32,
    /// Zoom so that the image leaves no room around it, whatever its size.
    fill: bool,
    offset: egui::Vec2,
}

impl Viewing {
    /// Centred, as large as fits or, to `fill` the view, larger.
    fn new(index: usize, fill: bool) -> Self {
        Viewing { index, zoom: 1.0, fill, offset: egui::Vec2::ZERO }
    }
}

/// What the app has to do for this tab.
#[derive(Debug, PartialEq)]
pub enum Action {
    LoadFolders,
    LoadFiles(String),
    LoadPicture(String),
    /// These files of a folder.
    Download(String, Vec<String>),
    /// The same, for good. The user has agreed.
    Delete(String, Vec<String>),
    Cancel,
    /// Show this folder in Windows Explorer, or the storage of the telescope.
    Explore(Option<String>),
}

enum Thumbnail {
    Loading,
    Missing,
    Ready(egui::TextureHandle),
}

pub struct Files {
    /// `None` until the telescope has answered.
    folders: Option<Vec<Folder>>,
    files: Option<Vec<RemoteFile>>,
    shown: Shown,
    /// The target whose single exposures to open as soon as the folders are known.
    seeking: Option<String>,
    /// The one for which there was none.
    missing: Option<String>,
    /// Scroll the tree to what is shown.
    reveal: bool,
    /// Names of the highlighted images, to select or not all at once.
    picked: HashSet<String>,
    /// The last one that was clicked, from where Shift highlights.
    pick_anchor: Option<usize>,
    /// The one highlighted last, from where the arrow keys go on.
    pick_cursor: Option<usize>,
    /// To scroll to, if it is not in sight.
    reach: Option<usize>,
    /// Of the grid, when it was drawn last.
    columns: usize,
    /// Whole rows that fit.
    rows: usize,
    /// The first one in sight.
    first: usize,
    /// Names of the selected images in the folder that is shown.
    marked: HashSet<String>,
    /// The last one whose box was clicked, from where Shift selects.
    anchor: Option<usize>,
    /// Folder and images to delete, while asking whether to.
    asking: Option<(String, Vec<String>)>,
    deleting: bool,
    /// By path, with the frame in which each was last on the screen.
    thumbnails: HashMap<String, (Thumbnail, u64)>,
    viewing: Option<Viewing>,
    /// The newest one in full size, and its path. `None` if there is none.
    large: Option<(String, Option<egui::TextureHandle>)>,
    /// The one in full size that is on its way. One at a time.
    large_asked: Option<String>,
    frame: u64,
    /// Drawn in this frame without a thumbnail.
    wanted: Vec<String>,
}

impl Default for Files {
    fn default() -> Self {
        Files {
            folders: None,
            files: None,
            shown: Shown::Folders(None),
            seeking: None,
            missing: None,
            reveal: false,
            picked: HashSet::new(),
            pick_anchor: None,
            pick_cursor: None,
            reach: None,
            columns: 1,
            rows: 1,
            first: 0,
            marked: HashSet::new(),
            anchor: None,
            asking: None,
            deleting: false,
            thumbnails: HashMap::new(),
            viewing: None,
            large: None,
            large_asked: None,
            frame: 0,
            wanted: Vec::new(),
        }
    }
}

/// A target in the tree: its folder, and the one with its single exposures.
type Branch<'a> = (&'a Folder, Option<&'a Folder>);

/// The folders by group. One with single exposures belongs under its target.
fn tree(folders: &[Folder]) -> BTreeMap<&str, Vec<Branch<'_>>> {
    let mut groups: BTreeMap<&str, Vec<Branch>> = BTreeMap::new();
    let in_group =
        |f: &Folder, name: &str| folders.iter().find(|o| o.group == f.group && o.name == name);
    for f in folders {
        let target = f.name.strip_suffix(SUBS);
        if target.is_some_and(|name| in_group(f, name).is_some()) {
            continue; // comes with the target
        }
        let subs = in_group(f, &format!("{}{SUBS}", f.name));
        groups.entry(&f.group).or_default().push((f, subs));
    }
    groups
}

/// The folder with the single exposures of a target.
/// Some characters of a target cannot be in the name of a folder.
fn subs_of<'a>(folders: &'a [Folder], target: &str) -> Option<&'a Folder> {
    let plain = |name: &str| -> String {
        name.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
    };
    let wanted = plain(target);
    if wanted.is_empty() {
        return None;
    }
    let mut subs = folders.iter().filter_map(|f| Some((f, f.name.strip_suffix(SUBS)?)));
    let exact = subs.clone().find(|(_, name)| *name == target);
    exact.or_else(|| subs.find(|(_, name)| plain(name) == wanted)).map(|(f, _)| f)
}

/// Where Windows finds a folder of the telescope, or without one the whole storage.
pub fn share(ip: std::net::IpAddr, folder: Option<&str>) -> String {
    let share = format!(r"\\{ip}\EMMC Images");
    folder.map_or(share.clone(), |f| format!(r"{share}\MyWorks\{f}"))
}

fn group_name(group: &str) -> &str {
    match group {
        "" => "Images",
        "DeepSky" => "Deep sky",
        "SolarSystem" => "Solar system",
        other => other,
    }
}

pub fn images(n: usize) -> String {
    format!("{n} image{}", if n == 1 { "" } else { "s" })
}

/// When an image was taken, from the end of its name.
fn time_at_end(name: &str) -> Option<NaiveDateTime> {
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    NaiveDateTime::parse_from_str(stem.rsplit('_').next()?, "%Y%m%d-%H%M%S").ok()
}

/// The same, also for the Sun, the Moon and planets, whose names start with it.
fn taken(name: &str) -> Option<NaiveDateTime> {
    let at_start = || NaiveDateTime::parse_from_str(name.get(..17)?, "%Y-%m-%d-%H%M%S").ok();
    time_at_end(name).or_else(at_start)
}

/// When an image was taken, or else its name.
fn caption(name: &str) -> String {
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    time_at_end(name).map_or(stem.to_owned(), |t| t.format("%d %b %H:%M:%S").to_string())
}

/// The exposure of an image, from its name: `Light_M 42_60.0s_IRCUT_...` has 60 s.
fn exposure(name: &str) -> Option<String> {
    // From the end, as the name of the target may hold anything.
    let seconds = |part: &str| part.strip_suffix('s')?.parse::<f64>().ok();
    let s = name.rsplit('_').find_map(seconds).filter(|s| s.is_finite() && *s > 0.0)?;
    Some(format!("{s} s"))
}

struct Tile<'a> {
    thumbnail: Option<String>,
    title: String,
    /// The line below it.
    more: (String, Color32),
    /// At the right end of that line.
    right: String,
    tip: &'a str,
    /// `None` if it cannot be selected.
    marked: Option<bool>,
    picked: bool,
}

#[derive(Clone, Copy)]
enum Click {
    Open(usize),
    Pick(usize),
    Mark(usize),
}

/// The names of the buttons in the headers.
const REFRESH: &str = "Refresh the folders";
const REFRESH_SHOWN: &str = "Refresh this view";
/// In the menu of a folder.
const EXPLORE: &str = "Open in Explorer";

/// The header of what is shown, with a button to refresh it. Was it pressed?
fn shown_header(ui: &mut egui::Ui, text: &str) -> bool {
    let mut refresh = false;
    header_row(ui, |ui| {
        refresh = refresh_button(ui, REFRESH_SHOWN).clicked();
        header_text(ui, text);
    });
    refresh
}

impl Files {
    pub fn folders_loaded(&mut self, folders: Vec<Folder>) -> Vec<Action> {
        let mut actions = Vec::new();
        if let Some(target) = self.seeking.take() {
            match subs_of(&folders, &target) {
                Some(folder) => {
                    self.select(Shown::Images(folder.name.clone()), &mut actions);
                    self.reveal = true;
                }
                None => self.missing = Some(target),
            }
        }
        self.folders = Some(folders);
        actions
    }

    /// Open the single exposures of a target. The list may be older than its last stack.
    pub fn seek(&mut self, target: String) -> Vec<Action> {
        let mut actions = vec![Action::LoadFolders];
        self.select(Shown::Folders(None), &mut actions);
        self.folders = None;
        self.seeking = Some(target);
        actions
    }

    pub fn files_loaded(&mut self, folder: &str, mut files: Vec<RemoteFile>) {
        // Another folder may have been opened meanwhile.
        if self.shown == Shown::Images(folder.into()) {
            // The telescope has the newest first. Those without a time come last.
            files.sort_by_key(|f| (taken(&f.name).is_none(), taken(&f.name)));
            self.marked.retain(|name| files.iter().any(|f| f.name == *name));
            self.picked.retain(|name| files.iter().any(|f| f.name == *name));
            (self.pick_anchor, self.pick_cursor, self.reach) = (None, None, None);
            self.anchor = None;
            self.files = Some(files);
        }
    }

    /// `None` if there is none.
    pub fn picture_loaded(&mut self, path: String, texture: Option<egui::TextureHandle>) {
        if self.large_asked.as_ref() == Some(&path) {
            self.large_asked = None;
            self.large = Some((path, texture));
            return;
        }
        let thumbnail = texture.map_or(Thumbnail::Missing, Thumbnail::Ready);
        self.thumbnails.insert(path, (thumbnail, self.frame));
    }

    /// They have to look different now, so fetch them again.
    pub fn forget_pictures(&mut self) {
        self.thumbnails.clear();
        self.large = None;
    }

    /// Whether to ask for the folders when the tab is opened: also if there
    /// were none the last time.
    pub fn is_empty(&self) -> bool {
        self.folders.as_ref().is_none_or(|f| f.is_empty())
    }

    /// How many thumbnails are there.
    #[cfg(test)]
    pub fn ready(&self) -> usize {
        self.thumbnails.values().filter(|t| matches!(t.0, Thumbnail::Ready(_))).count()
    }

    #[cfg(test)]
    pub fn large_ready(&self) -> bool {
        self.large.as_ref().is_some_and(|l| l.1.is_some())
    }

    fn select(&mut self, shown: Shown, actions: &mut Vec<Action>) {
        self.seeking = None;
        self.missing = None;
        self.viewing = None;
        self.marked.clear();
        self.picked.clear();
        (self.pick_anchor, self.pick_cursor, self.reach) = (None, None, None);
        self.anchor = None;
        if let Shown::Images(folder) = &shown {
            self.files = None;
            actions.push(Action::LoadFiles(folder.clone()));
        }
        self.shown = shown;
    }

    /// The telescope is done with deleting, so ask what is left.
    pub fn deleted(&mut self, folder: &str, ok: bool) -> Vec<Action> {
        self.deleting = false;
        let mut actions = vec![Action::LoadFolders];
        if self.shown == Shown::Images(folder.into()) {
            // A folder without images is not worth showing, and may be gone.
            let all = self.files.iter().flatten().all(|f| self.marked.contains(&f.name));
            let next = match ok && all {
                true => Shown::Folders(None),
                false => self.shown.clone(),
            };
            self.select(next, &mut actions);
        }
        actions
    }

    #[cfg(test)]
    pub fn count(&self) -> Option<usize> {
        self.files.as_ref().map(Vec::len)
    }

    /// Asks before images are deleted. `busy` as in [`Files::show`].
    pub fn delete_dialog(
        &mut self,
        ctx: &egui::Context,
        below_menu: f32,
        busy: bool,
    ) -> Vec<Action> {
        let Some((folder, names)) = &self.asking else { return Vec::new() };
        let (mut delete, mut cancel) = (false, ctx.input(|i| i.key_pressed(egui::Key::Escape)));
        style::dialog(ctx, below_menu, vec2(420.0, 170.0), "Delete images", |ui| {
            ui.label(format!("Delete {} of {folder} from the telescope?", images(names.len())));
            let text = match busy {
                true => "Not while the telescope is taking images.",
                false => "They are gone for good. This cannot be undone.",
            };
            ui.label(RichText::new(text).color(RED));
            ui.add_space(8.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                delete = ui.add_enabled(!busy, primary("Delete")).clicked();
                cancel |= ui.button("Cancel").clicked();
            });
        });
        match (delete, cancel) {
            (_, true) => self.asking = None,
            (true, _) => {
                if let Some((folder, names)) = self.asking.take() {
                    self.deleting = true;
                    return vec![Action::Delete(folder, names)];
                }
            }
            _ => {}
        }
        Vec::new()
    }

    pub fn stop_asking(&mut self) {
        self.asking = None;
    }

    /// Whether the dialog is open.
    pub fn is_asking(&self) -> bool {
        self.asking.is_some()
    }

    /// `storage` is whether the telescope can use its own storage. Nothing can be
    /// deleted while it is `busy`.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        download: Option<&DownloadState>,
        storage: bool,
        busy: bool,
    ) -> Vec<Action> {
        self.frame += 1;
        // Taken before any button sees it: it would press the one with the focus.
        let space = (self.viewing.is_some() || !self.picked.is_empty())
            && ui.is_enabled()
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Space));
        let mut actions = Vec::new();
        let (mut open, mut refresh) = (None, false);
        egui::SidePanel::left("folders").default_width(260.0).show_inside(ui, |ui| {
            header_row(ui, |ui| {
                header_text(ui, "Folders");
                refresh = refresh_button(ui, REFRESH).clicked();
            });
            egui::ScrollArea::both()
                .auto_shrink(false)
                .show(ui, |ui| self.tree(ui, &mut open, &mut actions));
        });
        self.reveal &= self.folders.is_none(); // done
        if space && self.viewing.is_none() {
            let all = self.picked.iter().all(|name| self.marked.contains(name));
            self.mark_picked(!all);
        }
        if refresh {
            self.refresh(&mut actions);
        }
        egui::CentralPanel::default().frame(egui::Frame::none().inner_margin(4.0)).show_inside(
            ui,
            |ui| match self.shown.clone() {
                Shown::Folders(group) => {
                    if self.folder_grid(ui, group.as_deref(), storage, &mut open) {
                        self.refresh(&mut actions);
                    }
                }
                Shown::Images(folder) if self.viewing.is_some() => {
                    self.large_image(ui, &folder, space, &mut actions)
                }
                Shown::Images(folder) => self.image_grid(ui, &folder, download, busy, &mut actions),
            },
        );
        if let Some(shown) = open {
            self.select(shown, &mut actions);
        }
        self.fetch(&mut actions);
        actions
    }

    /// Ask for everything again.
    fn refresh(&mut self, actions: &mut Vec<Action>) {
        self.folders = None;
        self.retry_thumbnails();
        actions.push(Action::LoadFolders);
        self.select(self.shown.clone(), actions);
    }

    /// Those that were missing may be there now.
    fn retry_thumbnails(&mut self) {
        self.thumbnails.retain(|_, t| !matches!(t.0, Thumbnail::Missing));
    }

    fn tree(&self, ui: &mut egui::Ui, open: &mut Option<Shown>, actions: &mut Vec<Action>) {
        let Some(folders) = &self.folders else {
            ui.spinner();
            return;
        };
        if folders.is_empty() {
            ui.label(RichText::new("No folders").color(DIM));
            return;
        }
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
        let mut entry = |ui: &mut egui::Ui, text: String, shown: Shown| {
            let label = ui.selectable_label(self.shown == shown, text);
            if self.reveal && self.shown == shown {
                label.scroll_to_me(Some(egui::Align::Center));
            }
            label.context_menu(|ui| {
                if ui.button(EXPLORE).clicked() {
                    ui.close_menu();
                    actions.push(Action::Explore(match &shown {
                        Shown::Images(folder) => Some(folder.clone()),
                        // Those are not folders on the telescope.
                        Shown::Folders(_) => None,
                    }));
                }
            });
            if label.clicked() {
                *open = Some(shown);
            }
        };
        entry(ui, "All folders".into(), Shown::Folders(None));
        let node = |ui: &egui::Ui, name: &str, open| {
            let id = ui.make_persistent_id(name);
            let mut state = egui::collapsing_header::CollapsingState::load_with_default_open(
                ui.ctx(),
                id,
                open,
            );
            if self.reveal {
                state.set_open(true);
            }
            state
        };
        for (group, targets) in tree(folders) {
            let shown = Shown::Folders(Some(group.into()));
            node(ui, group, true)
                .show_header(ui, |ui| entry(ui, group_name(group).into(), shown))
                .body(|ui| {
                    for (target, subs) in targets {
                        let text = format!("{}  ({})", target.name, target.count);
                        let shown = Shown::Images(target.name.clone());
                        let Some(subs) = subs else {
                            ui.horizontal(|ui| {
                                // Below the others, which have an arrow.
                                ui.add_space(ui.spacing().indent);
                                entry(ui, text, shown);
                            });
                            continue;
                        };
                        node(ui, &target.name, true)
                            .show_header(ui, |ui| entry(ui, text, shown))
                            .body(|ui| {
                                let text = format!("Single exposures  ({})", subs.count);
                                entry(ui, text, Shown::Images(subs.name.clone()));
                            });
                    }
                });
        }
    }

    /// Whether to refresh.
    fn folder_grid(
        &mut self,
        ui: &mut egui::Ui,
        group: Option<&str>,
        storage: bool,
        open: &mut Option<Shown>,
    ) -> bool {
        let refresh = shown_header(ui, group.map_or("All folders", group_name));
        let Some(folders) = self.folders.take() else {
            ui.spinner();
            return refresh;
        };
        if folders.is_empty() {
            let text = match storage {
                true => "No images on the telescope",
                // As a real S50 Pro does when it is plugged into a computer.
                false => {
                    "The telescope cannot reach its storage.\n\nIf its USB cable is plugged into a \
                     computer, the images are on that computer, as a drive named Seestar. Eject \
                     the drive and unplug the cable, then press Refresh."
                }
            };
            ui.add_space(12.0);
            ui.label(RichText::new(text).size(16.0));
        }
        if let (Some(target), false) = (&self.missing, folders.is_empty()) {
            let text = format!("There are no single exposures of {target} on the telescope.");
            ui.label(RichText::new(text).size(16.0));
            ui.add_space(4.0);
        }
        let shown: Vec<_> = folders.iter().filter(|f| group.is_none_or(|g| f.group == g)).collect();
        let clicked = self.grid(ui, "folders", shown.len(), |i| Tile {
            thumbnail: shown[i].thumbnail.clone(),
            title: shown[i].name.clone(),
            more: match shown[i].count {
                1 => ("1 image".into(), DIM),
                n => (format!("{n} images"), DIM),
            },
            tip: &shown[i].name,
            marked: None,
            picked: false,
            right: String::new(),
        });
        if let Some(Click::Open(i)) = clicked {
            *open = Some(Shown::Images(shown[i].name.clone()));
        }
        self.folders = Some(folders);
        refresh
    }

    fn image_grid(
        &mut self,
        ui: &mut egui::Ui,
        folder: &str,
        download: Option<&DownloadState>,
        busy: bool,
        actions: &mut Vec<Action>,
    ) {
        if shown_header(ui, folder) {
            // What is selected stays so, if it is still there.
            self.files = None;
            self.retry_thumbnails();
            actions.push(Action::LoadFiles(folder.into()));
        }
        let files = self.files.take(); // borrowed while drawing
        ui.horizontal(|ui| {
            let running = download.filter(|d| d.finished.is_none());
            let wanted = files.iter().flatten().filter(|f| self.marked.contains(&f.name));
            let names: Vec<_> = wanted.map(|f| f.name.clone()).collect();
            if let Some(d) = running {
                let done = d.done as f32 / d.total.max(1) as f32;
                let text = format!("{} of {}", d.done, d.total);
                ui.add(egui::ProgressBar::new(done).desired_width(260.0).fill(BLUE).text(text));
                if ui.button("Cancel").clicked() {
                    actions.push(Action::Cancel);
                }
            } else {
                let text = match names.len() {
                    1 => "Download 1 file...".into(),
                    n => format!("Download {n} files..."),
                };
                let ready = !names.is_empty() && !self.deleting;
                let button = ui.add_enabled(ready, primary(&text));
                if button.on_disabled_hover_text("Select images first").clicked() {
                    actions.push(Action::Download(folder.into(), names.clone()));
                }
            }
            let count = files.as_ref().map_or(0, Vec::len);
            if ui.add_enabled(self.marked.len() < count, egui::Button::new("Select all")).clicked()
            {
                self.marked = files.iter().flatten().map(|f| f.name.clone()).collect();
            }
            let none = egui::Button::new("Select none");
            if ui.add_enabled(!self.marked.is_empty(), none).clicked() {
                self.marked.clear();
            }
            let why_not = match () {
                _ if self.deleting => Some("Deleting..."),
                _ if names.is_empty() => Some("Select images first"),
                _ if busy => Some("Not while the telescope is taking images"),
                _ if running.is_some() => Some("Not while downloading"),
                _ => None,
            };
            let text = format!("Delete {}...", images(names.len()));
            let button = egui::Button::new(RichText::new(text).color(RED));
            let button = ui.add_enabled(why_not.is_none(), button);
            if button.on_disabled_hover_text(why_not.unwrap_or_default()).clicked() {
                self.asking = Some((folder.into(), names));
            }
            if self.deleting {
                ui.spinner();
                ui.label("Deleting...");
            }
        });
        ui.add_space(4.0);
        let Some(list) = &files else {
            ui.spinner();
            return;
        };
        if list.is_empty() {
            ui.label(RichText::new("No images in this folder").color(DIM));
        }
        self.arrow_keys(ui, list);
        let marked = std::mem::take(&mut self.marked); // borrowed too
        let picked = std::mem::take(&mut self.picked);
        let clicked = self.grid(ui, folder, list.len(), |i| {
            let f = &list[i];
            Tile {
                thumbnail: Some(seestar::thumbnail_path(folder, &f.name)),
                title: caption(&f.name),
                more: match f.name.contains("_failed_") {
                    true => ("Not stacked".into(), RED),
                    false => (format!("{:.1} MB", f.size as f64 / 1_048_576.0), DIM),
                },
                right: exposure(&f.name).unwrap_or_default(),
                tip: &f.name,
                marked: Some(marked.contains(&f.name)),
                picked: picked.contains(&f.name),
            }
        });
        (self.marked, self.picked) = (marked, picked);
        let keys = ui.input(|i| i.modifiers);
        match clicked {
            Some(Click::Open(index)) => {
                self.viewing = Some(Viewing::new(index, false));
            }
            Some(Click::Pick(i)) => self.pick(list, i, keys),
            Some(Click::Mark(i)) => self.mark(list, i, keys.shift),
            None => {}
        }
        self.files = files;
    }

    /// Highlight images as Explorer does: one, one more with Ctrl, or with Shift
    /// all from the last one.
    fn pick(&mut self, list: &[RemoteFile], i: usize, keys: egui::Modifiers) {
        self.pick_cursor = Some(i);
        let name = &list[i].name;
        if keys.shift {
            let from = self.pick_anchor.filter(|a| *a < list.len()).unwrap_or(i);
            if !keys.command {
                self.picked.clear();
            }
            self.picked.extend(list[from.min(i)..=from.max(i)].iter().map(|f| f.name.clone()));
            // Stays, so that another click with Shift changes where it ends.
            self.pick_anchor = Some(from);
            return;
        }
        if !keys.command {
            self.picked.clear();
        }
        if !self.picked.remove(name) {
            self.picked.insert(name.clone());
        }
        self.pick_anchor = Some(i);
    }

    /// Move the highlight, or extend it with Shift. The keys that scroll take it along,
    /// if there is one; `grid` does the scrolling.
    fn arrow_keys(&mut self, ui: &egui::Ui, list: &[RemoteFile]) {
        if !ui.is_enabled() || list.is_empty() {
            return;
        }
        let ([left, right, up, down], shift) = ui.input_mut(|i| {
            use egui::Key::{ArrowDown, ArrowLeft, ArrowRight, ArrowUp};
            let keys = [ArrowLeft, ArrowRight, ArrowUp, ArrowDown];
            let count = |key| i.count_and_consume_key(egui::Modifiers::NONE, key);
            (keys.map(count), i.modifiers.shift)
        });
        let (mut up, mut down) = (up, down);
        let (mut home, mut end) = (false, false);
        if !self.picked.is_empty() {
            ui.input(|i| match i.modifiers.command {
                true => {
                    home = i.key_pressed(egui::Key::Home);
                    end = i.key_pressed(egui::Key::End);
                }
                false => {
                    up += self.rows * i.num_presses(egui::Key::PageUp);
                    down += self.rows * i.num_presses(egui::Key::PageDown);
                }
            });
        }
        if left + right + up + down == 0 && !home && !end {
            return;
        }
        // Otherwise egui moves the focus between the buttons as well.
        ui.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id);
            }
        });
        let last = list.len() - 1;
        let from = self.pick_cursor.filter(|i| *i <= last);
        let from = from.or_else(|| list.iter().position(|f| self.picked.contains(&f.name)));
        let to = match from {
            _ if home => 0,
            _ if end => last,
            None => self.first.min(last),
            Some(mut i) => {
                let columns = self.columns;
                for _ in 0..down {
                    // The last row may have none right below.
                    if i / columns < last / columns {
                        i = (i + columns).min(last);
                    }
                }
                for _ in 0..up {
                    i = i.checked_sub(columns).unwrap_or(i);
                }
                (i + right).min(last).saturating_sub(left)
            }
        };
        let keys = if shift { egui::Modifiers::SHIFT } else { egui::Modifiers::NONE };
        self.picked.clear(); // picking one that is highlighted would undo it
        self.pick(list, to, keys);
        self.reach = Some(to);
    }

    /// Select the highlighted images or not.
    fn mark_picked(&mut self, on: bool) {
        match on {
            true => self.marked.extend(self.picked.iter().cloned()),
            false => self.marked.retain(|name| !self.picked.contains(name)),
        }
    }

    /// Select an image or not, with the others if it is one of the highlighted.
    /// With Shift, all from the last one do the same.
    fn mark(&mut self, list: &[RemoteFile], i: usize, shift: bool) {
        let on = !self.marked.contains(&list[i].name);
        if !shift && self.picked.contains(&list[i].name) {
            self.mark_picked(on);
            self.anchor = Some(i);
            return;
        }
        let from = self.anchor.filter(|a| shift && *a < list.len()).unwrap_or(i);
        for f in &list[from.min(i)..=from.max(i)] {
            match on {
                true => self.marked.insert(f.name.clone()),
                false => self.marked.remove(&f.name),
            };
        }
        self.anchor = Some(i);
    }

    /// One image in full size. The wheel zooms, dragging moves it. `space` is
    /// whether that key was pressed, which selects it or not. R selects it and K
    /// does not, and both go on to the next.
    fn large_image(
        &mut self,
        ui: &mut egui::Ui,
        folder: &str,
        space: bool,
        actions: &mut Vec<Action>,
    ) {
        let (Some(view), Some(files)) = (&mut self.viewing, &self.files) else { return };
        let Some(file) = files.get(view.index) else {
            self.viewing = None;
            return;
        };
        header(ui, &file.name, |_| {});
        let (mut back, mut step) = (false, 0);
        let last = files.len() - 1;
        // Not while a dialog is open above this. Holding a key judges only one image.
        let pressed = |ui: &egui::Ui, wanted: egui::Key| {
            ui.is_enabled()
                && ui.input(|i| {
                    i.events.iter().any(|e| {
                        matches!(e, egui::Event::Key { key, pressed: true, repeat: false, modifiers, .. }
                            if *key == wanted && modifiers.is_none())
                    })
                })
        };
        ui.horizontal(|ui| {
            back = ui.button("Back").on_hover_text("Esc").clicked();
            ui.add_space(12.0);
            if ui.add_enabled(view.index > 0, egui::Button::new("Previous")).clicked() {
                step = -1;
            }
            if ui.add_enabled(view.index < last, egui::Button::new("Next")).clicked() {
                step = 1;
            }
            ui.label(RichText::new(format!("{} of {}", view.index + 1, files.len())).color(DIM));
            ui.add_space(12.0);
            let mut marked = self.marked.contains(&file.name);
            let clicked = ui.checkbox(&mut marked, "Select").on_hover_text("Space").changed();
            marked ^= space;
            if clicked || space {
                match marked {
                    true => self.marked.insert(file.name.clone()),
                    false => self.marked.remove(&file.name),
                };
            }
            ui.add_space(12.0);
            let reject =
                ui.small_button("R - Reject").on_hover_text("Select it and go to the next");
            let keep = ui.small_button("K - Keep").on_hover_text("Unselect it and go to the next");
            if reject.clicked() || pressed(ui, egui::Key::R) {
                self.marked.insert(file.name.clone());
                step = 1;
            } else if keep.clicked() || pressed(ui, egui::Key::K) {
                self.marked.remove(&file.name);
                step = 1;
            }
        });
        // Not while a dialog is open above this.
        if ui.is_enabled() {
            ui.input(|i| {
                back |= i.key_pressed(egui::Key::Escape);
                step += i.key_pressed(egui::Key::ArrowRight) as isize;
                step -= i.key_pressed(egui::Key::ArrowLeft) as isize;
            });
        }
        let path = seestar::picture_path(folder, &file.name);
        let large = self.large.as_ref().filter(|(of, _)| *of == path).map(|(_, texture)| texture);
        if large.is_none() && self.large_asked.is_none() {
            self.large_asked = Some(path.clone());
            actions.push(Action::LoadPicture(path));
        }
        // Until it is there, the thumbnail has to do.
        let small = seestar::thumbnail_path(folder, &file.name);
        let small = match self.thumbnails.get(&small) {
            Some((Thumbnail::Ready(texture), _)) => Some(texture),
            _ => None,
        };
        let (rect, response) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
        let p = ui.painter_at(rect);
        p.rect_filled(rect, 0.0, IMAGE_BG);
        if let Some(texture) = large.and_then(|l| l.as_ref()).or(small) {
            // As in the live view.
            let size = texture.size_vec2();
            let room = rect.size() / size;
            if view.fill {
                view.zoom = room.max_elem() / room.min_elem();
            }
            let scroll = ui.input(|i| i.smooth_scroll_delta.y);
            if let (true, Some(at)) = (scroll != 0.0, response.hover_pos()) {
                let zoom = (view.zoom * (scroll * 0.002).exp()).clamp(0.2, 50.0);
                let centre = rect.center() + view.offset;
                view.offset = at - (at - centre) * (zoom / view.zoom) - rect.center();
                view.zoom = zoom;
                view.fill = false;
            }
            view.offset += response.drag_delta();
            if response.double_clicked() {
                *view = Viewing::new(view.index, false);
            }
            let size = size * room.min_elem() * view.zoom;
            let at = Rect::from_center_size(rect.center() + view.offset, size);
            let uv = Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0));
            p.image(texture.id(), at, uv, Color32::WHITE);
        }
        if last > 0 && view.index == 0 {
            end_bar(&p, rect.left_center() + vec2(END_BAR.x / 2.0, 0.0), "Beginning");
        }
        if last > 0 && view.index == last {
            end_bar(&p, rect.right_center() - vec2(END_BAR.x / 2.0, 0.0), "End");
        }
        let corner = Rect::from_min_size(rect.min + vec2(8.0, 8.0), vec2(80.0, 26.0));
        let layout = egui::Layout::left_to_right(egui::Align::Center);
        let mut buttons = ui.new_child(egui::UiBuilder::new().max_rect(corner).layout(layout));
        for (icon, fill) in [(Icon::Fit, false), (Icon::Fill, true)] {
            if icon_button(&mut buttons, icon).clicked() {
                *view = Viewing::new(view.index, fill);
                ui.ctx().request_repaint();
            }
        }
        let note = match large {
            None => Some("Loading..."),
            Some(None) => Some("The telescope has no larger image of this one"),
            Some(Some(_)) => None,
        };
        if let Some(text) = note {
            let at = rect.center_bottom() - vec2(0.0, 14.0);
            p.text(at, Align2::CENTER_BOTTOM, text, FontId::proportional(15.0), PANEL_TEXT);
        }
        // The zoom stays, to compare the same stars.
        view.index = view.index.saturating_add_signed(step).min(last);
        if back {
            self.viewing = None;
        }
    }

    /// Returns which tile was clicked. Only those in sight are drawn.
    fn grid<'a>(
        &mut self,
        ui: &mut egui::Ui,
        id: &str,
        count: usize,
        tile: impl Fn(usize) -> Tile<'a>,
    ) -> Option<Click> {
        let mut clicked = None;
        ui.spacing_mut().item_spacing = vec2(GAP, GAP);
        let room = ui.available_width() - ui.spacing().scroll.bar_width - GAP;
        let columns = (((room + GAP) / (TILE.x + GAP)) as usize).max(1);
        let area = egui::ScrollArea::vertical().id_salt(id).auto_shrink(false);
        let mut shown = area.show_rows(ui, TILE.y, count.div_ceil(columns), |ui, rows| {
            for row in rows {
                ui.horizontal(|ui| {
                    for i in row * columns..((row + 1) * columns).min(count) {
                        clicked = self.tile(ui, tile(i), i).or(clicked);
                    }
                });
            }
        });
        // A page is as many whole rows as fit.
        let (height, row) = (shown.inner_rect.height(), TILE.y + GAP);
        let rows = ((height + GAP) / row).floor().max(1.0);
        let page = rows * row;
        self.rows = rows as usize;
        let end = (shown.content_size.y - height).max(0.0);
        let before = shown.state.offset.y;
        let mut to = before;
        if ui.is_enabled() {
            ui.input_mut(|i| {
                let (none, ctrl) = (egui::Modifiers::NONE, egui::Modifiers::COMMAND);
                to += page * i.count_and_consume_key(none, egui::Key::PageDown) as f32;
                to -= page * i.count_and_consume_key(none, egui::Key::PageUp) as f32;
                if i.consume_key(ctrl, egui::Key::Home) {
                    to = 0.0;
                }
                if i.consume_key(ctrl, egui::Key::End) {
                    to = end;
                }
            });
        }
        if let Some(i) = self.reach.take() {
            let top = (i / columns) as f32 * row;
            to = to.min(top).max(top + TILE.y - height);
        }
        (self.columns, self.first) = (columns, (to.min(end) / row).ceil() as usize * columns);
        if to != before {
            shown.state.offset.y = to.clamp(0.0, end);
            shown.state.store(ui.ctx(), shown.id);
            ui.ctx().request_repaint();
        }
        clicked
    }

    fn tile(&mut self, ui: &mut egui::Ui, tile: Tile, i: usize) -> Option<Click> {
        let (rect, response) = ui.allocate_exact_size(TILE, Sense::click());
        let lit = response.hovered();
        let p = ui.painter_at(rect);
        let grey = match (tile.picked, lit) {
            (true, _) => 100,
            (_, true) => 58,
            _ => 34,
        };
        p.rect_filled(rect, 4.0, Color32::from_gray(grey));
        let frame = Rect::from_min_size(rect.min + vec2(6.0, 6.0), PICTURE);
        let note = |text: &str| {
            p.text(frame.center(), Align2::CENTER_CENTER, text, FontId::proportional(13.0), DIM);
        };
        match tile.thumbnail {
            None => note("No preview"),
            Some(path) => {
                // One that is new here is fetched after drawing.
                let frame_number = self.frame;
                match self.thumbnails.get_mut(&path) {
                    Some((thumbnail, used)) => {
                        *used = frame_number;
                        match thumbnail {
                            Thumbnail::Loading => note("Loading..."),
                            Thumbnail::Missing => note("No preview"),
                            Thumbnail::Ready(texture) => {
                                let size = texture.size_vec2();
                                let fit = (PICTURE / size).min_elem();
                                let at = Rect::from_center_size(frame.center(), size * fit);
                                let uv = Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0));
                                p.image(texture.id(), at, uv, Color32::WHITE);
                            }
                        }
                    }
                    None => {
                        note("Loading...");
                        self.wanted.push(path);
                    }
                }
            }
        }
        let line = |text: String, size: f32, y: f32, color| {
            let format = egui::TextFormat::simple(FontId::proportional(size), color);
            let mut job = egui::text::LayoutJob::single_section(text, format);
            job.wrap = egui::text::TextWrapping::truncate_at_width(PICTURE.x);
            p.galley(rect.min + vec2(6.0, y), ui.fonts(|f| f.layout_job(job)), color);
        };
        line(tile.title, 13.0, 229.0, PANEL_TEXT);
        line(tile.more.0, 12.0, 246.0, tile.more.1);
        let end = rect.min + vec2(6.0 + PICTURE.x, 246.0);
        p.text(end, Align2::RIGHT_TOP, tile.right, FontId::proportional(12.0), DIM);
        let response = response.on_hover_text(tile.tip);
        if let Some(mut marked) = tile.marked {
            if marked {
                p.rect_stroke(rect.shrink(1.0), 4.0, egui::Stroke::new(2.0_f32, BLUE));
            }
            let corner = Rect::from_min_size(rect.min + vec2(8.0, 8.0), vec2(26.0, 26.0));
            // The whole corner, not to open the image when just missing the box.
            let hit = ui.interact(corner, ui.id().with(("mark", i)), Sense::click());
            let layout = egui::Layout::centered_and_justified(egui::Direction::LeftToRight);
            let inner = egui::UiBuilder::new().max_rect(corner.shrink(4.0)).layout(layout);
            let mut inner = ui.new_child(inner);
            // Only an outline, for the picture to show through.
            let looks = &mut inner.visuals_mut().widgets;
            for (look, grey) in
                [(&mut looks.inactive, 200), (&mut looks.hovered, 255), (&mut looks.active, 255)]
            {
                look.bg_fill = Color32::TRANSPARENT;
                look.bg_stroke = egui::Stroke::new(1.5_f32, Color32::from_gray(grey));
                look.fg_stroke = egui::Stroke::new(2.0_f32, Color32::WHITE);
            }
            if inner.add(egui::Checkbox::without_text(&mut marked)).changed() || hit.clicked() {
                return Some(Click::Mark(i));
            }
            // egui counts clicks on other tiles too, so this could be the third, or the
            // first one here.
            let again = response.double_clicked() || response.triple_clicked();
            let plain = ui.input(|i| i.modifiers.is_none());
            if again && tile.picked && plain {
                return Some(Click::Open(i));
            }
            return response.clicked().then_some(Click::Pick(i));
        }
        response.clicked().then_some(Click::Open(i))
    }

    /// Ask for thumbnails that are on the screen, a few at a time. The others
    /// follow in later frames, if they are still in sight then.
    fn fetch(&mut self, actions: &mut Vec<Action>) {
        let loading = |t: &(Thumbnail, u64)| matches!(t.0, Thumbnail::Loading);
        let busy = self.thumbnails.values().filter(|t| loading(t)).count();
        let wanted = std::mem::take(&mut self.wanted);
        for path in wanted.into_iter().take(AT_ONCE.saturating_sub(busy)) {
            self.thumbnails.insert(path.clone(), (Thumbnail::Loading, self.frame));
            actions.push(Action::LoadPicture(path));
        }
        if self.thumbnails.len() > KEPT {
            let now = self.frame;
            self.thumbnails.retain(|_, t| loading(t) || t.1 == now);
        }
    }
}

/// The size of the bars that mark the first and the last image.
const END_BAR: egui::Vec2 = vec2(28.0, 200.0);

/// A bar at the edge of the view, with its text from the bottom to the top.
fn end_bar(p: &egui::Painter, center: egui::Pos2, text: &str) {
    p.rect_filled(Rect::from_center_size(center, END_BAR), 0.0, Color32::from_gray(70));
    let text = p.layout_no_wrap(text.into(), FontId::proportional(15.0), PANEL_TEXT);
    let at = center + vec2(-text.size().y, text.size().x) / 2.0;
    let text = egui::epaint::TextShape::new(at, text, PANEL_TEXT);
    p.add(text.with_angle(-std::f32::consts::FRAC_PI_2));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(group: &str, name: &str, count: u64) -> Folder {
        let thumbnail = Some(format!("{name}/newest_thn.jpg"));
        Folder { group: group.into(), name: name.into(), count, thumbnail }
    }

    fn folders() -> Vec<Folder> {
        vec![
            folder("SolarSystem", "Lunar_photo", 3),
            folder("DeepSky", "Unknown_sub", 15),
            folder("DeepSky", "M 42_sub", 194),
            folder("DeepSky", "M 42", 1),
        ]
    }

    fn frame(ctx: &egui::Context, files: &mut Files, events: Vec<egui::Event>) -> Vec<Action> {
        let screen_rect = Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1000.0, 600.0)));
        let input = egui::RawInput { screen_rect, events, ..Default::default() };
        let mut actions = Vec::new();
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default()
                .show(ctx, |ui| actions = files.show(ui, None, true, false));
        });
        actions
    }

    #[test]
    fn single_exposures_are_below_their_target() {
        let folders = folders();
        let tree = tree(&folders);
        let names = |group| -> Vec<_> {
            let targets: &Vec<Branch> = &tree[group];
            targets.iter().map(|t| (t.0.name.as_str(), t.1.map(|s| s.count))).collect()
        };
        assert_eq!(names("DeepSky"), [("Unknown_sub", None), ("M 42", Some(194))]);
        assert_eq!(names("SolarSystem"), [("Lunar_photo", None)]);
    }

    #[test]
    fn captions_tell_the_time() {
        let light = "Light_IC 447 Dreyer's Nebula_60.0s_IRCUT_20261226-060437.fit";
        assert_eq!(caption(light), "26 Dec 06:04:37");
        assert_eq!(caption("2026-12-26-061336-Lunar.jpg"), "2026-12-26-061336-Lunar");
        assert_eq!(caption("odd"), "odd");
    }

    #[test]
    fn the_exposure_is_in_the_name() {
        for (name, expected) in [
            ("Light_IC 447 Dreyer's Nebula_60.0s_IRCUT_20261226-060437.fit", Some("60 s")),
            ("Light_m41_2.5s_IRCUT_failed_20261224-171141.fit", Some("2.5 s")),
            ("Stacked_70_LBN 777_20.0s_LP_20261227-234926.fit", Some("20 s")),
            ("Light_my_5s_test_10.0s_LP_20261227-234926.fit", Some("10 s")),
            ("2026-12-26-061336-Lunar.jpg", None),
            ("Light_infs_nans_s.fit", None),
        ] {
            assert_eq!(exposure(name).as_deref(), expected, "{name}");
        }
    }

    #[test]
    fn the_oldest_image_comes_first() {
        let sorted = |names: &[&str]| -> Vec<String> {
            let mut files = Files { shown: Shown::Images("x".into()), ..Default::default() };
            let list = names.iter().map(|n| RemoteFile { name: n.to_string(), size: 1 });
            files.files_loaded("x", list.collect());
            files.files.unwrap().into_iter().map(|f| f.name).collect()
        };
        // By time, whatever the names start with, and over midnight.
        let names = [
            "odd.fit",
            "Light_M 42_20.0s_LP_20261226-000102.fit",
            "Light_M 42_10.0s_LP_failed_20261225-235959.fit",
            "Stacked_9_M 42_20.0s_LP_20261225-220000.fit",
        ];
        assert_eq!(sorted(&names), [names[3], names[2], names[1], names[0]]);
        let moon = ["2026-12-26-061336-Lunar.jpg", "2026-12-26-061330-Lunar.jpg"];
        assert_eq!(sorted(&moon), [moon[1], moon[0]]);
    }

    #[test]
    fn fetches_only_what_is_in_sight_and_a_few_at_once() {
        let ctx = egui::Context::default();
        let mut files = Files::default();
        files.folders_loaded(folders());
        files.shown = Shown::Images("M 42_sub".into());
        let name = |i| format!("Light_M 42_20.0s_LP_20261220-{i:06}.fit");
        let list = (0..500).map(|i| RemoteFile { name: name(i), size: 2048 }).collect();
        files.files_loaded("another", vec![]);
        assert!(files.files.is_none(), "not of this folder");
        files.files_loaded("M 42_sub", list);
        let mut asked = Vec::new();
        for _ in 0..50 {
            let actions = frame(&ctx, &mut files, vec![]);
            assert!(actions.len() <= AT_ONCE);
            for action in actions {
                let Action::LoadPicture(path) = action else { panic!("{action:?}") };
                files.picture_loaded(path.clone(), None);
                asked.push(path);
            }
        }
        assert!((8..30).contains(&asked.len()), "{}", asked.len());
        assert_eq!(asked[0], "M 42_sub/Light_M 42_20.0s_LP_20261220-000000_thn.jpg");
        // Nothing more while the answers are not there yet.
        files.forget_pictures();
        assert_eq!(frame(&ctx, &mut files, vec![]).len(), AT_ONCE);
        assert!(frame(&ctx, &mut files, vec![]).is_empty());
    }

    #[test]
    fn selects_images_from_their_corner_and_with_shift() {
        let ctx = egui::Context::default();
        let mut files = Files::default();
        files.folders_loaded(folders());
        files.shown = Shown::Images("M 42".into());
        let names = ["a.fit", "b.fit", "c.fit", "d.fit"];
        let list = names.map(|name| RemoteFile { name: name.into(), size: 1 }).to_vec();
        files.files_loaded("M 42", list.clone());
        frame(&ctx, &mut files, vec![]);
        frame(&ctx, &mut files, vec![]);
        // Find the box of the first tile, wherever it is: only an outline.
        let mut at = None;
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1000.0, 600.0))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default()
                    .show(ctx, |ui| drop(files.show(ui, None, true, false)));
                at = ctx.graphics(|g| {
                    let list = g.get(egui::LayerId::background())?;
                    let mut all = list.all_entries();
                    all.find_map(|s| match &s.shape {
                        egui::Shape::Rect(r) if r.stroke.width == 1.5 && r.fill.a() == 0 => {
                            Some(r.rect)
                        }
                        _ => None,
                    })
                });
            },
        );
        let pos = at.expect("a box").center();
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        frame(&ctx, &mut files, vec![egui::Event::PointerMoved(pos)]);
        frame(&ctx, &mut files, vec![button(true)]);
        frame(&ctx, &mut files, vec![button(false)]);
        assert!(files.viewing.is_none() && files.marked.contains("a.fit"));
        files.mark(&list, 2, true);
        assert_eq!(files.marked.len(), 3);
        files.mark(&list, 1, false);
        assert_eq!(files.marked.len(), 2);
        // Those that are gone are no longer selected, nor any in another folder.
        files.files_loaded("M 42", list[1..].to_vec());
        assert_eq!(files.marked.len(), 1);
        files.select(Shown::Images("M 42_sub".into()), &mut Vec::new());
        assert!(files.marked.is_empty());
    }

    #[test]
    fn keys_scroll_the_thumbnails() {
        let ctx = egui::Context::default();
        let mut files = Files::default();
        files.folders_loaded(folders());
        files.shown = Shown::Images("M 42".into());
        let list = (100..200).map(|n| RemoteFile { name: format!("{n}.fit"), size: 1 });
        files.files_loaded("M 42", list.collect());
        frame(&ctx, &mut files, vec![]);
        // The first and the last image that are drawn after pressing a key.
        let mut press = |key, modifiers| {
            let key = egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            };
            frame(&ctx, &mut files, vec![key]);
            let screen_rect = Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1000.0, 600.0)));
            let input = egui::RawInput { screen_rect, ..Default::default() };
            let out = ctx.run(input, |ctx| {
                egui::CentralPanel::default()
                    .show(ctx, |ui| drop(files.show(ui, None, true, false)));
            });
            let mut drawn = Vec::new();
            for shape in &out.shapes {
                if let egui::Shape::Text(t) = &shape.shape {
                    let number = t.galley.text().get(..3).and_then(|n| n.parse::<usize>().ok());
                    drawn.extend(number.filter(|n| (100..200).contains(n)));
                }
            }
            (*drawn.iter().min().unwrap(), *drawn.iter().max().unwrap())
        };
        let (none, ctrl) = (egui::Modifiers::NONE, egui::Modifiers::COMMAND);
        let top = press(egui::Key::PageUp, none);
        assert_eq!(top.0, 100, "nothing above");
        let second = press(egui::Key::PageDown, none);
        assert!(second.0 > 100 && second.0 <= top.1 + 1, "nothing left out: {top:?} {second:?}");
        assert!(press(egui::Key::PageDown, none).0 > second.0);
        assert_eq!(press(egui::Key::PageUp, none), second);
        let last = press(egui::Key::End, ctrl);
        assert_eq!(last.1, 199);
        assert_eq!(press(egui::Key::PageDown, none), last, "nothing below");
        assert_eq!(press(egui::Key::Home, ctrl), top);
    }

    #[test]
    fn arrow_keys_move_the_highlight() {
        use egui::Key::{ArrowDown, ArrowLeft, ArrowRight, ArrowUp};
        let ctx = egui::Context::default();
        let mut files = Files::default();
        files.folders_loaded(folders());
        files.shown = Shown::Images("M 42".into());
        let list = (100..150).map(|n| RemoteFile { name: format!("{n}.fit"), size: 1 });
        files.files_loaded("M 42", list.collect());
        frame(&ctx, &mut files, vec![]);
        let columns = files.columns;
        assert!(columns > 2 && 50 % columns != 0, "{columns}");
        // The highlighted ones after pressing a key.
        let press = |files: &mut Files, key, modifiers| {
            let event = egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            };
            let screen_rect = Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1000.0, 600.0)));
            let input = egui::RawInput {
                screen_rect,
                events: vec![event],
                modifiers,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default()
                    .show(ctx, |ui| drop(files.show(ui, None, true, false)));
            });
            let mut picked: Vec<usize> =
                files.picked.iter().map(|n| n[..3].parse::<usize>().unwrap() - 100).collect();
            picked.sort();
            picked
        };
        let (none, shift) = (egui::Modifiers::NONE, egui::Modifiers::SHIFT);
        assert_eq!(press(&mut files, ArrowDown, none), [0], "none was highlighted");
        assert_eq!(press(&mut files, ArrowLeft, none), [0]);
        assert_eq!(press(&mut files, ArrowUp, none), [0]);
        assert_eq!(press(&mut files, ArrowRight, none), [1]);
        assert_eq!(press(&mut files, ArrowDown, none), [1 + columns]);
        assert_eq!(press(&mut files, ArrowRight, shift), [1 + columns, 2 + columns]);
        assert_eq!(press(&mut files, ArrowLeft, shift), [1 + columns]);
        assert_eq!(press(&mut files, ArrowUp, none), [1]);
        assert_eq!(files.first, 0);
        for _ in 0..20 {
            press(&mut files, ArrowDown, none);
        }
        let last = press(&mut files, ArrowRight, none);
        assert!(last[0] / columns == 49 / columns && files.first > columns, "scrolled along");
        for _ in 0..columns {
            press(&mut files, ArrowRight, none);
        }
        assert_eq!(press(&mut files, ArrowRight, none), [49]);
        assert!(files.marked.is_empty());
        for _ in 0..20 {
            press(&mut files, ArrowUp, none);
        }
        assert_eq!(files.first, 0, "and back");

        // Scrolling takes it along.
        use egui::Key::{End, Home, PageDown, PageUp};
        let ctrl = egui::Modifiers::COMMAND;
        let page = files.rows * columns;
        assert_eq!(press(&mut files, Home, ctrl), [0]);
        press(&mut files, ArrowRight, none);
        assert_eq!(press(&mut files, PageDown, none), [1 + page]);
        assert_eq!(files.first, page);
        assert_eq!(press(&mut files, PageDown, shift).len(), page + 1);
        assert_eq!(press(&mut files, PageUp, none), [1 + page]);
        assert_eq!(press(&mut files, End, ctrl), [49]);
        assert!(files.first > 2 * page);
        assert_eq!(press(&mut files, PageDown, none), [49]);
        assert_eq!(press(&mut files, Home, ctrl | shift).len(), 50);
        assert_eq!(files.first, 0);
        files.picked.clear();
        assert!(press(&mut files, PageDown, none).is_empty(), "only scrolls");
        assert_eq!(files.first, page);
    }

    #[test]
    fn highlighted_images_are_selected_together() {
        let ctx = egui::Context::default();
        let mut files = Files::default();
        files.folders_loaded(folders());
        files.shown = Shown::Images("M 42".into());
        let names = ["a.fit", "b.fit", "c.fit", "d.fit", "e.fit"];
        let list = names.map(|name| RemoteFile { name: name.into(), size: 1 }).to_vec();
        files.files_loaded("M 42", list.clone());
        let of = |set: &HashSet<String>| {
            let mut names: Vec<_> = set.iter().map(|n| &n[..1]).collect();
            names.sort();
            names.concat()
        };
        let (none, ctrl) = (egui::Modifiers::NONE, egui::Modifiers::COMMAND);
        files.pick(&list, 1, none);
        files.pick(&list, 3, egui::Modifiers::SHIFT);
        assert_eq!(of(&files.picked), "bcd");
        files.pick(&list, 2, egui::Modifiers::SHIFT);
        assert_eq!(of(&files.picked), "bc", "from the same start");
        files.pick(&list, 4, ctrl);
        files.pick(&list, 2, ctrl);
        assert_eq!(of(&files.picked), "be");
        assert!(files.marked.is_empty());
        let space = || egui::Event::Key {
            key: egui::Key::Space,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        };
        // All on if only some are, and then all off.
        files.mark(&list, 0, false);
        files.marked.insert("e.fit".into());
        frame(&ctx, &mut files, vec![space()]);
        assert_eq!(of(&files.marked), "abe");
        frame(&ctx, &mut files, vec![space()]);
        assert_eq!(of(&files.marked), "a");
        // The box of one of them is for all of them, that of another is not.
        files.mark(&list, 1, false);
        assert_eq!(of(&files.marked), "abe");
        files.mark(&list, 2, false);
        assert_eq!(of(&files.marked), "abce");
        files.pick(&list, 0, none);
        assert_eq!(of(&files.picked), "a");
    }

    #[test]
    fn the_large_image_fits_or_fills_the_view() {
        let ctx = egui::Context::default();
        let mut files = Files::default();
        files.folders_loaded(folders());
        files.shown = Shown::Images("M 42".into());
        let list = ["a.fit", "b.fit"].map(|name| RemoteFile { name: name.into(), size: 1 });
        files.files_loaded("M 42", list.to_vec());
        files.viewing = Some(Viewing::new(0, false));
        frame(&ctx, &mut files, vec![]);
        let picture = egui::ColorImage::new([108, 192], Color32::WHITE);
        let texture = ctx.load_texture("test", picture, Default::default());
        let id = texture.id();
        files.picture_loaded("M 42/a.jpg".into(), Some(texture));
        // Where the image is, and the part of the window it may be drawn in.
        let area = |files: &mut Files| {
            let screen_rect = Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1000.0, 600.0)));
            let input = egui::RawInput { screen_rect, ..Default::default() };
            let out = ctx.run(input, |ctx| {
                egui::CentralPanel::default()
                    .show(ctx, |ui| drop(files.show(ui, None, true, false)));
            });
            let mut found = out.shapes.iter().filter_map(|s| match &s.shape {
                egui::Shape::Mesh(m) if m.texture_id == id => Some((m.calc_bounds(), s.clip_rect)),
                egui::Shape::Rect(r) if r.fill_texture_id == id => Some((r.rect, s.clip_rect)),
                _ => None,
            });
            found.next().expect("an image")
        };
        let press = |files: &mut Files, x: f32| {
            let pos = area(files).1.min + vec2(x, 21.0);
            let button = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            };
            frame(&ctx, files, vec![egui::Event::PointerMoved(pos)]);
            frame(&ctx, files, vec![button(true)]);
            frame(&ctx, files, vec![button(false)]);
        };
        let (image, view) = area(&mut files);
        assert!((image.height() - view.height()).abs() < 1.0 && image.width() < view.width());
        press(&mut files, 58.0);
        let (image, view) = area(&mut files);
        assert!((image.width() - view.width()).abs() < 1.0 && image.height() > view.height());
        assert!((image.center() - view.center()).length() < 1.0);
        press(&mut files, 20.0);
        let (image, view) = area(&mut files);
        assert!((image.height() - view.height()).abs() < 1.0 && image.width() < view.width());
        assert_eq!(files.viewing.as_ref().unwrap().index, 0);
    }

    #[test]
    fn steps_through_the_large_images() {
        let ctx = egui::Context::default();
        let mut files = Files::default();
        files.folders_loaded(folders());
        files.shown = Shown::Images("M 42".into());
        let list = ["a.fit", "b.fit", "c.fit"];
        let list = list.map(|name| RemoteFile { name: name.into(), size: 1 }).to_vec();
        files.files_loaded("M 42", list);
        files.viewing = Some(Viewing { zoom: 3.0, ..Viewing::new(0, false) });
        let key = |key| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        };
        let load = |name: &str| Action::LoadPicture(format!("M 42/{name}.jpg"));
        assert_eq!(frame(&ctx, &mut files, vec![]), [load("a")]);
        // One at a time: those that are passed quickly are not fetched.
        for _ in 0..5 {
            assert_eq!(frame(&ctx, &mut files, vec![key(egui::Key::ArrowRight)]), []);
        }
        let view = files.viewing.as_ref().unwrap();
        assert_eq!((view.index, view.zoom), (2, 3.0));
        files.picture_loaded("M 42/a.jpg".into(), None);
        assert_eq!(frame(&ctx, &mut files, vec![]), [load("c")]);
        files.picture_loaded("M 42/c.jpg".into(), None);
        assert_eq!(frame(&ctx, &mut files, vec![]), [], "not again");
        frame(&ctx, &mut files, vec![key(egui::Key::Space)]);
        assert!(files.marked.len() == 1 && files.marked.contains("c.fit"));
        frame(&ctx, &mut files, vec![key(egui::Key::Space)]);
        assert!(files.marked.is_empty());
        // Also with the focus on a button, which must not be pressed.
        for _ in 0..3 {
            frame(&ctx, &mut files, vec![key(egui::Key::Tab)]);
            assert!(ctx.memory(|m| m.focused()).is_some());
            let before = files.marked.len();
            frame(&ctx, &mut files, vec![key(egui::Key::Space)]);
            assert_eq!(files.marked.len(), 1 - before);
            assert_eq!(files.viewing.as_ref().map(|v| v.index), Some(2));
        }
        frame(&ctx, &mut files, vec![key(egui::Key::Escape)]);
        assert!(files.viewing.is_none());
    }

    #[test]
    fn bars_mark_the_first_and_the_last_image() {
        let ctx = egui::Context::default();
        let mut files = Files::default();
        files.folders_loaded(folders());
        files.shown = Shown::Images("M 42".into());
        let screen_rect = Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1000.0, 600.0)));
        let input = egui::RawInput { screen_rect, ..Default::default() };
        // The bars, and the view that they are in.
        let mut bars = |count: usize, index: usize| {
            let list = (0..count).map(|i| RemoteFile { name: format!("{i}.fit"), size: 1 });
            files.files_loaded("M 42", list.collect());
            files.viewing = Some(Viewing::new(index, false));
            let mut shapes = Vec::new();
            for _ in 0..2 {
                let out = ctx.run(input.clone(), |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        files.show(ui, None, true, false);
                    });
                });
                shapes = out.shapes;
            }
            let rects = shapes.iter().filter_map(|s| match &s.shape {
                egui::Shape::Rect(r) => Some(r),
                _ => None,
            });
            let view = rects.clone().find(|r| r.fill == IMAGE_BG).unwrap().rect;
            let bars: Vec<Rect> = rects.map(|r| r.rect).filter(|r| r.size() == END_BAR).collect();
            let texts = shapes.iter().filter_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.angle != 0.0 => Some(t),
                _ => None,
            });
            let mut names = Vec::new();
            for t in texts {
                // Turned to the left, it goes up from its position.
                let size = t.galley.size();
                let turned =
                    Rect::from_min_max(t.pos - vec2(0.0, size.x), t.pos + vec2(size.y, 0.0));
                assert!(bars.iter().any(|b| b.contains_rect(turned)), "{turned:?}");
                names.push(t.galley.text().to_owned());
            }
            (view, bars, names.concat())
        };
        let (view, first, name) = bars(3, 0);
        assert_eq!((first.len(), name.as_str()), (1, "Beginning"));
        assert_eq!(first[0].left_center(), view.left_center());
        let (view, end, name) = bars(3, 2);
        assert_eq!((end.len(), name.as_str()), (1, "End"));
        assert_eq!(end[0].right_center(), view.right_center());
        assert!(bars(3, 1).1.is_empty(), "in the middle");
        assert!(bars(1, 0).1.is_empty(), "the only one");
    }

    #[test]
    fn r_and_k_judge_the_large_image_and_go_on() {
        let ctx = egui::Context::default();
        let mut files = Files::default();
        files.folders_loaded(folders());
        files.shown = Shown::Images("M 42".into());
        let list = ["a.fit", "b.fit", "c.fit"];
        let list = list.map(|name| RemoteFile { name: name.into(), size: 1 }).to_vec();
        files.files_loaded("M 42", list);
        files.viewing = Some(Viewing::new(0, false));
        files.marked.insert("b.fit".into());
        let mut press = |key, held: bool, modifiers| {
            let event = |pressed| egui::Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false, // egui finds out by itself
                modifiers,
            };
            if !held {
                frame(&ctx, &mut files, vec![event(false)]);
            }
            frame(&ctx, &mut files, vec![event(true)]);
            let mut marked: Vec<_> = files.marked.iter().map(|n| n[..1].to_string()).collect();
            marked.sort();
            (files.viewing.as_ref().unwrap().index, marked.concat())
        };
        let none = egui::Modifiers::NONE;
        assert_eq!(press(egui::Key::R, false, none), (1, "ab".into()));
        assert_eq!(press(egui::Key::R, true, none), (1, "ab".into()), "held down");
        assert_eq!(press(egui::Key::K, false, egui::Modifiers::CTRL), (1, "ab".into()));
        assert_eq!(press(egui::Key::K, false, none), (2, "a".into()));
        // The last one stays, and R does not undo itself.
        assert_eq!(press(egui::Key::R, false, none), (2, "ac".into()));
        assert_eq!(press(egui::Key::R, false, none), (2, "ac".into()));
        assert_eq!(press(egui::Key::K, false, none), (2, "a".into()));
    }

    #[test]
    fn says_why_there_are_no_folders() {
        for (storage, expected) in [(true, "No images on"), (false, "cannot reach its storage")] {
            let mut files = Files::default();
            files.folders_loaded(vec![]);
            assert!(files.is_empty(), "asks again the next time");
            let out = egui::Context::default().run(Default::default(), |ctx| {
                egui::CentralPanel::default()
                    .show(ctx, |ui| drop(files.show(ui, None, storage, false)));
            });
            let shown = out.shapes.iter().any(|s| match &s.shape {
                egui::Shape::Text(t) => t.galley.text().contains(expected),
                _ => false,
            });
            assert!(shown, "{expected}");
        }
    }

    #[test]
    fn finds_the_single_exposures_of_a_target() {
        let mut all = folders();
        all.push(folder("DeepSky", "M 31 _ M 32_sub", 1));
        let name = |target| subs_of(&all, target).map(|f| f.name.as_str());
        assert_eq!(name("M 42"), Some("M 42_sub"));
        assert_eq!(name("m42"), Some("M 42_sub"));
        assert_eq!(name("M 31 / M 32"), Some("M 31 _ M 32_sub"));
        assert_eq!(name("Lunar_photo"), None, "has only images");
        assert_eq!((name("M 4"), name("M 421"), name("")), (None, None, None));

        let ctx = egui::Context::default();
        let mut files = Files::default();
        assert_eq!(files.seek("M 42".into()), [Action::LoadFolders]);
        assert_eq!(files.folders_loaded(folders()), [Action::LoadFiles("M 42_sub".into())]);
        assert_eq!(files.shown, Shown::Images("M 42_sub".into()));
        frame(&ctx, &mut files, vec![]);
        assert!(!files.reveal);
        files.seek("M 1".into());
        assert_eq!(files.folders_loaded(folders()), []);
        assert_eq!((&files.shown, files.missing.as_deref()), (&Shown::Folders(None), Some("M 1")));
        // Not when something else was opened meanwhile.
        files.seek("M 42".into());
        files.select(Shown::Images("Lunar_photo".into()), &mut Vec::new());
        assert_eq!(files.folders_loaded(folders()), []);
        assert_eq!(files.shown, Shown::Images("Lunar_photo".into()));
    }

    #[test]
    fn explorer_opens_the_share() {
        let ip = std::net::Ipv4Addr::new(192, 168, 1, 20).into();
        assert_eq!(share(ip, None), "\\\\192.168.1.20\\EMMC Images");
        let folder = share(ip, Some("M 42_sub"));
        assert_eq!(folder, "\\\\192.168.1.20\\EMMC Images\\MyWorks\\M 42_sub");
        let ctx = egui::Context::default();
        let mut files = Files::default();
        files.folders_loaded(folders());
        let screen_rect = Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1000.0, 600.0)));
        let find = |files: &mut Files, text: &str| {
            let input = egui::RawInput { screen_rect, ..Default::default() };
            let out = ctx.run(input, |ctx| {
                egui::CentralPanel::default()
                    .show(ctx, |ui| drop(files.show(ui, None, true, false)));
            });
            out.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == text => {
                    Some(t.visual_bounding_rect().center())
                }
                _ => None,
            })
        };
        let press = |files: &mut Files, pos, button| {
            let event = |pressed| egui::Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers: Default::default(),
            };
            frame(&ctx, files, vec![egui::Event::PointerMoved(pos)]);
            frame(&ctx, files, vec![event(true)]);
            let actions = frame(&ctx, files, vec![event(false)]);
            find(files, EXPLORE);
            (actions, find(files, EXPLORE))
        };
        assert_eq!(find(&mut files, EXPLORE), None);
        for (name, folder) in [
            ("All folders", None),
            ("Deep sky", None),
            ("M 42  (1)", Some("M 42")),
            ("Single exposures  (194)", Some("M 42_sub")),
        ] {
            find(&mut files, name);
            let at = find(&mut files, name).expect(name);
            let (actions, menu) = press(&mut files, at, egui::PointerButton::Secondary);
            assert!(actions.is_empty(), "{actions:?}");
            let button = egui::PointerButton::Primary;
            let (actions, menu) = press(&mut files, menu.expect("a menu"), button);
            assert_eq!(actions, [Action::Explore(folder.map(str::to_owned))]);
            assert_eq!((menu, &files.shown), (None, &Shown::Folders(None)), "not opened here");
        }
    }

    /// Press a button in a header.
    fn click(ctx: &egui::Context, files: &mut Files, name: &str) -> Vec<Action> {
        frame(ctx, files, vec![]);
        frame(ctx, files, vec![]);
        let pos = ctx.read_response(egui::Id::new(name)).expect(name).rect.center();
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        frame(ctx, files, vec![egui::Event::PointerMoved(pos)]);
        frame(ctx, files, vec![button(true)]);
        frame(ctx, files, vec![button(false)])
    }

    #[test]
    fn both_headers_can_refresh() {
        let ctx = egui::Context::default();
        let mut files = Files::default();
        for name in [REFRESH, REFRESH_SHOWN] {
            files.folders_loaded(folders());
            assert_eq!(click(&ctx, &mut files, name), [Action::LoadFolders]);
            assert!(files.folders.is_none());
        }
        files.folders_loaded(folders());
        files.select(Shown::Images("Lunar_photo".into()), &mut Vec::new());
        let file = |name: &str| RemoteFile { name: name.into(), size: 1 };
        files.files_loaded("Lunar_photo", vec![file("a.jpg"), file("b.jpg")]);
        files.marked = ["a.jpg".to_owned(), "b.jpg".to_owned()].into();
        // Only the images, and what is selected stays so.
        let actions = click(&ctx, &mut files, REFRESH_SHOWN);
        assert!(actions.contains(&Action::LoadFiles("Lunar_photo".into())), "{actions:?}");
        assert!(!actions.contains(&Action::LoadFolders) && files.files.is_none());
        files.files_loaded("Lunar_photo", vec![file("b.jpg"), file("c.jpg")]);
        assert_eq!(files.marked, ["b.jpg".to_owned()].into());
        let actions = click(&ctx, &mut files, REFRESH);
        assert!(actions.contains(&Action::LoadFolders), "{actions:?}");
        assert!(actions.contains(&Action::LoadFiles("Lunar_photo".into())), "{actions:?}");
        // Beside the label, and before the name of the folder.
        frame(&ctx, &mut files, vec![]);
        let at = |name: &str| ctx.read_response(egui::Id::new(name)).unwrap().rect;
        assert!(at(REFRESH).left() < 90.0 && at(REFRESH_SHOWN).left() > 260.0);
        assert_eq!(at(REFRESH).size(), at(REFRESH_SHOWN).size());
    }

    #[test]
    fn a_folder_opens_from_its_tile() {
        let ctx = egui::Context::default();
        let mut files = Files::default();
        files.folders_loaded(folders());
        frame(&ctx, &mut files, vec![]);
        let pos = egui::pos2(360.0, 150.0); // on the first tile
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        frame(&ctx, &mut files, vec![egui::Event::PointerMoved(pos)]);
        frame(&ctx, &mut files, vec![button(true)]);
        let actions = frame(&ctx, &mut files, vec![button(false)]);
        assert!(actions.contains(&Action::LoadFiles("Lunar_photo".into())), "{actions:?}");
        assert_eq!(files.shown, Shown::Images("Lunar_photo".into()));
    }
}
