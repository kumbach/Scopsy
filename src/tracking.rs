//! A trend, as below the live view: how the size and number of the stars and the
//! luminance of the exposures develop during a stack.

use std::ops::Range;
use std::time::{Duration, Instant};

use eframe::egui::{self, Align2, Color32, FontId, Pos2, RichText, Stroke};
use seestar::stars::{Measurement, StarSize};
use serde_json::{json, Value};

use crate::night::clock;
use crate::style::{AMBER, DIM, PANEL_BG, PANEL_TEXT};
use crate::tip::Tip;

/// Choices for the minutes between two measurements. 0 is off.
pub const MINUTES: [u64; 6] = [0, 1, 2, 5, 10, 15];
pub const DEFAULT_MINUTES: u64 = 2;

/// Tell the lines apart also with a colour vision deficiency.
const STARS: Color32 = Color32::from_rgb(0x33, 0x8c, 0xed);
const LUMINANCE: Color32 = Color32::from_rgb(0xe7, 0x66, 0x24);
const COUNT: Color32 = Color32::from_rgb(0x00, 0xa8, 0x88);
/// With fewer stars than this at the start, later counts are not compared with them.
const FEWEST: usize = 8;
/// The chart covers at least this change to either side, in percent, so that
/// it does not make a drama of tiny ones.
const LEAST_CHANGE: f64 = 10.0;

/// How soon to try again when there was nothing to measure.
const RETRY: Duration = Duration::from_secs(30);

/// When to fetch and measure the next exposure. Each is about 16 MB, so not
/// too often.
#[derive(Default)]
pub struct Schedule {
    /// The stack that is being measured, so that a late answer about the
    /// previous one is ignored.
    pub stack: u64,
    pub busy: bool,
    /// When the last one was measured, and whether that worked.
    last: Option<(Instant, bool)>,
    /// Why there is nothing to measure.
    pub problem: Option<String>,
}

impl Schedule {
    /// For a new stack: do not wait with the first measurement.
    pub fn restart(&mut self) {
        *self = Schedule { stack: self.stack + 1, ..Default::default() };
    }

    pub fn due(&self, every: Duration) -> bool {
        !self.busy
            && self
                .last
                .is_none_or(|(at, ok)| at.elapsed() >= if ok { every } else { every.min(RETRY) })
    }

    pub fn done(&mut self, problem: Option<String>) {
        self.busy = false;
        self.last = Some((Instant::now(), problem.is_none()));
        self.problem = problem;
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Trend {
    /// With the Unix time of each.
    points: Vec<(i64, Measurement)>,
}

impl Trend {
    pub fn is_empty(&self) -> bool {
        self.points.is_empty()
    }

    pub fn to_json(&self) -> Value {
        let round = |v: f64| (v * 100.0).round() / 100.0;
        let point = |(at, m): &(i64, Measurement)| {
            json!({
                "at": at,
                "star_size": m.stars.map(|s| round(s.pixels)),
                "stars": m.stars.map(|s| s.stars),
                "star_count": m.count,
                "luminance": round(m.luminance),
            })
        };
        self.points.iter().map(point).collect()
    }

    pub fn from_json(v: &Value) -> Self {
        let point = |p: &Value| {
            let stars = p["star_size"].as_f64().zip(p["stars"].as_u64());
            let stars = stars.map(|(pixels, n)| StarSize { pixels, stars: n as usize });
            // Older files only have "stars", which ends at 200.
            let count = p["star_count"].as_u64().map(|n| n as usize);
            let luminance = p["luminance"].as_f64()?;
            Some((p["at"].as_i64()?, Measurement { stars, count, luminance }))
        };
        Trend { points: v.as_array().into_iter().flatten().filter_map(point).collect() }
    }

    pub fn add(&mut self, at: i64, measurement: Measurement) {
        self.points.push((at, measurement));
    }

    /// Star size, luminance and star count, in percent of change since the first
    /// value: they have no scale in common otherwise. Star sizes are missing where
    /// there were no stars.
    fn changes(&self) -> [Vec<Option<f64>>; 3] {
        let change = |value: fn(&Measurement) -> Option<f64>| {
            let first = self.points.iter().find_map(|p| value(&p.1)).unwrap_or(1.0).max(0.01);
            let values = self.points.iter().map(|p| value(&p.1));
            values.map(|v| v.map(|v| (v / first - 1.0) * 100.0)).collect()
        };
        // Under clouds at the start there is nothing to compare with yet.
        let first = self.points.iter().filter_map(|p| p.1.count).find(|&n| n >= FEWEST);
        let count = |n: usize| first.map(|first| (n as f64 / first as f64 - 1.0) * 100.0);
        let counts = self.points.iter().map(|p| p.1.count.and_then(count)).collect();
        [change(|m| m.stars.map(|s| s.pixels)), change(|m| Some(m.luminance)), counts]
    }

    /// What the web page needs to draw the chart: the range in percent, and for
    /// each measurement the seconds since the first and the changes. Also the times of
    /// the first and the last, and the latest number of stars.
    pub fn for_web(&self) -> Option<Value> {
        let (first, last) = (self.points.first()?.0, self.points.last()?.0);
        let changes = self.changes();
        let range = scale(changes.iter().flatten().flatten().copied());
        let round = |c: Option<f64>| c.map(|c| (c * 10.0).round() / 10.0);
        let [sizes, luminances, counts] = &changes;
        let points = self.points.iter().enumerate().map(|(i, p)| {
            json!([p.0 - first, round(sizes[i]), round(luminances[i]), round(counts[i])])
        });
        Some(json!({
            "range": [range.start, range.end],
            "times": [clock(first), clock(last)],
            "stars": self.points.last()?.1.count,
            "points": points.collect::<Vec<_>>(),
        }))
    }

    /// The chart and its legend. Measurements come `every` so often; `note`
    /// says why there are none. The stack may also have ended.
    pub fn show(&self, ui: &mut egui::Ui, every: Duration, note: Option<&str>, running: bool) {
        ui.spacing_mut().item_spacing.y = 4.0;
        self.chart(ui, 104.0, nothing_yet(running));
        ui.horizontal(|ui| {
            legend(ui);
            let now = chrono::Utc::now().timestamp();
            let quiet = |t: i64| now - t > every.as_secs() as i64 * 2 + 30;
            let last_stars = self.points.iter().rev().find(|p| p.1.stars.is_some());
            let late = last_stars.filter(|p| running && quiet(p.0)).map(|p| (now - p.0) / 60);
            let late = late.map(|m| format!("No stars measured for {m} min"));
            let (text, color) = match (note, &late) {
                (Some(note), _) => (note, AMBER),
                (_, Some(late)) => (late.as_str(), AMBER),
                _ if running || self.is_empty() => ("Change since the start of the stack", DIM),
                _ => ("Change since the start of the last stack", DIM),
            };
            ui.add(egui::Label::new(RichText::new(text).size(12.0).color(color)).truncate());
        });
    }

    /// `empty` is shown if there is nothing to draw.
    pub fn chart(&self, ui: &mut egui::Ui, height: f32, empty: &str) {
        let size = egui::vec2(ui.available_width(), height);
        let (area, response) = ui.allocate_exact_size(size, egui::Sense::hover());
        let plot = egui::Rect::from_min_max(
            area.min + egui::vec2(40.0, 7.0),
            area.max - egui::vec2(8.0, 18.0),
        );
        let painter = ui.painter_at(area.intersect(ui.clip_rect()));
        let font = FontId::proportional(11.0);
        let (Some(first), Some(last)) = (self.points.first(), self.points.last()) else {
            let font = FontId::proportional(13.0);
            painter.text(area.center(), Align2::CENTER_CENTER, empty, font, DIM);
            return;
        };
        let changes = self.changes();
        let range = scale(changes.iter().flatten().flatten().copied());
        let total = ((last.0 - first.0) as f32).max(1.0);
        let height = |change: f64| {
            let y = (change - range.start) / (range.end - range.start);
            plot.bottom() - y as f32 * plot.height()
        };
        let across = |at: i64| plot.left() + (at - first.0) as f32 / total * plot.width();

        for change in [range.start, range.end] {
            painter.hline(
                plot.x_range(),
                height(change),
                Stroke::new(1.0_f32, Color32::from_gray(62)),
            );
        }
        // The values at the start, to compare with.
        let ends = [plot.left(), plot.right()].map(|x| Pos2::new(x, height(0.0)));
        let dashes = Stroke::new(1.0_f32, Color32::from_gray(110));
        painter.extend(egui::Shape::dashed_line(&ends, dashes, 4.0, 4.0));
        for change in [range.start, 0.0, range.end] {
            // Not on top of one another.
            if change == 0.0 || (height(change) - height(0.0)).abs() > 12.0 {
                let at = Pos2::new(plot.left() - 6.0, height(change));
                let text = percent(change);
                painter.text(at, Align2::RIGHT_CENTER, text, font.clone(), DIM);
            }
        }
        let below = plot.bottom() + 4.0;
        let left = Pos2::new(plot.left(), below);
        painter.text(left, Align2::LEFT_TOP, clock(first.0), font.clone(), DIM);
        if self.points.len() > 1 {
            let right = Pos2::new(plot.right(), below);
            painter.text(right, Align2::RIGHT_TOP, clock(last.0), font, DIM);
        }

        let near = response.hover_pos().and_then(|p| {
            let distance = |i: &usize| (across(self.points[*i].0) - p.x).abs();
            (0..self.points.len()).min_by(|a, b| distance(a).total_cmp(&distance(b)))
        });
        if let Some(i) = near {
            let x = across(self.points[i].0);
            painter.vline(x, plot.y_range(), Stroke::new(1.0_f32, DIM));
        }
        let place = |i: usize, change: f64| Pos2::new(across(self.points[i].0), height(change));
        let dot = |at: Pos2, color| {
            painter.circle_filled(at, 6.0, PANEL_BG);
            painter.circle_filled(at, 4.0, color);
        };
        // The star size last, on top.
        let lines = changes.iter().zip([STARS, LUMINANCE, COUNT]).rev();
        for (line, color) in lines.clone() {
            let points = line.iter().enumerate().map(|(i, c)| c.map(|c| place(i, c)));
            let points: Vec<_> = points.collect();
            for part in points.split(|p| p.is_none()) {
                let part: Vec<_> = part.iter().copied().flatten().collect();
                match part[..] {
                    [] => {}
                    [alone] => drop(painter.circle_filled(alone, 2.0, color)),
                    _ => drop(painter.add(egui::Shape::line(part, Stroke::new(2.0_f32, color)))),
                }
            }
        }
        for (line, color) in lines {
            for i in [Some(self.points.len() - 1), near].into_iter().flatten() {
                if let Some(change) = line[i] {
                    dot(place(i, change), color);
                }
            }
        }
        if let Some(i) = near {
            let (at, m) = &self.points[i];
            let with = |change: Option<f64>| percent(change.unwrap_or(0.0));
            let stars = m.stars.map_or("no stars".into(), |s| {
                format!("{:.1} px ({})", s.pixels, with(changes[0][i]))
            });
            let count = m.count.map(|n| match changes[2][i] {
                Some(change) => format!("{n} ({})", percent(change)),
                None => n.to_string(),
            });
            let luminance = format!("{:.0} ({})", m.luminance, with(changes[1][i]));
            response.tip_at_pointer(|ui| {
                ui.label(RichText::new(clock(*at)).size(12.0).color(DIM));
                ui.label(RichText::new(format!("Star size: {stars}")).color(PANEL_TEXT));
                if let Some(count) = count {
                    ui.label(RichText::new(format!("Star count: {count}")).color(PANEL_TEXT));
                }
                ui.label(RichText::new(format!("Luminance: {luminance}")).color(PANEL_TEXT));
            });
        }
    }
}

/// Said in place of a chart that is empty, depending on whether a stack is running.
pub fn nothing_yet(running: bool) -> &'static str {
    match running {
        true => "Waiting for the first exposure to measure",
        false => "The trend appears here during a stack",
    }
}

/// Which line is which.
pub fn legend(ui: &mut egui::Ui) {
    for (name, color) in [("Star size", STARS), ("Star count", COUNT), ("Luminance", LUMINANCE)] {
        let (key, _) = ui.allocate_exact_size(egui::vec2(18.0, 14.0), egui::Sense::hover());
        ui.painter().hline(key.x_range(), key.center().y, Stroke::new(3.0_f32, color));
        ui.label(RichText::new(name).size(12.0).color(PANEL_TEXT));
        ui.add_space(12.0);
    }
}

/// What to show of the changes, with the start always in it.
fn scale(changes: impl Iterator<Item = f64>) -> Range<f64> {
    let (low, high) = changes.fold((0.0, 0.0), |(l, h), c| (f64::min(l, c), f64::max(h, c)));
    let spare = 0.08 * (high - low);
    (low - spare).min(-LEAST_CHANGE)..(high + spare).max(LEAST_CHANGE)
}

fn percent(change: f64) -> String {
    match change.round() as i64 {
        0 => "0%".into(),
        c => format!("{c:+}%"),
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    impl Trend {
        pub fn count(&self) -> usize {
            self.points.len()
        }

        /// The latest changes of star size, luminance and star count.
        pub fn latest(&self) -> [Option<f64>; 3] {
            self.changes().map(|c| c.last().copied().flatten())
        }
    }

    pub fn measured(pixels: Option<f64>, luminance: f64) -> Measurement {
        let stars = pixels.map(|pixels| StarSize { pixels, stars: 50 });
        Measurement { stars, count: Some(stars.map_or(0, |s| s.stars)), luminance }
    }

    #[test]
    fn exposures_are_measured_as_often_as_wanted() {
        let every = Duration::from_secs(600);
        let mut s = Schedule::default();
        assert!(s.due(every), "the first one at once");
        s.busy = true;
        assert!(!s.due(every));
        s.done(None);
        let ago = |s| Instant::now().checked_sub(Duration::from_secs(s)).unwrap();
        for (seconds, ok, due) in
            [(590, true, false), (610, true, true), (20, false, false), (40, false, true)]
        {
            s.last = Some((ago(seconds), ok));
            assert_eq!(s.due(every), due, "{seconds} {ok}");
        }
        s.done(Some("no".into()));
        assert!(!s.due(every) && s.problem.is_some());
        s.restart();
        assert!(s.due(every) && s.problem.is_none() && s.stack == 1);
    }

    #[test]
    fn compares_with_the_first_values() {
        let mut t = Trend::default();
        for (pixels, luminance) in [(None, 1000.0), (Some(4.0), 1500.0), (Some(5.0), 900.0)] {
            t.add(0, measured(pixels, luminance));
        }
        let round = |c: Vec<Option<f64>>| c.iter().map(|c| c.map(f64::round)).collect::<Vec<_>>();
        let [stars, luminance, counts] = t.changes().map(round);
        assert_eq!(counts, [Some(-100.0), Some(0.0), Some(0.0)], "not compared with clouds");
        assert_eq!(stars, [None, Some(0.0), Some(25.0)]);
        assert_eq!(luminance, [Some(0.0), Some(50.0), Some(-10.0)]);
        assert_eq!(scale([1.0, -2.0].into_iter()), -10.0..10.0);
        assert_eq!(scale([100.0].into_iter()), -10.0..108.0);
    }

    #[test]
    fn old_files_have_no_star_count() {
        let mut t = Trend::default();
        t.add(5, measured(Some(4.0), 1000.0));
        let mut v = t.to_json();
        assert_eq!(Trend::from_json(&v), t);
        v[0].as_object_mut().unwrap().remove("star_count");
        let old = Trend::from_json(&v);
        assert_eq!(old.latest(), [Some(0.0), Some(0.0), None]);
        assert!(old.for_web().unwrap()["stars"].is_null());
    }

    #[test]
    fn phones_get_the_times_of_the_ends() {
        let mut t = Trend::default();
        let start = 1_700_000_000;
        for at in [start, start + 600, start + 4000] {
            t.add(at, measured(Some(4.0), 1000.0));
        }
        let web = t.for_web().unwrap();
        assert_eq!(web["times"], json!([clock(start), clock(start + 4000)]));
        assert_eq!(web["points"][1][0], 600);
    }

    #[test]
    fn texts_are_short() {
        assert_eq!([-3.2, 0.2, -0.2, 12.0].map(percent), ["-3%", "0%", "0%", "+12%"]);
    }
}
