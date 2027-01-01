//! Connection behaviour against a small fake telescope.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use seestar::*;
use serde_json::{json, Value};

type Handler = Box<dyn FnMut(&mut TcpStream, Value) -> bool + Send>;

/// Serve one handler per accepted connection. A handler returning `false`
/// closes its socket. Firmware without authentication.
fn serve(handlers: Vec<Handler>) -> Options {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for mut handler in handlers {
            let (mut s, _) = listener.accept().unwrap();
            for line in BufReader::new(s.try_clone().unwrap()).lines().map_while(|l| l.ok()) {
                let msg: Value = serde_json::from_str(&line).unwrap();
                if msg["method"] == "get_verify_str" {
                    say(&mut s, json!({"id": msg["id"], "code": 103}));
                } else if !handler(&mut s, msg) {
                    break;
                }
            }
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
    });
    Options { port, reply_timeout: Duration::from_millis(500), ..Default::default() }
}

fn say(s: &mut TcpStream, v: Value) {
    let _ = s.write_all(format!("{v}\r\n").as_bytes());
}

fn ok(s: &mut TcpStream, msg: &Value) {
    say(s, json!({"id": msg["id"], "code": 0, "result": msg["method"]}));
}

fn connect(opts: Options) -> Seestar {
    Seestar::connect_with("127.0.0.1", opts).unwrap()
}

#[test]
fn a_read_is_retried_after_a_drop_but_a_slew_is_not() {
    let (tx, rx) = mpsc::channel();
    let handler = |keep: bool| -> Handler {
        let tx = tx.clone();
        Box::new(move |s, msg| {
            tx.send(msg["method"].as_str().unwrap().to_owned()).unwrap();
            if keep {
                ok(s, &msg);
            }
            keep
        })
    };
    let scope = connect(serve(vec![handler(false), handler(false), handler(true)]));
    assert!(scope.iscope_get_app_state().unwrap_err().to_string().contains("lost"));
    // Both attempts of the read were dropped above. Third connection works.
    assert!(scope.get_setting().is_ok());
    drop(scope);
    assert_eq!(rx.try_iter().count(), 3);

    let (tx, rx) = mpsc::channel();
    let t2 = tx.clone();
    let scope = connect(serve(vec![
        Box::new(move |_, m| {
            tx.send(m["method"].clone()).unwrap();
            false
        }),
        Box::new(move |s, m| {
            t2.send(m["method"].clone()).unwrap();
            ok(s, &m);
            true
        }),
    ]));
    assert!(matches!(scope.scope_goto(1.0, 2.0), Err(Error::ConnectionLost { .. })));
    scope.get_setting().unwrap();
    let sent: Vec<_> = rx.try_iter().collect();
    assert_eq!(sent, ["scope_goto", "get_setting"]); // the slew went out once
}

#[test]
fn continuous_capture_is_checked_after_setting_it() {
    // Whether the telescope takes the setting, and whether it was on before.
    for (takes, before, expected) in [
        (true, false, vec![json!({"stack": {"cont_capt": true}})]),
        (true, true, vec![]),
        (false, false, vec![json!({"stack": {"cont_capt": true}})]),
    ] {
        let (tx, rx) = mpsc::channel();
        let mut on = before;
        let scope = connect(serve(vec![Box::new(move |s, msg| {
            if msg["method"] == "set_setting" {
                on |= takes;
                tx.send(msg["params"].clone()).unwrap();
            }
            let result = json!({"stack": {"dbe": true, "cont_capt": on}});
            say(s, json!({"id": msg["id"], "code": 0, "result": result}));
            true
        })]));
        assert_eq!(scope.set_continuous_capture(true).is_ok(), takes);
        let mut sent: Vec<Value> = rx.try_iter().collect();
        sent.iter_mut().for_each(|p| drop(p.as_object_mut().unwrap().remove("verify")));
        assert_eq!(sent, expected);
    }
}

#[test]
fn replies_out_of_order_reach_the_right_caller() {
    let mut held: Option<Value> = None;
    let scope = connect(serve(vec![Box::new(move |s, msg| {
        match held.take() {
            None => held = Some(msg),
            Some(first) => {
                ok(s, &msg);
                ok(s, &first);
            }
        }
        true
    })]));
    let other = scope.clone();
    let a = thread::spawn(move || other.get_setting().unwrap());
    let b = scope.get_albums().unwrap();
    assert_eq!((a.join().unwrap(), b), (json!("get_setting"), json!("get_albums")));
}

#[test]
fn errors_and_timeouts() {
    let scope = connect(serve(vec![Box::new(|s, msg| {
        match msg["method"].as_str().unwrap() {
            "start_solve" => {
                say(s, json!({"id": msg["id"], "code": 207, "error": "fail to operate"}))
            }
            "get_albums" => {}
            _ => ok(s, &msg),
        }
        true
    })]));
    let e = scope.start_solve().unwrap_err();
    assert_eq!(e.code(), Some(207));
    assert!(matches!(scope.get_albums(), Err(Error::Timeout(_))));
    assert!(scope.get_setting().is_ok()); // still usable
}

#[test]
fn keepalive_pings_reconnects_and_notifies() {
    let mut pings = 0;
    let mut opts = serve(vec![
        Box::new(move |s, msg| {
            assert_eq!(msg["method"], "test_connection");
            ok(s, &msg);
            pings += 1;
            pings < 2
        }),
        Box::new(|s, msg| {
            ok(s, &msg);
            say(s, json!({"Event": "PiStatus", "temp": 40}));
            true
        }),
    ]);
    opts.keepalive = Duration::from_millis(50);
    let scope = connect(opts);
    let notices = scope.subscribe();
    let next = || notices.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(matches!(next(), Notice::Disconnected(_)));
    assert!(matches!(next(), Notice::Connected));
    assert!(matches!(next(), Notice::Event(e) if e.name == "PiStatus"));
}

#[test]
fn goto_waits_for_the_outer_event() {
    let scope = connect(serve(vec![Box::new(|s, msg| {
        assert_eq!(msg["params"]["target_ra_dec"], json!([0.7, 41.2]));
        ok(s, &msg);
        for e in [
            json!({"Event": "AutoGoto", "state": "working", "lapse_ms": 0}),
            json!({"Event": "AutoGoto", "state": "fail", "page": "x", "error": "solve failed"}),
            json!({"Event": "AutoGoto", "state": "complete", "lapse_ms": 9000, "count": 2}),
        ] {
            say(s, e);
        }
        true
    })]));
    let mut seen = 0;
    let out = scope.goto_target("M 31", 0.7, 41.2, false, |_| seen += 1).unwrap();
    assert!(out.is_complete());
    assert_eq!((seen, out.detail["count"].as_i64()), (3, Some(2)));
}

#[test]
fn a_refused_start_returns_at_once() {
    let scope = connect(serve(vec![Box::new(|s, msg| {
        say(s, json!({"id": msg["id"], "code": 203, "error": "equipment is moving"}));
        true
    })]));
    let t = Instant::now();
    assert_eq!(scope.autofocus(|_| {}).unwrap_err().code(), Some(203));
    assert!(t.elapsed() < Duration::from_secs(5));
}

#[test]
fn a_missing_key_is_reported() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        let mut line = String::new();
        BufReader::new(s.try_clone().unwrap()).read_line(&mut line).unwrap();
        say(&mut s, json!({"id": 1001, "code": 0, "result": {"str": "challenge"}}));
        thread::sleep(Duration::from_secs(1));
    });
    let opts = Options { port, ..Default::default() };
    assert!(matches!(Seestar::connect_with("127.0.0.1", opts), Err(Error::KeyRequired)));
}

#[test]
fn close_ends_a_waiting_goto() {
    let scope = connect(serve(vec![Box::new(|s, msg| {
        ok(s, &msg);
        true
    })]));
    let notices = scope.subscribe();
    let closer = scope.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(100));
        closer.close();
    });
    let t = Instant::now();
    assert!(matches!(scope.goto(1.0, 2.0, |_| {}), Err(Error::Closed)));
    assert!(t.elapsed() < Duration::from_secs(5));
    assert!(matches!(scope.get_setting(), Err(Error::Closed)));
    assert!(notices.iter().all(|n| !matches!(n, Notice::Connected)));
}

#[test]
fn saving_each_frame_is_checked_after_setting_it() {
    let both = json!({"save_discrete_ok_frame": false, "save_discrete_frame": false});
    // Whether the telescope takes the setting, what it was before, and what is wanted.
    for (takes, before, on, expected) in [
        (true, [false, false], true, vec![json!({"save_discrete_ok_frame": true})]),
        (true, [false, true], true, vec![]), // saves even more
        (true, [true, true], false, vec![both]),
        (false, [false, false], true, vec![json!({"save_discrete_ok_frame": true})]),
    ] {
        let (tx, rx) = mpsc::channel();
        let mut stack =
            json!({"save_discrete_ok_frame": before[0], "save_discrete_frame": before[1]});
        let scope = connect(serve(vec![Box::new(move |s, msg| {
            if msg["method"] == "set_setting" {
                let sent = msg["params"]["stack"].clone();
                for (name, value) in sent.as_object().unwrap().iter().filter(|_| takes) {
                    stack[name] = value.clone();
                }
                tx.send(sent).unwrap();
            }
            say(s, json!({"id": msg["id"], "code": 0, "result": {"stack": stack}}));
            true
        })]));
        assert_eq!(scope.set_save_frames(on).is_ok(), takes);
        assert_eq!(rx.try_iter().collect::<Vec<Value>>(), expected);
    }
}
