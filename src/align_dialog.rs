//! Device Management > Alignment: the bubble level and the polar alignment, drawn
//! as on the Alignment page for phones (`web.html`) and from the same values.

use eframe::egui::{
    self, pos2, vec2, Align2, Color32, FontId, Margin, Pos2, RichText, Sense, Stroke,
};
use serde_json::Value;

use crate::style::{self, DIM, GREEN};
use crate::web::Mount;

/// Below these many degrees it is good enough.
const LEVEL: f64 = 0.5;
const ALIGNED: f64 = 0.5;
/// The edge of the bubble level, and from where it is a tilt on purpose.
const EDGE: f64 = 2.0;
const WEDGE: f64 = 10.0;
const NEARLY: Color32 = Color32::from_rgb(240, 207, 122);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Page {
    Leveling,
    Polar,
}

impl Page {
    pub const ALL: [Page; 2] = [Page::Leveling, Page::Polar];

    pub fn name(self) -> &'static str {
        match self {
            Page::Leveling => "Leveling",
            Page::Polar => "Polar",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Page::Leveling => "Leveling",
            Page::Polar => "Polar Alignment",
        }
    }

    pub fn size(self) -> egui::Vec2 {
        match self {
            Page::Leveling => vec2(440.0, 440.0),
            Page::Polar => vec2(540.0, 410.0),
        }
    }
}

/// `level` is that of [`crate::align::Alignment::level`], and `state` is what the web
/// page has as `alignment`.
pub fn leveling(ui: &mut egui::Ui, level: &Value, state: &Value) {
    let known = (level["angle"].as_f64(), level["x"].as_f64(), level["y"].as_f64());
    let level = match known {
        (Some(angle), Some(x), Some(y)) => Some((angle, x, y)),
        _ => None,
    };
    ui.vertical_centered(|ui| {
        let (area, _) = ui.allocate_exact_size(vec2(236.0, 236.0), Sense::hover());
        let (middle, p) = (area.center(), ui.painter());
        // The drawing of the web page is 112 wide.
        let unit = 116.0 / 56.0;
        let ring = |radius: f32, color| {
            p.circle_stroke(middle, radius * unit, Stroke::new(1.5_f32, color));
        };
        p.circle_filled(middle, 56.0 * unit, Color32::from_gray(20));
        let grid = Color32::from_gray(62);
        p.hline(
            middle.x - 56.0 * unit..=middle.x + 56.0 * unit,
            middle.y,
            Stroke::new(1.5_f32, grid),
        );
        p.vline(
            middle.x,
            middle.y - 56.0 * unit..=middle.y + 56.0 * unit,
            Stroke::new(1.5_f32, grid),
        );
        ring(28.0, grid);
        ring(56.0, Color32::from_gray(110));
        ring(13.0, Color32::from_gray(210));
        if let Some((angle, x, y)) = level.filter(|l| l.0 < WEDGE) {
            let color = if angle <= LEVEL { GREEN } else { NEARLY };
            p.circle_filled(bubble(middle, unit, angle, x, y), 9.0 * unit, color);
        }
        ui.add_space(8.0);
        let good = level.is_some_and(|l| l.0 <= LEVEL);
        let angle = match level {
            Some((angle, ..)) if angle < WEDGE => format!("{angle:.2}°"),
            Some((angle, ..)) => format!("{angle:.1}°"),
            None => "-".into(),
        };
        let color = if good { GREEN } else { Color32::WHITE };
        ui.label(RichText::new(angle).size(30.0).color(color));
        let pole = state["tilt_for_pole"].as_f64().filter(|_| state["eq"] == true);
        let text = match (level, pole) {
            (None, _) => "The level is not known".into(),
            _ if good => "Level".into(),
            (Some((angle, ..)), _) if angle < WEDGE => {
                "Adjust the tripod until the bubble is in the middle".into()
            }
            (_, Some(pole)) => {
                format!("Tilted for EQ mode. At your latitude it should be about {pole:.1}°.")
            }
            _ => "Tilted too far for the bubble level".to_owned(),
        };
        ui.label(RichText::new(text).color(DIM));
    });
}

/// The sensor counts up and the drawing down.
fn bubble(middle: Pos2, unit: f32, angle: f64, x: f64, y: f64) -> Pos2 {
    let scale = 47.0 / EDGE.max(angle);
    middle + vec2((x * scale) as f32, (-y * scale) as f32) * unit
}

/// `can` says whether the telescope can do this now, and `note` what it is doing.
/// Returns what it has to do.
pub fn polar(
    ui: &mut egui::Ui,
    state: &Value,
    note: Option<(Color32, String)>,
    can: impl Fn(Mount) -> bool,
) -> Option<Mount> {
    let last = &state["measured"];
    ui.columns(2, |sides| {
        big(&mut sides[0], "Azimuth", turn(last["azimuth"].as_f64()));
        big(&mut sides[1], "Altitude", correction(last["altitude"].as_f64(), "⬆ Raise", "⬇ Lower"));
    });
    ui.add_space(8.0);
    let measured = last["total"].as_f64();
    let total = measured.or(state["accepted"].as_f64());
    let good = total.is_some_and(|t| measured.is_none() || t <= ALIGNED);
    let text = match total {
        None => "Total error: -".into(),
        Some(t) if !good => format!("Total error: {t:.2}°"),
        Some(t) if measured.is_some() => format!("Total error: {t:.2}°, good enough"),
        Some(t) => format!("Total error: {t:.2}°, accepted"),
    };
    let color = if good { GREEN } else { Color32::WHITE };
    centred(ui, 24.0, RichText::new(text).size(18.0).color(color));
    let text = match last["age"].as_u64() {
        _ if state["eq"] == false => {
            "Only for EQ mode. In ALT/AZ mode the level is all it needs.".into()
        }
        Some(age) => format!(
            "Measured {}. Adjust the tripod without moving the arm. Press Done when the error is \
             small enough.",
            if age < 60 { format!("{age} s ago") } else { format!("{} min ago", age / 60) }
        ),
        None if state["accepted"].is_number() => "Alignment is done.".into(),
        None => "The telescope moves and measures three points in the sky. Keep its surroundings \
                 clear."
            .to_owned(),
    };
    centred(ui, 38.0, RichText::new(text).color(DIM));
    ui.add_space(4.0);
    let mut chosen = None;
    let eq = state["eq"] == true;
    // Closing the dialog cancels it.
    let rows: [&[(&str, Mount)]; 2] = [
        &[
            ("Polar align", Mount::PolarAlign { restart: true, live: true }),
            ("Re-measure", Mount::PolarAlign { restart: false, live: true }),
        ],
        &[("Done", Mount::EndAlign { accept: true })],
    ];
    for row in rows {
        ui.horizontal(|ui| {
            let size = vec2(140.0, 32.0);
            let gaps = (row.len() - 1) as f32 * ui.spacing().item_spacing.x;
            ui.add_space((ui.available_width() - row.len() as f32 * size.x - gaps) / 2.0);
            for &(name, mount) in row {
                let enabled = can(mount) && (eq || matches!(mount, Mount::EndAlign { .. }));
                let mut button = egui::Button::new(name).min_size(size);
                if enabled && mount == (Mount::EndAlign { accept: true }) {
                    let text = RichText::new(name).color(Color32::WHITE);
                    button = egui::Button::new(text).min_size(size);
                    button = button.fill(Color32::from_rgb(47, 125, 59));
                }
                if ui.add_enabled(enabled, button).clicked() {
                    chosen = Some(mount);
                }
            }
        });
        ui.add_space(2.0);
    }
    let (color, text) = note.unwrap_or_default();
    // It keeps its place, and one line is enough.
    let text = RichText::new(text).size(13.0).color(color);
    ui.allocate_ui(vec2(ui.available_width(), 20.0), |ui| {
        ui.vertical_centered(|ui| ui.add(egui::Label::new(text).truncate()));
    });
    chosen
}

/// Clockwise as seen from above. The azimuth of the telescope counts against the
/// clock, as seen on a real one.
fn turn(degrees: Option<f64>) -> (String, &'static str, bool) {
    correction(degrees, "↺ Turn counterclockwise", "↻ Turn clockwise")
}

/// The telescope tells where the mount points, so the correction is the other way.
fn correction(
    degrees: Option<f64>,
    more: &'static str,
    less: &'static str,
) -> (String, &'static str, bool) {
    match degrees {
        None => ("-".into(), "", false),
        Some(d) if d.abs() < 0.05 => (format!("{:.2}°", d.abs()), "Good", true),
        Some(d) => (format!("{:.2}°", d.abs()), if d > 0.0 { less } else { more }, false),
    }
}

fn big(ui: &mut egui::Ui, name: &str, (value, text, good): (String, &str, bool)) {
    let frame = egui::Frame::none().fill(style::SCREEN_BG).rounding(6.0);
    frame.inner_margin(Margin::symmetric(6.0, 12.0)).show(ui, |ui| {
        let (area, _) = ui.allocate_exact_size(vec2(ui.available_width(), 96.0), Sense::hover());
        let color = if good { GREEN } else { Color32::WHITE };
        for (y, text, size, color) in [
            (8.0, name, 15.0, DIM),
            (48.0, value.as_str(), 46.0, color),
            (88.0, text, 15.0, style::PANEL_TEXT),
        ] {
            let at = pos2(area.center().x, area.top() + y);
            let font = FontId::proportional(size);
            ui.painter().text(at, Align2::CENTER_CENTER, text, font, color);
        }
    });
}

/// In this height, whatever the text is, so that the buttons stay where they are.
fn centred(ui: &mut egui::Ui, height: f32, text: RichText) {
    ui.allocate_ui(vec2(ui.available_width(), height), |ui| {
        ui.set_min_height(height);
        ui.vertical_centered(|ui| ui.label(text));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corrects_the_other_way() {
        let azimuth = |d| correction(d, "more", "less");
        assert_eq!(azimuth(Some(1.234)), ("1.23°".into(), "less", false));
        assert_eq!(azimuth(Some(-0.5)), ("0.50°".into(), "more", false));
        assert_eq!(azimuth(Some(-0.04)), ("0.04°".into(), "Good", true));
        assert_eq!(azimuth(None), ("-".into(), "", false));
        assert_eq!(turn(Some(0.5)).1, "↻ Turn clockwise");
        assert_eq!(turn(Some(-0.5)).1, "↺ Turn counterclockwise");
    }

    #[test]
    fn the_bubble_is_in_the_level() {
        let at = |angle, x, y| bubble(Pos2::ZERO, 1.0, angle, x, y);
        assert_eq!(at(2.0, 2.0, 0.0), pos2(47.0, 0.0), "at the edge");
        assert_eq!(at(1.0, 0.0, 1.0), pos2(0.0, -23.5), "up is up");
        assert_eq!(at(8.0, -8.0, 0.0), pos2(-47.0, 0.0), "never outside");
    }

    #[test]
    fn has_the_arrows() {
        let ctx = egui::Context::default();
        drop(ctx.run(Default::default(), |ctx| {
            let font = FontId::proportional(15.0);
            assert!(ctx.fonts(|f| f.has_glyphs(&font, "↻↺⬆⬇°")));
        }));
    }
}
