//! Compare against data recorded from the original Python library
//! (see `data/generate.py`).

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::mpsc;

use base64::{engine::general_purpose::STANDARD as B64, Engine};
use seestar::plan::{Mosaic, Plan};
use seestar::stream::{Image, Pixels};
use seestar::*;
use serde_json::{json, Value};

fn reference() -> Value {
    serde_json::from_str(include_str!("data/reference.json")).unwrap()
}

/// A telescope on old firmware that records every command.
fn recorder(replies: Value) -> (Seestar, mpsc::Receiver<Value>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        for line in BufReader::new(s.try_clone().unwrap()).lines() {
            let Ok(line) = line else { return };
            let mut msg: Value = serde_json::from_str(&line).unwrap();
            let method = msg["method"].as_str().unwrap().to_owned();
            let reply = if method == "get_verify_str" {
                json!({"id": msg["id"], "code": 103, "error": "method not found"})
            } else {
                json!({"id": msg["id"], "code": 0, "result": replies.get(&method).cloned().unwrap_or(json!(0))})
            };
            let o = msg.as_object_mut().unwrap();
            o.remove("id");
            if o.remove("verify").is_some() {
                let _ = tx.send(msg);
            }
            if s.write_all(format!("{reply}\r\n").as_bytes()).is_err() {
                return;
            }
        }
    });
    let opts =
        Options { port, keepalive: std::time::Duration::from_secs(600), ..Default::default() };
    (Seestar::connect_with("127.0.0.1", opts).unwrap(), rx)
}

#[test]
fn commands_match_python() {
    let reference = reference();
    let (s, sent) = recorder(reference["replies"].clone());
    let mut remaining = reference["commands"].as_object().unwrap().clone();

    macro_rules! check {
        ($($name:literal => $call:expr;)*) => {$(
            $call.unwrap_or_else(|e| panic!("{}: {e}", $name));
            let got: Vec<Value> = sent.try_iter().collect();
            let want = remaining.remove($name).unwrap_or_else(|| panic!("no reference {}", $name));
            assert_eq!(json!(got), want, "{}", $name);
        )*};
    }
    macro_rules! plain {
        ($($name:ident)*) => {$(
            s.$name().unwrap();
            let got: Vec<Value> = sent.try_iter().collect();
            assert_eq!(json!(got), remaining.remove(stringify!($name)).unwrap(), stringify!($name));
        )*};
    }
    plain! {
        get_albums get_camera_info get_camera_state get_disk_volume get_focuser_position
        get_last_solve_result get_solve_result get_stack_info get_sensor_calibration get_setting
        get_user_location get_view_state get_wheel_position get_wheel_setting get_sequence_setting
        iscope_get_app_state pi_get_time pi_is_verified pi_reboot pi_shutdown scope_get_equ_coord
        scope_get_horiz_coord scope_get_track_state scope_move_to_horizon start_auto_focuse
        stop_auto_focuse start_create_dark stop_create_dark stop_polar_align start_scan_planet
        start_solve stop_solve test_connection get_dark_files get_batch_stack_setting
        start_batch_stack stop_batch_stack
    }
    check! {
        "device_state" => s.get_device_state(&["mount"]);
        "page_number" => s.get_img_file_page_number("MyWorks/M 31", false);
        "page_name" => s.get_img_file_page_name(2);
        "start_view_target" => s.iscope_start_view(Some((13.4, 54.9)), "Mizar", true, "star", None);
        "start_view_camera" => s.iscope_start_view(None, "Unknown", false, "star", None);
        "start_view_mosaic" => s.iscope_start_view(
            Some((13.4, 54.9)), "Mizar", false, "star", Some(json!({"scale": 3.5})));
        "stop_view" => s.iscope_stop_view(None);
        "stop_stage" => s.iscope_stop_view(Some("Stack"));
        "start_stack" => s.iscope_start_stack(true);
        "move_focuser" => s.move_focuser(1605);
        "play_sound" => s.play_sound(80);
        "gain" => s.set_gain(90);
        "sequence_name" => s.set_sequence_name("M 31");
        "location" => s.set_user_location(48.2, 16.4);
        "goto" => s.scope_goto(13.4, 54.8);
        "sync" => s.scope_sync(13.4, 54.8);
        "track" => s.scope_set_track_state(true);
        "speed_move" => s.scope_speed_move(180, 1500, 10);
        "polar_align" => s.start_polar_align(true, Some(3));
        "polar_align_again" => s.start_polar_align(false, Some(3));
        "delete_image" => s.delete_image(&["a.fit"]);
        "exposure" => s.set_exposure(20);
        "filter" => s.set_filter(Filter::Narrowband);
        "dew_on" => s.set_dew_heater(90);
        "dew_off" => s.set_dew_heater(0);
        "dither" => s.set_dither(Dither { enabled: true, pixels: 60, every: 4 });
        "jpeg_mode" => s.set_raw_images(false);
        "batch" => s.set_batch_stack_setting("MyWorks/M 31_sub", &["a.fit", "x/b.fit"]);
        "stop_plan" => s.stop_view_plan();
        "clear_plan" => s.clear_view_plan();
        "clear_batch" => s.clear_batch_stack();
        "park" => s.is_eq_mode().and_then(|eq| s.scope_park(eq));
    }
    assert!(remaining.is_empty(), "not compared: {:?}", remaining.keys());
}

#[test]
fn bad_arguments_send_nothing() {
    let (s, sent) = recorder(json!({}));
    assert!(s.scope_goto(200.0, 10.0).is_err()); // degrees instead of hours
    assert!(s.scope_goto(f64::NAN, 10.0).is_err());
    assert!(s.scope_speed_move(0, 2000, 1).is_err());
    assert!(s.set_exposure(7).is_err());
    assert!(s.set_dew_heater(101).is_err());
    assert_eq!(sent.try_iter().count(), 0);
}

fn assert_panels(plan: &Plan, want: &Value) {
    let want = want.as_array().unwrap();
    assert_eq!(plan.targets.len(), want.len());
    for (t, w) in plan.targets.iter().zip(want) {
        assert_eq!(json!([t.target_name, t.start_min, t.duration_min]), json!([w[0], w[3], w[4]]));
        for (got, want) in t.target_ra_dec.iter().zip([&w[1], &w[2]]) {
            assert!((got - want.as_f64().unwrap()).abs() < 1e-9, "{}: {got} {want}", t.target_name);
        }
    }
}

#[test]
fn mosaics_match_python() {
    let r = &reference()["plans"];
    let corners = |k: &str| -> Vec<(f64, f64)> { serde_json::from_value(r[k].clone()).unwrap() };
    let mut m = Mosaic {
        plan_name: "p",
        panel_prefix: "T",
        step_ra_deg: 1.1,
        step_dec_deg: 2.0,
        total_minutes: 200,
        start_min: 1300,
        lp_filter: false,
    };
    assert_panels(&m.rectangle((0.05, 41.0), 3.0, 5.0).unwrap(), &r["rectangle"]);
    m.start_min = 60;
    assert_panels(&m.polygon(&corners("corners")).unwrap(), &r["polygon"]);
    assert_panels(&m.polygon(&corners("corners_wrap")).unwrap(), &r["polygon_wrap"]);
}

#[test]
fn signature_and_records_match_python() {
    let c = &reference()["crypto"];
    let key = SigningKey::from_pem(include_str!("data/test_key.pem")).unwrap();
    assert_eq!(key.sign(c["challenge"].as_str().unwrap()).unwrap(), c["signature"]);
    let secret: [u8; 48] = B64.decode(c["secret"].as_str().unwrap()).unwrap().try_into().unwrap();
    let (mut sealer, _) = auth::secure_session(&secret);
    for (plain, sealed) in
        c["plain"].as_array().unwrap().iter().zip(c["sealed"].as_array().unwrap())
    {
        assert_eq!(sealer.seal(plain.as_str().unwrap()), *sealed);
    }
}

#[test]
fn stretch_matches_python() {
    let s = &reference()["stretch"];
    let bytes = |k: &str| B64.decode(s[k].as_str().unwrap()).unwrap();
    let pixels = bytes("rgb16").chunks(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
    let image = Image { width: 50, height: 40, pixels: Pixels::Rgb16(pixels) };
    // numpy works in single precision here, so allow the last digit to differ.
    for (a, b) in image.to_rgb8().iter().zip(bytes("rgb8")) {
        assert!(a.abs_diff(b) <= 1, "{a} {b}");
    }
}

#[test]
fn encrypted_session() {
    let c = reference()["crypto"].clone();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let device = c.clone();
    let server = std::thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        let mut lines = BufReader::new(s.try_clone().unwrap()).lines();
        let mut say = |text: &str| s.write_all(format!("{text}\r\n").as_bytes()).unwrap();
        lines.next().unwrap().unwrap();
        say(&json!({"id": 1001, "code": 0, "result": {"str": device["challenge"]}}).to_string());
        let verify: Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
        assert_eq!(verify["params"]["sign"], device["signature"]);
        say(&json!({"id": 1002, "code": 0, "result": {"key_envelope": device["envelope"]}})
            .to_string());
        assert!(lines.next().unwrap().unwrap().starts_with("rpc1:"));
        say(device["device"][0].as_str().unwrap());
        assert!(lines.next().unwrap().unwrap().starts_with("rpc1:"));
        say(device["device"][1].as_str().unwrap());
        say(device["device"][2].as_str().unwrap());
        // A replayed record must end the session.
        say(device["device"][1].as_str().unwrap());
        assert!(lines.next().is_none_or(|l| l.is_err()));
    });
    let key = SigningKey::from_pem(include_str!("data/test_key.pem")).unwrap();
    let opts = Options { port, key: Some(key), ..Default::default() };
    let scope = Seestar::connect_with("127.0.0.1", opts).unwrap();
    assert_eq!(scope.get_setting().unwrap(), "hi");
    server.join().unwrap();
}
