//! What the Alignment page for phones shows: the level, and how far the mount is
//! from the celestial pole. Nothing is drawn here.

use std::time::{Duration, Instant};

use seestar::{Event, Tilt};
use serde_json::{json, Value};

/// A phone asks for the level every second while it shows it.
const EVERY: Duration = Duration::from_millis(700);
/// Older than this it is not the level any more.
const OLD: Duration = Duration::from_secs(5);

struct Measured {
    at: Instant,
    /// In degrees. The other two say where the mount points, not how to correct it.
    total: f64,
    azimuth: f64,
    altitude: f64,
}

#[derive(Default)]
pub struct Alignment {
    level: Option<(Instant, Tilt)>,
    /// When it was asked for, until the answer is there.
    asked: Option<Instant>,
    /// It was started for a phone, and measures again until someone ends it.
    live: bool,
    measured: Option<Measured>,
    /// The total error that was good enough.
    accepted: Option<f64>,
}

impl Alignment {
    /// Whether the telescope has to be asked for the level now, for a phone that
    /// shows it. One request at a time.
    pub fn ask_level(&mut self, now: Instant) -> bool {
        let fresh = self.level.is_some_and(|(at, _)| now.duration_since(at) < EVERY);
        let due = self.asked.is_none() && !fresh;
        if due {
            self.asked = Some(now);
        }
        due
    }

    pub fn level_answered(&mut self, now: Instant, tilt: Option<Tilt>) {
        self.asked = None;
        self.level = tilt.map(|t| (now, t)).or(self.level);
    }

    /// `null` if it is not known.
    pub fn level(&self, now: Instant) -> Value {
        match self.level {
            Some((at, t)) if now.duration_since(at) < OLD => {
                json!({"angle": t.angle, "x": t.x, "y": t.y})
            }
            _ => Value::Null,
        }
    }

    /// Before an alignment. Earlier results do not count any more.
    pub fn start(&mut self, live: bool) {
        (self.live, self.measured, self.accepted) = (live, None, None);
    }

    /// The error now is good enough. `None` if it is not known.
    pub fn accept(&mut self) -> Option<f64> {
        self.accepted = self.measured.as_ref().map(|m| m.total);
        self.accepted
    }

    /// It has a result and is measuring again, so its events are not news.
    pub fn repeats(&self) -> bool {
        self.live && self.measured.is_some()
    }

    /// Keep the result if this event has one. The telescope can report the end
    /// a second time, without a result.
    pub fn event(&mut self, e: &Event, now: Instant) {
        if !self.live {
            return;
        }
        let number = |key: &str| e.data.get(key).and_then(Value::as_f64);
        let ("EqModePA", Some("complete")) = (e.name.as_str(), e.state()) else { return };
        let (Some(total), Some(azimuth), Some(altitude)) =
            (number("total"), number("x"), number("y"))
        else {
            return;
        };
        self.measured = Some(Measured { at: now, total, azimuth, altitude });
    }

    /// The newest result with its age in seconds, while an alignment is `running`.
    pub fn measured(&self, running: bool, now: Instant) -> Value {
        match &self.measured {
            Some(m) if running => json!({
                "total": m.total,
                "azimuth": m.azimuth,
                "altitude": m.altitude,
                "age": now.duration_since(m.at).as_secs(),
            }),
            _ => Value::Null,
        }
    }

    pub fn accepted(&self) -> Option<f64> {
        self.accepted
    }
}

/// How far the base is tilted when its axis points at the pole.
pub fn tilt_for_pole(latitude: f64) -> f64 {
    90.0 - latitude.abs()
}

/// Where a polar alignment is, from the steps of the telescope.
pub fn step(state: &str) -> Option<&'static str> {
    Some(match state {
        "start" => "measuring point 1 of 3",
        "move1" => "moving to point 2 of 3",
        "delay1" => "measuring point 2 of 3",
        "move2" => "moving to point 3 of 3",
        "delay2" => "measuring point 3 of 3",
        "calc3" | "calc4" => "calculating",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_for_the_level_once_at_a_time() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut a = Alignment::default();
        assert!(a.level(start).is_null());
        assert!(a.ask_level(at(0)) && !a.ask_level(at(3000)), "still waiting");
        a.level_answered(at(3000), Some(Tilt { angle: 0.5, x: 0.1, y: -0.4 }));
        assert_eq!(a.level(at(3100)), json!({"angle": 0.5, "x": 0.1, "y": -0.4}));
        assert!(!a.ask_level(at(3100)) && a.ask_level(at(4000)));
        a.level_answered(at(4100), None);
        assert!(!a.level(at(4100)).is_null() && a.level(at(9000)).is_null(), "too old");
    }

    #[test]
    fn has_the_newest_result_while_it_runs() {
        let event = |state: &str, total: Option<f64>| Event {
            name: "EqModePA".into(),
            data: json!({"Event": "EqModePA", "state": state, "total": total, "x": -0.3, "y": 0.2}),
        };
        let mut a = Alignment::default();
        let now = Instant::now();
        a.event(&event("complete", Some(0.9)), now);
        assert!(a.measured(true, now).is_null(), "not one of ours");
        a.start(true);
        a.event(&event("start", None), now);
        a.event(&event("cancel", Some(0.9)), now);
        a.event(&event("complete", None), now);
        assert!(a.measured(true, now).is_null() && !a.repeats() && a.accept().is_none());
        a.event(&event("complete", Some(0.9)), now);
        a.event(&event("complete", Some(0.4)), now);
        a.event(&event("complete", None), now);
        let newest = json!({"total": 0.4, "azimuth": -0.3, "altitude": 0.2, "age": 3});
        assert_eq!(a.measured(true, now + Duration::from_secs(3)), newest);
        assert!(a.measured(false, now).is_null() && a.repeats());
        assert_eq!((a.accept(), a.accepted()), (Some(0.4), Some(0.4)));
        a.start(true);
        assert!(a.measured(true, now).is_null() && a.accepted().is_none());
        assert!((tilt_for_pole(47.5) - 42.5).abs() < 1e-9 && tilt_for_pole(-30.0) == 60.0);
    }
}
