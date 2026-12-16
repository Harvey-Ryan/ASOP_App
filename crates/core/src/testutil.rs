//! Tests only: a tiny HTTP/1.1 mock of the ASOP server on 127.0.0.1.
//!
//! Each accepted connection gets the next scripted [`Reply`] (or the fallback
//! once the script runs out). It records every request and counts
//! connections, open connections included, so tests can prove when the
//! client opened or closed a socket.

use std::collections::VecDeque;
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Pushes server-sent events down an open stream connection.
#[derive(Default)]
pub(crate) struct Feed {
    queue: Mutex<VecDeque<String>>,
    cv: Condvar,
    end: AtomicBool,
}

impl Feed {
    pub(crate) fn push(&self, s: &str) {
        self.queue.lock().unwrap().push_back(s.to_owned());
        self.cv.notify_all();
    }
    /// Close the stream from the server side.
    pub(crate) fn end(&self) {
        self.end.store(true, SeqCst);
        self.cv.notify_all();
    }
}

/// One scripted answer.
#[derive(Clone)]
pub(crate) enum Reply {
    /// Write these bytes and close.
    Raw(String),
    /// Write the head, then whatever the feed gets, until the feed ends or
    /// the client goes away. `chunked` uses chunked transfer encoding.
    Sse { status: u16, feed: Arc<Feed>, chunked: bool },
    /// Close without answering.
    Drop,
}

impl Reply {
    pub(crate) fn json(status: u16, body: &str) -> Self {
        Self::Raw(format!(
            "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ))
    }
    pub(crate) fn raw(s: &str) -> Self {
        Self::Raw(s.to_owned())
    }
    pub(crate) fn sse(feed: &Arc<Feed>) -> Self {
        Self::Sse { status: 200, feed: feed.clone(), chunked: true }
    }
}

#[derive(Default)]
struct Shared {
    script: Mutex<VecDeque<Reply>>,
    fallback: Mutex<Option<Reply>>,
    requests: Mutex<Vec<String>>,
    connections: AtomicUsize,
    open: AtomicUsize,
    stop: AtomicBool,
}

pub(crate) struct MockServer {
    port: u16,
    shared: Arc<Shared>,
    accept: Option<JoinHandle<()>>,
}

impl MockServer {
    pub(crate) fn start(script: Vec<Reply>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let shared = Arc::new(Shared::default());
        shared.script.lock().unwrap().extend(script);
        let sh = shared.clone();
        let accept = std::thread::spawn(move || {
            for conn in listener.incoming() {
                if sh.stop.load(SeqCst) {
                    break;
                }
                let Ok(conn) = conn else { continue };
                sh.connections.fetch_add(1, SeqCst);
                sh.open.fetch_add(1, SeqCst);
                let sh2 = sh.clone();
                std::thread::spawn(move || {
                    serve(conn, &sh2);
                    sh2.open.fetch_sub(1, SeqCst);
                });
            }
        });
        Self { port, shared, accept: Some(accept) }
    }

    pub(crate) fn port(&self) -> u16 {
        self.port
    }
    pub(crate) fn set_fallback(&self, r: Reply) {
        *self.shared.fallback.lock().unwrap() = Some(r);
    }
    /// Connections accepted so far.
    pub(crate) fn connections(&self) -> usize {
        self.shared.connections.load(SeqCst)
    }
    /// Connections still open.
    pub(crate) fn open(&self) -> usize {
        self.shared.open.load(SeqCst)
    }
    pub(crate) fn request(&self, i: usize) -> String {
        self.shared.requests.lock().unwrap()[i].clone()
    }
    pub(crate) fn requests(&self) -> Vec<String> {
        self.shared.requests.lock().unwrap().clone()
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.shared.stop.store(true, SeqCst);
        let _ = TcpStream::connect(("127.0.0.1", self.port));
        if let Some(j) = self.accept.take() {
            let _ = j.join();
        }
    }
}

fn read_request(conn: &mut TcpStream) -> Option<String> {
    conn.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    loop {
        if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buf[..end]).to_string();
            let len = head
                .lines()
                .find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    k.eq_ignore_ascii_case("content-length").then(|| v.trim().parse::<usize>().ok())?
                })
                .unwrap_or(0);
            // A chunked body (ureq sends a body-less POST as an empty chunked
            // body): read up to the last chunk. Closing with its bytes unread
            // makes Windows reset the connection, and the client can then
            // see the reset instead of the reply (a flaky Transport(Io)).
            let chunked = head.lines().any(|l| {
                l.split_once(':').is_some_and(|(k, v)| k.eq_ignore_ascii_case("transfer-encoding") && v.trim().eq_ignore_ascii_case("chunked"))
            });
            while chunked && !buf[end + 4..].ends_with(b"0\r\n\r\n") {
                let n = conn.read(&mut tmp).ok()?;
                if n == 0 {
                    return None;
                }
                buf.extend_from_slice(&tmp[..n]);
            }
            while buf.len() < end + 4 + len {
                let n = conn.read(&mut tmp).ok()?;
                if n == 0 {
                    return None;
                }
                buf.extend_from_slice(&tmp[..n]);
            }
            return Some(String::from_utf8_lossy(&buf).to_string());
        }
        let n = conn.read(&mut tmp).ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
}

fn serve(mut conn: TcpStream, sh: &Shared) {
    let Some(req) = read_request(&mut conn) else { return };
    sh.requests.lock().unwrap().push(req);
    let reply = sh.script.lock().unwrap().pop_front().or_else(|| sh.fallback.lock().unwrap().clone());
    match reply.unwrap_or_else(|| Reply::json(503, r#"{"success":false,"error":"no script"}"#)) {
        Reply::Raw(s) => {
            let _ = conn.write_all(s.as_bytes());
        }
        Reply::Drop => {}
        Reply::Sse { status, feed, chunked } => {
            let te = if chunked { "Transfer-Encoding: chunked\r\n" } else { "Connection: close\r\n" };
            let head = format!("HTTP/1.1 {status} OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\n{te}\r\n");
            if conn.write_all(head.as_bytes()).is_err() {
                return;
            }
            let _ = conn.set_read_timeout(Some(Duration::from_millis(20)));
            let mut probe = [0u8; 64];
            loop {
                let next = {
                    let q = feed.queue.lock().unwrap();
                    let (mut q, _) = feed.cv.wait_timeout(q, Duration::from_millis(20)).unwrap();
                    q.pop_front()
                };
                if let Some(s) = next {
                    let out = if chunked { format!("{:x}\r\n{s}\r\n", s.len()) } else { s };
                    if conn.write_all(out.as_bytes()).is_err() {
                        return;
                    }
                    continue;
                }
                if feed.end.load(SeqCst) || sh.stop.load(SeqCst) {
                    if chunked {
                        let _ = conn.write_all(b"0\r\n\r\n");
                    }
                    return;
                }
                // Has the client gone away?
                match conn.read(&mut probe) {
                    Ok(0) => return,
                    Ok(_) => {}
                    Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                    Err(_) => return,
                }
            }
        }
    }
}

/// Wait up to `max` for `cond`.
pub(crate) fn eventually(max: Duration, mut cond: impl FnMut() -> bool) -> bool {
    let t0 = Instant::now();
    while t0.elapsed() < max {
        if cond() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    cond()
}
