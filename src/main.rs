#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")] // no console window

mod about;
mod align;
mod align_dialog;
mod app;
mod catalog;
mod connect;
mod dome;
mod files;
mod live;
mod logfile;
mod night;
mod review;
mod scripts;
mod search;
mod session;
mod settings;
mod share;
mod sky;
mod store;
mod style;
mod temperatures;
mod tip;
mod tonight;
mod tracking;
mod weather;
mod web;
mod window;

use std::path::PathBuf;

use eframe::egui;

use crate::window::Place;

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
    let (folder, unmoved) = store::folder().unzip();
    let (settings, unread) = match &folder {
        Some(folder) => settings::read(folder, &exe_dir_file("")),
        None => Default::default(),
    };
    let place = Place::load(&settings["window"]);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size(place.size())
            .with_min_inner_size(window::LEAST)
            .with_decorations(false) // the menu bar stands in for the title bar
            .with_icon(app_icon()),
        window_builder: Some(Box::new(move |window| place.put(window))),
        ..Default::default()
    };
    eframe::run_native(
        "Scopsy",
        options,
        Box::new(move |cc| {
            let mut app = app::App::new(&cc.egui_ctx, Some(&settings), folder);
            for problem in [unmoved.flatten(), unread].into_iter().flatten() {
                app.warn(problem);
            }
            app.show_test_notice();
            Ok(Box::new(app))
        }),
    )
}
