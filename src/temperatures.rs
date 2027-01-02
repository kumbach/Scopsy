//! The temperatures of the last hour, drawn as faint lines beside their readings.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use eframe::egui::{self, pos2, vec2, Color32, Rect, Stroke};

const SHOWN: Duration = Duration::from_secs(60 * 60);
/// One point for so long is enough for a line this small.
const STEP: Duration = Duration::from_secs(30);
/// Longer without a report, and the line has a gap.
const GAP: Duration = Duration::from_secs(150);
/// Smaller changes than this many degrees do not fill the height.
const SPAN: f64 = 2.0;
/// What the arrows on the web page compare with.
const RECENT: Duration = Duration::from_secs(5 * 60);
/// A smaller change than this many degrees in that time is none.
const CHANGED: f64 = 0.2;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Change {
    Up,
    Down,
}

impl Change {
    pub fn name(self) -> &'static str {
        match self {
            Change::Up => "up",
            Change::Down => "down",
        }
    }
}

struct Point {
    at: Instant,
    scope: Option<f64>,
    sensor: Option<f64>,
}

#[derive(Default)]
pub struct Temperatures(VecDeque<Point>);

impl Temperatures {
    pub fn add(&mut self, at: Instant, scope: Option<f64>, sensor: Option<f64>) {
        match self.0.back_mut() {
            Some(last) if at.duration_since(last.at) < STEP => {
                last.scope = scope.or(last.scope);
                last.sensor = sensor.or(last.sensor);
            }
            _ => self.0.push_back(Point { at, scope, sensor }),
        }
        while self.0.front().is_some_and(|p| at.duration_since(p.at) > SHOWN) {
            self.0.pop_front();
        }
    }

    /// Of the scope and the sensor in the last 5 minutes. Nothing if steady or not
    /// known for that long.
    pub fn changes(&self, now: Instant) -> (Option<Change>, Option<Change>) {
        let of = |t: fn(&Point) -> Option<f64>| {
            let known = |p: &Point| Some((now.duration_since(p.at), t(p)?));
            let mut newest_first = self.0.iter().rev().filter_map(known);
            let (_, last) = newest_first.next().filter(|(age, _)| *age <= GAP)?;
            let before = newest_first.find(|(age, _)| *age >= RECENT);
            let change = last - before.filter(|(age, _)| *age <= RECENT + GAP)?.1;
            // The telescope reports tenths, which are not exact here.
            (change.abs() > CHANGED - 1e-6).then_some(if change > 0.0 {
                Change::Up
            } else {
                Change::Down
            })
        };
        (of(|p| p.scope), of(|p| p.sensor))
    }

    pub fn scope(&self, now: Instant) -> Vec<Vec<(f32, f32)>> {
        lines(self.0.iter().map(|p| (now.duration_since(p.at), p.scope)))
    }

    pub fn sensor(&self, now: Instant) -> Vec<Vec<(f32, f32)>> {
        lines(self.0.iter().map(|p| (now.duration_since(p.at), p.sensor)))
    }
}

/// The parts of a line without gaps, from an hour ago at 0 to now at 1, and from the
/// lowest temperature at 0 to the highest at 1.
fn lines(points: impl Iterator<Item = (Duration, Option<f64>)>) -> Vec<Vec<(f32, f32)>> {
    let points: Vec<_> =
        points.filter(|p| p.0 <= SHOWN).filter_map(|(age, t)| Some((age, t?))).collect();
    let low = points.iter().map(|p| p.1).fold(f64::INFINITY, f64::min);
    let high = points.iter().map(|p| p.1).fold(f64::NEG_INFINITY, f64::max);
    let (middle, span) = ((low + high) / 2.0, (high - low).max(SPAN));
    let mut parts: Vec<Vec<_>> = Vec::new();
    let mut last = None;
    for (age, t) in points {
        if last.is_none_or(|last: Duration| last - age > GAP) {
            parts.push(Vec::new());
        }
        last = Some(age);
        let x = 1.0 - age.as_secs_f32() / SHOWN.as_secs_f32();
        let y = ((t - middle) / span + 0.5) as f32;
        parts.last_mut().expect("just added").push((x, y));
    }
    parts
}

/// From the left of the area, also while there is less than an hour to show.
pub fn draw(p: &egui::Painter, area: Rect, lines: &[Vec<(f32, f32)>]) {
    let area = area.shrink2(vec2(0.0, 3.0));
    let first = lines.first().and_then(|l| l.first()).map_or(0.0, |p| p.0);
    let at = |&(x, y): &(f32, f32)| {
        pos2(area.left() + (x - first) * area.width(), area.bottom() - y * area.height())
    };
    for line in lines.iter().filter(|l| l.len() > 1) {
        let stroke = Stroke::new(1.0_f32, Color32::from_gray(105));
        p.add(egui::Shape::line(line.iter().map(at).collect(), stroke));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_with_five_minutes_ago() {
        let start = Instant::now();
        let at = |s: u64| start + Duration::from_secs(s);
        let mut t = Temperatures::default();
        assert_eq!(t.changes(start), (None, None));
        for s in (0..=600).step_by(30) {
            // Up and then steady; steady and then down.
            t.add(
                at(s),
                Some(20.0 + s.min(300) as f64 / 300.0),
                Some(if s < 600 { 10.0 } else { 9.8 }),
            );
            match s {
                270 => assert_eq!(t.changes(at(s)), (None, None), "not known for long enough"),
                300 => assert_eq!(t.changes(at(s)), (Some(Change::Up), None)),
                _ => {}
            }
        }
        assert_eq!(t.changes(at(600)), (None, Some(Change::Down)));
        assert_eq!(t.changes(at(900)), (None, None), "no reports any more");
        t.add(at(1800), Some(5.0), None);
        assert_eq!(t.changes(at(1800)), (None, None), "nothing to compare with");
    }

    #[test]
    fn keeps_the_last_hour() {
        let start = Instant::now();
        let at = |s: u64| start + Duration::from_secs(s);
        let mut t = Temperatures::default();
        assert!(t.scope(start).is_empty());
        // As the reports come, for 90 minutes. The sensor cannot always be read.
        for s in (0..=5400).step_by(3) {
            t.add(at(s), Some(20.0 + s as f64 / 540.0), (s % 2 == 0).then_some(10.0));
        }
        assert!((115..=122).contains(&t.0.len()), "{}", t.0.len());
        let (scope, sensor) = (t.scope(at(5400)), t.sensor(at(5400)));
        assert_eq!((scope.len(), sensor.len()), (1, 1), "no gaps");
        let (first, last) = (scope[0][0], *scope[0].last().unwrap());
        assert!(first.0 < 0.02 && first.1 == 0.0, "{first:?}");
        assert!(last.0 > 0.98 && last.1 == 1.0, "{last:?}");
        assert!(sensor[0].iter().all(|p| p.1 == 0.5), "steady is in the middle");
        // Without reports for 10 minutes. A small change stays small.
        let mut t = Temperatures::default();
        for s in [0, 30, 60, 660, 690] {
            t.add(at(s), Some(if s < 300 { 20.0 } else { 20.2 }), None);
        }
        let parts = t.scope(at(690));
        assert_eq!(parts.iter().map(Vec::len).collect::<Vec<_>>(), [3, 2]);
        assert!((parts[1][0].1 - parts[0][0].1 - 0.1).abs() < 1e-3, "{parts:?}");
        assert!(t.sensor(at(690)).is_empty());
    }
}
