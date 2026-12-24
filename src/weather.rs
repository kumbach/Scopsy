//! Temperature and dew point outside, from Open-Meteo (open-meteo.com): free
//! for non-commercial use, without an account. Its data is CC BY 4.0, so the
//! app has to name it.

use std::time::{Duration, Instant};

use serde_json::Value;

use crate::sky::Site;

/// How often the service has something new.
const FRESH: Duration = Duration::from_secs(15 * 60);
const RETRY: Duration = Duration::from_secs(2 * 60);
/// Older than this says nothing about now.
const TOO_OLD: Duration = Duration::from_secs(60 * 60);

/// In degrees Celsius.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Weather {
    pub temperature: f64,
    pub dew_point: f64,
}

impl Weather {
    /// Glass under the open sky gets colder than the air, so dew forms before
    /// the air itself reaches the dew point.
    pub fn dew_is_near(&self) -> bool {
        self.temperature - self.dew_point < 3.0
    }
}

/// The last report, and when to ask for the next.
#[derive(Default)]
pub struct Reports {
    asked: Option<(Site, Instant)>,
    failed: bool,
    last: Option<(Site, Instant, Weather)>,
}

impl Reports {
    /// Is it time to ask? If so, the caller has to.
    pub fn due(&mut self, site: Site, now: Instant) -> bool {
        let wait = if self.failed { RETRY } else { FRESH };
        let due = self.asked.is_none_or(|(s, t)| s != site || now.duration_since(t) >= wait);
        if due {
            self.asked = Some((site, now));
            self.failed = false;
        }
        due
    }

    /// Returns a problem the user has not been told about yet.
    pub fn answer(
        &mut self,
        site: Site,
        now: Instant,
        result: Result<Weather, String>,
    ) -> Option<String> {
        if self.asked.is_none_or(|(s, _)| s != site) {
            return None; // the site was changed meanwhile
        }
        match result {
            Ok(w) => {
                self.last = Some((site, now, w));
                None
            }
            Err(e) => {
                self.failed = true;
                // While the last report is still shown, nothing is missing.
                self.current(site, now).is_none().then_some(e)
            }
        }
    }

    pub fn current(&self, site: Site, now: Instant) -> Option<Weather> {
        let (s, t, w) = self.last?;
        (s == site && now.duration_since(t) < TOO_OLD).then_some(w)
    }
}

/// Two decimals are about a kilometre: enough for the weather, without telling
/// the service exactly where the user is.
fn url(site: Site) -> String {
    format!(
        "https://api.open-meteo.com/v1/forecast?latitude={:.2}&longitude={:.2}\
         &current=temperature_2m,dew_point_2m",
        site.lat, site.lon
    )
}

fn parse(text: &str) -> Option<Weather> {
    let reply: Value = serde_json::from_str(text).ok()?;
    let now = &reply["current"];
    Some(Weather {
        temperature: now["temperature_2m"].as_f64()?,
        dew_point: now["dew_point_2m"].as_f64()?,
    })
}

/// Takes up to ten seconds, so not for the UI thread.
pub fn fetch(site: Site) -> Result<Weather, String> {
    let timeout = Some(Duration::from_secs(10));
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(timeout).build().into();
    let text = agent
        .get(url(site))
        .call()
        .and_then(|mut r| r.body_mut().read_to_string())
        .map_err(|e| e.to_string())?;
    parse(&text).ok_or_else(|| "unexpected answer".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SITE: Site = Site { lat: 51.4769, lon: -0.0005 };
    const COLD: Weather = Weather { temperature: 1.5, dew_point: -2.0 };

    #[test]
    fn reads_the_answer_and_hides_the_exact_place() {
        let text = r#"{"current": {"time": "2026-12-24T03:15", "interval": 900,
            "temperature_2m": 1.5, "dew_point_2m": -2}}"#;
        assert_eq!(parse(text), Some(COLD));
        assert_eq!(parse(r#"{"error": true, "reason": "x"}"#), None);
        assert!(url(SITE).contains("latitude=51.48&longitude=-0.00&"));
        assert!(!COLD.dew_is_near());
        assert!(Weather { dew_point: 0.0, ..COLD }.dew_is_near());
    }

    #[test]
    fn asks_only_when_needed() {
        let mut r = Reports::default();
        let start = Instant::now();
        let at = |minutes: u64| start + Duration::from_secs(minutes * 60);
        assert!(r.due(SITE, at(0)) && !r.due(SITE, at(0)));
        assert_eq!(r.answer(SITE, at(0), Ok(COLD)), None);
        assert_eq!(r.current(SITE, at(1)), Some(COLD));
        assert!(!r.due(SITE, at(14)) && r.due(SITE, at(15)));

        // A failure is retried sooner, and matters once the report is too old.
        assert_eq!(r.answer(SITE, at(15), Err("offline".into())), None);
        assert!(!r.due(SITE, at(16)) && r.due(SITE, at(17)));
        assert_eq!(r.current(SITE, at(60)), None);
        assert!(r.answer(SITE, at(60), Err("offline".into())).is_some());

        // Another site: ask at once, and ignore a late answer for the first.
        let other = Site { lat: 10.0, lon: 10.0 };
        assert!(r.due(other, at(61)));
        r.answer(SITE, at(61), Ok(COLD));
        assert_eq!(r.current(other, at(61)), None);
    }

    #[test]
    #[ignore = "needs the internet"]
    fn asks_open_meteo() {
        let w = fetch(SITE).unwrap();
        assert!(w.temperature.abs() < 50.0 && w.dew_point <= w.temperature + 0.2, "{w:?}");
    }
}
