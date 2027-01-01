//! Checked settings, and operations that wait for the telescope to finish.

use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::error::invalid;
use crate::{Error, Event, Notice, Result, Seestar};

/// How a slew, focus run or alignment ended.
#[derive(Debug, Clone)]
pub struct Outcome {
    pub state: OutcomeState,
    /// The event that ended it, with details such as `lapse_ms`, `error`,
    /// `code`, `dist_deg` (goto) or `total`/`x`/`y` (polar alignment).
    /// `Null` after a timeout.
    pub detail: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutcomeState {
    Complete,
    Failed,
    Cancelled,
    /// No final event arrived. The telescope may still be working.
    TimedOut,
}

impl Outcome {
    pub fn is_complete(&self) -> bool {
        self.state == OutcomeState::Complete
    }

    pub fn error(&self) -> Option<&str> {
        self.detail.get("error")?.as_str()
    }

    fn from_event(event: Event) -> Self {
        let state = match event.state() {
            Some("complete") => OutcomeState::Complete,
            Some("cancel") => OutcomeState::Cancelled,
            _ => OutcomeState::Failed,
        };
        Outcome { state, detail: event.data }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    /// Shutter closed, for dark frames.
    Dark = 0,
    /// Broadband.
    Open = 1,
    /// Dual narrowband / light pollution.
    Narrowband = 2,
}

/// Dither settings. `pixels` is the maximum offset, `every` the number of
/// sub-exposures between moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Dither {
    pub enabled: bool,
    pub pixels: u32,
    pub every: u32,
}

/// Named as in the phone app. The values are those of an S50 Pro with firmware 10.03.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Volume {
    Loud,
    Low,
    Mute,
}

impl Volume {
    pub const ALL: [Volume; 3] = [Volume::Loud, Volume::Low, Volume::Mute];

    pub fn name(self) -> &'static str {
        match self {
            Volume::Loud => "Loud",
            Volume::Low => "Low",
            Volume::Mute => "Mute",
        }
    }

    fn value(self) -> &'static str {
        match self {
            Volume::Loud => "field",
            Volume::Low => "backyard",
            Volume::Mute => "close",
        }
    }

    pub(crate) fn from_setting(setting: &Value) -> Option<Self> {
        Self::ALL.into_iter().find(|v| setting["beep_volume"] == v.value())
    }
}

/// The light on the telescope, also named as in the phone app.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Indicator {
    High,
    Low,
    Off,
}

impl Indicator {
    pub const ALL: [Indicator; 3] = [Indicator::High, Indicator::Low, Indicator::Off];

    pub fn name(self) -> &'static str {
        match self {
            Indicator::High => "High",
            Indicator::Low => "Low",
            Indicator::Off => "Off",
        }
    }

    fn value(self) -> i64 {
        match self {
            Indicator::High => 100,
            Indicator::Low => 50,
            Indicator::Off => 0,
        }
    }

    pub(crate) fn from_setting(setting: &Value) -> Option<Self> {
        Self::ALL.into_iter().find(|i| setting["light_brightness"] == i.value())
    }
}

impl Seestar {
    /// Start something and wait for the event that ends it.
    ///
    /// `terminal` is the event name to wait for. `on_event` sees every event
    /// that arrives meanwhile, which is handy for a progress display.
    pub fn run_until(
        &self,
        terminal: &str,
        timeout: Duration,
        mut on_event: impl FnMut(&Event),
        start: impl FnOnce(&Seestar) -> Result<Value>,
    ) -> Result<Outcome> {
        let events = self.subscribe();
        let deadline = Instant::now() + timeout;
        start(self)?;
        // An inner step can finish without the outer frame ever arriving.
        // Remember it as the best answer available at the deadline.
        let mut inner = None;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match events.recv_timeout(left) {
                Ok(Notice::Event(event)) => {
                    on_event(&event);
                    if event.name == terminal && event.is_terminal() {
                        if event.is_outer() {
                            return Ok(Outcome::from_event(event));
                        }
                        inner = Some(event);
                    }
                }
                Ok(_) => {}
                Err(RecvTimeoutError::Disconnected) => return Err(Error::Closed),
                Err(RecvTimeoutError::Timeout) => {
                    return Ok(inner.map(Outcome::from_event).unwrap_or(Outcome {
                        state: OutcomeState::TimedOut,
                        detail: Value::Null,
                    }));
                }
            }
        }
    }

    /// Open the arm and wait until it is in position.
    pub fn open_arm(&self, on_event: impl FnMut(&Event)) -> Result<Outcome> {
        self.run_until("ScopeMoveToHorizon", Duration::from_secs(180), on_event, |s| {
            s.scope_move_to_horizon()
        })
    }

    /// Fold the arm, staying in the current mount mode, and wait.
    pub fn park(&self, on_event: impl FnMut(&Event)) -> Result<Outcome> {
        self.park_in_mode(self.is_eq_mode()?, on_event)
    }

    /// Change the mount mode, and wait. The telescope takes on a mode only
    /// while it folds the arm, so the arm has to be open first.
    pub fn park_in_mode(&self, eq: bool, on_event: impl FnMut(&Event)) -> Result<Outcome> {
        self.run_until("ScopeHome", Duration::from_secs(180), on_event, |s| s.scope_park(eq))
    }

    /// Slew to RA (hours), Dec (degrees) without plate solving, and wait.
    pub fn goto(&self, ra: f64, dec: f64, on_event: impl FnMut(&Event)) -> Result<Outcome> {
        self.run_until("ScopeGoto", Duration::from_secs(180), on_event, |s| s.scope_goto(ra, dec))
    }

    /// Slew to a target, plate solve until centred, and start the live view.
    ///
    /// `name` becomes the folder name for saved frames.
    pub fn goto_target(
        &self,
        name: &str,
        ra: f64,
        dec: f64,
        lp_filter: bool,
        on_event: impl FnMut(&Event),
    ) -> Result<Outcome> {
        self.run_until("AutoGoto", Duration::from_secs(300), on_event, |s| {
            s.iscope_start_view(Some((ra, dec)), name, lp_filter, "star", None)
        })
    }

    /// Run autofocus and wait. Needs a live view with stars in it.
    pub fn autofocus(&self, on_event: impl FnMut(&Event)) -> Result<Outcome> {
        self.run_until("AutoFocus", Duration::from_secs(180), on_event, |s| s.start_auto_focuse())
    }

    /// Measure the polar alignment error and wait for the result.
    ///
    /// The telescope must be in EQ mode. `restart` runs the full three-point
    /// sequence; `false` re-measures in place after you adjust the tripod.
    /// `dec_pos_index` picks the declination band (3 is overhead, each step is
    /// 30 degrees). On success `detail` holds `total`, `x` (azimuth) and `y`
    /// (altitude) in degrees.
    pub fn polar_align(
        &self,
        restart: bool,
        dec_pos_index: i64,
        on_event: impl FnMut(&Event),
    ) -> Result<Outcome> {
        self.run_until("EqModePA", Duration::from_secs(300), on_event, |s| {
            s.start_polar_align(restart, Some(dec_pos_index))
        })
    }

    /// Set the stacking exposure: 2, 5, 10, 20, 30 or 60 seconds.
    pub fn set_exposure(&self, seconds: u32) -> Result<()> {
        if ![2, 5, 10, 20, 30, 60].contains(&seconds) {
            return Err(invalid(format!(
                "exposure must be 2, 5, 10, 20, 30 or 60 s, got {seconds}"
            )));
        }
        if seconds < 10 {
            self.unlock_short_exposures()?;
        }
        self.set_setting(json!({"exp_ms": {"stack_l": seconds * 1000}})).map(drop)
    }

    /// Allow 2 and 5 second exposures. A telescope that does not know the
    /// setting is left as it is; it rejects any request that contains it.
    pub fn unlock_short_exposures(&self) -> Result<()> {
        match self.set_setting(json!({"expert_mode": true})) {
            Ok(_) | Err(Error::Command { .. }) => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// The general settings for plans: refocus on every target, and park at the end.
    /// They are also in a [`crate::plan::Plan`], but the S50 Pro has them here too.
    /// One parked after a plan with both switched on here, so set both to be sure. A
    /// telescope that does not know them is left as it is.
    pub fn set_plan_options(&self, refocus: bool, park: bool) -> Result<()> {
        match self.set_setting(json!({"plan_target_af": refocus, "viewplan_gohome": park})) {
            Ok(_) | Err(Error::Command { .. }) => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// Current stacking exposure in milliseconds.
    pub fn exposure_ms(&self) -> Result<Option<i64>> {
        Ok(self.get_setting()?["exp_ms"]["stack_l"].as_i64())
    }

    /// Whether continuous capture is on. `None` if the telescope does not have it.
    pub fn continuous_capture(&self) -> Result<Option<bool>> {
        Ok(self.get_setting()?["stack"]["cont_capt"].as_bool())
    }

    /// With continuous capture, "stacking" saves every exposure, also those that
    /// would be rejected, and stacks none. The telescope keeps this, also for the
    /// phone app. An error if it did not take it.
    pub fn set_continuous_capture(&self, on: bool) -> Result<()> {
        if self.continuous_capture()? == Some(on) {
            return Ok(());
        }
        // Only this one, as the phone app does it.
        self.set_setting(json!({"stack": {"cont_capt": on}}))?;
        match self.continuous_capture()? {
            Some(now) if now == on => Ok(()),
            now => Err(Error::Protocol(format!("continuous capture is {now:?}, not {on}"))),
        }
    }

    /// Whether every exposure that is stacked is also saved as a file, "Save each
    /// frame" in the phone app. `None` if the telescope does not say.
    pub fn saves_frames(&self) -> Result<Option<bool>> {
        let stack = &self.get_setting()?["stack"];
        let (good, all) = (&stack["save_discrete_ok_frame"], &stack["save_discrete_frame"]);
        // Either is enough for the good ones; the second one saves the rejected ones too.
        Ok(match (good.as_bool(), all.as_bool()) {
            (None, None) => None,
            (good, all) => Some(good == Some(true) || all == Some(true)),
        })
    }

    /// Save every exposure that is stacked, or only the stack. A continuous capture
    /// saves them anyway. The telescope keeps this, also for the phone app. An error if
    /// it did not take it.
    pub fn set_save_frames(&self, on: bool) -> Result<()> {
        if self.saves_frames()? == Some(on) {
            return Ok(());
        }
        let stack = match on {
            true => json!({"save_discrete_ok_frame": true}),
            false => json!({"save_discrete_ok_frame": false, "save_discrete_frame": false}),
        };
        self.set_setting(json!({"stack": stack}))?;
        match self.saves_frames()? {
            Some(now) if now == on => Ok(()),
            now => Err(Error::Protocol(format!("saving each frame is {now:?}, not {on}"))),
        }
    }

    pub fn set_filter(&self, filter: Filter) -> Result<()> {
        self.set_wheel_position(filter as u8).map(drop)
    }

    /// Switch the dew heater on at a power from 1 to 100 (the app uses 90),
    /// or off with 0.
    pub fn set_dew_heater(&self, power: u8) -> Result<()> {
        if power > 100 {
            return Err(invalid(format!("dew heater power must be 0 to 100, got {power}")));
        }
        // Seestarpy also sends the setting `heater_enable`. An S50 Pro with
        // firmware 10.03 refuses that, but it follows this command by itself.
        self.pi_output_set2(power > 0, power).map(drop)
    }

    /// How loud the telescope speaks. It keeps this, also for the phone app.
    pub fn set_volume(&self, volume: Volume) -> Result<()> {
        self.set_setting(json!({"beep_volume": volume.value()})).map(drop)
    }

    /// The brightness of the light on the telescope. It keeps this too.
    pub fn set_indicator(&self, indicator: Indicator) -> Result<()> {
        self.set_setting(json!({"light_brightness": indicator.value()})).map(drop)
    }

    pub fn dither(&self) -> Result<Option<Dither>> {
        let setting = self.get_setting()?;
        let d = &setting["stack_dither"];
        let num = |k: &str| d[k].as_u64().and_then(|v| u32::try_from(v).ok());
        Ok((|| {
            Some(Dither {
                enabled: d["enable"].as_bool()?,
                pixels: num("pix")?,
                every: num("interval")?,
            })
        })())
    }

    /// Convert arcminutes to pixels with [`crate::DeviceInfo::pixel_scale`].
    pub fn set_dither(&self, d: Dither) -> Result<()> {
        if !(1..=500).contains(&d.pixels) || d.every == 0 {
            return Err(invalid("dither needs 1 to 500 pixels and at least 1 sub between moves"));
        }
        self.set_setting(json!({
            "stack_dither": {"pix": d.pixels, "interval": d.every, "enable": d.enabled}
        }))
        .map(drop)
    }

    /// Choose between ready-stretched JPEG (small, fast) and raw 16-bit frames
    /// (about 50 MB each on a 4K sensor) for the live stacked image of the
    /// main camera. The telescope keeps this, also for the phone app.
    pub fn set_raw_images(&self, raw: bool) -> Result<()> {
        let mode = if raw { "Raw" } else { "Jpg" };
        self.set_setting(json!({"preview": {"image_transfer_mode": mode}})).map(drop)
    }
}
