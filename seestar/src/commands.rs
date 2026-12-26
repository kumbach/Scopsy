//! One method per firmware command, under the firmware's own names.
//!
//! These return the raw `result` value. The friendlier, checked versions are
//! in `control.rs`, `status.rs`, `files.rs` and `plan.rs`.

use chrono::{Datelike, Timelike};
use serde_json::{json, Map, Value};

use crate::error::invalid;
use crate::{Result, Seestar};

macro_rules! simple {
    ($($(#[$doc:meta])* $name:ident;)*) => {
        $($(#[$doc])*
        pub fn $name(&self) -> Result<Value> {
            self.call(stringify!($name), Value::Null)
        })*
    };
}

pub(crate) fn check_ra_dec(ra_hours: f64, dec_deg: f64) -> Result<()> {
    if !(0.0..=24.0).contains(&ra_hours) {
        return Err(invalid(format!("RA must be in decimal hours, 0 to 24, got {ra_hours}")));
    }
    if !(-90.0..=90.0).contains(&dec_deg) {
        return Err(invalid(format!("Dec must be in degrees, -90 to 90, got {dec_deg}")));
    }
    Ok(())
}

impl Seestar {
    simple! {
        get_albums;
        get_camera_info;
        get_camera_state;
        get_disk_volume;
        get_focuser_position;
        get_last_solve_result;
        get_solve_result;
        get_stack_info;
        get_sensor_calibration;
        get_setting;
        get_user_location;
        get_view_state;
        get_wheel_position;
        get_wheel_setting;
        get_sequence_setting;
        get_batch_stack_setting;
        iscope_get_app_state;
        pi_get_time;
        pi_is_verified;
        /// Restart the telescope's computer. The connection drops.
        pi_reboot;
        /// Power off. The telescope must then be switched on by hand.
        pi_shutdown;
        scope_get_equ_coord;
        scope_get_horiz_coord;
        scope_get_track_state;
        /// Open the arm to the horizontal position.
        scope_move_to_horizon;
        start_auto_focuse;
        stop_auto_focuse;
        start_create_dark;
        stop_create_dark;
        stop_polar_align;
        start_scan_planet;
        start_solve;
        stop_solve;
        start_batch_stack;
        stop_batch_stack;
        clear_view_plan;
        test_connection;
    }

    /// Device state, limited to the given top-level keys (`"mount"`,
    /// `"device"`, `"pi_status"`, ...), or everything if `keys` is empty.
    ///
    /// The full reply includes Wi-Fi details and your location.
    pub fn get_device_state(&self, keys: &[&str]) -> Result<Value> {
        self.call("get_device_state", json!({"keys": keys}))
    }

    pub fn get_img_file_page_number(&self, dir: &str, skip_avi: bool) -> Result<Value> {
        self.call("get_img_file_page_number", json!({"dir": dir, "skip_avi": skip_avi}))
    }

    pub fn get_img_file_page_name(&self, page: u32) -> Result<Value> {
        self.call("get_img_file_page_name", json!({"page": page}))
    }

    /// Start the camera, first slewing to `target` (RA hours, Dec degrees) if
    /// given. `mode` is `"star"`, `"sun"`, `"moon"`, ...; `target_name` also
    /// names the folder that stacked frames are saved to.
    pub fn iscope_start_view(
        &self,
        target: Option<(f64, f64)>,
        target_name: &str,
        lp_filter: bool,
        mode: &str,
        mosaic: Option<Value>,
    ) -> Result<Value> {
        if let Some((ra, dec)) = target {
            check_ra_dec(ra, dec)?;
        }
        let mut params = json!({
            "mode": mode,
            "target_ra_dec": [target.map(|t| t.0), target.map(|t| t.1)],
            "target_name": target_name,
            "lp_filter": lp_filter,
        });
        if let Some(mosaic) = mosaic {
            params["mosaic"] = mosaic;
        }
        self.call("iscope_start_view", params)
    }

    /// Stop one stage (`"Stack"`, `"ContinuousExposure"`, `"AutoGoto"`,
    /// `"ScopeGoto"`, ...) or, with `None`, everything.
    pub fn iscope_stop_view(&self, stage: Option<&str>) -> Result<Value> {
        self.call("iscope_stop_view", json!({"stage": stage}))
    }

    /// Start stacking the current view. `restart` discards the current stack.
    pub fn iscope_start_stack(&self, restart: bool) -> Result<Value> {
        self.call("iscope_start_stack", json!({"restart": restart}))
    }

    pub fn move_focuser(&self, step: i64) -> Result<Value> {
        self.call("move_focuser", json!({"step": step, "ret_step": true}))
    }

    /// Set the telescope's clock from this computer's local time and zone.
    pub fn pi_set_time_now(&self) -> Result<Value> {
        let now = chrono::Local::now();
        let zone = zone_name(
            iana_time_zone::get_timezone().ok(),
            chrono::Offset::fix(now.offset()).local_minus_utc(),
        )
        .ok_or_else(|| invalid("could not determine the local time zone"))?;
        self.call(
            "pi_set_time",
            json!([{
                "year": now.year(), "mon": now.month(), "day": now.day(),
                "hour": now.hour(), "min": now.minute(), "sec": now.second(),
                "time_zone": zone,
            }]),
        )
    }

    pub fn pi_output_set2(&self, dew_on: bool, dew_power: u8) -> Result<Value> {
        self.call("pi_output_set2", json!({"heater": {"state": dew_on, "value": dew_power}}))
    }

    /// Known sound ids: 13, 80, 82, 83.
    pub fn play_sound(&self, id: u32) -> Result<Value> {
        self.call("play_sound", json!({"num": id}))
    }

    /// A camera control such as `"Temperature"`: `{"name", "type", "value"}`.
    pub fn get_control_value(&self, name: &str) -> Result<Value> {
        self.call("get_control_value", json!([name]))
    }

    pub fn set_gain(&self, gain: i64) -> Result<Value> {
        self.call("set_control_value", json!(["gain", gain]))
    }

    /// Change device settings, e.g. `json!({"auto_af": true})`.
    pub fn set_setting(&self, settings: Value) -> Result<Value> {
        self.call("set_setting", settings)
    }

    pub fn set_sequence_name(&self, name: &str) -> Result<Value> {
        self.call("set_sequence_setting", json!([{"group_name": name}]))
    }

    /// Latitude and longitude in degrees, positive north and east.
    pub fn set_user_location(&self, lat: f64, lon: f64) -> Result<Value> {
        if !(-90.0..=90.0).contains(&lat) || !(-180.0..=360.0).contains(&lon) {
            return Err(invalid(format!("impossible location {lat}, {lon}")));
        }
        self.call("set_user_location", json!({"lat": lat, "lon": lon, "force": true}))
    }

    /// Filter wheel: 0 dark, 1 open, 2 narrowband / light pollution.
    pub fn set_wheel_position(&self, pos: u8) -> Result<Value> {
        self.call("set_wheel_position", json!([pos]))
    }

    /// Slew without plate solving. Returns as soon as the slew starts; see
    /// [`Seestar::goto`] to wait for it.
    pub fn scope_goto(&self, ra_hours: f64, dec_deg: f64) -> Result<Value> {
        check_ra_dec(ra_hours, dec_deg)?;
        self.call("scope_goto", json!([ra_hours, dec_deg]))
    }

    /// Tell the mount it is pointing at these coordinates.
    pub fn scope_sync(&self, ra_hours: f64, dec_deg: f64) -> Result<Value> {
        check_ra_dec(ra_hours, dec_deg)?;
        self.call("scope_sync", json!([ra_hours, dec_deg]))
    }

    /// Fold the arm. `eq_mode` selects the mount mode it parks in.
    pub fn scope_park(&self, eq_mode: bool) -> Result<Value> {
        self.call("scope_park", json!({"equ_mode": eq_mode}))
    }

    pub fn scope_set_track_state(&self, on: bool) -> Result<Value> {
        self.call("scope_set_track_state", json!(on))
    }

    /// Joystick-style motion. `angle` in degrees: 0 right, 90 up, 180 left,
    /// 270 down. `speed` up to 1500 (240 is about 1 deg/s), `seconds` up to
    /// 10. The telescope stops by itself when the time is up.
    pub fn scope_speed_move(&self, angle: i64, speed: u32, seconds: u32) -> Result<Value> {
        if speed > 1500 || seconds > 10 {
            return Err(invalid(format!(
                "speed must be at most 1500 and seconds at most 10, got {speed} and {seconds}"
            )));
        }
        self.call("scope_speed_move", json!({"speed": speed, "angle": angle, "dur_sec": seconds}))
    }

    /// See [`Seestar::polar_align`] to run this and wait for the answer.
    pub fn start_polar_align(&self, restart: bool, dec_pos_index: Option<i64>) -> Result<Value> {
        let mut params = json!({"restart": restart});
        if let (true, Some(i)) = (restart, dec_pos_index) {
            params["dec_pos_index"] = json!(i);
        }
        self.call("start_polar_align", params)
    }

    /// Delete images on the telescope (firmware 9+). **Permanent.** The names are
    /// paths from the storage root, e.g. `"MyWorks/M 27/a.fit"`. An empty name would
    /// clear the whole storage, so it is refused.
    pub fn delete_image(&self, names: &[&str]) -> Result<Value> {
        if names.is_empty() || names.iter().any(|n| n.trim().is_empty()) {
            return Err(crate::error::invalid("an image to delete has no name"));
        }
        self.call("delete_image", json!({"name": names}))
    }

    /// Dark library entries (firmware 9+).
    pub fn get_dark_files(&self) -> Result<Value> {
        self.call("get_dark_files", Value::Null)
    }

    /// Choose the frames to restack. `folder` is relative to the storage root,
    /// e.g. `"MyWorks/M 31_sub"`.
    pub fn set_batch_stack_setting(&self, folder: &str, files: &[&str]) -> Result<Value> {
        // Firmware 7.75 (build 2775) and later wants full paths, older bare names.
        let version = self.device_info().ok().and_then(|d| d.firmware_int);
        let full_path = version.is_none_or(|v| v >= 2775);
        let entries: Vec<Value> = files
            .iter()
            .map(|f| match (full_path, f.contains('/')) {
                (true, false) => format!("{folder}/{f}"),
                (true, true) => f.to_string(),
                (false, _) => f.rsplit('/').next().unwrap_or(f).to_owned(),
            })
            .map(|name| json!({"name": name}))
            .collect();
        self.call("set_batch_stack_setting", json!({"path": folder, "files": entries}))
    }

    pub fn clear_batch_stack(&self) -> Result<Value> {
        match self.call("clear_batch_stack", Value::Null) {
            Err(e) if e.is_unsupported() => {
                self.call("clear_app_state", json!({"name": "BatchStack"}))
            }
            other => other,
        }
    }

    /// The device's `can_*` feature flags (firmware 9+).
    pub fn capabilities(&self) -> Result<Map<String, Value>> {
        let state = self.get_device_state(&["device"])?;
        Ok(state["device"]
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(k, _)| k.starts_with("can_"))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect())
    }
}

/// The time zone to tell the telescope. Windows can be in a zone too new to
/// have a known name ("Alberta Standard Time" in 2026 gives `Etc/Unknown`), so
/// fall back to the offset in use. Those names count westward: UTC-6 is
/// `Etc/GMT+6`.
fn zone_name(name: Option<String>, offset_seconds: i32) -> Option<String> {
    match name {
        Some(name) if !name.is_empty() && name != "Etc/Unknown" => Some(name),
        _ if offset_seconds == 0 => Some("Etc/GMT".into()),
        _ if offset_seconds % 3600 == 0 => Some(format!("Etc/GMT{:+}", -offset_seconds / 3600)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_zones_become_offsets() {
        let zone = |name: &str, hours: f64| zone_name(Some(name.into()), (hours * 3600.0) as i32);
        assert_eq!(zone("Europe/Vienna", 1.0).as_deref(), Some("Europe/Vienna"));
        assert_eq!(zone("Etc/Unknown", -6.0).as_deref(), Some("Etc/GMT+6"));
        assert_eq!(zone("Etc/Unknown", 10.0).as_deref(), Some("Etc/GMT-10"));
        assert_eq!(zone("Etc/Unknown", 0.0).as_deref(), Some("Etc/GMT"));
        assert_eq!(zone("Etc/Unknown", 5.5), None);
        assert_eq!(zone_name(None, 3600).as_deref(), Some("Etc/GMT-1"));
    }
}
