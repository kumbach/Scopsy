//! Coordinate text, and where things are in the sky.

/// Parse `5.683`, `05:40:59`, `5h 40m 59s` or `-02 27 30` into a number.
pub fn parse_sexagesimal(text: &str) -> Option<f64> {
    let text = text.trim().replace('\u{2212}', "-"); // typographic minus
    let (sign, rest) = match text.strip_prefix('-') {
        Some(rest) => (-1.0, rest),
        None => (1.0, text.strip_prefix('+').unwrap_or(&text)),
    };
    let separators = [' ', ':', 'h', 'm', 's', 'd', '°', '\'', '"', '′', '″'];
    let parts: Vec<f64> = rest
        .split(separators)
        .filter(|p| !p.is_empty())
        .map(|p| p.parse::<f64>().ok().filter(|v| v.is_finite() && *v >= 0.0))
        .collect::<Option<_>>()?;
    if parts.is_empty() || parts.len() > 3 || parts[1..].iter().any(|&v| v >= 60.0) {
        return None;
    }
    let value = parts.iter().rev().fold(0.0, |acc, v| acc / 60.0 + v);
    Some(sign * value)
}

/// RA (hours) and Dec (degrees) from the two text boxes.
pub fn parse_target(ra: &str, dec: &str) -> Result<(f64, f64), &'static str> {
    let ra = parse_sexagesimal(ra)
        .filter(|v| (0.0..24.0).contains(v))
        .ok_or("RA must be in hours, like 05:40:59 or 5.683")?;
    let dec = parse_sexagesimal(dec)
        .filter(|v| (-90.0..=90.0).contains(v))
        .ok_or("Dec must be in degrees, like -02:27:30 or -2.458")?;
    Ok((ra, dec))
}

fn sexagesimal(value: f64, first: &str) -> String {
    let total = (value.abs() * 3600.0).round() as u64;
    format!("{:02}{first} {:02}m {:02}s", total / 3600, total / 60 % 60, total % 60)
}

pub fn format_ra(hours: f64) -> String {
    // Rounding up to 24h should read as 0h.
    let hours = if (hours * 3600.0).round() >= 86_400.0 { 0.0 } else { hours };
    sexagesimal(hours, "h")
}

pub fn format_dec(degrees: f64) -> String {
    format!("{}{}", if degrees < 0.0 { '-' } else { '+' }, sexagesimal(degrees, "°"))
}

/// The Sun's RA (hours) and Dec (degrees), good to about 0.02 degrees.
pub fn sun_position(unix_seconds: f64) -> (f64, f64) {
    let days = unix_seconds / 86_400.0 - 10_957.5; // since J2000
    let mean_longitude = 280.460 + 0.985_647_4 * days;
    let g = (357.528 + 0.985_600_3 * days).to_radians();
    let longitude = (mean_longitude + 1.915 * g.sin() + 0.020 * (2.0 * g).sin()).to_radians();
    let tilt = (23.439 - 0.000_000_4 * days).to_radians();
    let ra = (tilt.cos() * longitude.sin()).atan2(longitude.cos());
    let dec = (tilt.sin() * longitude.sin()).asin();
    (ra.to_degrees().rem_euclid(360.0) / 15.0, dec.to_degrees())
}

/// Angle in degrees between two (RA hours, Dec degrees) positions.
pub fn separation(a: (f64, f64), b: (f64, f64)) -> f64 {
    let (ra1, d1) = ((a.0 * 15.0).to_radians(), a.1.to_radians());
    let (ra2, d2) = ((b.0 * 15.0).to_radians(), b.1.to_radians());
    let cos = d1.sin() * d2.sin() + d1.cos() * d2.cos() * (ra1 - ra2).cos();
    cos.clamp(-1.0, 1.0).acos().to_degrees()
}

/// A place on Earth in degrees, positive north and east.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Site {
    pub lat: f64,
    pub lon: f64,
}

/// Days since J2000.
fn days(unix_seconds: f64) -> f64 {
    unix_seconds / 86_400.0 - 10_957.5
}

/// Move a catalogue (J2000) position to the equinox of the given time.
pub fn precess((ra, dec): (f64, f64), unix_seconds: f64) -> (f64, f64) {
    let t = days(unix_seconds) / 36_525.0;
    let angle = |a: f64, b: f64| ((a + b * t) * t / 3600.0).to_radians();
    let (zeta, z, theta) =
        (angle(2306.2181, 0.30188), angle(2306.2181, 1.09468), angle(2004.3109, -0.42665));
    let (a, d) = ((ra * 15.0).to_radians() + zeta, dec.to_radians());
    let x = theta.cos() * d.cos() * a.cos() - theta.sin() * d.sin();
    let y = d.cos() * a.sin();
    let sin_dec = theta.sin() * d.cos() * a.cos() + theta.cos() * d.sin();
    let ra = (y.atan2(x) + z).to_degrees().rem_euclid(360.0) / 15.0;
    (ra, sin_dec.clamp(-1.0, 1.0).asin().to_degrees())
}

/// Altitude and azimuth in degrees, without refraction, of a position given
/// for the equinox of the same time.
pub fn altaz((ra, dec): (f64, f64), site: Site, unix_seconds: f64) -> (f64, f64) {
    let sidereal = 280.460_618_37 + 360.985_647_366_29 * days(unix_seconds) + site.lon;
    let hour_angle = (sidereal - ra * 15.0).to_radians();
    let (lat, dec) = (site.lat.to_radians(), dec.to_radians());
    let sin_alt = lat.sin() * dec.sin() + lat.cos() * dec.cos() * hour_angle.cos();
    let az = (-dec.cos() * hour_angle.sin())
        .atan2(dec.sin() * lat.cos() - dec.cos() * hour_angle.cos() * lat.sin());
    (sin_alt.clamp(-1.0, 1.0).asin().to_degrees(), az.to_degrees().rem_euclid(360.0))
}

pub fn sun_altitude(site: Site, unix_seconds: f64) -> f64 {
    altaz(sun_position(unix_seconds), site, unix_seconds).0
}

/// The Moon's ecliptic longitude, latitude and parallax in degrees, from the
/// Astronomical Almanac's short series. Good to about 0.3 degrees.
fn moon_ecliptic(unix_seconds: f64) -> (f64, f64, f64) {
    let t = days(unix_seconds) / 36_525.0;
    let arg = |a: f64, b: f64| (a + b * t).to_radians();
    let (m, e, d, m2) = (
        arg(135.0, 477_198.87),
        arg(259.3, -413_335.36),
        arg(235.7, 890_534.22),
        arg(269.9, 954_397.74),
    );
    let longitude = 218.32 + 481_267.881 * t + 6.29 * m.sin() - 1.27 * e.sin()
        + 0.66 * d.sin()
        + 0.21 * m2.sin()
        - 0.19 * arg(357.5, 35_999.05).sin()
        - 0.11 * arg(186.5, 966_404.03).sin();
    let latitude = 5.13 * arg(93.3, 483_202.02).sin() + 0.28 * arg(228.2, 960_400.89).sin()
        - 0.28 * arg(318.3, 6_003.15).sin()
        - 0.17 * arg(217.6, -407_332.21).sin();
    let parallax =
        0.9508 + 0.0518 * m.cos() + 0.0095 * e.cos() + 0.0078 * d.cos() + 0.0028 * m2.cos();
    (longitude.rem_euclid(360.0), latitude, parallax)
}

/// The Moon's RA (hours) and Dec (degrees), seen from the Earth's centre.
pub fn moon_position(unix_seconds: f64) -> (f64, f64) {
    let (longitude, latitude, _) = moon_ecliptic(unix_seconds);
    let (l, b) = (longitude.to_radians(), latitude.to_radians());
    let tilt = (23.439 - 0.000_000_4 * days(unix_seconds)).to_radians();
    let y = b.cos() * l.sin() * tilt.cos() - b.sin() * tilt.sin();
    let sin_dec = b.cos() * l.sin() * tilt.sin() + b.sin() * tilt.cos();
    let ra = y.atan2(b.cos() * l.cos()).to_degrees().rem_euclid(360.0) / 15.0;
    (ra, sin_dec.asin().to_degrees())
}

/// The Moon is close enough that standing on the surface lowers it by up to a
/// degree.
pub fn moon_altitude(site: Site, unix_seconds: f64) -> f64 {
    let alt = altaz(moon_position(unix_seconds), site, unix_seconds).0;
    alt - moon_ecliptic(unix_seconds).2 * alt.to_radians().cos()
}

/// Lit fraction of the Moon from 0 to 1, and whether it is growing.
pub fn moon_phase(unix_seconds: f64) -> (f64, bool) {
    let elongation = separation(moon_position(unix_seconds), sun_position(unix_seconds));
    let sun_longitude = 280.460 + 0.985_647_4 * days(unix_seconds);
    let ahead = (moon_ecliptic(unix_seconds).0 - sun_longitude).rem_euclid(360.0);
    ((1.0 - elongation.to_radians().cos()) / 2.0, ahead < 180.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parsing() {
        for (text, want) in [
            ("5.683", 5.683),
            ("05:40:59", 5.683_055_6),
            ("5h 40m 59s", 5.683_055_6),
            ("-02 27 30", -2.458_333_3),
            ("-00:30:00", -0.5),
            ("+41°16′09″", 41.269_166_7),
        ] {
            let got = parse_sexagesimal(text).unwrap();
            assert!((got - want).abs() < 1e-6, "{text}: {got}");
        }
        for text in ["", "abc", "5:61", "1:2:3:4", "--5", "5:-3", "nan"] {
            assert_eq!(parse_sexagesimal(text), None, "{text}");
        }
        assert!(parse_target("85.2", "0").is_err()); // degrees typed as hours
    }

    #[test]
    fn formatting() {
        assert_eq!(format_ra(5.683_055_6), "05h 40m 59s");
        assert_eq!(format_ra(23.999_999_9), "00h 00m 00s");
        assert_eq!(format_dec(-0.5), "-00° 30m 00s");
    }

    #[test]
    fn sun() {
        // 2000 March equinox, 20 March 07:35 UT: the Sun is at 0h, 0 degrees.
        let equinox = sun_position(953_537_700.0);
        assert!(separation(equinox, (0.0, 0.0)) < 0.05, "{equinox:?}");
        // 2026 June solstice, 21 June 08:24 UT: 6h, +23.44.
        let solstice = sun_position(1_782_030_240.0);
        assert!(separation(solstice, (6.0, 23.44)) < 0.4, "{solstice:?}");
        assert!((separation((0.0, 0.0), (6.0, 0.0)) - 90.0).abs() < 1e-9);
    }

    #[test]
    fn altitudes_match_astropy() {
        let r: serde_json::Value =
            serde_json::from_str(include_str!("../docs/design/altitude_reference.json")).unwrap();
        let site = Site {
            lat: r["site"]["lat"].as_f64().unwrap(),
            lon: r["site"]["lon"].as_f64().unwrap(),
        };
        for (i, utc) in r["utc"].as_array().unwrap().iter().enumerate() {
            let time = chrono::DateTime::parse_from_rfc3339(utc.as_str().unwrap()).unwrap();
            let t = time.timestamp() as f64;
            for (name, rows) in r["altaz"].as_object().unwrap() {
                let (alt, az) = (rows[i][0].as_f64().unwrap(), rows[i][1].as_f64().unwrap());
                let ((got_alt, got_az), limit) = match name.as_str() {
                    "Sun" => (altaz(sun_position(t), site, t), 0.05),
                    "Moon" => ((moon_altitude(site, t), altaz(moon_position(t), site, t).1), 0.4),
                    star => {
                        let p = &r["icrs_degrees"][star];
                        let p = (p[0].as_f64().unwrap() / 15.0, p[1].as_f64().unwrap());
                        (altaz(precess(p, t), site, t), 0.05)
                    }
                };
                // Azimuth differences shrink towards the zenith.
                let d_az = (got_az - az + 180.0).rem_euclid(360.0) - 180.0;
                let d_az = d_az * alt.to_radians().cos();
                assert!((got_alt - alt).abs() < limit, "{name} {utc}: alt {got_alt}, not {alt}");
                assert!(d_az.abs() < limit, "{name} {utc}: az {got_az}, not {az}");
            }
        }
    }

    #[test]
    fn moon_phases() {
        // New Moon 12 August 2026 17:37 UT (a solar eclipse); full Moon
        // 28 August 2026 04:18 UT; first quarter 20 August 2026.
        assert!(moon_phase(1_786_556_220.0).0 < 0.002);
        assert!(moon_phase(1_787_890_680.0).0 > 0.995);
        let (lit, growing) = moon_phase(1_787_192_760.0);
        assert!((lit - 0.5).abs() < 0.06 && growing, "{lit}");
        assert!(!moon_phase(1_787_890_680.0 + 5.0 * 86_400.0).1);
    }
}
