//! What the Alignment page for phones shows: the level, and how far the mount is
//! from the celestial pole. Nothing is drawn here.

use std::time::{Duration, Instant};

use seestar::{Event, Tilt};
use serde_json::{json, Value};

/// A phone asks for the level every second while it shows it.
const EVERY: Duration = Duration::from_millis(700);
/// Older than this it is not the level any more.
const OLD: Duration = Duration::from_secs(5);

/// The total error, azimuth and altitude in degrees. The last two say where the mount
/// points, not how to correct it.
type Reading = [f64; 3];

fn reading(data: &Value) -> Option<Reading> {
    let number = |key: &str| data.get(key).and_then(Value::as_f64);
    Some([number("total")?, number("x")?, number("y")?])
}

struct Measured {
    at: Instant,
    reading: Reading,
    /// The telescope has not said yet that this measurement is complete.
    early: bool,
}

#[derive(Default)]
pub struct Alignment {
    level: Option<(Instant, Tilt)>,
    /// When it was asked for, until the answer is there.
    asked: Option<Instant>,
    /// It was started for a phone, and measures again until someone ends it.
    live: bool,
    measured: Option<Measured>,
    /// A measurement is complete since the start.
    completed: bool,
    /// The newest result in the steps of the telescope, which repeat it until there is
    /// another one.
    in_steps: Option<Reading>,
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
        self.completed = false;
    }

    /// The error now is good enough. `None` if it is not known.
    pub fn accept(&mut self) -> Option<f64> {
        self.accepted = self.measured.as_ref().map(|m| m.reading[0]);
        self.accepted
    }

    /// It has a result and is measuring again, so its events are not news.
    pub fn repeats(&self) -> bool {
        self.live && self.completed
    }

    /// Keep the result if this event has one. It is already there a few seconds before
    /// the end, while the telescope still says that it is calculating. The telescope can
    /// report the end again: without a result, or with a new one from its gyro.
    pub fn event(&mut self, e: &Event, now: Instant) {
        if !self.live {
            return;
        }
        let (data, early) = match (e.name.as_str(), e.state()) {
            ("EqModePA", Some("complete")) => (&e.data, false),
            ("3PPA", _) => (&e.data["pa_error"], true),
            _ => return,
        };
        let Some(reading) = reading(data) else { return };
        let same = self.measured.as_ref().is_some_and(|m| m.reading == reading);
        if early {
            let repeated = self.in_steps.replace(reading) == Some(reading);
            if same || repeated || !matches!(e.state(), Some("calc3" | "calc4")) {
                return;
            }
        } else {
            self.completed = true;
            // The end of this one does not make it newer.
            if let Some(m) = self.measured.as_mut().filter(|m| same && m.early) {
                m.early = false;
                return;
            }
        }
        self.measured = Some(Measured { at: now, reading, early });
    }

    /// The newest result with its age in seconds, while an alignment is `running`.
    pub fn measured(&self, running: bool, now: Instant) -> Value {
        match &self.measured {
            Some(m) if running => json!({
                "total": m.reading[0],
                "azimuth": m.reading[1],
                "altitude": m.reading[2],
                "age": now.duration_since(m.at).as_secs(),
            }),
            _ => Value::Null,
        }
    }

    pub fn accepted(&self) -> Option<f64> {
        self.accepted
    }
}

/// When to measure again. After a result the telescope follows the tripod with its gyro
/// and reports new ones by itself, about every second, until a measurement is started.
/// A gyro drifts, so a measurement has to confirm where the tripod came to rest.
pub struct Gyro {
    /// There was a result of the gyro, so silence means that nothing moves.
    works: bool,
    /// The tripod has moved since the measurement.
    moved: bool,
    last: Option<Reading>,
    /// Of the measurement or the last movement.
    since: Instant,
    patience: Duration,
}

impl Gyro {
    /// In degrees. Less than this is noise.
    const MOVED: f64 = 0.01;
    /// After a movement.
    const AT_REST: Duration = Duration::from_secs(4);
    /// While nothing moves.
    const STILL: Duration = Duration::from_secs(60);
    /// As long as it is not known whether the gyro works. First there is time to start
    /// turning the tripod, then it must not delay the measurements much.
    const FIRST: Duration = Duration::from_secs(10);
    const UNKNOWN: Duration = Duration::from_secs(3);

    pub fn new(now: Instant) -> Self {
        let (works, moved, last) = (false, false, None);
        Gyro { works, moved, last, since: now, patience: Self::FIRST }
    }

    /// A measurement is complete.
    pub fn measured(&mut self, data: &Value, now: Instant) {
        self.patience = match self.last {
            _ if self.works => Self::STILL,
            None => Self::FIRST,
            Some(_) => Self::UNKNOWN,
        };
        (self.last, self.moved, self.since) = (reading(data).or(self.last), false, now);
    }

    /// An event after the measurement.
    pub fn event(&mut self, e: &Event, now: Instant) {
        let ("EqModePA", Some("complete")) = (e.name.as_str(), e.state()) else { return };
        let Some(new) = reading(&e.data) else { return };
        // The same one again is only the end of the measurement, reported twice.
        self.works |= self.last.is_some_and(|last| last != new);
        let far = |last: Reading| (1..3).any(|i| (new[i] - last[i]).abs() > Self::MOVED);
        if self.last.is_none_or(far) {
            (self.last, self.moved, self.since) = (Some(new), true, now);
        }
    }

    /// Whether to measure again now.
    pub fn due(&self, now: Instant) -> bool {
        let patience = if self.moved { Self::AT_REST } else { self.patience };
        now.duration_since(self.since) >= patience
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

    fn event(name: &str, data: Value) -> Event {
        Event { name: name.into(), data }
    }

    fn end(total: f64, x: f64) -> Event {
        event("EqModePA", json!({"state": "complete", "total": total, "x": x, "y": 0.2}))
    }

    #[test]
    fn has_a_result_before_the_end() {
        let step = |state: &str, total: f64| {
            let error = json!({"total": total, "x": -0.3, "y": 0.2});
            event("3PPA", json!({"state": state, "pa_error": error}))
        };
        let start = Instant::now();
        let at = |s: u64| start + Duration::from_secs(s);
        let mut a = Alignment::default();
        a.start(true);
        a.event(&event("3PPA", json!({"state": "calc3"})), at(0));
        assert!(a.measured(true, at(0)).is_null(), "no result yet");
        a.event(&step("calc3", 0.9), at(1));
        assert!(!a.repeats(), "its end is still news");
        a.event(&end(0.9, -0.3), at(3));
        assert!(a.repeats());
        let state = |a: &Alignment, s| {
            let m = a.measured(true, at(s));
            (m["total"].as_f64().unwrap(), m["age"].as_u64().unwrap())
        };
        assert_eq!(state(&a, 4), (0.9, 3), "the end does not make it newer");
        a.event(&end(0.6, -0.3), at(5));
        assert_eq!(state(&a, 5), (0.6, 0), "from the gyro");
        a.event(&step("solve4", 0.9), at(6));
        a.event(&step("calc4", 0.9), at(6));
        assert_eq!(state(&a, 6), (0.6, 1), "still the one before");
        a.event(&step("calc4", 0.4), at(7));
        assert_eq!(state(&a, 8), (0.4, 1));
        a.event(&end(0.4, -0.3), at(9));
        a.event(&end(0.4, -0.3), at(12));
        assert_eq!(state(&a, 12), (0.4, 0), "measured again, with the same result");
    }

    #[test]
    fn measures_again_when_the_tripod_is_at_rest() {
        let start = Instant::now();
        let at = |s: u64| start + Duration::from_secs(s);
        let mut g = Gyro::new(start);
        g.measured(&end(0.9, 0.5).data, at(0));
        // The end, reported twice.
        g.event(&end(0.9, 0.5), at(1));
        assert!(!g.due(at(9)) && g.due(at(10)), "time to start turning");
        // Nothing came from the gyro, so perhaps there is none.
        g.measured(&end(0.9, 0.5).data, at(20));
        assert!(!g.due(at(22)) && g.due(at(23)));
        g.measured(&end(0.9, 0.5).data, at(30));
        for s in 31..50 {
            g.event(&end(0.9, 0.5 - 0.02 * (s - 30) as f64), at(s));
            assert!(!g.due(at(s + 3)), "never while it is being turned");
        }
        // Noise is not a movement.
        g.event(&end(0.9, 0.5 - 0.02 * 19.0 + 0.004), at(51));
        assert!(!g.due(at(52)) && g.due(at(53)));
        g.measured(&end(0.5, 0.1).data, at(60));
        assert!(!g.due(at(119)) && g.due(at(120)), "the gyro is listened to");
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
