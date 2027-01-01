use serde_json::Value;

use crate::{Error, Filter, Indicator, Result, Seestar, Volume};

/// Main-camera pixel pitch, the same on the S50, S30 Pro and S50 Pro.
const PIXEL_SIZE_UM: f64 = 2.9;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Coords {
    /// Right ascension in hours.
    pub ra: f64,
    /// Declination in degrees.
    pub dec: f64,
    pub alt: f64,
    pub az: f64,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct DeviceInfo {
    /// The name its owner gave it, which is also that of its own Wi-Fi network.
    /// Only [`Seestar::status`] asks for it.
    pub name: Option<String>,
    pub model: Option<String>,
    pub serial: Option<String>,
    pub firmware: Option<String>,
    pub firmware_int: Option<i64>,
    pub focal_length_mm: Option<f64>,
}

impl DeviceInfo {
    /// Main-camera image scale in arcseconds per pixel.
    pub fn pixel_scale(&self) -> Option<f64> {
        self.focal_length_mm.filter(|f| *f > 0.0).map(|f| 206.265 * PIXEL_SIZE_UM / f)
    }

    /// What the main camera sees, its short and long side in degrees. The Pro models have
    /// a 4K sensor. `None` for a model that is not known.
    pub fn field_of_view(&self) -> Option<(f64, f64)> {
        let model = self.model.as_deref()?.to_uppercase();
        let pro = model.contains("PRO");
        let usual = match () {
            _ if model.contains("S50") => {
                if pro {
                    260.0
                } else {
                    250.0
                }
            }
            _ if model.contains("S30") => {
                if pro {
                    160.0
                } else {
                    150.0
                }
            }
            _ => return None,
        };
        let focal = self.focal_length_mm.filter(|f| *f > 0.0).unwrap_or(usual);
        let side =
            |pixels: f64| 2.0 * (pixels * PIXEL_SIZE_UM / 1000.0 / 2.0 / focal).atan().to_degrees();
        Some(if pro { (side(2160.0), side(3840.0)) } else { (side(1080.0), side(1920.0)) })
    }
}

/// A snapshot of the telescope. Fields the firmware did not report are `None`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Status {
    pub device: DeviceInfo,
    pub mode: Option<String>,
    pub state: Option<String>,
    pub stage: Option<String>,
    pub error: Option<String>,
    pub target_name: Option<String>,
    pub target_ra: Option<f64>,
    pub target_dec: Option<f64>,
    pub ra: Option<f64>,
    pub dec: Option<f64>,
    pub alt: Option<f64>,
    pub az: Option<f64>,
    pub tracking: Option<bool>,
    pub eq_mode: Option<bool>,
    /// The arm is folded.
    pub parked: Option<bool>,
    pub lp_filter: Option<bool>,
    /// Where the filter wheel is, whether or not a view is running.
    pub filter: Option<Filter>,
    pub exposure_ms: Option<f64>,
    pub gain: Option<f64>,
    pub stacked_frames: Option<i64>,
    pub dropped_frames: Option<i64>,
    /// Instead of the two above during a continuous capture, which only saves them.
    pub saved_frames: Option<i64>,
    pub focus_position: Option<i64>,
    /// `"working"` while an observation plan runs. A finished or cancelled
    /// plan stays loaded, with another state.
    pub plan_state: Option<String>,
    pub plate_solve_state: Option<String>,
    pub plate_solve_error: Option<String>,
    pub battery_percent: Option<f64>,
    pub charging: Option<bool>,
    /// Inside the telescope, in degrees Celsius.
    pub temperature_c: Option<f64>,
    /// Of the main camera, in degrees Celsius.
    pub sensor_temperature_c: Option<f64>,
    pub dew_heater: Option<bool>,
    pub volume: Option<Volume>,
    pub indicator: Option<Indicator>,
    /// Stacked images arrive raw and not as JPEG, see
    /// [`Seestar::set_raw_images`]. `None` before firmware 8.46.
    pub raw_images: Option<bool>,
    pub free_mb: Option<i64>,
    /// Tilt of the base in degrees.
    pub balance_angle: Option<f64>,
}

/// How far the base is from level, in degrees.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tilt {
    pub angle: f64,
    /// Along the two axes of the sensor. The telescope does not say which way they
    /// point; a side that is raised should have the positive value.
    pub x: f64,
    pub y: f64,
}

/// The sensor measures gravity, along an axis that is upright when level.
fn tilt(data: &Value) -> Option<Tilt> {
    let (x, y, z) = (data["x"].as_f64()?, data["y"].as_f64()?, data["z"].as_f64()?);
    let level = x.hypot(y);
    let measured = level.atan2(z).to_degrees();
    let angle = data["angle"].as_f64().unwrap_or(measured);
    let part = |v: f64| if level > 0.0 { angle * v / level } else { 0.0 };
    Some(Tilt { angle, x: part(x), y: part(y) })
}

fn text(v: &Value) -> Option<String> {
    v.as_str().map(str::to_owned)
}

/// Coordinates arrive as an object on some firmware and a list on others.
fn pair(v: &Value, a: &str, b: &str) -> (Option<f64>, Option<f64>) {
    match v {
        Value::Array(l) if l.len() >= 2 => (l[0].as_f64(), l[1].as_f64()),
        _ => (v[a].as_f64(), v[b].as_f64()),
    }
}

/// As a list, the longitude comes first.
fn location(v: &Value) -> Option<(f64, f64)> {
    let (lon, lat) = pair(v, "lon", "lat");
    let (lat, lon) = (lat?, lon?);
    let known = (lat, lon) != (0.0, 0.0);
    (known && lat.abs() <= 90.0 && lon.abs() <= 360.0).then_some((lat, lon))
}

/// From the `device` and `ap` parts of the device state.
fn device_info(state: &Value) -> DeviceInfo {
    let d = &state["device"];
    DeviceInfo {
        name: text(&state["ap"]["ssid"]).filter(|n| !n.is_empty()),
        model: text(&d["product_model"]),
        serial: text(&d["sn"]),
        firmware: text(&d["firmware_ver_string"]),
        firmware_int: d["firmware_ver_int"].as_i64(),
        focal_length_mm: d["focal_len"].as_f64(),
    }
}

/// `"N"`, `"NNE"`, ... for an azimuth in degrees.
pub fn azimuth_to_compass(degrees: f64) -> &'static str {
    const DIRECTIONS: [&str; 16] = [
        "N", "NNE", "NE", "ENE", "E", "ESE", "SE", "SSE", "S", "SSW", "SW", "WSW", "W", "WNW",
        "NW", "NNW",
    ];
    DIRECTIONS[(degrees.rem_euclid(360.0) / 22.5 + 0.5) as usize % 16]
}

impl Status {
    /// The stage the view is in now. After a stop, `stage` keeps the last one
    /// and only `state` tells that it is over.
    pub fn running_stage(&self) -> Option<&str> {
        let over = matches!(self.state.as_deref(), Some("cancel" | "complete" | "fail"));
        self.stage.as_deref().filter(|s| !over && !s.is_empty())
    }
}

impl Seestar {
    pub fn device_info(&self) -> Result<DeviceInfo> {
        Ok(device_info(&self.get_device_state(&["device"])?))
    }

    pub fn is_eq_mode(&self) -> Result<bool> {
        self.get_device_state(&["mount"])?["mount"]["equ_mode"]
            .as_bool()
            .ok_or_else(|| Error::Protocol("no mount mode in the device state".into()))
    }

    /// Where the telescope thinks it is: latitude and longitude in degrees.
    /// `None` if it has not been told.
    pub fn location(&self) -> Result<Option<(f64, f64)>> {
        Ok(location(&self.get_user_location()?))
    }

    /// The level alone, for showing it while the tripod is adjusted. One request.
    pub fn tilt(&self) -> Result<Option<Tilt>> {
        Ok(tilt(&self.get_device_state(&["balance_sensor"])?["balance_sensor"]["data"]))
    }

    pub fn coords(&self) -> Result<Coords> {
        let (ra, dec) = pair(&self.scope_get_equ_coord()?, "ra", "dec");
        let (alt, az) = pair(&self.scope_get_horiz_coord()?, "alt", "az");
        match (ra, dec, alt, az) {
            (Some(ra), Some(dec), Some(alt), Some(az)) => Ok(Coords { ra, dec, alt, az }),
            _ => Err(Error::Protocol("incomplete coordinates".into())),
        }
    }

    /// Everything a status display needs. Makes six requests; use
    /// [`Seestar::subscribe`] for live updates in between.
    pub fn status(&self) -> Result<Status> {
        let dev = self.get_device_state(&[
            "balance_sensor",
            "mount",
            "pi_status",
            "storage",
            "setting",
            "device",
            "ap",
        ])?;
        let app = self.iscope_get_app_state()?;
        // Coordinates can be refused while parked; that is not an error here.
        let equ = optional(self.scope_get_equ_coord())?;
        let horiz = optional(self.scope_get_horiz_coord())?;
        // Not every firmware may know this one.
        let sensor = optional(self.get_control_value("Temperature"))?;
        let wheel = optional(self.get_wheel_position())?;
        // A negative isp_gain means "automatic", not a value.
        let setting = dev["setting"]["isp_gain"].as_f64().filter(|g| *g >= 0.0);
        let gain = app["View"]["gain"].as_f64().or(setting);
        let (ra, dec) = pair(&equ, "ra", "dec");
        let (alt, az) = pair(&horiz, "alt", "az");

        let (view, mount) = (&app["View"], &dev["mount"]);
        let stack = &view["Stack"];
        let solve = match &app["PlateSolve"] {
            Value::Null => &view["PlateSolve"]["PlateSolve"],
            top => top,
        };
        let (target_ra, target_dec) = pair(&view["target_ra_dec"], "ra", "dec");
        Ok(Status {
            device: device_info(&dev),
            mode: text(&view["mode"]),
            state: text(&view["state"]),
            stage: text(&view["stage"]),
            error: text(&view["error"]),
            target_name: text(&view["target_name"]),
            target_ra,
            target_dec,
            ra,
            dec,
            alt,
            az,
            tracking: mount["tracking"].as_bool(),
            eq_mode: mount["equ_mode"].as_bool(),
            parked: mount["close"].as_bool(),
            lp_filter: view["lp_filter"].as_bool(),
            filter: match wheel.as_i64() {
                Some(0) => Some(Filter::Dark),
                Some(1) => Some(Filter::Open),
                Some(2) => Some(Filter::Narrowband),
                _ => None,
            },
            exposure_ms: stack["Exposure"]["exp_ms"].as_f64(),
            gain,
            stacked_frames: stack["stacked_frame"].as_i64(),
            dropped_frames: stack["dropped_frame"].as_i64(),
            saved_frames: stack["cont_capt_frame"].as_i64(),
            focus_position: app["FocuserMove"]["position"].as_i64(),
            plan_state: text(&app["ViewPlan"]["state"]),
            plate_solve_state: text(&solve["state"]),
            plate_solve_error: text(&solve["error"]),
            battery_percent: dev["pi_status"]["battery_capacity"].as_f64(),
            charging: dev["pi_status"]["charge_online"].as_bool(),
            temperature_c: dev["pi_status"]["temp"].as_f64(),
            sensor_temperature_c: sensor["value"].as_f64(),
            dew_heater: dev["setting"]["heater_enable"].as_bool(),
            volume: Volume::from_setting(&dev["setting"]),
            indicator: Indicator::from_setting(&dev["setting"]),
            raw_images: match dev["setting"]["preview"]["image_transfer_mode"].as_str() {
                Some("Raw") => Some(true),
                Some("Jpg") => Some(false),
                _ => None,
            },
            free_mb: dev["storage"]["storage_volume"][0]["free_mb"].as_i64(),
            balance_angle: dev["balance_sensor"]["data"]["angle"].as_f64(),
        })
    }
}

fn optional(r: Result<Value>) -> Result<Value> {
    match r {
        Err(Error::Command { .. }) => Ok(Value::Null),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compass() {
        for (deg, want) in [(0.0, "N"), (359.0, "N"), (90.0, "E"), (-90.0, "W"), (22.5, "NNE")] {
            assert_eq!(azimuth_to_compass(deg), want);
        }
    }

    #[test]
    fn tilt_has_a_direction() {
        use serde_json::json;
        // From an S50 Pro.
        let t = tilt(&json!({"angle": 0.726855, "x": -0.012646, "y": -0.000549, "z": 0.997473}));
        let t = t.unwrap();
        assert!((t.x + 0.7262).abs() < 1e-3 && (t.y + 0.0315).abs() < 1e-3, "{t:?}");
        let t = tilt(&json!({"x": 0.0, "y": 1.0, "z": 1.0})).unwrap();
        assert!((t.angle - 45.0).abs() < 1e-9 && t.x == 0.0 && (t.y - 45.0).abs() < 1e-9);
        assert_eq!(tilt(&json!({"angle": 0.4})), None);
    }

    #[test]
    fn location_lists_longitude_first() {
        use serde_json::json;
        assert_eq!(location(&json!([14.79, 47.95])), Some((47.95, 14.79)));
        assert_eq!(location(&json!({"lat": 47.95, "lon": 14.79})), Some((47.95, 14.79)));
        assert_eq!(location(&json!([0.0, 0.0])), None);
        assert_eq!(location(&json!(0)), None);
    }

    #[test]
    fn the_field_of_view_is_that_of_the_model() {
        let view = |model: &str, focal_length_mm| {
            let model = Some(model.to_owned());
            let view = DeviceInfo { model, focal_length_mm, ..Default::default() }.field_of_view();
            view.map(|(w, h)| ((w * 100.0).round() / 100.0, (h * 100.0).round() / 100.0))
        };
        assert_eq!(view("Seestar S50 Pro", Some(260.0)), Some((1.38, 2.45)));
        assert_eq!(view("Seestar S50", None), Some((0.72, 1.28)));
        assert_eq!(view("Seestar S30", Some(150.0)), Some((1.2, 2.13)));
        assert_eq!(view("Seestar S30 Pro", None), Some((2.24, 3.99)));
        assert_eq!(view("Another", Some(250.0)), None);
    }

    #[test]
    fn s50_pro_pixel_scale() {
        let d = DeviceInfo { focal_length_mm: Some(260.0), ..Default::default() };
        assert!((d.pixel_scale().unwrap() - 2.30).abs() < 0.005);
    }
}
