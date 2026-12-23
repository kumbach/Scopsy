#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")] // no console window

mod app;
mod connect;
mod live;
mod night;
mod session;
mod sky;
mod style;
mod tonight;

use std::path::PathBuf;

use eframe::egui;

/// Settings live next to the exe, as in Fitsy.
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
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1400.0, 850.0])
            .with_min_inner_size([1000.0, 600.0])
            .with_icon(app_icon()),
        persistence_path: Some(exe_dir_file("settings.cfg")),
        ..Default::default()
    };
    eframe::run_native(
        "Scopsy - Seestar Control",
        options,
        Box::new(|cc| Ok(Box::new(app::App::new(&cc.egui_ctx, cc.storage)))),
    )
}
