//! Help > About, with what Scopsy is built with and from.

use std::sync::{Arc, LazyLock};

use eframe::egui::{self, vec2, Color32, Margin, RichText};

use crate::style::{self, primary, View, DIM};

/// Made by `examples/acknowledgements.rs`.
const ACKNOWLEDGEMENTS: &str = include_str!("../licenses/acknowledgements.txt");
const SUBTITLE: &str = "A desktop application for Seestar telescopes";
const ICON: f32 = 64.0;

/// Titles and texts.
static SECTIONS: LazyLock<Vec<(String, String)>> = LazyLock::new(|| {
    let text = format!("\n{}", ACKNOWLEDGEMENTS.replace('\r', ""));
    let sections = text.split("\n=== ").skip(1);
    let parts = sections.map(|s| s.split_once('\n').unwrap_or((s, "")));
    parts.map(|(title, text)| (title.to_owned(), text.trim().to_owned())).collect()
});

/// While it is open.
#[derive(Default)]
pub struct About {
    icon: Option<egui::TextureHandle>,
}

impl About {
    /// Returns whether to close it.
    pub fn show(&mut self, ctx: &egui::Context, below_menu: f32, view: View, home: &str) -> bool {
        let mut close = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        let icon = self.icon.get_or_insert_with(|| load_icon(ctx, view)).id();
        let height = (ctx.screen_rect().bottom() - below_menu - 40.0).min(640.0);
        style::dialog(ctx, below_menu, vec2(640.0, height), "About", |ui| {
            ui.horizontal(|ui| {
                ui.image((icon, vec2(ICON, ICON)));
                ui.add_space(10.0);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 3.0;
                    ui.label(RichText::new("Scopsy").size(28.0).strong());
                    ui.label(RichText::new(SUBTITLE).size(15.0));
                    ui.horizontal(|ui| {
                        let version = concat!("Version ", env!("CARGO_PKG_VERSION"));
                        ui.label(RichText::new(version).color(DIM));
                        ui.label(RichText::new("·").color(DIM));
                        ui.hyperlink(home);
                    });
                });
            });
            ui.add_space(8.0);
            ui.separator();
            ui.add_space(4.0);
            ui.label(RichText::new("Acknowledgements").size(16.0).strong());
            let text = "Scopsy is made possible by this open-source software and data.";
            ui.label(RichText::new(text).size(13.0).color(DIM));
            ui.add_space(4.0);
            egui::Frame::none()
                .fill(style::SCREEN_BG)
                .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
                .rounding(4.0)
                .inner_margin(Margin { left: 12.0, right: 4.0, top: 8.0, bottom: 8.0 })
                .show(ui, |ui| {
                    // The frame around it, and the buttons.
                    let height = (ui.available_height() - 60.0).max(80.0);
                    egui::ScrollArea::vertical()
                        .auto_shrink(false)
                        .max_height(height)
                        .show(ui, acknowledgements);
                });
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let text = "Free software under the GNU General Public License, version 3";
                ui.label(RichText::new(text).size(12.0).color(DIM));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    close |= ui.add(primary("Close")).clicked();
                });
            });
        });
        close
    }
}

fn acknowledgements(ui: &mut egui::Ui) {
    for (i, (title, text)) in SECTIONS.iter().enumerate() {
        if i > 0 {
            ui.add_space(10.0);
        }
        ui.label(RichText::new(title).size(14.0).strong());
        ui.label(RichText::new(text).size(12.0).color(Color32::from_gray(170)));
    }
}

fn load_icon(ctx: &egui::Context, view: View) -> egui::TextureHandle {
    let icon = crate::app_icon();
    let icon = image::RgbaImage::from_raw(icon.width, icon.height, icon.rgba)
        .expect("as large as it says");
    // For screens of up to 200 %.
    let size = 2 * ICON as u32;
    let icon = image::imageops::resize(&icon, size, size, image::imageops::FilterType::Triangle);
    let size = [size as usize; 2];
    let icon = Arc::new(egui::ColorImage::from_rgba_unmultiplied(size, &icon));
    let icon = egui::ImageData::Color(if view == View::Normal { icon } else { faded(&icon, view) });
    ctx.load_texture("about", icon, egui::TextureOptions::LINEAR)
}

/// In the colour of the view, with what is transparent left so.
fn faded(icon: &egui::ColorImage, view: View) -> Arc<egui::ColorImage> {
    let grey = view.picture(Arc::new(icon.clone()));
    let pixels = icon
        .pixels
        .iter()
        .zip(&grey.pixels)
        .map(|(old, new)| Color32::from_rgba_premultiplied(new.r(), new.g(), new.b(), old.a()));
    Arc::new(egui::ColorImage { size: icon.size, pixels: pixels.collect() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fits_the_smallest_window() {
        let ctx = egui::Context::default();
        style::apply(&ctx);
        let mut about = About::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, crate::window::LEAST);
        let mut frame = || {
            let input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
            ctx.run(input, |ctx| assert!(!about.show(ctx, 38.0, View::Normal, "home")))
        };
        frame();
        let close = frame().shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == "Close" => Some(t.visual_bounding_rect()),
            _ => None,
        });
        assert!(close.is_some_and(|c| c.bottom() < screen.bottom() - 20.0), "{close:?}");
    }

    #[test]
    fn acknowledges_everything_in_use() {
        let text = |title: &str| {
            let section = SECTIONS.iter().find(|s| s.0 == title);
            section.unwrap_or_else(|| panic!("{title}")).1.as_str()
        };
        for title in ["seestarpy", "Stellarium", "Open-Meteo", "SQLite", "d3-celestial"] {
            assert!(text(title).contains("https://"), "{title}");
        }
        assert!(text("GNU General Public License").contains("Version 3, 29 June 2007"));
        assert!(SECTIONS
            .iter()
            .any(|s| s.0.starts_with("Licence of ") && s.1.contains("Emil Erner")));

        // Otherwise run `cargo run --example acknowledgements` again.
        let lock = include_str!("../Cargo.lock").replace('\r', "");
        let mut listed = Vec::new();
        for line in text("Libraries").lines().filter(|l| l.ends_with(')')) {
            let mut words = line.split(' ');
            let (name, version) = (words.next().unwrap(), words.next().unwrap());
            let package = format!("name = \"{name}\"\nversion = \"{version}\"\n");
            assert!(lock.contains(&package), "{line} is out of date");
            listed.push(name);
        }
        let used = [include_str!("../Cargo.toml"), include_str!("../seestar/Cargo.toml")];
        for manifest in used {
            let direct = manifest.split("[dependencies]").nth(1).unwrap();
            let direct = direct.lines().skip(1).take_while(|l| !l.starts_with('['));
            for name in direct.filter_map(|l| l.split_once(" = ")).map(|d| d.0) {
                assert!(name == "seestar" || listed.contains(&name), "{name} is missing");
            }
        }
    }
}
