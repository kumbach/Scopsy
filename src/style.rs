//! The Fitsy look: dark panels, light grey headers, blue accents.

use std::sync::Arc;

use eframe::egui::{self, Color32, RichText};
use eframe::epaint::shape_transform::adjust_colors;

use crate::tip::Tip;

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
/// Around the capture button while the telescope is stacking.
const CAPTURING: Color32 = Color32::from_rgb(235, 45, 45);
/// In the icon for going to a target.
const ARROW: Color32 = Color32::from_rgb(90, 165, 255);
/// The buttons that move the mount: normal, under the mouse, and pressed. The
/// first and last as on the web page.
const MOVE: [Color32; 3] = [
    Color32::from_rgb(211, 50, 63),
    Color32::from_rgb(226, 72, 84),
    Color32::from_rgb(240, 96, 107),
];
pub const GREEN: Color32 = Color32::from_rgb(110, 200, 120);
pub const DIM: Color32 = Color32::from_gray(150);

pub fn panel_frame(ctx: &egui::Context) -> egui::Frame {
    egui::Frame::side_top_panel(&ctx.style()).fill(PANEL_BG)
}

/// The colours of the whole window.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum View {
    #[default]
    Normal,
    /// These two spare eyes that are used to the dark.
    Red,
    Green,
}

impl View {
    pub const ALL: [View; 3] = [View::Normal, View::Red, View::Green];

    pub fn name(self) -> &'static str {
        match self {
            View::Normal => "Scopsy",
            View::Red => "Red",
            View::Green => "Green",
        }
    }

    pub fn from_name(name: &str) -> Self {
        Self::ALL.into_iter().find(|v| v.name() == name).unwrap_or_default()
    }

    /// The same brightness in one colour. Eyes are far more sensitive to green,
    /// so that is dimmed.
    fn tint(self, c: Color32) -> Color32 {
        // egui replaces this one later, by a colour that is adjusted too.
        if c == Color32::PLACEHOLDER {
            return c;
        }
        let v = brightness(c);
        match self {
            View::Normal => c,
            View::Red => Color32::from_rgba_premultiplied(v, 0, 0, c.a()),
            View::Green => Color32::from_rgba_premultiplied(0, (v as u32 * 7 / 10) as u8, 0, c.a()),
        }
    }

    /// Prepare a picture for being drawn in this view. The colour comes with
    /// the drawing; without this, only that part of the picture would be left.
    pub fn picture(self, picture: Arc<egui::ColorImage>) -> Arc<egui::ColorImage> {
        if self == View::Normal {
            return picture;
        }
        let grey = |&c: &Color32| Color32::from_gray(brightness(c));
        let pixels = picture.pixels.iter().map(grey).collect();
        Arc::new(egui::ColorImage { size: picture.size, pixels })
    }

    /// Recolour all that has been drawn in this frame, on the usual layers and
    /// on the `extra` one.
    pub fn apply(self, ctx: &egui::Context, extra: egui::LayerId) {
        if self == View::Normal {
            return;
        }
        let mut layers: Vec<_> = ctx.memory(|m| m.layer_ids().collect());
        for layer in [egui::LayerId::background(), extra] {
            if !layers.contains(&layer) {
                layers.push(layer);
            }
        }
        ctx.graphics_mut(|graphics| {
            for layer in layers {
                let Some(list) = graphics.get_mut(layer) else { continue };
                for i in 0..list.next_idx().0 {
                    list.mutate_shape(egui::layers::ShapeIdx(i), |s| {
                        adjust_colors(&mut s.shape, move |c| *c = self.tint(*c));
                    });
                }
            }
        });
    }
}

fn brightness(c: Color32) -> u8 {
    ((c.r() as u32 * 299 + c.g() as u32 * 587 + c.b() as u32 * 114) / 1000) as u8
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
    header_row(ui, |ui| {
        header_text(ui, text);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), add_right);
    });
}

pub fn header_text(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).strong().color(Color32::BLACK));
}

/// A header with its parts from left to right.
pub fn header_row(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    ui.add_space(4.0);
    egui::Frame::none()
        .fill(Color32::from_rgb(190, 190, 190))
        .inner_margin(egui::Margin::symmetric(6.0, 2.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(add);
        });
    ui.add_space(2.0);
}

/// A button for the main action of a section.
pub fn primary(text: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(text).color(Color32::WHITE))
        .fill(Color32::from_rgb(30, 95, 185))
}

/// Make the buttons that follow in this `ui` red, for moving the mount.
pub fn move_buttons(ui: &mut egui::Ui) {
    let w = &mut ui.visuals_mut().widgets;
    for (look, fill) in [&mut w.inactive, &mut w.hovered, &mut w.active].into_iter().zip(MOVE) {
        look.weak_bg_fill = fill;
        look.fg_stroke.color = Color32::WHITE;
    }
}

/// An on/off switch with its state next to it, or another `text`. `None` if that is not
/// known.
pub fn switch(ui: &mut egui::Ui, on: Option<bool>, text: Option<&str>) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(62.0, 19.0), egui::Sense::click());
    let lit = on == Some(true);
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Checkbox, ui.is_enabled(), lit, "")
    });
    let slide = ui.ctx().animate_bool(response.id, lit);
    let track = egui::Rect::from_min_size(rect.min + egui::vec2(0.0, 2.0), egui::vec2(28.0, 15.0));
    let fill = match lit {
        true => Color32::from_rgb(45, 140, 65),
        false => Color32::from_gray(if response.hovered() { 95 } else { 78 }),
    };
    let (state, color) = match on {
        Some(true) => ("On", GREEN),
        Some(false) => ("Off", PANEL_TEXT),
        None => ("-", DIM),
    };
    let p = ui.painter();
    p.rect_filled(track, 7.5, fill);
    let x = egui::lerp(track.left() + 7.5..=track.right() - 7.5, slide);
    p.circle_filled(egui::pos2(x, track.center().y), 5.5, Color32::from_gray(235));
    p.text(
        egui::pos2(track.right() + 7.0, track.center().y),
        egui::Align2::LEFT_CENTER,
        text.unwrap_or(state),
        egui::FontId::proportional(15.0),
        color,
    );
    response
}

#[derive(Clone, Copy, PartialEq)]
pub enum Icon {
    /// An arrow that flies to a star.
    Target,
    /// A picture within the corners of a frame.
    Fit,
    /// Arrows to all corners.
    Fill,
    /// Letters in a viewfinder.
    AutoFocus,
    ManualFocus,
    /// A telescope on its tripod.
    Mount,
    /// A pile of frames, with a red border while it grows.
    Capture {
        running: bool,
    },
    /// An arrow that goes back around a star.
    ResetView,
    /// A magnifying glass.
    Find,
    /// A clock.
    Now,
    /// A small QR code.
    QrCode,
}

/// A button that fits in a header, with an arrow that goes round. Its `name` is shown
/// when pointed at, and has to be a different one for every button on the screen.
pub fn refresh_button(ui: &mut egui::Ui, name: &str) -> egui::Response {
    let (_, rect) = ui.allocate_space(egui::vec2(24.0, 18.0));
    let response = ui.interact(rect, egui::Id::new(name), egui::Sense::click());
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), name));
    // On the header itself, in the colour of its text.
    let color = if ui.is_enabled() { Color32::BLACK } else { Color32::from_gray(120) };
    let shade = match () {
        _ if response.is_pointer_button_down_on() => 70,
        _ if response.hovered() => 35,
        _ => 0,
    };
    let p = ui.painter();
    p.rect_filled(rect, 3.0, Color32::from_black_alpha(shade));
    // Clockwise, with the gap at the top right, where the head is.
    let at = |x: f32, y: f32| rect.center() + egui::vec2(x, y);
    let round = |degrees: f32| {
        let (y, x) = degrees.to_radians().sin_cos();
        at(5.5 * x, 5.5 * y)
    };
    let arc = (0..=20).map(|i| round(15.0 + 14.5 * i as f32)).collect();
    p.add(egui::Shape::line(arc, egui::Stroke::new(1.5_f32, color)));
    let head = vec![at(6.8, -7.0), at(6.8, -1.2), at(1.0, -1.2)];
    p.add(egui::Shape::convex_polygon(head, color, egui::Stroke::NONE));
    response.tip(name)
}

/// Text right on the image, with a dark edge so that it can be read on any.
pub fn text_on_image(p: &egui::Painter, at: egui::Pos2, text: &std::sync::Arc<egui::Galley>) {
    for (x, y) in [(-1, -1), (0, -1), (1, -1), (-1, 0), (1, 0), (-1, 1), (0, 1), (1, 1)] {
        let edge = Color32::from_black_alpha(140);
        let at = at + egui::vec2(x as f32, y as f32);
        p.galley_with_override_text_color(at, text.clone(), edge);
    }
    p.galley(at, text.clone(), Color32::WHITE);
}

/// A label of [`text_on_image`], cut off where there is no more room.
pub fn label_on_image(ui: &mut egui::Ui, text: egui::RichText) {
    let label = egui::Label::new(text).truncate().selectable(false);
    let (at, galley, response) = label.layout_in_ui(ui);
    text_on_image(ui.painter(), at, &galley);
    if galley.elided {
        response.tip(galley.text());
    }
}

pub const ICON_BUTTON: egui::Vec2 = egui::vec2(28.0, 26.0);

pub fn icon_button(ui: &mut egui::Ui, icon: Icon) -> egui::Response {
    let (_, response) = ui.allocate_exact_size(ICON_BUTTON, egui::Sense::click());
    draw_icon(ui, response, icon)
}

/// The look of an icon button for what is there already, such as the button of a menu.
pub fn draw_icon(ui: &egui::Ui, response: egui::Response, icon: Icon) -> egui::Response {
    let rect = response.rect;
    let name = match icon {
        Icon::Target => "Goto target",
        Icon::Fit => "Fit to view",
        Icon::Fill => "Fill the view",
        Icon::AutoFocus => "Autofocus",
        Icon::ManualFocus => "Manual focus",
        Icon::Mount => "Mount",
        Icon::Capture { running: false } => "Capture",
        Icon::Capture { running: true } => "Stop the capture",
        Icon::ResetView => "Reset view: show the whole sky",
        Icon::Find => "Find an object",
        Icon::Now => "Now: back to tonight, following the time",
        Icon::QrCode => "QR code of this plan for the Seestar app",
    };
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), name));
    let look = ui.style().interact(&response);
    let p = ui.painter();
    p.rect(rect, look.rounding, look.weak_bg_fill, look.bg_stroke);
    let stroke = egui::Stroke::new(1.5_f32, look.fg_stroke.color);
    let c = rect.center();
    if icon == Icon::ResetView {
        // Counterclockwise, with the gap at the top left, where the head is.
        let round = |degrees: f32| {
            let (y, x) = degrees.to_radians().sin_cos();
            c + egui::vec2(x, y) * 8.5
        };
        let arc = (0..=24).map(|i| round(-120.0 + 12.0 * i as f32)).collect();
        p.add(egui::Shape::line(arc, stroke));
        let color = look.fg_stroke.color;
        let head = [(-9.5, -9.5), (-3.0, -10.8), (-4.8, -4.2)].map(|(x, y)| c + egui::vec2(x, y));
        p.add(egui::Shape::convex_polygon(head.to_vec(), color, egui::Stroke::NONE));
        let star = if ui.is_enabled() { AMBER } else { color };
        for (w, h) in [(1.3, 4.8), (4.8, 1.3)] {
            let ray = [(0.0, -h), (w, 0.0), (0.0, h), (-w, 0.0)];
            let ray = ray.map(|(x, y)| c + egui::vec2(x, y)).to_vec();
            p.add(egui::Shape::convex_polygon(ray, star, egui::Stroke::NONE));
        }
        return response.tip(name);
    }
    if icon == Icon::Now {
        p.circle_stroke(c, 8.5, stroke);
        let hands = [(0.0, -5.5), (0.0, 0.0), (4.0, 2.4)].map(|(x, y)| c + egui::vec2(x, y));
        p.add(egui::Shape::line(hands.to_vec(), stroke));
        return response.tip(name);
    }
    if icon == Icon::QrCode {
        // It grows with its button.
        let scale = rect.height() / ICON_BUTTON.y;
        let place = |x: f32, y: f32, size: f32| {
            let size = egui::Vec2::splat(size * scale);
            egui::Rect::from_center_size(c + egui::vec2(x, y) * scale, size)
        };
        let square = |x, y, size| p.rect_filled(place(x, y, size), 0.0, stroke.color);
        for (x, y) in [(-5.0, -5.0), (5.0, -5.0), (-5.0, 5.0)] {
            p.rect_stroke(place(x, y, 6.5), 0.0, stroke);
            square(x, y, 2.5);
        }
        for (x, y) in [(2.5, 2.5), (7.5, 2.5), (5.0, 5.0), (2.5, 7.5), (7.5, 7.5)] {
            square(x, y, 2.5);
        }
        return response.tip(name);
    }
    if icon == Icon::Find {
        let glass = c + egui::vec2(-2.0, -2.0);
        p.circle_stroke(glass, 5.5, egui::Stroke::new(1.8_f32, stroke.color));
        let handle = [glass + egui::vec2(4.6, 4.6), glass + egui::vec2(10.0, 10.0)];
        p.line_segment(handle, egui::Stroke::new(2.8_f32, stroke.color));
        return response.tip(name);
    }
    if icon == Icon::Mount {
        let line = |a: (f32, f32), b: (f32, f32), width: f32| {
            let stroke = egui::Stroke::new(width, look.fg_stroke.color);
            p.line_segment([c + a.into(), c + b.into()], stroke);
        };
        // The tube with its wider front, the eyepiece, and the legs.
        line((-5.5, -0.5), (3.5, -5.0), 4.5);
        line((3.5, -5.0), (7.5, -7.0), 7.0);
        line((-8.5, 1.0), (-5.5, -0.5), 2.0);
        line((0.0, -2.0), (0.0, 2.5), 2.0);
        for x in [-5.5, 0.0, 5.5] {
            line((0.0, 2.0), (x, 9.5), 1.5);
        }
        return response.tip(name);
    }
    if icon == Icon::Target {
        let shape = |points: &[(f32, f32)], color| {
            let points = points.iter().map(|&(x, y)| c + egui::vec2(x, y)).collect();
            p.add(egui::Shape::convex_polygon(points, color, egui::Stroke::NONE));
        };
        // The rays up and down, and the ones to the sides.
        shape(&[(5.0, -11.5), (7.0, -4.0), (5.0, 3.5), (3.0, -4.0)], AMBER);
        shape(&[(-2.5, -4.0), (5.0, -6.0), (12.5, -4.0), (5.0, -2.0)], AMBER);
        // The shaft and the head.
        shape(&[(-9.8, 8.2), (-4.1, 2.5), (-2.5, 4.1), (-8.2, 9.8)], ARROW);
        shape(&[(1.0, 0.0), (-5.9, 1.4), (-0.4, 6.9)], ARROW);
        return response.tip(name);
    }
    if let Icon::Capture { running } = icon {
        // Seen at an angle: the top one whole, the others by their near edges.
        let at = |x: f32, y: f32| c + egui::vec2(x, y);
        let top = vec![at(0.0, -8.0), at(8.5, -3.5), at(0.0, 1.0), at(-8.5, -3.5)];
        p.add(egui::Shape::convex_polygon(top, look.fg_stroke.color, egui::Stroke::NONE));
        for y in [0.5, 4.0] {
            let edge = vec![at(-8.5, y), at(0.0, y + 4.5), at(8.5, y)];
            p.add(egui::Shape::line(edge, stroke));
        }
        if running {
            p.rect_stroke(rect, look.rounding, egui::Stroke::new(2.0_f32, CAPTURING));
        }
        return response.tip(name);
    }
    let letters = match icon {
        Icon::AutoFocus => Some("AF"),
        Icon::ManualFocus => Some("MF"),
        _ => None,
    };
    // Half the size of the frame, wider around letters, and its arms.
    let (w, h, arm) = if letters.is_some() { (10.5, 9.0, 3.5) } else { (8.0, 8.0, 3.5) };
    for (x, y) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
        let at = |right: f32, down: f32| c + egui::vec2(x * right, y * down);
        p.add(egui::Shape::line(vec![at(w - arm, h), at(w, h), at(w, h - arm)], stroke));
        if icon == Icon::Fill {
            p.line_segment([at(2.5, 2.5), at(8.0, 8.0)], stroke);
        }
    }
    if icon == Icon::Fit {
        let picture = egui::Rect::from_center_size(c, egui::vec2(6.0, 9.0));
        p.rect_filled(picture, 1.0, look.fg_stroke.color);
    }
    if let Some(letters) = letters {
        let font = egui::FontId::proportional(11.0);
        p.text(c, egui::Align2::CENTER_CENTER, letters, font, look.fg_stroke.color);
    }
    response.tip(name)
}

/// A button with a pencil, drawn because the fonts have no good one.
pub fn pencil_button(ui: &mut egui::Ui, name: &str) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(28.0, 26.0), egui::Sense::click());
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), name));
    let look = ui.style().interact(&response);
    let p = ui.painter();
    p.rect(rect, look.rounding, look.weak_bg_fill, look.bg_stroke);
    // Along the pencil from its point, and across it.
    let point = rect.center() + egui::vec2(-6.5, 6.5);
    let at = |along: f32, across: f32| {
        point
            + (egui::vec2(along, -along) + egui::vec2(across, across))
                * std::f32::consts::FRAC_1_SQRT_2
    };
    let stroke = egui::Stroke::new(1.4_f32, look.fg_stroke.color);
    let outline = [(0.0, 0.0), (4.5, -2.7), (17.5, -2.7), (17.5, 2.7), (4.5, 2.7)];
    let outline = outline.map(|(along, across)| at(along, across)).to_vec();
    p.add(egui::Shape::closed_line(outline, stroke));
    p.line_segment([at(14.0, -2.7), at(14.0, 2.7)], stroke);
    response.tip(name)
}

/// A button with a dustbin, of the size of the one with the pencil.
pub fn bin_button(ui: &mut egui::Ui, name: &str) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(28.0, 26.0), egui::Sense::click());
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), name));
    let look = ui.style().interact(&response);
    let p = ui.painter();
    p.rect(rect, look.rounding, look.weak_bg_fill, look.bg_stroke);
    let stroke = egui::Stroke::new(1.4_f32, look.fg_stroke.color);
    let line = |points: &[(f32, f32)]| {
        let points = points.iter().map(|&(x, y)| rect.center() + egui::vec2(x, y)).collect();
        p.add(egui::Shape::line(points, stroke));
    };
    // The lid with its handle, the bin, and the ribs on it.
    line(&[(-7.0, -5.0), (7.0, -5.0)]);
    line(&[(-2.5, -5.0), (-2.5, -7.5), (2.5, -7.5), (2.5, -5.0)]);
    line(&[(-5.5, -5.0), (-4.7, 8.0), (4.7, 8.0), (5.5, -5.0)]);
    for x in [-1.7, 1.7] {
        line(&[(x, -2.0), (x, 5.0)]);
    }
    response.tip(name)
}

pub const DELETE_BUTTON: egui::Vec2 = egui::vec2(22.0, 20.0);

/// A red button with a cross exactly in its middle, which a text button does not manage.
pub fn delete_button(ui: &mut egui::Ui, name: &str) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(DELETE_BUTTON, egui::Sense::click());
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), name));
    let look = ui.style().interact(&response);
    let fill = match response.hovered() {
        true => Color32::from_rgb(220, 60, 45),
        false => Color32::from_rgb(180, 40, 30),
    };
    let p = ui.painter();
    p.rect(rect, look.rounding, fill, look.bg_stroke);
    let font = egui::FontId::proportional(11.0);
    let cross = p.layout_no_wrap("✖".into(), font, Color32::WHITE);
    p.galley(rect.center() - cross.mesh_bounds.center().to_vec2(), cross, Color32::WHITE);
    response.tip(name)
}

/// The buttons that Windows has in the title bar.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WindowButton {
    Minimize,
    Maximize,
    Restore,
    Close,
}

pub const WINDOW_BUTTON: egui::Vec2 = egui::vec2(46.0, 34.0);

pub fn window_button(ui: &mut egui::Ui, button: WindowButton) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(WINDOW_BUTTON, egui::Sense::click());
    let name = format!("{button:?}");
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &name));
    let p = ui.painter();
    if response.hovered() {
        let fill = match button {
            WindowButton::Close => Color32::from_rgb(196, 43, 28),
            _ => Color32::from_gray(70),
        };
        p.rect_filled(rect, 0.0, fill);
    }
    let stroke = egui::Stroke::new(1.2_f32, Color32::WHITE);
    let c = rect.center();
    let at = |x: f32, y: f32| c + egui::vec2(x, y);
    match button {
        WindowButton::Minimize => {
            p.line_segment([at(-5.0, 0.0), at(5.0, 0.0)], stroke);
        }
        WindowButton::Maximize => {
            let window = egui::Rect::from_center_size(c, egui::Vec2::splat(10.0));
            p.rect_stroke(window, 1.5, stroke);
        }
        WindowButton::Restore => {
            // One window, and the edges of another behind it.
            let front = egui::Rect::from_min_max(at(-5.0, -3.0), at(3.0, 5.0));
            p.rect_stroke(front, 1.5, stroke);
            let behind = vec![at(-2.5, -5.0), at(5.0, -5.0), at(5.0, 2.5)];
            p.add(egui::Shape::line(behind, stroke));
        }
        WindowButton::Close => {
            p.line_segment([at(-5.0, -5.0), at(5.0, 5.0)], stroke);
            p.line_segment([at(-5.0, 5.0), at(5.0, -5.0)], stroke);
        }
    }
    response.tip(name)
}

/// The button with three lines that opens the main menu.
pub fn hamburger(ui: &mut egui::Ui, contents: impl FnOnce(&mut egui::Ui)) {
    let button = egui::Button::new("").min_size(egui::vec2(34.0, 32.0));
    let response = egui::menu::menu_custom_button(ui, button, contents).response;
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), "Menu")
    });
    let stroke = egui::Stroke::new(2.0_f32, ui.style().interact(&response).fg_stroke.color);
    let c = response.rect.center();
    for y in [-5.0, 0.0, 5.0] {
        ui.painter().hline(c.x - 8.0..=c.x + 8.0, c.y + y, stroke);
    }
}

/// The choice of the filter. Without the light pollution filter the telescope
/// uses its IR-cut filter, so there is no "none".
pub fn filter_list(ui: &mut egui::Ui, id: impl std::hash::Hash, lp_filter: &mut bool) {
    let name = |lp: bool| if lp { "LP" } else { "IR-cut" };
    egui::ComboBox::from_id_salt(id).selected_text(name(*lp_filter)).show_ui(ui, |ui| {
        for lp in [false, true] {
            ui.selectable_value(lp_filter, lp, name(lp));
        }
    });
}

/// A dialog over everything below the menu bar: STOP has to stay within reach.
pub fn dialog(
    ctx: &egui::Context,
    below_menu: f32,
    size: egui::Vec2,
    title: &str,
    contents: impl FnOnce(&mut egui::Ui),
) {
    let screen = ctx.screen_rect().with_min_y(below_menu);
    let area = egui::Area::new(egui::Id::new(title)).order(egui::Order::Foreground);
    area.fixed_pos(screen.min).show(ctx, |ui| {
        ui.allocate_rect(screen, egui::Sense::click_and_drag());
        ui.painter().rect_filled(screen, 0.0, Color32::from_black_alpha(120));
        let rect = egui::Rect::from_center_size(screen.center(), size);
        ui.allocate_new_ui(egui::UiBuilder::new().max_rect(rect), |ui| {
            egui::Frame::window(ui.style()).inner_margin(16.0).show(ui, |ui| {
                ui.heading(title);
                ui.add_space(8.0);
                contents(ui);
            });
        });
    });
}
