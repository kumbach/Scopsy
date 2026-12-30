//! What was typed to find an object, and the list of matches below it.

use eframe::egui::text::{LayoutJob, TextWrapping};
use eframe::egui::{self, pos2, vec2, Align2, Color32, FontId, Rect, RichText, Sense, TextFormat};

use crate::catalog::{self, Catalog, Object};
use crate::style::{AMBER, DIM, PANEL_TEXT};
use crate::tip::Tip;

const ROW: f32 = 22.0;

#[derive(Default)]
pub struct Search {
    text: String,
    found: Vec<Object>,
    problem: Option<String>,
}

impl Search {
    /// Search again if the text has changed.
    pub fn update(&mut self, catalog: &Catalog, text: &str) {
        if self.text == text {
            return;
        }
        self.text = text.to_owned();
        (self.found, self.problem) = match catalog.search(text) {
            Ok(found) => (found, None),
            Err(e) => (Vec::new(), Some(e)),
        };
    }

    /// The object that must be meant, if there is no doubt.
    pub fn only(&self) -> Option<Object> {
        catalog::only(&self.found).cloned()
    }

    /// Shows the matches in this `height`. Returns the one that was clicked.
    pub fn list(&self, ui: &mut egui::Ui, height: f32) -> Option<Object> {
        let mut chosen = None;
        let scroll = egui::ScrollArea::vertical().id_salt("matches").auto_shrink(false);
        // Back to the top for another search.
        ui.push_id(&self.text, |ui| {
            scroll.max_height(height).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for o in &self.found {
                    if row(ui, o).clicked() {
                        chosen = Some(o.clone());
                    }
                }
                if self.found.is_empty() {
                    let (text, color) = match &self.problem {
                        Some(problem) => (problem.as_str(), AMBER),
                        None if self.text.trim().is_empty() => {
                            ("Type a designation or a name, such as M 42 or Orion Nebula", DIM)
                        }
                        None => ("Not in the catalog", DIM),
                    };
                    ui.label(RichText::new(text).size(12.0).color(color));
                }
            });
        });
        chosen
    }
}

/// The field to type in, with a button in it to clear it.
pub fn field(ui: &mut egui::Ui, text: &mut String, width: f32) -> egui::Response {
    let margin = egui::Margin { left: 8.0, right: 28.0, top: 7.0, bottom: 7.0 };
    let edit = egui::TextEdit::singleline(text).desired_width(width).margin(margin);
    let mut r = ui.add(edit.hint_text("Designation or name"));
    if text.is_empty() {
        return r;
    }
    // The response is without the margin. As far from the edge as the text is.
    let edge = r.rect.right() + margin.right;
    let place = Rect::from_center_size(pos2(edge - 13.0, r.rect.center().y), vec2(20.0, 20.0));
    let clear = ui
        .interact(place, r.id.with("clear"), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .tip("Clear");
    clear.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), "Clear")
    });
    let color = if clear.hovered() || clear.has_focus() { Color32::WHITE } else { DIM };
    let font = FontId::proportional(13.0);
    ui.painter().text(place.center(), Align2::CENTER_CENTER, "✖", font, color);
    if clear.clicked() {
        text.clear();
        r.mark_changed();
        r.request_focus();
    }
    r
}

/// Designation, name, and the best filter.
fn row(ui: &mut egui::Ui, o: &Object) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
    r.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), &o.designation)
    });
    if r.hovered() || r.has_focus() {
        ui.painter().rect_filled(rect, 3.0, Color32::from_gray(62));
    }
    let filter = if o.lp_filter { "LP" } else { "IR-cut" };
    let at = pos2(rect.right() - 6.0, rect.center().y);
    let small = FontId::proportional(12.0);
    ui.painter().text(at, Align2::RIGHT_CENTER, filter, small.clone(), DIM);

    let mut job = LayoutJob::default();
    let format = |font_id, color| TextFormat { font_id, color, ..Default::default() };
    job.append(&o.designation, 0.0, format(FontId::proportional(14.0), PANEL_TEXT));
    if let Some(name) = o.name.as_ref().filter(|n| **n != o.designation) {
        job.append(name, 10.0, format(small, DIM));
    }
    job.wrap = TextWrapping::truncate_at_width(rect.width() - 58.0);
    let text = ui.fonts(|f| f.layout_job(job));
    let at = pos2(rect.left() + 6.0, rect.center().y - text.size().y / 2.0);
    ui.painter().galley(at, text, PANEL_TEXT);
    r.on_hover_cursor(egui::CursorIcon::PointingHand)
}
