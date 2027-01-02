//! A pretend Seestar for trying software indoors. Connect to 127.0.0.1.
//!
//! It covers the common commands and sends plausible events, based on
//! seestarpy's documentation. It is NOT a faithful copy of the firmware.
//!
//! With `-- --fast`, a plan starts at once and each of its minutes takes a
//! second.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use chrono::{Datelike, Timelike};
use image::ImageEncoder;
use seestar::stream::{Image, Pixels};
use serde_json::{json, Value};

#[derive(Default)]
struct Scope {
    parked: bool,
    eq_mode: bool,
    tracking: bool,
    radec: (f64, f64),
    altaz: (f64, f64),
    target: Option<(String, f64, f64)>,
    lp: bool,
    stage: Option<&'static str>,
    /// The last stage, which is still reported after a stop.
    ended: Option<&'static str>,
    stacked: i64,
    dropped: i64,
    exposure_ms: i64,
    gain: i64,
    focus: i64,
    heater: bool,
    volume: String,
    indicator: i64,
    raw_images: bool,
    /// Save every exposure and stack none.
    continuous: bool,
    /// Save every stacked exposure, and also the rejected ones.
    save_frames: [bool; 2],
    /// Start stacking after going to a target, as a real one does. Off at first.
    stack_after_goto: bool,
    /// The general settings to refocus and to park in plans.
    plan_options: [bool; 2],
    /// 0 dark, 1 IR cut, 2 light pollution.
    wheel: i64,
    /// Bumped to cancel whatever is in progress.
    job: u64,
    /// The loaded plan, and a number bumped to cancel it.
    plan: Option<Value>,
    plan_job: u64,
    /// Paths of deleted images. The folders all hold the same ones.
    deleted: Vec<String>,
    /// The one whose files are listed.
    listed: String,
}

type Shared = Arc<Mutex<Scope>>;
type Clients = Arc<Mutex<Vec<TcpStream>>>;

const FILES: usize = 12;
/// Folder with the exposures of the stack that is running.
const NOW: &str = "Now_sub";

fn main() {
    let scope: Shared = Arc::new(Mutex::new(Scope {
        parked: true,
        eq_mode: true,
        plan_options: [true, true],
        radec: (5.0, 53.5),
        altaz: (10.0, 180.0),
        exposure_ms: 20_000,
        gain: 80,
        volume: "backyard".into(),
        indicator: 50,
        focus: 1580,
        wheel: 1,
        ..Default::default()
    }));
    let clients: Clients = Default::default();
    for port in [4800, 4804] {
        let scope = scope.clone();
        listen(port, move |s| images(s, &scope));
    }
    let s = scope.clone();
    listen(80, move |stream| files(stream, &s));
    let (s, c) = (scope.clone(), clients.clone());
    thread::spawn(move || loop {
        thread::sleep(Duration::from_secs(5));
        emit(&c, json!({"Event": "PiStatus", "temp": 21.5, "battery_capacity": 81}));
        let mut s = s.lock().unwrap();
        if s.tracking {
            s.altaz.1 = (s.altaz.1 + 0.02) % 360.0;
        }
    });
    println!("Simulated Seestar ready. Connect to 127.0.0.1");
    let listener = TcpListener::bind("127.0.0.1:4700").expect("port 4700 is in use");
    for stream in listener.incoming().flatten() {
        let (scope, clients) = (scope.clone(), clients.clone());
        clients.lock().unwrap().push(stream.try_clone().unwrap());
        thread::spawn(move || control(stream, &scope, &clients));
    }
}

fn listen(port: u16, handler: impl Fn(TcpStream) + Clone + Send + 'static) {
    match TcpListener::bind(("127.0.0.1", port)) {
        Ok(l) => drop(thread::spawn(move || {
            for s in l.incoming().flatten() {
                let handler = handler.clone();
                thread::spawn(move || handler(s));
            }
        })),
        Err(e) => println!("port {port} unavailable, that part is off: {e}"),
    }
}

fn emit(clients: &Clients, event: Value) {
    let line = format!("{event}\r\n");
    clients.lock().unwrap().retain_mut(|c| c.write_all(line.as_bytes()).is_ok());
}

fn control(stream: TcpStream, scope: &Shared, clients: &Clients) {
    for line in BufReader::new(stream.try_clone().unwrap()).lines().map_while(Result::ok) {
        let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
        let method = msg["method"].as_str().unwrap_or_default();
        if !method.contains("get_") && method != "test_connection" {
            println!("{method} {}", msg["params"]);
        }
        let mut reply = match handle(method, &msg["params"], scope, clients) {
            Ok(result) => json!({"code": 0, "result": result}),
            Err((code, error)) => json!({"code": code, "error": error}),
        };
        reply["id"] = msg["id"].clone();
        reply["method"] = json!(method);
        if (&stream).write_all(format!("{reply}\r\n").as_bytes()).is_err() {
            return;
        }
    }
}

fn handle(m: &str, p: &Value, shared: &Shared, clients: &Clients) -> Result<Value, (i64, String)> {
    let mut s = shared.lock().unwrap();
    // Run `steps` in the background: (delay, event, change), until cancelled.
    type Step = (u64, Value, fn(&mut Scope));
    let run = |s: &mut Scope, steps: Vec<Step>| {
        s.job += 1;
        let (job, shared, clients) = (s.job, shared.clone(), clients.clone());
        thread::spawn(move || {
            for (delay, event, change) in steps {
                // A stop is answered soon, not at the next step.
                let due = Instant::now() + Duration::from_millis(delay);
                while Instant::now() < due && shared.lock().unwrap().job == job {
                    let left = due.saturating_duration_since(Instant::now());
                    thread::sleep(left.min(Duration::from_millis(20)));
                }
                let mut s = shared.lock().unwrap();
                if s.job != job {
                    let mut name = event["Event"].clone();
                    drop(s);
                    // The real one takes some seconds to end an alignment.
                    if name == "3PPA" || name == "EqModePA" {
                        name = json!("EqModePA");
                        thread::sleep(Duration::from_secs(2));
                    }
                    emit(&clients, json!({"Event": name, "state": "cancel", "lapse_ms": 1}));
                    return;
                }
                change(&mut s);
                drop(s);
                emit(&clients, event);
            }
        });
    };
    let ev = |name: &str, state: &str| json!({"Event": name, "state": state, "lapse_ms": 1000, "route": []});
    Ok(match m {
        "get_device_state" => json!({
            "device": {"product_model": "Seestar S50 Pro (simulated)", "sn": "simulator",
                       "firmware_ver_string": "9.31", "firmware_ver_int": 2931, "focal_len": 260.0},
            "ap": {"ssid": "S50-Simulator"},
            "camera": {"debayer_pattern": "GR"},
            "mount": {"close": s.parked, "tracking": s.tracking, "equ_mode": s.eq_mode},
            "pi_status": {"battery_capacity": 81, "charge_online": false, "temp": 21.5},
            "storage": {"storage_volume": [{"free_mb": 98_304}]},
            "balance_sensor": {"data": {"angle": 0.4, "x": 0.0042, "y": -0.0056, "z": 1.0}},
            "setting": {"isp_gain": -9990.0, "heater_enable": s.heater,
                "beep_volume": s.volume, "light_brightness": s.indicator, "preview":
                {"image_transfer_mode": if s.raw_images { "Raw" } else { "Jpg" }}},
        }),
        "iscope_get_app_state" => {
            let mut view = json!({"mode": "none", "state": "complete"});
            if let Some(stage) = s.ended {
                view = json!({"mode": "none", "state": "cancel", "stage": stage});
            }
            if let Some(stage) = s.stage {
                let mut stack = json!({"Exposure": {"exp_ms": s.exposure_ms}});
                match s.continuous {
                    true => stack["cont_capt_frame"] = json!(s.stacked),
                    false => {
                        stack["stacked_frame"] = json!(s.stacked);
                        stack["dropped_frame"] = json!(s.dropped);
                    }
                }
                view = json!({"mode": "star", "state": "working", "stage": stage,
                              "lp_filter": s.lp, "gain": s.gain,
                              "Stack": stack});
                if let Some((name, ra, dec)) = &s.target {
                    view["target_name"] = json!(name);
                    view["target_ra_dec"] = json!([ra, dec]);
                }
            }
            let mut state = json!({"View": view, "FocuserMove": {"position": s.focus}});
            if let Some(plan) = &s.plan {
                state["ViewPlan"] = plan.clone();
            }
            state
        }
        "get_user_location" => json!([-113.5, 53.5]), // longitude first
        "set_view_plan" => {
            let list = p["list"].as_array().cloned().unwrap_or_default();
            let valid = |t: &Value| {
                t["target_ra_dec"][0].as_f64().is_some_and(|ra| (0.0..24.0).contains(&ra))
                    && t["target_ra_dec"][1].as_f64().is_some()
                    && t["start_min"].is_u64()
                    && t["duration_min"].as_u64().is_some_and(|d| d > 0)
            };
            if list.is_empty() || !list.iter().all(valid) {
                return Err((109, "unexpected param".into()));
            }
            s.plan = Some(json!({"state": "working", "lapse_ms": 0, "plan": p}));
            s.plan_job += 1;
            let (job, shared, clients) = (s.plan_job, shared.clone(), clients.clone());
            let park = p["viewplan_gohome"].as_bool().unwrap_or(false);
            thread::spawn(move || run_plan(job, list, park, &shared, &clients));
            json!(0)
        }
        "stop_func" if p["name"] == "ViewPlan" => {
            s.plan_job += 1;
            if let Some(plan) = &mut s.plan {
                plan["state"] = json!("cancel");
            }
            json!(0)
        }
        "get_setting" => json!({
            "plan_target_af": s.plan_options[0], "viewplan_gohome": s.plan_options[1],
            "exp_ms": {"stack_l": s.exposure_ms}, "heater_enable": s.heater,
            "stack_after_goto": s.stack_after_goto,
            "stack": {"dbe": true, "star_correction": true, "cont_capt": s.continuous,
                "save_discrete_ok_frame": s.save_frames[0],
                "save_discrete_frame": s.save_frames[1]},
            "stack_dither": {"pix": 50, "interval": 5, "enable": true}}),
        "set_setting" => {
            if let Some(ms) = p["exp_ms"]["stack_l"].as_i64() {
                s.exposure_ms = ms;
            }
            if let Some(mode) = p["preview"]["image_transfer_mode"].as_str() {
                s.raw_images = mode == "Raw";
            }
            if let Some(volume) = p["beep_volume"].as_str() {
                s.volume = volume.into();
            }
            if let Some(brightness) = p["light_brightness"].as_i64() {
                s.indicator = brightness;
            }
            if let Some(on) = p["stack_after_goto"].as_bool() {
                s.stack_after_goto = on;
            }
            if let Some(on) = p["stack"]["cont_capt"].as_bool() {
                s.continuous = on;
            }
            for (i, name) in ["save_discrete_ok_frame", "save_discrete_frame"].iter().enumerate() {
                if let Some(on) = p["stack"][name].as_bool() {
                    s.save_frames[i] = on;
                }
            }
            for (i, name) in ["plan_target_af", "viewplan_gohome"].into_iter().enumerate() {
                if let Some(on) = p[name].as_bool() {
                    s.plan_options[i] = on;
                }
            }
            // As on a real S50 Pro.
            if p.get("heater_enable").is_some() {
                return Err((109, "unexpected param".into()));
            }
            json!(0)
        }
        "get_control_value" if p[0] == "Temperature" => {
            json!({"name": "Temperature", "type": "number", "value": 18.4, "value_wide": 0.0})
        }
        "set_control_value" => {
            s.gain = p[1].as_i64().unwrap_or(80);
            json!(0)
        }
        "scope_get_equ_coord" => json!({"ra": s.radec.0, "dec": s.radec.1}),
        "scope_get_horiz_coord" => json!({"alt": s.altaz.0, "az": s.altaz.1}),
        "scope_move_to_horizon" => {
            run(
                &mut s,
                vec![
                    (300, ev("ScopeMoveToHorizon", "working"), |_| {}),
                    (2500, ev("ScopeMoveToHorizon", "complete"), |s| s.parked = false),
                ],
            );
            json!(0)
        }
        "scope_park" => {
            if !s.parked {
                s.eq_mode = p["equ_mode"].as_bool().unwrap_or(false);
            }
            s.stage = None;
            run(
                &mut s,
                vec![
                    (300, ev("ScopeHome", "working"), |s| s.tracking = false),
                    (2500, ev("ScopeHome", "complete"), |s| s.parked = true),
                ],
            );
            json!(0)
        }
        "scope_set_track_state" => {
            s.tracking = p.as_bool().unwrap_or(false);
            json!(0)
        }
        "scope_speed_move" => {
            let (angle, speed) =
                (p["angle"].as_f64().unwrap_or(0.0), p["speed"].as_f64().unwrap_or(0.0));
            let step = speed / 240.0 * p["dur_sec"].as_f64().unwrap_or(0.0);
            s.altaz.0 = (s.altaz.0 + step * angle.to_radians().sin()).clamp(-5.0, 90.0);
            s.altaz.1 = (s.altaz.1 + step * angle.to_radians().cos()).rem_euclid(360.0);
            json!(0)
        }
        "iscope_start_view" => {
            let at = (p["target_ra_dec"][0].as_f64(), p["target_ra_dec"][1].as_f64());
            s.lp = p["lp_filter"].as_bool().unwrap_or(false);
            s.wheel = if s.lp { 2 } else { 1 };
            (s.stacked, s.dropped, s.parked) = (0, 0, false);
            let (Some(ra), Some(dec)) = at else {
                s.stage = Some("ContinuousExposure");
                return Ok(json!(0));
            };
            s.target = Some((p["target_name"].as_str().unwrap_or("").into(), ra, dec));
            s.stage = Some("AutoGoto");
            run(
                &mut s,
                vec![
                    (200, ev("AutoGoto", "start"), |_| {}),
                    (300, ev("ScopeGoto", "working"), |_| {}),
                    (2500, ev("ScopeGoto", "complete"), |s| {
                        let (_, ra, dec) = s.target.clone().unwrap();
                        s.radec = (ra, dec);
                        s.altaz = (55.0, 140.0);
                    }),
                    (300, ev("PlateSolve", "working"), |_| {}),
                    (1500, ev("PlateSolve", "complete"), |s| s.tracking = true),
                    (200, ev("AutoGoto", "complete"), |s| {
                        // The frames are not counted then.
                        s.stage =
                            Some(if s.stack_after_goto { "Stack" } else { "ContinuousExposure" });
                    }),
                ],
            );
            json!(0)
        }
        "iscope_start_stack" => {
            if s.stage != Some("ContinuousExposure") {
                return Err((207, "fail to operate".into()));
            }
            (s.stage, s.stacked, s.dropped) = (Some("Stack"), 0, 0);
            s.job += 1;
            let (job, shared, clients) = (s.job, shared.clone(), clients.clone());
            thread::spawn(move || loop {
                thread::sleep(Duration::from_secs(3));
                let mut s = shared.lock().unwrap();
                if s.job != job {
                    return;
                }
                if !s.continuous && s.stacked % 7 == 6 && s.dropped * 7 < s.stacked {
                    s.dropped += 1;
                } else {
                    s.stacked += 1;
                }
                let event = match s.continuous {
                    true => json!({"Event": "Stack", "state": "working",
                        "cont_capt_frame": s.stacked, "lapse_ms": 1}),
                    false => json!({"Event": "Stack", "state": "working",
                        "stacked_frame": s.stacked, "dropped_frame": s.dropped, "lapse_ms": 1}),
                };
                drop(s);
                emit(&clients, event);
            });
            json!(0)
        }
        "iscope_stop_view" => {
            s.job += 1;
            s.ended = s.stage.or(s.ended);
            s.stage = match p["stage"].as_str() {
                Some("Stack") if s.stage == Some("Stack") => Some("ContinuousExposure"),
                _ => None,
            };
            json!(0)
        }
        "start_auto_focuse" => {
            run(
                &mut s,
                vec![
                    (200, ev("AutoFocus", "start"), |_| {}),
                    (3000, ev("AutoFocus", "complete"), |s| s.focus = 1612),
                ],
            );
            json!(0)
        }
        "move_focuser" => {
            s.focus = p["step"].as_i64().unwrap_or(s.focus);
            json!({"step": s.focus})
        }
        "get_focuser_position" => json!(s.focus),
        "start_polar_align" => {
            if !s.eq_mode {
                return Err((207, "fail to operate".into()));
            }
            let mut done = ev("EqModePA", "complete");
            (done["total"], done["x"], done["y"]) = (json!(0.42), json!(-0.31), json!(0.28));
            // In place, after the tripod was adjusted.
            if p["restart"] == false {
                (done["total"], done["x"], done["y"]) = (json!(0.21), json!(-0.15), json!(0.14));
            }
            // The result is there before the end.
            let mut calc = ev("3PPA", if p["restart"] == false { "calc4" } else { "calc3" });
            calc["pa_error"] = json!({"total": done["total"], "x": done["x"], "y": done["y"]});
            let mut steps: Vec<Step> = vec![
                (300, ev("EqModePA", "start"), |s| s.parked = false),
                (1500, ev("3PPA", "working"), |_| {}),
                (2000, calc, |_| {}),
                (1000, done, |_| {}),
            ];
            // Then the gyro reports that someone is turning the tripod.
            if p["restart"] != false {
                for (total, x, y) in [(0.36, -0.26, 0.25), (0.30, -0.22, 0.20), (0.23, -0.17, 0.15)]
                {
                    let mut turned = ev("EqModePA", "complete");
                    (turned["total"], turned["x"], turned["y"]) =
                        (json!(total), json!(x), json!(y));
                    steps.push((1000, turned, |_| {}));
                }
            }
            run(&mut s, steps);
            json!(0)
        }
        "stop_auto_focuse" | "stop_polar_align" => {
            s.job += 1;
            json!(0)
        }
        "get_albums" => {
            let mut folders = vec![
                json!({"name": "M 42", "count": 2}),
                json!({"name": "M 42_sub", "count": FILES - s.deleted.len()}),
            ];
            // The real one saves every exposure of a stack.
            if s.stage == Some("Stack") && s.stacked > 0 {
                let now = chrono::Local::now().format("%Y%m%d-%H%M%S");
                let thn = format!("{NOW}/Light_{now}_thn.jpg");
                folders.push(json!({"name": NOW, "count": s.stacked, "thn": thn}));
            }
            json!({"list": [{"group_name": "DeepSky", "files": folders}]})
        }
        "pi_get_time" => {
            let t = chrono::Local::now();
            json!({"year": t.year(), "mon": t.month(), "day": t.day(),
                   "hour": t.hour(), "min": t.minute(), "sec": t.second()})
        }
        "get_img_file_page_number" => {
            s.listed = p["dir"].as_str().unwrap_or_default().to_owned();
            json!(1)
        }
        "delete_image" => {
            for path in p["name"].as_array().into_iter().flatten().filter_map(|n| n.as_str()) {
                s.deleted.push(path.to_owned());
            }
            json!(0)
        }
        "get_img_file_page_name" => json!((0..FILES)
            .map(|i| json!({"name": format!("Light_M 42_20.0s_LP{}_20261220-01{:02}{:02}.fit",
                            if i == FILES - 1 { "_failed" } else { "" }, i * 21 / 60, i * 21 % 60),
                            "size_k": 2048, "is_dir": false}))
            .filter(|f| {
                let path = format!("{}/{}", s.listed, f["name"].as_str().unwrap_or_default());
                !s.deleted.contains(&path)
            })
            .collect::<Vec<_>>()),
        "pi_output_set2" => {
            s.heater = p["heater"]["state"] == true;
            json!(0)
        }
        "get_wheel_position" => json!(s.wheel),
        "set_wheel_position" => {
            s.wheel = p[0].as_i64().unwrap_or(1);
            json!(0)
        }
        "test_connection" | "pi_set_time" | "pi_shutdown" | "pi_reboot" => json!(0),
        _ => return Err((103, "method not found".into())),
    })
}

/// Work through a plan by giving the ordinary commands at the right times.
/// Stopping only the view does not end it: the next target still starts.
fn run_plan(job: u64, list: Vec<Value>, park: bool, scope: &Shared, clients: &Clients) {
    let fast = std::env::args().any(|a| a == "--fast");
    let midnight = chrono::Local::now().date_naive();
    let now = || {
        let since = chrono::Local::now().naive_local() - midnight.and_time(Default::default());
        since.num_seconds()
    };
    // Sleep, unless the plan is cancelled.
    let wait = |seconds: i64| {
        for _ in 0..seconds.max(0) * 2 {
            thread::sleep(Duration::from_millis(500));
            if scope.lock().unwrap().plan_job != job {
                return false;
            }
        }
        scope.lock().unwrap().plan_job == job
    };
    let state = |s: &str| emit(clients, json!({"Event": "ViewPlan", "state": s, "lapse_ms": 1}));
    let give = |method: &str, params: Value| {
        println!("  plan: {method} {params}");
        let _ = handle(method, &params, scope, clients);
    };
    state("working");
    for t in &list {
        let (start, minutes) =
            (t["start_min"].as_i64().unwrap(), t["duration_min"].as_i64().unwrap());
        // A start in the past begins at once, but keeps its end.
        let end = if fast { now() + minutes.max(8) } else { (start + minutes) * 60 };
        if !fast && !wait(start * 60 - now()) {
            return state("cancel");
        }
        // The real one ignores the exposure of the target, too.
        give("iscope_start_view", t.clone());
        if !wait(6) {
            return state("cancel");
        }
        give("iscope_start_stack", json!({"restart": true}));
        if !wait(end - now()) {
            return state("cancel");
        }
        give("iscope_stop_view", json!({}));
    }
    if park {
        let eq_mode = scope.lock().unwrap().eq_mode;
        give("scope_park", json!({"equ_mode": eq_mode}));
    }
    if let Some(plan) = &mut scope.lock().unwrap().plan {
        plan["state"] = json!("complete");
    }
    state("complete");
}

/// The current exposure, or 2 MB of nothing for any other path, slowly enough
/// to see progress.
fn files(mut s: TcpStream, scope: &Shared) {
    let mut request = [0u8; 4096];
    let n = s.read(&mut request).unwrap_or(0);
    let request = String::from_utf8_lossy(&request[..n]);
    if request.contains(".jpg") {
        let file = jpeg(&stars(1.0, 1.0, true));
        let head = "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length:";
        let _ = s.write_all(format!("{head} {}\r\n\r\n", file.len()).as_bytes());
        let _ = s.write_all(&file);
        return;
    }
    if request.contains(NOW) {
        // The stars swell slowly, as if the focus drifted, and the sky gets
        // brighter.
        let depth = scope.lock().unwrap().stacked.min(60) as f64;
        let raw = stars(1.0, 1.0 + 0.015 * depth, false);
        let pixels = raw.chunks(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
        let file = Image { width: W, height: H, pixels: Pixels::Bayer16(pixels) }.to_fits();
        let head = "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length:";
        let _ = s.write_all(format!("{head} {}\r\n\r\n", file.len()).as_bytes());
        let _ = s.write_all(&file);
        return;
    }
    let _ = s.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 2097152\r\n\r\n");
    for _ in 0..16 {
        thread::sleep(Duration::from_millis(40));
        if s.write_all(&[0u8; 131_072]).is_err() {
            return;
        }
    }
}

fn images(s: TcpStream, scope: &Shared) {
    for line in BufReader::new(s.try_clone().unwrap()).lines().map_while(Result::ok) {
        let wanted = ["get_stacked_img", "get_current_img", "begin_streaming"];
        if !wanted.iter().any(|w| line.contains(w)) {
            continue;
        }
        let (stage, depth, raw) = {
            let s = scope.lock().unwrap();
            (s.stage, s.stacked, s.raw_images)
        };
        let stacked = line.contains("get_stacked_img");
        let (kind, payload) = match stage {
            None => return, // the real one hangs up too when it has no view
            Some("Stack") if stacked && depth > 0 => {
                let pixels = stars(depth as f64, 1.0, true);
                if raw {
                    (5, pixels)
                } else {
                    (4, jpeg(&pixels))
                }
            }
            // The real one sends no raw exposures while it is stacking.
            Some("Stack") if !stacked && !raw => (4, jpeg(&stars(1.0, 1.0, true))),
            Some("ContinuousExposure") if !stacked => (1, stars(1.0, 1.0, false)),
            _ => (0, Vec::new()),
        };
        let mut header = [0u8; 80];
        header[..2].copy_from_slice(&[0x03, 0xC3]);
        header[4..6].copy_from_slice(&80u16.to_be_bytes());
        header[6..10].copy_from_slice(&(payload.len() as u32).to_be_bytes());
        header[13] = kind;
        let request: Value = serde_json::from_str(&line).unwrap_or_default();
        header[15] = request["id"].as_u64().unwrap_or(0) as u8;
        // As on the real one, a JPEG does not tell its size here.
        if kind == 1 || kind == 5 {
            header[16..18].copy_from_slice(&(W as u16).to_be_bytes());
            header[18..20].copy_from_slice(&(H as u16).to_be_bytes());
        }
        if (&s).write_all(&header).and_then(|_| (&s).write_all(&payload)).is_err() {
            return;
        }
    }
}

const W: usize = 1080;
const H: usize = 1920;

/// Stretched, as the telescope does it before sending a JPEG.
fn jpeg(rgb16: &[u8]) -> Vec<u8> {
    let pixels = rgb16.chunks(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
    let image = Image { width: W, height: H, pixels: Pixels::Rgb16(pixels) };
    let mut out = Vec::new();
    let encoder = image::codecs::jpeg::JpegEncoder::new(&mut out);
    let colour = image::ExtendedColorType::Rgb8;
    encoder.write_image(&image.to_rgb8(), W as u32, H as u32, colour).unwrap();
    out
}

/// A star field with a nebula. Noise falls as `depth` grows.
fn stars(depth: f64, width: f64, rgb: bool) -> Vec<u8> {
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut random = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 11) as f64 / (1u64 << 53) as f64
    };
    let mut img = vec![[0f64; 3]; W * H];
    let sky = 1100.0 + 1500.0 * (width - 1.0);
    for (i, px) in img.iter_mut().enumerate() {
        let (x, y) = ((i % W) as f64 / W as f64 - 0.5, (i / W) as f64 / W as f64 - 0.9);
        let r = x.hypot(y * 0.8) * 4.0;
        let swirl = 1.0 + 0.5 * (x * 17.0 + (y * 11.0).sin() * 2.0).sin();
        let glow = 420.0 * swirl * (-r * r).exp();
        *px = [sky + glow, sky + glow * 0.35, sky + glow * 0.5];
    }
    for _ in 0..400 {
        let (cx, cy) = (random() * W as f64, random() * H as f64);
        let (peak, tint) = (300.0 / (random() + 0.006), random());
        for y in (cy as usize).saturating_sub(9)..(cy as usize + 9).min(H) {
            for x in (cx as usize).saturating_sub(9)..(cx as usize + 9).min(W) {
                let d2 = (x as f64 - cx).powi(2) + (y as f64 - cy).powi(2);
                let v = peak * (-d2 / (5.0 * width * width)).exp();
                let px = &mut img[y * W + x];
                px[0] += v * (0.7 + 0.3 * tint);
                px[1] += v * 0.9;
                px[2] += v * (1.0 - 0.3 * tint);
            }
        }
    }
    let noise = 160.0 / depth.sqrt();
    let mut value = |v: f64| {
        let n = random() + random() + random() - 1.5;
        ((v + n * noise).clamp(0.0, 65535.0) as u16).to_le_bytes()
    };
    let mut out = Vec::with_capacity(W * H * 6);
    for (i, px) in img.iter().enumerate() {
        if rgb {
            px.iter().for_each(|&v| out.extend(value(v)));
        } else {
            // First row G R, second row B G.
            let channel = [[1, 0], [2, 1]][i / W % 2][i % W % 2];
            out.extend(value(px[channel]));
        }
    }
    out
}
