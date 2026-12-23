use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::auth::{self, Opener, Sealer, SigningKey};
use crate::event::{Event, Notice};
use crate::{Error, Result};

/// TCP port of the JSON-RPC control interface.
pub const CONTROL_PORT: u16 = 4700;
const MAX_LINE: usize = 32 * 1024 * 1024;

/// Connection settings. The defaults suit a normal home network.
#[derive(Debug, Clone)]
pub struct Options {
    pub port: u16,
    pub key: Option<SigningKey>,
    pub connect_timeout: Duration,
    /// How long to wait for the reply to a command.
    pub reply_timeout: Duration,
    /// How often to ping. The firmware drops idle sockets after about 15 s,
    /// and cancels polar alignment when that happens.
    pub keepalive: Duration,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            port: CONTROL_PORT,
            key: None,
            connect_timeout: Duration::from_secs(5),
            reply_timeout: Duration::from_secs(10),
            keepalive: Duration::from_secs(5),
        }
    }
}

/// A connection to one telescope.
///
/// Clones share the same connection. It closes when the last clone is dropped.
#[derive(Clone)]
pub struct Seestar {
    inner: Arc<Inner>,
}

struct Inner {
    host: String,
    addr: SocketAddr,
    opts: Options,
    next_id: AtomicI64,
    closed: AtomicBool,
    link: Mutex<Option<Link>>,
    subscribers: Subscribers,
    /// Dropping this wakes and ends the keepalive thread.
    _alive: Sender<()>,
}

struct Link {
    stream: TcpStream,
    sealer: Option<Sealer>,
    pending: Arc<Mutex<Pending>>,
}

impl Drop for Link {
    fn drop(&mut self) {
        // The reader thread holds a second handle to this socket.
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

#[derive(Default)]
struct Pending {
    waiting: HashMap<i64, Sender<std::result::Result<Value, String>>>,
    dead: Option<String>,
}

#[derive(Clone, Default)]
struct Subscribers(Arc<Mutex<Vec<Sender<Notice>>>>);

impl Subscribers {
    fn publish(&self, notice: Notice) {
        lock(&self.0).retain(|tx| tx.send(notice.clone()).is_ok());
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Seestar {
    /// Connect using the default [`Options`] and the key found by
    /// [`SigningKey::discover`], if any.
    pub fn connect(host: &str) -> Result<Self> {
        Self::connect_with(host, Options { key: SigningKey::discover()?, ..Options::default() })
    }

    pub fn connect_with(host: &str, opts: Options) -> Result<Self> {
        let addr = (host, opts.port)
            .to_socket_addrs()?
            .find(SocketAddr::is_ipv4)
            .ok_or_else(|| Error::NotFound(format!("no IPv4 address for {host}")))?;
        let (alive, stop) = mpsc::channel();
        let interval = opts.keepalive;
        let inner = Arc::new(Inner {
            host: host.to_owned(),
            addr,
            opts,
            next_id: AtomicI64::new(10_000),
            closed: AtomicBool::new(false),
            link: Mutex::new(None),
            subscribers: Subscribers::default(),
            _alive: alive,
        });
        *lock(&inner.link) = Some(inner.open()?);
        let weak = Arc::downgrade(&inner);
        thread::Builder::new()
            .name("seestar-keepalive".into())
            .spawn(move || keepalive(weak, stop, interval))?;
        Ok(Seestar { inner })
    }

    /// The host this client was created with.
    pub fn host(&self) -> &str {
        &self.inner.host
    }

    pub fn ip(&self) -> std::net::IpAddr {
        self.inner.addr.ip()
    }

    /// Receive every event and connection change from now on. Drop the
    /// receiver to unsubscribe.
    pub fn subscribe(&self) -> Receiver<Notice> {
        let (tx, rx) = mpsc::channel();
        let mut subscribers = lock(&self.inner.subscribers.0);
        if !self.inner.closed.load(Ordering::Acquire) {
            subscribers.push(tx);
        }
        rx
    }

    /// Disconnect now, for every clone. Waiting calls return an error and
    /// subscriptions end. The telescope carries on with what it was doing,
    /// except for operations tied to the connection, such as polar alignment.
    pub fn close(&self) {
        self.inner.closed.store(true, Ordering::Release);
        lock(&self.inner.subscribers.0).clear();
        self.inner.drop_link();
    }

    /// Send any command and return its `result`.
    ///
    /// This is the escape hatch for methods without a wrapper. Pass
    /// `Value::Null` for commands that take no parameters.
    pub fn call(&self, method: &str, params: Value) -> Result<Value> {
        let mut reply = self.call_raw(method, params)?;
        let code = reply.get("code").and_then(Value::as_i64).unwrap_or(0);
        if code != 0 {
            let message = match reply.get("error") {
                Some(Value::String(s)) => s.clone(),
                Some(other) => other.to_string(),
                None => "no message".into(),
            };
            return Err(Error::Command { method: method.into(), code, message });
        }
        Ok(reply.get_mut("result").map(Value::take).unwrap_or(Value::Null))
    }

    /// Send any command and return the whole reply, whatever its code.
    pub fn call_raw(&self, method: &str, params: Value) -> Result<Value> {
        self.inner.call(method, params)
    }
}

/// Reads can be repeated safely if the connection drops; a slew cannot.
fn is_query(method: &str) -> bool {
    // Paging through a folder depends on state set by the previous call, so a
    // fresh connection must start again from the beginning.
    if method == "get_img_file_page_name" {
        return false;
    }
    ["get_", "scope_get_", "iscope_get_", "pi_get_"].iter().any(|p| method.starts_with(p))
        || matches!(method, "test_connection" | "pi_is_verified")
}

impl Inner {
    fn call(&self, method: &str, params: Value) -> Result<Value> {
        let mut retried = false;
        loop {
            if self.closed.load(Ordering::Acquire) {
                return Err(Error::Closed);
            }
            let id = self.next_id.fetch_add(1, Ordering::Relaxed);
            let mut msg = json!({"id": id, "verify": true, "method": method});
            if !params.is_null() {
                msg["params"] = params.clone();
            }
            let (tx, rx) = mpsc::channel();
            let pending = {
                let mut slot = lock(&self.link);
                if slot.as_ref().is_some_and(|l| lock(&l.pending).dead.is_some()) {
                    *slot = None;
                }
                if slot.is_none() {
                    *slot = Some(self.open()?);
                    if self.closed.load(Ordering::Acquire) {
                        *slot = None;
                        return Err(Error::Closed);
                    }
                }
                let link = slot.as_mut().expect("just opened");
                {
                    let mut p = lock(&link.pending);
                    if p.dead.is_none() {
                        p.waiting.insert(id, tx);
                    } // else tx is dropped and rx reports it below
                }
                if let Err(e) = send(&mut link.stream, link.sealer.as_mut(), &msg) {
                    // The line never went out whole, so resending is safe.
                    *slot = None;
                    if retried {
                        return Err(e.into());
                    }
                    retried = true;
                    continue;
                }
                link.pending.clone()
            };

            let lost = match rx.recv_timeout(self.opts.reply_timeout) {
                Ok(Ok(reply)) => return Ok(reply),
                Ok(Err(reason)) => reason,
                Err(RecvTimeoutError::Disconnected) => "connection closed".into(),
                Err(RecvTimeoutError::Timeout) => {
                    lock(&pending).waiting.remove(&id);
                    return Err(Error::Timeout(method.into()));
                }
            };
            if retried || !is_query(method) {
                return Err(Error::ConnectionLost { method: method.into(), reason: lost });
            }
            retried = true;
        }
    }

    /// Connect, authenticate and start the reader thread.
    fn open(&self) -> Result<Link> {
        let mut stream = TcpStream::connect_timeout(&self.addr, self.opts.connect_timeout)?;
        stream.set_nodelay(true)?;
        stream.set_write_timeout(Some(self.opts.reply_timeout))?;
        stream.set_read_timeout(Some(self.opts.reply_timeout))?;
        let mut lines = LineReader { stream: stream.try_clone()?, buf: Vec::new(), scanned: 0 };

        let session = auth::handshake(self.opts.key.as_ref(), |msg, session| {
            let deadline = Instant::now() + self.opts.reply_timeout;
            send(&mut stream, session.as_mut().map(|s| &mut s.0), &msg)?;
            // Events are interleaved with replies, so match on the id.
            while Instant::now() < deadline {
                let line = lines.next_line().map_err(|e| match e.kind() {
                    io::ErrorKind::UnexpectedEof => Error::Auth(
                        "the telescope closed the connection during the handshake".into(),
                    ),
                    _ => Error::Io(e),
                })?;
                let line = match session {
                    Some((_, opener)) => opener.open(&line)?,
                    None => line,
                };
                match serde_json::from_str::<Value>(&line) {
                    Ok(reply) if reply["id"] == msg["id"] => return Ok(reply),
                    _ => continue,
                }
            }
            Err(Error::Timeout(msg["method"].as_str().unwrap_or_default().into()))
        })?;

        // On the handle that reads: Windows keeps this setting per handle, so
        // clearing it on `stream` would leave the reader timing out when idle.
        lines.stream.set_read_timeout(None)?;
        let (sealer, opener) = session.unzip();
        let pending = Arc::new(Mutex::new(Pending::default()));
        self.subscribers.publish(Notice::Connected);
        let (p, subs) = (pending.clone(), self.subscribers.clone());
        thread::Builder::new()
            .name("seestar-reader".into())
            .spawn(move || read_loop(lines, opener, p, subs))?;
        Ok(Link { stream, sealer, pending })
    }

    fn drop_link(&self) {
        if let Some(link) = lock(&self.link).as_ref() {
            let _ = link.stream.shutdown(Shutdown::Both);
        }
    }
}

fn send(stream: &mut TcpStream, sealer: Option<&mut Sealer>, msg: &Value) -> io::Result<()> {
    let mut text = msg.to_string();
    if let Some(sealer) = sealer {
        text = sealer.seal(&text);
    }
    text.push_str("\r\n");
    stream.write_all(text.as_bytes())
}

struct LineReader {
    stream: TcpStream,
    buf: Vec<u8>,
    scanned: usize,
}

impl LineReader {
    /// Next non-empty line, without its line ending.
    fn next_line(&mut self) -> io::Result<String> {
        loop {
            if let Some(i) = self.buf[self.scanned..].iter().position(|&b| b == b'\n') {
                let line: Vec<u8> = self.buf.drain(..=self.scanned + i).collect();
                self.scanned = 0;
                let text = String::from_utf8_lossy(&line);
                let text = text.trim();
                if !text.is_empty() {
                    return Ok(text.to_owned());
                }
                continue;
            }
            self.scanned = self.buf.len();
            if self.buf.len() > MAX_LINE {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "message too long"));
            }
            let mut chunk = [0u8; 16 * 1024];
            match self.stream.read(&mut chunk) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => self.buf.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
    }
}

fn read_loop(
    mut lines: LineReader,
    mut opener: Option<Opener>,
    pending: Arc<Mutex<Pending>>,
    subscribers: Subscribers,
) {
    let reason = loop {
        let line = match lines.next_line() {
            Ok(line) => line,
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => {
                break "closed by the telescope".to_owned()
            }
            Err(e) => break e.to_string(),
        };
        let line = match opener.as_mut() {
            Some(opener) => match opener.open(&line) {
                Ok(line) => line,
                Err(e) => break e.to_string(),
            },
            None => line,
        };
        let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
        let waiter =
            msg.get("id").and_then(Value::as_i64).and_then(|id| lock(&pending).waiting.remove(&id));
        if let Some(tx) = waiter {
            let _ = tx.send(Ok(msg));
        } else if let Some(event) = Event::from_value(msg) {
            subscribers.publish(Notice::Event(event));
        }
    };
    let _ = lines.stream.shutdown(Shutdown::Both);
    {
        let mut p = lock(&pending);
        p.dead = Some(reason.clone());
        for (_, tx) in p.waiting.drain() {
            let _ = tx.send(Err(reason.clone()));
        }
    }
    subscribers.publish(Notice::Disconnected(reason));
}

/// Ping so the firmware keeps the socket open, and reconnect if it drops.
fn keepalive(inner: Weak<Inner>, stop: Receiver<()>, interval: Duration) {
    while let Err(RecvTimeoutError::Timeout) = stop.recv_timeout(interval) {
        let Some(inner) = inner.upgrade() else { return };
        match inner.call("test_connection", Value::Null) {
            // Not answering any more: the link is dead even if TCP disagrees.
            Err(Error::Timeout(_)) => inner.drop_link(),
            // Retrying with the same key would only fail the same way.
            Err(Error::Auth(_) | Error::KeyRequired | Error::Closed) => return,
            _ => {}
        }
    }
}
