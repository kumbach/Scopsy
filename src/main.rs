#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")] // no console window

mod app;
mod catalog;
mod connect;
mod files;
mod live;
mod logfile;
mod night;
mod review;
mod search;
mod session;
mod sky;
mod store;
mod style;
mod tonight;
mod tracking;
mod weather;
mod web;

use std::path::PathBuf;

use eframe::egui;

/// Only for what the user puts there; what the app saves goes to `store`.
fn exe_dir_file(name: &str) -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join(name)))
        .unwrap_or_else(|| PathBuf::from(name))
}

fn app_icon() -> egui::IconData {
    let image = image::load_from_memory(include_bytes!("../icon.ico"))
        .expect("icon.ico is a valid image")
        .into_rgba8();
    egui::IconData { width: image.width(), height: image.height(), rgba: image.into_raw() }
}

fn main() -> eframe::Result<()> {
    // Next to the exe only if there is no home folder.
    let old_settings = exe_dir_file("settings.cfg");
    let folder = store::folder();
    let settings = folder.as_ref().map_or(old_settings.clone(), |f| f.join("settings.cfg"));
    if let Err(e) = store::adopt_settings(&old_settings, &settings) {
        eprintln!("could not copy the earlier settings: {e}");
    }
    let title_bar = std::fs::read_to_string(&settings).map_or(true, |s| app::has_title_bar(&s));
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1400.0, 850.0])
            .with_min_inner_size([1000.0, 600.0])
            .with_decorations(title_bar)
            .with_icon(app_icon()),
        persistence_path: Some(settings),
        ..Default::default()
    };
    eframe::run_native(
        "Scopsy",
        options,
        Box::new(|cc| Ok(Box::new(app::App::new(&cc.egui_ctx, cc.storage, folder)))),
    )
}
