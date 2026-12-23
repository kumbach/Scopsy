//! The Fitsy look: dark panels, light grey headers, blue accents.

use eframe::egui::{self, Color32, RichText};

pub const PANEL_BG: Color32 = Color32::from_gray(40);
pub const PANEL_TEXT: Color32 = Color32::from_gray(210);
pub const IMAGE_BG: Color32 = Color32::from_gray(20);
/// The newer screens: background, and panels on it.
pub const SCREEN_BG: Color32 = Color32::from_gray(27);
pub const SIDE_BG: Color32 = Color32::from_gray(36);
/// Warnings, and the Moon.
pub const AMBER: Color32 = Color32::from_rgb(240, 207, 122);
/// The screen being shown.
pub const TAB: Color32 = Color32::from_rgb(31, 95, 180);
pub const BLUE: Color32 = Color32::from_rgb(45, 125, 235);
pub const RED: Color32 = Color32::from_rgb(255, 110, 110);
pub const GREEN: Color32 = Color32::from_rgb(110, 200, 120);
pub const DIM: Color32 = Color32::from_gray(150);

pub fn panel_frame(ctx: &egui::Context) -> egui::Frame {
    egui::Frame::side_top_panel(&ctx.style()).fill(PANEL_BG)
}

/// Dark everywhere, whatever the system theme.
pub fn apply(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    ctx.style_mut(|s| {
        s.visuals.panel_fill = PANEL_BG;
        s.visuals.window_fill = PANEL_BG;
        s.visuals.widgets.noninteractive.fg_stroke.color = PANEL_TEXT;
        s.visuals.widgets.inactive.fg_stroke.color = PANEL_TEXT;
        s.visuals.selection.bg_fill = Color32::from_rgb(0, 92, 128);
        s.spacing.scroll = egui::style::ScrollStyle::solid();
        s.spacing.scroll.bar_width = 10.0;
    });
}

pub fn header(ui: &mut egui::Ui, text: &str, add_right: impl FnOnce(&mut egui::Ui)) {
    ui.add_space(4.0);
    egui::Frame::none()
        .fill(Color32::from_rgb(190, 190, 190))
        .inner_margin(egui::Margin::symmetric(6.0, 2.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new(text).strong().color(Color32::BLACK));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), add_right);
            });
        });
    ui.add_space(2.0);
}

/// A button for the main action of a section.
pub fn primary(text: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(text).color(Color32::WHITE))
        .fill(Color32::from_rgb(30, 95, 185))
}

/// Label and value on one line of a two-column grid.
pub fn row(ui: &mut egui::Ui, label: &str, value: impl Into<Option<String>>) {
    ui.label(RichText::new(label).color(DIM));
    match value.into() {
        Some(value) => ui.label(value),
        None => ui.label(RichText::new("-").color(DIM)),
    };
    ui.end_row();
}
