//! Observation plans: several targets, or mosaic panels, run unattended.

use std::collections::HashSet;
use std::f64::consts::TAU;
use std::time::Duration;

use rand::Rng;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::commands::check_ra_dec;
use crate::error::invalid;
use crate::files::url_quote;
use crate::{Error, Result, Seestar};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Plan {
    pub plan_name: String,
    #[serde(rename = "update_time_seestar")]
    pub updated: String,
    #[serde(rename = "list")]
    pub targets: Vec<Target>,
    /// Refocus on every target (firmware 9+).
    #[serde(rename = "plan_target_af", skip_serializing_if = "Option::is_none", default)]
    pub refocus: Option<bool>,
    /// Park when the plan ends (firmware 9+).
    #[serde(rename = "viewplan_gohome", skip_serializing_if = "Option::is_none", default)]
    pub park_at_end: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Target {
    pub target_id: u32,
    pub target_name: String,
    pub alias_name: String,
    /// RA in hours, Dec in degrees.
    pub target_ra_dec: [f64; 2],
    pub lp_filter: bool,
    /// Minutes after local midnight of the first night. May exceed 1440.
    pub start_min: u32,
    pub duration_min: u32,
    /// Extra per-target settings (firmware 9+), e.g. `camera_mode`.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, Value>,
}

impl Target {
    /// Ask for this exposure instead of the telescope's general setting
    /// (firmware 9+). The S50 Pro with firmware 10.03 ignores it: use
    /// [`crate::Seestar::set_exposure`] as well.
    pub fn set_exposure(&mut self, seconds: u32) {
        let camera = json!({"exp_ms": {"stack_l": seconds * 1000}});
        self.extra.insert("camera".into(), camera);
    }

    /// What [`Target::set_exposure`] has set, in seconds.
    pub fn exposure(&self) -> Option<u32> {
        let ms = self.extra.get("camera")?["exp_ms"]["stack_l"].as_u64()?;
        Some((ms / 1000) as u32)
    }
}

/// Timing and panel settings shared by the mosaic builders.
#[derive(Debug, Clone)]
pub struct Mosaic<'a> {
    pub plan_name: &'a str,
    pub panel_prefix: &'a str,
    /// Spacing between panel centres in degrees. Use less than the field of
    /// view so that panels overlap.
    pub step_ra_deg: f64,
    pub step_dec_deg: f64,
    pub total_minutes: u32,
    /// Minutes after local midnight.
    pub start_min: u32,
    pub lp_filter: bool,
}

fn build(m: &Mosaic, panels: Vec<(f64, f64)>) -> Plan {
    let minutes = (m.total_minutes / panels.len() as u32).max(1);
    let targets = panels
        .iter()
        .enumerate()
        .map(|(i, &(ra, dec))| {
            let name = format!("{}_{:02}", m.panel_prefix, i + 1);
            target(&name, (ra, dec), m.lp_filter, m.start_min + i as u32 * minutes, minutes)
        })
        .collect();
    finish(m.plan_name, targets)
}

fn target(name: &str, at: (f64, f64), lp_filter: bool, start_min: u32, minutes: u32) -> Target {
    Target {
        target_id: 0,
        target_name: name.to_owned(),
        alias_name: String::new(),
        target_ra_dec: [at.0, at.1],
        lp_filter,
        start_min,
        duration_min: minutes,
        extra: Default::default(),
    }
}

fn finish(name: &str, mut targets: Vec<Target>) -> Plan {
    let mut rng = rand::thread_rng();
    let mut used = HashSet::new();
    for t in &mut targets {
        t.target_id = loop {
            let id = rng.gen_range(100_000_000..=999_999_999);
            if used.insert(id) {
                break id;
            }
        };
    }
    Plan {
        plan_name: name.to_owned(),
        updated: chrono::Local::now().format("%Y.%m.%d").to_string(),
        targets,
        refocus: None,
        park_at_end: None,
    }
}

impl Mosaic<'_> {
    fn check(&self) -> Result<()> {
        // The comparison is written this way round so that NaN fails too.
        if !(self.step_ra_deg > 0.0 && self.step_dec_deg > 0.0) {
            return Err(invalid("mosaic steps must be positive"));
        }
        Ok(())
    }

    /// Rectangular mosaic centred on `center` (RA hours, Dec degrees),
    /// `width` by `height` degrees, visited in a serpentine.
    pub fn rectangle(&self, center: (f64, f64), width: f64, height: f64) -> Result<Plan> {
        self.check()?;
        let (ra0, dec0) = center;
        check_ra_dec(ra0, dec0)?;
        if dec0.abs() == 90.0 {
            return Err(invalid("rectangular mosaics are not possible exactly at a pole"));
        }
        if !(width >= 0.0 && height >= 0.0) {
            return Err(invalid("mosaic width and height must not be negative"));
        }
        let count = |size: f64, step: f64| ((size / step).ceil() as usize).max(1);
        let (cols, rows) = (count(width, self.step_ra_deg), count(height, self.step_dec_deg));
        check_panels(cols, rows)?;
        let ra_step = self.step_ra_deg / (15.0 * dec0.to_radians().cos());
        let mut panels = Vec::with_capacity(cols * rows);
        for row in 0..rows {
            for i in 0..cols {
                let col = if row % 2 == 0 { i } else { cols - 1 - i };
                panels.push((
                    (ra0 + centred(col, cols) * ra_step).rem_euclid(24.0),
                    dec0 + centred(row, rows) * self.step_dec_deg,
                ));
            }
        }
        if panels.iter().any(|p| p.1.abs() > 90.0) {
            return Err(invalid("the mosaic extends past a pole"));
        }
        Ok(build(self, panels))
    }

    /// Mosaic covering a polygon of (RA hours, Dec degrees) corners.
    pub fn polygon(&self, corners: &[(f64, f64)]) -> Result<Plan> {
        self.check()?;
        if corners.len() < 3 {
            return Err(invalid("a polygon needs at least 3 corners"));
        }
        for &(ra, dec) in corners {
            check_ra_dec(ra, dec)?;
        }
        let center = centroid(corners)?;
        let poly = corners
            .iter()
            .map(|&(ra, dec)| project((ra * 15.0).to_radians(), dec.to_radians(), center))
            .collect::<Result<Vec<_>>>()?;
        let twice_area: f64 = (0..poly.len())
            .map(|i| {
                let ((x1, y1), (x2, y2)) = (poly[i], poly[(i + 1) % poly.len()]);
                x1 * y2 - x2 * y1
            })
            .sum();
        if twice_area.abs() / 2.0 < 1e-15 {
            return Err(invalid("the polygon has no area"));
        }

        let range = |v: fn(&(f64, f64)) -> f64| {
            poly.iter().map(v).fold((f64::MAX, f64::MIN), |(a, b), x| (a.min(x), b.max(x)))
        };
        let ((x_min, x_max), (y_min, y_max)) = (range(|p| p.0), range(|p| p.1));
        let (dx, dy) = (self.step_ra_deg.to_radians(), self.step_dec_deg.to_radians());
        let count = |size: f64, step: f64| ((size / step).ceil() as usize).max(1);
        let (cols, rows) = (count(x_max - x_min, dx), count(y_max - y_min, dy));
        check_panels(cols, rows)?;

        let mut panels = Vec::new();
        let mut used_rows = 0;
        for row in 0..rows {
            let y = (y_min + y_max) / 2.0 + centred(row, rows) * dy;
            let mut line: Vec<(f64, f64)> = (0..cols)
                .map(|col| ((x_min + x_max) / 2.0 + centred(col, cols) * dx, y))
                .filter(|&p| contains(&poly, p))
                .collect();
            if line.is_empty() {
                continue;
            }
            if used_rows % 2 == 1 {
                line.reverse();
            }
            used_rows += 1;
            panels.extend(line);
        }
        if panels.is_empty() {
            panels.push((0.0, 0.0)); // smaller than one panel: use the centre
        }
        let sky = panels
            .into_iter()
            .map(|p| {
                let (ra, dec) = unproject(p, center);
                ((ra.to_degrees() / 15.0).rem_euclid(24.0), dec.to_degrees())
            })
            .collect();
        Ok(build(self, sky))
    }
}

fn check_panels(cols: usize, rows: usize) -> Result<()> {
    if cols.saturating_mul(rows) > 10_000 {
        return Err(invalid(format!("{cols} x {rows} panels is too many")));
    }
    Ok(())
}

fn centred(i: usize, n: usize) -> f64 {
    i as f64 - (n - 1) as f64 / 2.0
}

/// Mean direction of the corners, in radians.
fn centroid(corners: &[(f64, f64)]) -> Result<(f64, f64)> {
    let (mut x, mut y, mut z) = (0.0, 0.0, 0.0);
    for &(ra, dec) in corners {
        let (ra, dec) = ((ra * 15.0).to_radians(), dec.to_radians());
        x += dec.cos() * ra.cos();
        y += dec.cos() * ra.sin();
        z += dec.sin();
    }
    let r = (x * x + y * y + z * z).sqrt();
    if r / (corners.len() as f64) < 1e-12 {
        return Err(invalid("the corners have no common centre"));
    }
    Ok((y.atan2(x).rem_euclid(TAU), (z / r).asin()))
}

/// Gnomonic (tangent plane) projection.
fn project(ra: f64, dec: f64, (ra0, dec0): (f64, f64)) -> Result<(f64, f64)> {
    let d = ra - ra0;
    let cos_c = dec0.sin() * dec.sin() + dec0.cos() * dec.cos() * d.cos();
    if cos_c <= 0.0 {
        return Err(invalid("the polygon spans more than a hemisphere"));
    }
    Ok((
        dec.cos() * d.sin() / cos_c,
        (dec0.cos() * dec.sin() - dec0.sin() * dec.cos() * d.cos()) / cos_c,
    ))
}

fn unproject((x, y): (f64, f64), (ra0, dec0): (f64, f64)) -> (f64, f64) {
    let rho = x.hypot(y);
    if rho < 1e-15 {
        return (ra0, dec0);
    }
    let (sin_c, cos_c) = rho.atan().sin_cos();
    (
        ra0 + (x * sin_c).atan2(rho * dec0.cos() * cos_c - y * dec0.sin() * sin_c),
        (cos_c * dec0.sin() + y * sin_c * dec0.cos() / rho).asin(),
    )
}

fn contains(poly: &[(f64, f64)], (px, py): (f64, f64)) -> bool {
    let mut inside = false;
    let mut j = poly.len() - 1;
    for i in 0..poly.len() {
        let ((xi, yi), (xj, yj)) = (poly[i], poly[j]);
        if (yi > py) != (yj > py) && px < (xj - xi) * (py - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// One entry for [`schedule`].
#[derive(Debug, Clone)]
pub struct Slot<'a> {
    pub name: &'a str,
    pub ra: f64,
    pub dec: f64,
    /// Local start time, `"hh:mm"`.
    pub start: &'a str,
    pub lp_filter: bool,
}

/// Plan a night: each target runs until the next one starts, the last until
/// `end`. Times that go backwards are taken as past midnight.
pub fn schedule(plan_name: &str, slots: &[Slot], end: &str) -> Result<Plan> {
    if slots.is_empty() {
        return Err(invalid("a plan needs at least one target"));
    }
    let mut times = Vec::with_capacity(slots.len() + 1);
    for text in slots.iter().map(|s| s.start).chain([end]) {
        let mut t = minutes(text)?;
        while times.last().is_some_and(|&prev| t <= prev) {
            t += 1440;
        }
        times.push(t);
    }
    let mut targets = Vec::with_capacity(slots.len());
    for (s, t) in slots.iter().zip(times.windows(2)) {
        check_ra_dec(s.ra, s.dec)?;
        targets.push(target(s.name, (s.ra, s.dec), s.lp_filter, t[0], t[1] - t[0]));
    }
    Ok(finish(plan_name, targets))
}

fn minutes(text: &str) -> Result<u32> {
    text.trim()
        .split_once(':')
        .and_then(|(h, m)| Some((h.parse::<u32>().ok()?, m.parse::<u32>().ok()?)))
        .filter(|&(h, m)| h < 24 && m < 60)
        .map(|(h, m)| h * 60 + m)
        .ok_or_else(|| invalid(format!("time must be hh:mm, got {text:?}")))
}

/// Look up a target's coordinates (RA hours, Dec degrees) online: first in
/// NED, which is quick, then through the CDS Sesame service (SIMBAD, NED,
/// VizieR), which knows more names.
pub fn resolve_name(name: &str) -> Result<(f64, f64)> {
    let ned = ask_ned(name);
    if let Ok(Some(found)) = ned {
        return Ok(found);
    }
    let cds = ask_sesame(name);
    if let Ok(Some(found)) = cds {
        return Ok(found);
    }
    match (ned, cds) {
        (Err(ned), Err(cds)) => {
            Err(Error::Http(format!("could not reach NED ({ned}) or CDS Sesame ({cds})")))
        }
        (Ok(_), Err(_)) => Err(Error::NotFound(format!(
            "NED does not know {name:?}, and CDS Sesame is not answering; try a catalogue \
             number such as NGC 2237"
        ))),
        _ => Err(Error::NotFound(format!("no coordinates for {name:?}"))),
    }
}

fn agent(seconds: u64) -> ureq::Agent {
    let timeout = Some(Duration::from_secs(seconds));
    ureq::Agent::config_builder().timeout_global(timeout).build().into()
}

fn ask_ned(name: &str) -> std::result::Result<Option<(f64, f64)>, ureq::Error> {
    let query = json!({"name": {"v": name}}).to_string();
    let text = agent(8)
        .post("https://ned.ipac.caltech.edu/srs/ObjectLookup")
        .send_form([("json", query.as_str())])?
        .body_mut()
        .read_to_string()?;
    Ok(parse_ned(&text))
}

fn parse_ned(text: &str) -> Option<(f64, f64)> {
    let reply: Value = serde_json::from_str(text).ok()?;
    // 3 means one known object; lower codes are unknown or ambiguous names.
    if reply["ResultCode"] != 3 {
        return None;
    }
    let position = &reply["Preferred"]["Position"];
    Some((position["RA"].as_f64()? / 15.0, position["Dec"].as_f64()?))
}

fn ask_sesame(name: &str) -> std::result::Result<Option<(f64, f64)>, ureq::Error> {
    let url = format!(
        "https://cdsweb.u-strasbg.fr/cgi-bin/nph-sesame/-ox/SNV?{}",
        url_quote(name, false)
    );
    let xml = agent(8).get(&url).call()?.body_mut().read_to_string()?;
    Ok(parse_sesame(&xml))
}

fn parse_sesame(xml: &str) -> Option<(f64, f64)> {
    let options = roxmltree::ParsingOptions { allow_dtd: true, ..Default::default() };
    let doc = roxmltree::Document::parse_with_options(xml, options).ok()?;
    let number = |tag: &str| {
        doc.descendants().find(|n| n.has_tag_name(tag))?.text()?.trim().parse::<f64>().ok()
    };
    Some((number("jradeg")? / 15.0, number("jdedeg")?))
}

impl Seestar {
    /// Send a plan to the telescope, which starts running it.
    pub fn set_view_plan(&self, plan: &Plan) -> Result<Value> {
        let params = serde_json::to_value(plan).map_err(|e| invalid(e.to_string()))?;
        self.call("set_view_plan", params)
    }

    pub fn stop_view_plan(&self) -> Result<Value> {
        self.call("stop_func", json!({"name": "ViewPlan"}))
    }

    /// Progress of the running plan, if there is one.
    pub fn running_plan(&self) -> Result<Option<Value>> {
        Ok(self.iscope_get_app_state()?.get("ViewPlan").cloned())
    }

    /// Progress of a batch stack, if there is one.
    pub fn batch_stack_status(&self) -> Result<Option<Value>> {
        Ok(self.iscope_get_app_state()?.get("BatchStack").cloned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schedule_wraps_past_midnight() {
        let slot = |name, start| Slot { name, ra: 1.0, dec: 2.0, start, lp_filter: false };
        let plan = schedule("n", &[slot("a", "22:00"), slot("b", "01:30")], "04:00").unwrap();
        let times: Vec<_> = plan.targets.iter().map(|t| (t.start_min, t.duration_min)).collect();
        assert_eq!(times, [(1320, 210), (1530, 150)]);
        assert!(schedule("n", &[slot("a", "25:00")], "04:00").is_err());
    }

    #[test]
    fn ned_reply() {
        let known = r#"{"ResultCode": 3, "Preferred": {"Name": "Messier 031",
            "Position": {"RA": 10.68479292, "Dec": 41.269065}}}"#;
        let (ra, dec) = parse_ned(known).unwrap();
        assert!((ra - 0.71232).abs() < 1e-4 && dec == 41.269065);
        assert!(parse_ned(r#"{"StatusCode": 100, "ResultCode": 0}"#).is_none());
        assert!(parse_ned("<html>").is_none());
    }

    #[test]
    #[ignore = "needs the internet"]
    fn looks_up_names_online() {
        for (name, ra, dec) in
            [("M 31", 0.712, 41.27), ("M 42", 5.588, -5.39), ("NGC 2237", 6.52, 5.0)]
        {
            let got = resolve_name(name).unwrap();
            assert!((got.0 - ra).abs() < 0.04 && (got.1 - dec).abs() < 0.2, "{name}: {got:?}");
        }
        println!("Rosette: {:?}", resolve_name("Rosette").map_err(|e| e.to_string()));
    }

    #[test]
    fn sesame_reply() {
        let xml = r#"<?xml version="1.0"?><!DOCTYPE Sesame SYSTEM "x.dtd">
            <Sesame><Target><Resolver><jradeg>10.6847</jradeg><jdedeg>+41.269</jdedeg>
            </Resolver></Target></Sesame>"#;
        let (ra, dec) = parse_sesame(xml).unwrap();
        assert!((ra - 0.71231).abs() < 1e-4 && dec == 41.269);
        assert!(parse_sesame("<Sesame><Target/></Sesame>").is_none());
    }
}
