//! Where the window was, for the next start.

use eframe::egui::{self, Pos2, Rect, Vec2, ViewportBuilder, ViewportInfo};
use serde_json::{json, Value};

pub const SIZE: Vec2 = egui::vec2(1400.0, 850.0);
pub const LEAST: Vec2 = egui::vec2(1000.0, 600.0);

/// In the units of Windows, whatever the zoom of the app is.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Place {
    /// While neither maximized nor minimized.
    rect: Option<Rect>,
    maximized: bool,
}

impl Place {
    pub fn load(v: &Value) -> Self {
        let number = |key: &str| v[key].as_f64().map(|n| n as f32);
        let rect = (|| {
            let at = egui::pos2(number("x")?, number("y")?);
            Some(Rect::from_min_size(at, egui::vec2(number("width")?, number("height")?)))
        })();
        Place { rect, maximized: v["maximized"].as_bool().unwrap_or(false) }
    }

    pub fn settings(&self) -> Value {
        let mut v = json!({"maximized": self.maximized});
        if let Some(r) = self.rect {
            for (key, n) in [("x", r.min.x), ("y", r.min.y)] {
                v[key] = json!(n.round() as i64);
            }
            for (key, n) in [("width", r.width()), ("height", r.height())] {
                v[key] = json!(n.round() as i64);
            }
        }
        v
    }

    pub fn see(&mut self, window: &ViewportInfo, zoom: f32) {
        let (Some(outer), Some(inner)) = (window.outer_rect, window.inner_rect) else { return };
        // Windows moves a minimized window far away and makes it tiny.
        if window.minimized == Some(true) || inner.width() < 200.0 || inner.height() < 200.0 {
            return;
        }
        self.maximized = window.maximized.unwrap_or(false);
        if !self.maximized {
            let at = (outer.min.to_vec2() * zoom).to_pos2();
            self.rect = Some(Rect::from_min_size(at, inner.size() * zoom));
        }
    }

    pub fn size(&self) -> Vec2 {
        self.rect.map_or(SIZE, |r| r.size().max(LEAST))
    }

    /// To be used once the app knows the real pixels of the screens.
    pub fn put(&self, window: ViewportBuilder) -> ViewportBuilder {
        match self.rect {
            // The middle of the bar at the top, by which it can be moved.
            Some(r) if on_a_screen(r.center_top() + egui::vec2(0.0, 15.0)) => {
                window.with_position(r.min)
            }
            _ => window,
        }
    }
}

/// The screen it was on may be gone.
#[cfg(windows)]
fn on_a_screen(at: Pos2) -> bool {
    #[repr(C)]
    struct Point {
        x: i32,
        y: i32,
    }
    #[link(name = "user32")]
    extern "system" {
        fn GetDpiForSystem() -> u32;
        fn MonitorFromPoint(at: Point, flags: u32) -> isize;
    }
    // SAFETY: both only take and return plain numbers.
    unsafe {
        let scale = GetDpiForSystem() as f32 / 96.0;
        let at = Point { x: (at.x * scale) as i32, y: (at.y * scale) as i32 };
        MonitorFromPoint(at, 0) != 0
    }
}

#[cfg(not(windows))]
fn on_a_screen(_: Pos2) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(rect: Rect, minimized: bool, maximized: bool) -> ViewportInfo {
        ViewportInfo {
            outer_rect: Some(rect),
            inner_rect: Some(rect),
            minimized: Some(minimized),
            maximized: Some(maximized),
            ..Default::default()
        }
    }

    #[test]
    fn a_minimized_or_maximized_window_keeps_its_place() {
        let rect = |x, y, w, h| Rect::from_min_size(egui::pos2(x, y), egui::vec2(w, h));
        let mut place = Place::load(&Value::Null);
        assert_eq!((place, place.size()), (Place::default(), SIZE));
        place.see(&info(rect(100.0, 50.0, 1200.0, 700.0), false, false), 1.0);
        let normal = json!({"x": 100, "y": 50, "width": 1200, "height": 700, "maximized": false});
        assert_eq!(place.settings(), normal);
        assert_eq!(Place::load(&normal), place);
        place.see(&info(rect(-32000.0, -32000.0, 160.0, 28.0), true, false), 1.0);
        place.see(&info(rect(-32000.0, -32000.0, 160.0, 28.0), false, false), 1.0);
        assert_eq!(place.settings(), normal);
        place.see(&info(rect(0.0, 0.0, 1920.0, 1080.0), false, true), 1.0);
        assert_eq!(place.size(), egui::vec2(1200.0, 700.0));
        assert!(Place::load(&place.settings()).maximized);
        place.see(&info(rect(50.0, 25.0, 600.0, 350.0), false, false), 2.0);
        assert_eq!(place.settings(), normal, "zoomed in");
    }

    #[test]
    fn a_window_out_of_sight_comes_back() {
        let at = |x: i64| json!({"x": x, "y": 10, "width": 1200, "height": 700});
        let put = |x| Place::load(&at(x)).put(ViewportBuilder::default()).position;
        assert_eq!(put(900_000), None);
        assert!(put(0).is_some());
    }
}
