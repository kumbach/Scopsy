//! A web page for watching from a phone on the same network. What it can do to
//! the telescope is to stop it, to control the mount and to start a plan, as the window does.

use std::io::Read;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui::{self, ColorImage};
use image::{codecs::jpeg::JpegEncoder, imageops, RgbImage};
use rand::Rng;
use seestar::{Indicator, Volume};
use serde_json::{json, Value};
use tiny_http::{Header, Method, Request, Response, StatusCode};

use crate::live::{lock, Shared};

pub const PORT: u16 = 8480;
const PAGE: &str = include_str!("web.html");
/// Phones get at most this many pixels along the longer side.
const LONGEST_SIDE: u32 = 2160;
/// So many wrong PINs are followed by a pause.
const TRIES: u32 = 5;
const PAUSE: Duration = Duration::from_secs(60);
const COOKIE: &str = "scopsy";
/// The window has this long to deal with what a phone asks. It must not act on
/// it later, when something else may be running.
const PATIENCE: Duration = Duration::from_secs(3);

#[derive(Clone, Debug, PartialEq)]
pub enum Ask {
    /// Stop what the telescope is doing.
    Stop,
    /// The stacks that have ended.
    Review,
    /// How level the telescope is, now.
    Level,
    /// Every plan with its details.
    Plans,
    /// `agreed` are the questions the user has said yes to.
    StartPlan {
        name: String,
        agreed: Vec<String>,
    },
    Mount(Mount),
}

impl Ask {
    fn patience(&self) -> Duration {
        match self {
            // The button is likely to be released by then.
            Ask::Mount(Mount::Move { .. }) => Duration::from_millis(700),
            _ => PATIENCE,
        }
    }
}

/// The controls of the mount.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mount {
    OpenArm,
    Park,
    Track(bool),
    /// Not the mount, but beside its controls. Also while the telescope is busy.
    /// Its power in percent, in steps of 10. 0 is off.
    Heater(u8),
    /// These two as well.
    Volume(Volume),
    Indicator(Indicator),
    /// Turn it on, for a view of wherever the telescope is pointing.
    Camera,
    /// The telescope's computer. The page has asked first.
    Restart,
    PowerOff,
    /// From the beginning, or else only measure again.
    PolarAlign {
        restart: bool,
        /// Measure again until it is ended.
        live: bool,
    },
    /// End it, with an error that is good enough or not.
    EndAlign {
        accept: bool,
    },
    /// For a second. `speed` is the number of one of the speeds in the window.
    Move {
        angle: i64,
        speed: usize,
    },
}

impl Mount {
    fn parse(text: &str) -> Option<Self> {
        let words: Vec<_> = text.split(' ').collect();
        Some(match words[..] {
            ["open"] => Mount::OpenArm,
            ["park"] => Mount::Park,
            ["tracking", "On"] => Mount::Track(true),
            ["tracking", "Off"] => Mount::Track(false),
            ["heater", power] => {
                let power = power.parse().ok().filter(|p| *p <= 100 && p % 10 == 0)?;
                Mount::Heater(power)
            }
            ["volume", name] => Mount::Volume(Volume::ALL.into_iter().find(|v| v.name() == name)?),
            ["indicator", name] => {
                Mount::Indicator(Indicator::ALL.into_iter().find(|i| i.name() == name)?)
            }
            ["camera"] => Mount::Camera,
            ["restart"] => Mount::Restart,
            ["poweroff"] => Mount::PowerOff,
            ["align"] => Mount::PolarAlign { restart: true, live: true },
            ["measure"] => Mount::PolarAlign { restart: false, live: true },
            ["aligned"] => Mount::EndAlign { accept: true },
            ["cancel"] => Mount::EndAlign { accept: false },
            ["move", angle @ ("0" | "90" | "180" | "270"), speed @ ("0" | "1" | "2")] => {
                Mount::Move { angle: angle.parse().ok()?, speed: speed.parse().ok()? }
            }
            _ => return None,
        })
    }
}

/// What the page sends to start a plan.
fn start_plan(body: &str) -> Option<Ask> {
    let v: Value = serde_json::from_str(body).ok()?;
    let agreed = v["agreed"].as_array()?.iter().map(|q| q.as_str().map(str::to_owned));
    Some(Ask::StartPlan {
        name: v["name"].as_str()?.into(),
        agreed: agreed.collect::<Option<_>>()?,
    })
}

/// Something only the window can answer, with a status and a body.
pub struct Question {
    pub ask: Ask,
    at: Instant,
    answer: Sender<(u16, String)>,
}

impl Question {
    pub fn answer(self, status: u16, body: impl Into<String>) {
        let _ = self.answer.send((status, body.into())); // the phone may be gone
    }
}

/// What a phone needs to get in: the PIN once, and from then on the token. Without
/// `ask_pin` nothing.
#[derive(Clone, Debug, PartialEq)]
pub struct Access {
    pub pin: String,
    pub ask_pin: bool,
    token: String,
}

pub const LONGEST_PIN: usize = 6;

/// Two to six digits.
pub fn is_pin(text: &str) -> bool {
    (2..=LONGEST_PIN).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit())
}

impl Access {
    pub fn new() -> Self {
        let token = format!("{:032x}", rand::rngs::OsRng.gen::<u128>());
        Access { pin: "123456".into(), ask_pin: true, token }
    }

    /// With this PIN, if it is one. Another PIN signs out every phone.
    pub fn change(&self, pin: &str, ask_pin: bool) -> Self {
        let access = if is_pin(pin) && pin != self.pin {
            Access { pin: pin.into(), ..Access::new() }
        } else {
            self.clone()
        };
        Access { ask_pin, ..access }
    }

    pub fn load(saved: &Value) -> Option<Self> {
        let (pin, token) = (saved["pin"].as_str()?, saved["token"].as_str()?);
        let hex = token.len() == 32 && token.bytes().all(|b| b.is_ascii_hexdigit());
        let ask_pin = saved["ask_for_pin"].as_bool().unwrap_or(true);
        (is_pin(pin) && hex).then(|| Access { pin: pin.into(), ask_pin, token: token.into() })
    }

    pub fn settings(&self) -> Value {
        json!({"pin": self.pin, "ask_for_pin": self.ask_pin, "token": self.token})
    }
}

/// What the window puts up for the page to show.
struct Board {
    ctx: egui::Context,
    state: Mutex<(String, Instant)>,
    live: Mutex<Option<Arc<Shared>>>,
    /// The picture last sent, by its number.
    jpeg: Mutex<Option<(u64, Vec<u8>)>>,
    access: Mutex<Access>,
    /// Wrong PINs in a row, and when the last one came.
    wrong: Mutex<(u32, Instant)>,
    questions: Mutex<Vec<Question>>,
}

/// Runs until dropped.
pub struct Server {
    pub port: u16,
    board: Arc<Board>,
    http: Arc<tiny_http::Server>,
    stop: Arc<AtomicBool>,
}

const WORKERS: usize = 4;

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        for _ in 0..WORKERS {
            self.http.unblock();
        }
    }
}

impl Server {
    pub fn start(at: SocketAddr, access: Access, ctx: egui::Context) -> Result<Self, String> {
        let http = Arc::new(tiny_http::Server::http(at).map_err(|e| e.to_string())?);
        let port = http.server_addr().to_ip().map_or(at.port(), |a| a.port());
        let board = Arc::new(Board {
            ctx,
            state: Mutex::new(("null".into(), Instant::now())),
            live: Mutex::default(),
            jpeg: Mutex::default(),
            access: Mutex::new(access),
            wrong: Mutex::new((0, Instant::now())),
            questions: Mutex::default(),
        });
        let stop = Arc::new(AtomicBool::new(false));
        for _ in 0..WORKERS {
            let (http, board, stop) = (http.clone(), board.clone(), stop.clone());
            thread::spawn(move || {
                while !stop.load(Ordering::Acquire) {
                    if let Ok(Some(request)) = http.recv_timeout(Duration::from_secs(1)) {
                        board.answer(request);
                    }
                }
            });
        }
        Ok(Server { port, board, http, stop })
    }

    pub fn publish(&self, state: &Value, live: Option<Arc<Shared>>) {
        *lock(&self.board.state) = (state.to_string(), Instant::now());
        *lock(&self.board.live) = live;
    }

    /// What phones have asked since the last time, without what is too old.
    pub fn questions(&self) -> Vec<Question> {
        let mut questions = std::mem::take(&mut *lock(&self.board.questions));
        questions.retain(|q| q.at.elapsed() < q.ask.patience());
        questions
    }

    /// Phones that are in with the old PIN are out.
    pub fn set_access(&self, access: Access) {
        *lock(&self.board.access) = access;
    }
}

type Reply = Response<std::io::Cursor<Vec<u8>>>;

fn header(name: &str, value: &str) -> Header {
    Header::from_bytes(name, value).expect("a valid header")
}

fn reply(status: u16, kind: &str, body: impl Into<Vec<u8>>) -> Reply {
    Response::from_data(body)
        .with_status_code(StatusCode(status))
        .with_header(header("Content-Type", kind))
        .with_header(header("Cache-Control", "no-store"))
        .with_header(header("X-Content-Type-Options", "nosniff"))
        .with_header(header("Referrer-Policy", "no-referrer"))
        .with_header(header(
            "Content-Security-Policy",
            "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; \
             img-src 'self'; connect-src 'self'; form-action 'none'; base-uri 'none'; \
             frame-ancestors 'none'",
        ))
}

fn text(status: u16, body: &str) -> Reply {
    reply(status, "text/plain; charset=utf-8", body)
}

impl Board {
    fn answer(&self, mut request: Request) {
        let url = request.url().to_owned();
        let path = url.split('?').next().unwrap_or_default();
        let answer = match (request.method(), path) {
            (Method::Get, "/") => reply(200, "text/html; charset=utf-8", PAGE),
            (Method::Post, "/login") => {
                let mut pin = String::new();
                // Bounded: anyone on the network can send this.
                let read = request.as_reader().take(64).read_to_string(&mut pin);
                self.login(read.map_or("", |_| pin.trim()))
            }
            (Method::Get, "/state" | "/image" | "/review" | "/level" | "/plans")
            | (Method::Post, "/stop" | "/mount" | "/plan")
                if !self.knows(&request) =>
            {
                text(401, "PIN needed")
            }
            // Pages from elsewhere cannot send this header.
            (Method::Post, "/stop" | "/mount" | "/plan")
                if !request.headers().iter().any(|h| h.field.equiv("X-Scopsy")) =>
            {
                text(403, "not from this page")
            }
            (Method::Post, "/stop") => match self.ask(Ask::Stop) {
                Some((status, body)) => text(status, &body),
                None => text(503, "no answer"),
            },
            (Method::Post, "/mount") => {
                let mut body = String::new();
                let read = request.as_reader().take(64).read_to_string(&mut body);
                match read.ok().and_then(|_| Mount::parse(&body)) {
                    Some(mount) => match self.ask(Ask::Mount(mount)) {
                        Some((status, body)) => text(status, &body),
                        None => text(503, "Scopsy did not respond"),
                    },
                    None => text(400, "unknown command"),
                }
            }
            (Method::Post, "/plan") => {
                let mut body = String::new();
                let read = request.as_reader().take(4096).read_to_string(&mut body);
                match read.ok().and_then(|_| start_plan(&body)) {
                    Some(ask) => match self.ask(ask) {
                        Some((status, body)) => text(status, &body),
                        None => text(503, "Scopsy did not respond"),
                    },
                    None => text(400, "unknown command"),
                }
            }
            (Method::Get, "/plans") => match self.ask(Ask::Plans) {
                Some((status, body)) => reply(status, "application/json", body),
                None => text(503, "no answer"),
            },
            (Method::Get, "/review") => match self.ask(Ask::Review) {
                Some((status, body)) => reply(status, "application/json", body),
                None => text(503, "no answer"),
            },
            (Method::Get, "/level") => match self.ask(Ask::Level) {
                Some((status, body)) => reply(status, "application/json", body),
                None => text(503, "no answer"),
            },
            (Method::Get, "/state") => reply(200, "application/json", self.state()),
            (Method::Get, "/image") => match self.image() {
                Some(jpeg) => reply(200, "image/jpeg", jpeg),
                None => text(404, "no image"),
            },
            _ => text(404, "not found"),
        };
        let _ = request.respond(answer); // the phone may be gone
    }

    /// Have the window answer. `None` if it does not, and then it never will.
    fn ask(&self, ask: Ask) -> Option<(u16, String)> {
        let (answer, answered) = channel();
        // A little longer, for an answer that has just been started.
        let patience = ask.patience() + Duration::from_millis(1500);
        lock(&self.questions).push(Question { ask, at: Instant::now(), answer });
        self.ctx.request_repaint();
        answered.recv_timeout(patience).ok()
    }

    fn login(&self, pin: &str) -> Reply {
        if !lock(&self.access).ask_pin {
            return text(200, "ok"); // the page still asked for it
        }
        let mut wrong = lock(&self.wrong);
        if wrong.0 >= TRIES {
            if wrong.1.elapsed() < PAUSE {
                return text(429, "too many wrong PINs");
            }
            wrong.0 = 0;
        }
        let access = lock(&self.access);
        if pin != access.pin {
            *wrong = (wrong.0 + 1, Instant::now());
            return text(403, "wrong PIN");
        }
        wrong.0 = 0;
        let cookie = format!(
            "{COOKIE}={}; Path=/; Max-Age=2592000; HttpOnly; SameSite=Strict",
            access.token
        );
        text(200, "ok").with_header(header("Set-Cookie", &cookie))
    }

    fn knows(&self, request: &Request) -> bool {
        let access = lock(&self.access).clone();
        if !access.ask_pin {
            return true;
        }
        let expected = format!("{COOKIE}={}", access.token);
        let mut cookies = request.headers().iter().filter(|h| h.field.equiv("Cookie"));
        cookies.any(|h| h.value.as_str().split(';').any(|c| c.trim() == expected))
    }

    fn state(&self) -> String {
        // The window only updates when something happens; make sure it does.
        self.ctx.request_repaint();
        let live = lock(&self.live).clone();
        let picture = live.and_then(|l| {
            let latest = lock(&l.latest);
            let l = latest.as_ref()?;
            Some(json!({"id": l.id, "stacked": l.stacked, "age": l.at.elapsed().as_secs()}))
        });
        let state = lock(&self.state);
        let age = state.1.elapsed().as_secs();
        let picture = picture.unwrap_or_default();
        format!(r#"{{"age":{age},"picture":{picture},"state":{}}}"#, state.0)
    }

    fn image(&self) -> Option<Vec<u8>> {
        let live = lock(&self.live).clone()?;
        let (id, view) = lock(&live.latest).as_ref().map(|l| (l.id, l.view.clone()))?;
        // Held while encoding, so that two phones do not cause double work.
        let mut last = lock(&self.jpeg);
        if last.as_ref().is_none_or(|(sent, _)| *sent != id) {
            *last = Some((id, encode(&view)?));
        }
        last.as_ref().map(|(_, jpeg)| jpeg.clone())
    }
}

fn encode(view: &ColorImage) -> Option<Vec<u8>> {
    let [w, h] = view.size.map(|n| n as u32);
    let rgb = view.pixels.iter().flat_map(|p| [p.r(), p.g(), p.b()]).collect();
    let mut image = RgbImage::from_raw(w, h, rgb)?;
    let longest = w.max(h);
    if longest > LONGEST_SIDE {
        let scaled = |n: u32| (n * LONGEST_SIDE / longest).max(1);
        image = imageops::thumbnail(&image, scaled(w), scaled(h));
    }
    let mut jpeg = Vec::new();
    image.write_with_encoder(JpegEncoder::new_with_quality(&mut jpeg, 85)).ok()?;
    Some(jpeg)
}

/// This computer's address on the network of the telescope, or else on the one
/// that leads to the internet. Sends nothing.
pub fn own_address(telescope: Option<IpAddr>) -> Option<IpAddr> {
    let toward = |ip: IpAddr| {
        let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
        socket.connect((ip, 80)).ok()?;
        let own = socket.local_addr().ok()?.ip();
        (!own.is_loopback() && !own.is_unspecified()).then_some(own)
    };
    telescope.and_then(toward).or_else(|| toward(Ipv4Addr::new(8, 8, 8, 8).into()))
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::live::Latest;

    /// The status and body of a request.
    pub fn get(port: u16, path: &str, access: Option<&Access>) -> (u16, Vec<u8>) {
        let agent: ureq::Agent =
            ureq::Agent::config_builder().http_status_as_error(false).build().into();
        let token = access.map_or("", |a| &a.token);
        let r = agent.get(format!("http://127.0.0.1:{port}{path}"));
        let mut r = r.header("Cookie", format!("a=b; {COOKIE}={token}")).call().unwrap();
        (r.status().as_u16(), r.body_mut().read_to_vec().unwrap())
    }

    /// Press Stop. `own` is whether the request comes from the page itself.
    pub fn stop(port: u16, access: Option<&Access>, own: bool) -> u16 {
        post(port, "/stop", "", access, own)
    }

    /// The status and the answer, for a press on the page itself.
    pub fn post_text(port: u16, path: &str, body: &str, access: Option<&Access>) -> (u16, Vec<u8>) {
        send(port, path, body, access, true)
    }

    pub fn post(port: u16, path: &str, body: &str, access: Option<&Access>, own: bool) -> u16 {
        send(port, path, body, access, own).0
    }

    fn send(
        port: u16,
        path: &str,
        body: &str,
        access: Option<&Access>,
        own: bool,
    ) -> (u16, Vec<u8>) {
        let agent: ureq::Agent =
            ureq::Agent::config_builder().http_status_as_error(false).build().into();
        let token = access.map_or("", |a| &a.token);
        let r = agent.post(format!("http://127.0.0.1:{port}{path}"));
        let r = r.header("Cookie", format!("{COOKIE}={token}"));
        let r = if own { r.header("X-Scopsy", "1") } else { r };
        let mut r = r.send(body).unwrap();
        (r.status().as_u16(), r.body_mut().read_to_vec().unwrap())
    }

    fn login(port: u16, pin: &str) -> (u16, Option<String>) {
        let agent: ureq::Agent =
            ureq::Agent::config_builder().http_status_as_error(false).build().into();
        let r = agent.post(format!("http://127.0.0.1:{port}/login")).send(pin).unwrap();
        let cookie = r.headers().get("Set-Cookie").map(|c| c.to_str().unwrap().to_owned());
        (r.status().as_u16(), cookie)
    }

    fn server(access: &Access) -> Server {
        let at = (Ipv4Addr::LOCALHOST, 0).into();
        Server::start(at, access.clone(), egui::Context::default()).unwrap()
    }

    #[test]
    fn needs_the_pin() {
        let access = Access { pin: "012345".into(), ask_pin: true, token: "a".repeat(32) };
        assert_eq!(Access::load(&access.settings()), Some(access.clone()));
        assert_eq!(Access::load(&json!({"pin": "12", "token": "x"})), None);
        let s = server(&access);
        s.publish(&json!({"name": "secret"}), None);

        let (status, page) = get(s.port, "/", None);
        assert!(status == 200 && !String::from_utf8(page).unwrap().contains(&access.pin));
        for path in ["/state", "/image", "/review", "/plans"] {
            assert_eq!(get(s.port, path, None), (401, b"PIN needed".to_vec()));
        }
        assert_eq!(get(s.port, "/settings.json", Some(&access)).0, 404);
        assert_eq!(login(s.port, "012346"), (403, None));
        assert_eq!(login(s.port, &"012345".repeat(100)), (403, None));
        let (status, cookie) = login(s.port, "012345");
        assert!(
            status == 200 && cookie.unwrap().starts_with(&format!("scopsy={}; ", access.token))
        );
        let (status, state) = get(s.port, "/state", Some(&access));
        let state: Value = serde_json::from_slice(&state).unwrap();
        assert_eq!((status, &state["state"]["name"]), (200, &json!("secret")));
        assert_eq!(state["picture"], Value::Null);
        assert_eq!(get(s.port, "/image", Some(&access)).0, 404);

        let new = access.change("98", true);
        assert_eq!(Access::load(&new.settings()), Some(new.clone()));
        s.set_access(new.clone());
        assert_eq!(get(s.port, "/state", Some(&access)).0, 401, "signed out");
        for _ in 0..TRIES {
            assert_eq!(login(s.port, "no").0, 403);
        }
        assert_eq!(login(s.port, &new.pin).0, 429, "has to wait");
        assert_eq!(get(s.port, "/state", Some(&new)).0, 200, "who is in stays in");
    }

    #[test]
    fn the_pin_is_optional() {
        let access = Access::new();
        assert_eq!((access.pin.as_str(), access.ask_pin), ("123456", true));
        for (pin, good) in [
            ("12", true),
            ("012345", true),
            ("", false),
            ("1", false),
            ("1234567", false),
            ("12a", false),
            ("1 2", false),
        ] {
            assert_eq!(is_pin(pin), good, "{pin:?}");
            assert_eq!(access.change(pin, true) != access, good, "{pin:?}");
        }
        assert_eq!(access.change("123456", true), access, "nobody is signed out");
        let open = access.change("123456", false);
        assert_eq!(Access::load(&open.settings()), Some(open.clone()));

        let s = server(&open);
        assert_eq!(get(s.port, "/state", None).0, 200);
        assert_eq!(login(s.port, "99"), (200, None), "a page that still asked");
        assert_eq!(stop(s.port, None, false), 403, "still not from another page");
        assert_eq!(post(s.port, "/mount", "jump", None, true), 400);
        s.set_access(open.change("123456", true));
        assert_eq!(get(s.port, "/state", None).0, 401);
    }

    #[test]
    fn only_the_page_of_a_known_phone_can_stop() {
        let access = Access::new();
        let s = server(&access);
        assert_eq!(stop(s.port, None, true), 401);
        assert_eq!(stop(s.port, Some(&access), false), 403);
        assert_eq!(get(s.port, "/stop", Some(&access)).0, 404, "not by a link");
        assert!(s.questions().is_empty());

        let port = s.port;
        let phone = access.clone();
        let pressed = thread::spawn(move || stop(port, Some(&phone), true));
        let started = Instant::now();
        let question = loop {
            if let Some(q) = s.questions().pop() {
                break q;
            }
            assert!(started.elapsed() < Duration::from_secs(3));
            thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(question.ask, Ask::Stop);
        question.answer(200, "ok");
        assert_eq!(pressed.join().unwrap(), 200);

        // The window is stuck: it must not stop anything later on.
        assert_eq!(stop(s.port, Some(&access), true), 503);
        assert!(s.questions().is_empty());
    }

    #[test]
    fn only_the_page_of_a_known_phone_can_move() {
        let access = Access::new();
        let s = server(&access);
        assert_eq!(post(s.port, "/mount", "park", None, true), 401);
        assert_eq!(post(s.port, "/mount", "park", Some(&access), false), 403);
        assert_eq!(post(s.port, "/mount", "jump", Some(&access), true), 400);
        assert!(s.questions().is_empty());
        // Nobody answers in time, so it must not move later.
        assert_eq!(post(s.port, "/mount", "move 90 1", Some(&access), true), 503);
        assert!(s.questions().is_empty());

        let up = Mount::Move { angle: 90, speed: 2 };
        assert_eq!(Mount::parse("move 90 2"), Some(up));
        assert_eq!(Mount::parse("tracking Off"), Some(Mount::Track(false)));
        for power in [0, 10, 100] {
            assert_eq!(Mount::parse(&format!("heater {power}")), Some(Mount::Heater(power)));
        }
        for wrong in ["heater On", "heater 15", "heater 110", "heater -10", "heater 300"] {
            assert_eq!(Mount::parse(wrong), None, "{wrong}");
        }
        assert_eq!(Mount::parse("volume Mute"), Some(Mount::Volume(Volume::Mute)));
        assert_eq!(Mount::parse("indicator High"), Some(Mount::Indicator(Indicator::High)));
        assert_eq!(Mount::parse("camera"), Some(Mount::Camera));
        assert_eq!(Mount::parse("restart"), Some(Mount::Restart));
        assert_eq!(Mount::parse("poweroff"), Some(Mount::PowerOff));
        assert_eq!(Mount::parse("aligned"), Some(Mount::EndAlign { accept: true }));
        assert_eq!(Mount::parse("cancel"), Some(Mount::EndAlign { accept: false }));
        assert_eq!(Mount::parse("volume High"), None);
        for wrong in ["", "move", "move 45 1", "move 90 3", "move 90 1 1", "track", "park "] {
            assert_eq!(Mount::parse(wrong), None, "{wrong:?}");
        }
    }

    #[test]
    fn only_the_page_of_a_known_phone_can_start_a_plan() {
        let access = Access::new();
        let s = server(&access);
        let body = r#"{"name": "M 31 \"é\"", "agreed": ["Sure?"]}"#;
        assert_eq!(post(s.port, "/plan", body, None, true), 401);
        assert_eq!(post(s.port, "/plan", body, Some(&access), false), 403);
        for wrong in ["", "M 31", "{}", r#"{"name": "a"}"#, r#"{"name": "a", "agreed": [1]}"#] {
            assert_eq!(post(s.port, "/plan", wrong, Some(&access), true), 400, "{wrong:?}");
        }
        assert!(s.questions().is_empty());
        // Nobody answers in time, so it must not start later.
        assert_eq!(post(s.port, "/plan", body, Some(&access), true), 503);
        assert!(s.questions().is_empty());
        let (name, agreed) = ("M 31 \"é\"".into(), vec!["Sure?".into()]);
        assert_eq!(start_plan(body), Some(Ask::StartPlan { name, agreed }));
    }

    #[test]
    fn sends_the_latest_picture_in_a_handy_size() {
        let access = Access::new();
        let s = server(&access);
        let live = Arc::new(Shared::default());
        s.publish(&Value::Null, Some(live.clone()));
        for (id, size, sent) in [(1, [60, 40], (60, 40)), (2, [1080, 4320], (540, 2160))] {
            let view = Arc::new(ColorImage::new(size, egui::Color32::from_rgb(200, 100, 50)));
            *lock(&live.latest) = Some(Latest { id, view, stacked: true, at: Instant::now() });
            let (status, state) = get(s.port, "/state", Some(&access));
            let state: Value = serde_json::from_slice(&state).unwrap();
            assert_eq!(status, 200);
            assert_eq!(state["picture"], json!({"id": id, "stacked": true, "age": 0}));
            let (_, jpeg) = get(s.port, &format!("/image?id={id}"), Some(&access));
            let image = image::load_from_memory(&jpeg).unwrap().into_rgb8();
            assert_eq!(image.dimensions(), sent);
            assert!(image
                .get_pixel(20, 20)
                .0
                .iter()
                .zip([200, 100, 50])
                .all(|(a, b)| a.abs_diff(b) < 6));
        }
    }

    #[test]
    fn stops_when_dropped() {
        let s = server(&Access::new());
        let at = SocketAddr::from((Ipv4Addr::LOCALHOST, s.port));
        drop(s);
        let started = Instant::now();
        while std::net::TcpListener::bind(at).is_err() {
            assert!(started.elapsed() < Duration::from_secs(5), "the port is still in use");
            thread::sleep(Duration::from_millis(20));
        }
    }
}
