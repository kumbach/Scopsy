//! A plan as a QR code for the Seestar app, like "Share QR code" in that app. The code has
//! only a link: the plan itself is uploaded to ZWO's server, where the app that scans
//! the code gets it. Found out by others from the app (3.4.1), see
//! seestarpy.readthedocs.io, and not documented by ZWO. It needs no account.
//!
//! Anyone with the link can read the plan, and it cannot be deleted, so this is only done
//! when the user asks for it.

use std::time::Duration;

use eframe::egui::{Color32, ColorImage};
use qrcodegen::{QrCode, QrCodeEcc};
use seestar::plan::Plan;
use serde_json::{json, Value};

const SERVICE: &str = "https://api.seestar.com/v1/share/plan";
/// The app takes no other codes.
const LINK: &str = "https://app.zwoastro.com/Seestar/plan?id=";
/// Minutes. The app leaves out targets that are not on these steps.
const STEP: u32 = 10;
/// The white border that a code needs, in modules.
const BORDER: i32 = 4;

/// Start and duration on the steps of the app, without overlaps.
fn round(plan: &mut Plan) {
    let nearest = |minutes: u32| (minutes + STEP / 2) / STEP * STEP;
    let mut free = 0;
    for t in &mut plan.targets {
        let end = nearest(t.start_min + t.duration_min);
        t.start_min = nearest(t.start_min).max(free);
        free = end.max(t.start_min + STEP);
        t.duration_min = free - t.start_min;
    }
}

/// What the service wants: the targets as text, in a record that is text too.
pub fn request(mut plan: Plan, now_ms: i64) -> Value {
    round(&mut plan);
    let minutes: u32 = plan.targets.iter().map(|t| t.duration_min).sum();
    let targets: Vec<Value> = plan
        .targets
        .iter()
        .map(|t| {
            json!({"target_id": t.target_id, "target_name": t.target_name,
                   "alias_name": t.alias_name, "target_ra_dec": t.target_ra_dec,
                   "start_min": t.start_min, "duration_min": t.duration_min,
                   "lp_filter": t.lp_filter, "camera": t.extra.get("camera"),
                   "camera_mode": "tele", "mosaic": null, "second_camera": null,
                   "mount": null, "ai_generated": false})
        })
        .collect();
    let record = json!({"id": "", "name": plan.plan_name, "payload": json!(targets).to_string(),
                        "createTime": now_ms, "operationTime": now_ms, "operation": "update",
                        "recommendDurationMinute": minutes,
                        "extra": json!({"wideIncrementId": 0}).to_string()});
    json!({"payload": record.to_string(),
           "metadata": {"planName": plan.plan_name, "targetCount": targets.len(),
                        "shootingDurationMinutes": minutes}})
}

fn link(reply: &str) -> Result<String, String> {
    let reply: Value = serde_json::from_str(reply).map_err(|_| "unexpected answer")?;
    if reply["code"] != 200 {
        return Err(format!("it answered {}: {}", reply["code"], reply["msg"]));
    }
    let link = reply["data"]["shareLink"].as_str().filter(|l| l.starts_with(LINK));
    Ok(link.ok_or("unexpected answer")?.to_owned())
}

/// Upload a [`request`] and get the link to it. Takes up to 20 seconds, so not for the
/// UI thread.
pub fn upload(request: &Value) -> Result<String, String> {
    let timeout = Some(Duration::from_secs(20));
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(timeout).build().into();
    let reply = agent
        .post(SERVICE)
        .header("Content-Type", "application/json")
        .header("X-Lang", "en")
        .header("x-service-platform", "seestar")
        .header("x-params", r#"{"platform": "scopsy"}"#)
        .send(request.to_string())
        .and_then(|mut r| r.body_mut().read_to_string())
        .map_err(|e| e.to_string())?;
    link(&reply)
}

/// The code with its border, one pixel for each module.
pub fn code(link: &str) -> Result<ColorImage, String> {
    let code = QrCode::encode_text(link, QrCodeEcc::Medium).map_err(|e| e.to_string())?;
    let side = code.size() + 2 * BORDER;
    let at = |i: i32| code.get_module(i % side - BORDER, i / side - BORDER);
    let pixels = (0..side * side).map(|i| if at(i) { Color32::BLACK } else { Color32::WHITE });
    Ok(ColorImage { size: [side as usize; 2], pixels: pixels.collect() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use seestar::plan::{schedule, Slot};

    fn times(plan: &Plan) -> Vec<(u32, u32)> {
        plan.targets.iter().map(|t| (t.start_min, t.duration_min)).collect()
    }

    fn plan(starts: &[&str], end: &str) -> Plan {
        let slot = |start| Slot { name: "M 42", ra: 5.588, dec: -5.39, start, lp_filter: true };
        let slots: Vec<_> = starts.iter().map(|s| slot(*s)).collect();
        schedule("Test", &slots, end).unwrap()
    }

    #[test]
    fn times_are_on_the_steps_of_the_app() {
        let rounded = |starts: &[&str], end| {
            let mut plan = plan(starts, end);
            round(&mut plan);
            times(&plan)
        };
        assert_eq!(rounded(&["22:00", "01:30"], "04:00"), [(1320, 210), (1530, 150)]);
        assert_eq!(rounded(&["22:04", "22:55"], "23:57"), [(1320, 60), (1380, 60)]);
        // Short ones still get a step each.
        assert_eq!(
            rounded(&["22:00", "22:02", "22:04"], "22:06"),
            [(1320, 10), (1330, 10), (1340, 10)]
        );
    }

    #[test]
    fn the_plan_is_text_within_text() {
        let mut plan = plan(&["22:00", "23:00"], "00:30");
        plan.targets[1].set_exposure(30);
        let request = request(plan.clone(), 5);
        let about = json!({"planName": "Test", "targetCount": 2, "shootingDurationMinutes": 150});
        assert_eq!(request["metadata"], about);
        let record: Value = serde_json::from_str(request["payload"].as_str().unwrap()).unwrap();
        assert_eq!((&record["name"], &record["createTime"]), (&json!("Test"), &json!(5)));
        let targets: Value = serde_json::from_str(record["payload"].as_str().unwrap()).unwrap();
        let first = json!({"target_id": plan.targets[0].target_id, "target_name": "M 42",
            "alias_name": "", "target_ra_dec": [5.588, -5.39], "start_min": 1320,
            "duration_min": 60, "lp_filter": true, "camera": null, "camera_mode": "tele",
            "mosaic": null, "second_camera": null, "mount": null, "ai_generated": false});
        assert_eq!(targets[0], first);
        assert_eq!(targets[1]["camera"]["exp_ms"]["stack_l"], 30_000);
    }

    #[test]
    fn only_a_link_to_a_plan_is_taken() {
        let good = format!("{LINK}sh0xivw4");
        let reply = json!({"code": 200, "data": {"shareId": "sh0xivw4", "shareLink": good}});
        assert_eq!(link(&reply.to_string()), Ok(good));
        let other = json!({"code": 200, "data": {"shareLink": "https://example.com/"}});
        assert!(link(&other.to_string()).is_err() && link("<html>").is_err());
        let refused = link(r#"{"code": 100002, "msg": "Parameter error"}"#).unwrap_err();
        assert!(refused.contains("Parameter error"));
    }

    #[test]
    fn the_code_has_a_white_border() {
        let image = code(&format!("{LINK}sh0xivw4")).unwrap();
        let side = image.size[0];
        let at = |x: usize, y: usize| image.pixels[y * side + x] == Color32::BLACK;
        assert!((0..side).all(|i| !at(i, 3) && !at(3, i) && !at(side - 4, i) && !at(i, side - 4)));
        // The corners of the three big squares.
        assert!(at(4, 4) && at(side - 5, 4) && at(4, side - 5));
    }
}
