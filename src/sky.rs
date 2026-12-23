//! Coordinate text and a rough Sun position.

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
}
