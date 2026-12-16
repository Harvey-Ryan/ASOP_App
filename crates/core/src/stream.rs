//! The ONE live alert stream (`GET /desktop/alerts/stream`), and the small
//! worker type every background job of the session uses.
//!
//! ASOP's stream (`routes/desktopAlerts.ts`) is server-sent events:
//! `retry: 15000`, `event: ready` once accepted, `: ping` comments every 25 s,
//! and `data: {"refetch":true,"kinds":[...]}` notices (kinds from `loot`,
//! `events`, `help`, `party`; empty or missing = refetch everything). The
//! server ends it after 30 minutes; the app reconnects.
//!
//! One thread, blocked in a socket read: no polling and no timer while
//! connected. A read that sees nothing for 70 s (pings are 25 s apart) counts
//! as a dead connection. Reconnects wait the server's `retry` after a normal
//! end, or a jittered exponential backoff (1 s doubling, capped at 5 min)
//! after a failure. 401/403 end the stream for good (the session signs out).
//! [`Worker::halt`] stops it at once: it shuts the worker's own HTTP agent,
//! which unblocks the read, then joins the thread.

use crate::asop::{status_error, ApiError, Client, STREAM_READ_TIMEOUT};
use crate::auth::Token;
use std::io::Read;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;
use ureq::http;

// ── SSE parsing ──────────────────────────────────────────────────────────────

/// Longest line accepted; a longer one ends the connection.
const MAX_LINE: usize = 64 * 1024;

/// One dispatched server-sent event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseEvent {
    /// `event:` field, `"message"` by default.
    pub event: String,
    /// `data:` lines joined by `\n`.
    pub data: String,
}

/// Incremental `text/event-stream` parser (WHATWG rules: `\r\n`, `\n` or
/// `\r` line ends; `:` comments; `event`, `data`, `retry` fields).
#[derive(Debug, Default)]
pub struct SseParser {
    line: Vec<u8>,
    after_cr: bool,
    event: String,
    data: Option<String>,
    /// Last `retry:` value in milliseconds.
    pub retry_ms: Option<u64>,
}

/// The stream broke the parser's limits.
#[derive(Debug, PartialEq, Eq)]
pub struct TooLong;

impl SseParser {
    /// Feed bytes; returns the events completed by them.
    pub fn feed(&mut self, bytes: &[u8]) -> Result<Vec<SseEvent>, TooLong> {
        let mut out = Vec::new();
        for &b in bytes {
            if self.after_cr {
                self.after_cr = false;
                if b == b'\n' {
                    continue;
                }
            }
            match b {
                b'\n' | b'\r' => {
                    self.after_cr = b == b'\r';
                    let line = std::mem::take(&mut self.line);
                    if let Some(ev) = self.line_done(&line) {
                        out.push(ev);
                    }
                }
                _ => {
                    if self.line.len() >= MAX_LINE {
                        return Err(TooLong);
                    }
                    self.line.push(b);
                }
            }
        }
        Ok(out)
    }

    fn line_done(&mut self, line: &[u8]) -> Option<SseEvent> {
        if line.is_empty() {
            let data = self.data.take();
            let event = std::mem::take(&mut self.event);
            return data.map(|data| SseEvent { event: if event.is_empty() { "message".into() } else { event }, data });
        }
        if line[0] == b':' {
            return None;
        }
        let text = String::from_utf8_lossy(line);
        let (field, value) = match text.split_once(':') {
            Some((f, v)) => (f, v.strip_prefix(' ').unwrap_or(v)),
            None => (&*text, ""),
        };
        match field {
            "event" => self.event = value.to_owned(),
            "data" => match &mut self.data {
                Some(d) => {
                    if d.len() + value.len() > MAX_LINE {
                        self.data = None;
                    } else {
                        d.push('\n');
                        d.push_str(value);
                    }
                }
                None => self.data = Some(value.to_owned()),
            },
            "retry" => {
                if let Ok(ms) = value.parse() {
                    self.retry_ms = Some(ms);
                }
            }
            _ => {}
        }
        None
    }
}

/// A part of the app's data that changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NoticeKind {
    /// Events / sign-ups.
    Events,
    /// Loot.
    Loot,
    /// Help calls.
    Help,
    /// Party.
    Party,
}

/// "Fetch again" notice. Empty `kinds` = refetch everything.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Notice {
    /// What changed.
    pub kinds: Vec<NoticeKind>,
}

impl Notice {
    /// Parse a notice's `data`. `None` if it is not a refetch notice.
    pub fn parse(data: &str) -> Option<Self> {
        let v: serde_json::Value = serde_json::from_str(data).ok()?;
        if v.get("refetch").and_then(|r| r.as_bool()) != Some(true) {
            return None;
        }
        let mut kinds = Vec::new();
        let mut unknown = false;
        if let Some(list) = v.get("kinds").and_then(|k| k.as_array()) {
            for k in list {
                match k.as_str() {
                    Some("events") => kinds.push(NoticeKind::Events),
                    Some("loot") => kinds.push(NoticeKind::Loot),
                    Some("help") => kinds.push(NoticeKind::Help),
                    Some("party") => kinds.push(NoticeKind::Party),
                    _ => unknown = true,
                }
            }
        }
        // A kind this build does not know: refetch everything to be safe.
        if unknown {
            kinds.clear();
        }
        Some(Self { kinds })
    }
}

/// What the stream tells its owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamEvent {
    /// Connected and accepted (`event: ready`).
    Connected,
    /// Something changed; refetch it.
    Notice(Notice),
    /// 401: the token no longer works. The stream has stopped.
    Unauthorized,
    /// 403: the token lacks `alerts:read`. The stream has stopped.
    Refused,
}

// ── Backoff ──────────────────────────────────────────────────────────────────

/// First reconnect delay after a failure.
pub const BACKOFF_BASE: Duration = Duration::from_secs(1);
/// Longest reconnect delay.
pub const BACKOFF_CAP: Duration = Duration::from_secs(300);

/// Exponential backoff with "equal jitter": the n-th wait is uniformly in
/// `[d/2, d]` with `d = min(cap, base * 2^n)`. Never zero, never above cap.
#[derive(Debug, Clone)]
pub struct Backoff {
    attempt: u32,
    base: Duration,
    cap: Duration,
}

impl Backoff {
    /// New backoff.
    pub fn new(base: Duration, cap: Duration) -> Self {
        Self { attempt: 0, base, cap }
    }

    /// Next wait; `r` is a uniform random number in `[0, 1)`.
    pub fn next_with(&mut self, r: f64) -> Duration {
        let d = self.base.saturating_mul(1u32 << self.attempt.min(20)).min(self.cap);
        self.attempt = self.attempt.saturating_add(1);
        d / 2 + d.mul_f64(r.clamp(0.0, 1.0) / 2.0)
    }

    /// Next wait with a random jitter.
    pub fn next_wait(&mut self) -> Duration {
        self.next_with(crate::random_unit())
    }

    /// After a healthy connection: start over.
    pub fn reset(&mut self) {
        self.attempt = 0;
    }
}

/// Wait after the server ended the stream normally: its `retry` (clamped to
/// 1-60 s), plus up to half again of jitter so many apps do not reconnect in
/// step.
pub fn retry_wait(retry_ms: Option<u64>, r: f64) -> Duration {
    let base = Duration::from_millis(retry_ms.unwrap_or(15_000).clamp(1_000, 60_000));
    base + base.mul_f64(r.clamp(0.0, 1.0) / 2.0)
}

// ── Worker ───────────────────────────────────────────────────────────────────

/// Stop flag a worker sleeps on.
#[derive(Default)]
pub(crate) struct Stop {
    flag: Mutex<bool>,
    cv: Condvar,
}

impl Stop {
    /// Sleep up to `d`; true if told to stop (now or during the wait).
    pub(crate) fn wait(&self, d: Duration) -> bool {
        let g = self.flag.lock().unwrap_or_else(|e| e.into_inner());
        let (g, _) = self.cv.wait_timeout_while(g, d, |stopped| !*stopped).unwrap_or_else(|e| e.into_inner());
        *g
    }
    pub(crate) fn is_set(&self) -> bool {
        *self.flag.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn set(&self) {
        *self.flag.lock().unwrap_or_else(|e| e.into_inner()) = true;
        self.cv.notify_all();
    }
}

/// Counts a worker thread from spawn until its body has returned.
struct LiveGuard(Arc<AtomicUsize>);

impl Drop for LiveGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, SeqCst);
    }
}

/// A background thread with its own HTTP agent. Dropping or halting it stops
/// it at once: flag set, agent shut (blocked reads return), thread joined.
pub(crate) struct Worker {
    stop: Arc<Stop>,
    agent: ureq::Agent,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    /// Spawn `body` on a named thread. `live` counts running workers.
    pub(crate) fn spawn(
        name: &str,
        client: &Client,
        live: &Arc<AtomicUsize>,
        body: impl FnOnce(Client, Arc<Stop>) + Send + 'static,
    ) -> std::io::Result<Self> {
        let stop = Arc::new(Stop::default());
        let agent = client.agent().clone();
        live.fetch_add(1, SeqCst);
        let guard = LiveGuard(live.clone());
        let (c, s) = (client.clone(), stop.clone());
        let thread = std::thread::Builder::new().name(name.into()).spawn(move || {
            let _guard = guard;
            body(c, s);
        })?;
        Ok(Self { stop, agent, thread: Some(thread) })
    }

    /// Stop and wait for the thread (unless called from that very thread,
    /// which is already on its way out).
    pub(crate) fn halt(mut self) {
        self.halt_inner();
    }

    fn halt_inner(&mut self) {
        self.stop.set();
        self.agent.clone().shutdown();
        if let Some(t) = self.thread.take() {
            if t.thread().id() != std::thread::current().id() {
                let _ = t.join();
            }
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.halt_inner();
    }
}

// ── The stream ───────────────────────────────────────────────────────────────

enum Ended {
    /// The server closed a healthy stream; reconnect after `retry`.
    Closed(Option<u64>),
    /// Failed before or during the stream; back off.
    Failed,
    /// 401.
    Unauthorized,
    /// 403.
    Refused,
    /// Told to stop.
    Stopped,
}

/// Open the alert stream on its own thread. `on_event` runs on that thread.
pub(crate) fn start_alert_stream(
    client: &Client,
    token: Arc<Token>,
    live: &Arc<AtomicUsize>,
    on_event: Arc<dyn Fn(StreamEvent) + Send + Sync>,
) -> std::io::Result<Worker> {
    start_alert_stream_with(client, token, live, on_event, STREAM_READ_TIMEOUT, Backoff::new(BACKOFF_BASE, BACKOFF_CAP))
}

pub(crate) fn start_alert_stream_with(
    client: &Client,
    token: Arc<Token>,
    live: &Arc<AtomicUsize>,
    on_event: Arc<dyn Fn(StreamEvent) + Send + Sync>,
    read_timeout: Duration,
    mut backoff: Backoff,
) -> std::io::Result<Worker> {
    let stream_client = client.fork_for_stream(read_timeout);
    Worker::spawn("asop-alerts", &stream_client, live, move |client, stop| loop {
        if stop.is_set() {
            return;
        }
        let wait = match run_once(&client, &token, &stop, &*on_event) {
            Ended::Closed(retry) => {
                backoff.reset();
                retry_wait(retry, crate::random_unit())
            }
            Ended::Failed => backoff.next_wait(),
            Ended::Unauthorized => return on_event(StreamEvent::Unauthorized),
            Ended::Refused => return on_event(StreamEvent::Refused),
            Ended::Stopped => return,
        };
        #[cfg(test)]
        let wait = test_hooks::scale(wait);
        if stop.wait(wait) {
            return;
        }
    })
}

fn run_once(client: &Client, token: &Token, stop: &Stop, on_event: &(dyn Fn(StreamEvent) + Send + Sync)) -> Ended {
    let resp = client.raw(http::Method::GET, "/alerts/stream", Some(token), None, None, "text/event-stream");
    if stop.is_set() {
        return Ended::Stopped;
    }
    let mut resp = match resp {
        Ok(r) => r,
        Err(ApiError::Blocked(_)) => return Ended::Refused,
        Err(_) => return Ended::Failed,
    };
    let status = resp.status().as_u16();
    if status != 200 {
        let body = resp.body_mut().with_config().limit(16 * 1024).read_to_vec().unwrap_or_default();
        return match status_error(status, &body) {
            ApiError::Unauthorized => Ended::Unauthorized,
            ApiError::MissingScope => Ended::Refused,
            ApiError::Refused { status: 403, .. } => Ended::Refused,
            _ => Ended::Failed,
        };
    }
    let is_sse = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim_start().starts_with("text/event-stream"));
    if !is_sse {
        return Ended::Failed;
    }
    let mut reader = resp.into_body().into_reader();
    let mut parser = SseParser::default();
    let mut ready = false;
    let mut buf = [0u8; 4096];
    loop {
        let n = match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            // A read error (timeout, reset, shutdown) ends this connection.
            Err(_) => break,
        };
        let Ok(events) = parser.feed(&buf[..n]) else { return Ended::Failed };
        for ev in events {
            if ev.event == "ready" {
                ready = true;
                on_event(StreamEvent::Connected);
            } else if let Some(n) = Notice::parse(&ev.data) {
                on_event(StreamEvent::Notice(n));
            }
        }
    }
    if stop.is_set() {
        Ended::Stopped
    } else if ready {
        Ended::Closed(parser.retry_ms)
    } else {
        Ended::Failed
    }
}

#[cfg(test)]
pub(crate) mod test_hooks {
    use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
    use std::time::Duration;
    /// Divides every reconnect wait in tests (1 = real time).
    pub(crate) static DIVISOR: AtomicU64 = AtomicU64::new(1000);
    pub(crate) fn scale(d: Duration) -> Duration {
        d / DIVISOR.load(SeqCst).max(1) as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::tests::FAKE;
    use crate::testutil::{eventually, Feed, MockServer, Reply};

    #[test]
    fn parses_asop_stream() {
        let mut p = SseParser::default();
        let evs = p
            .feed(b"retry: 15000\nevent: ready\ndata: {}\n\n: ping\n\ndata: {\"refetch\":true,\"kinds\":[\"events\",\"loot\"]}\n\n")
            .unwrap();
        assert_eq!(p.retry_ms, Some(15000));
        assert_eq!(evs.len(), 2);
        assert_eq!(evs[0], SseEvent { event: "ready".into(), data: "{}".into() });
        assert_eq!(evs[1].event, "message");
        assert_eq!(Notice::parse(&evs[1].data).unwrap().kinds, vec![NoticeKind::Events, NoticeKind::Loot]);
    }

    #[test]
    fn parser_handles_splits_line_ends_and_multiline() {
        let input = b"data: a\r\ndata: b\r\n\r\ndata:c\r\rdata: d\n\n";
        // Byte by byte must equal all at once.
        let whole = SseParser::default().feed(input).unwrap();
        let mut p = SseParser::default();
        let mut split = Vec::new();
        for b in input {
            split.extend(p.feed(&[*b]).unwrap());
        }
        assert_eq!(whole, split);
        let data: Vec<_> = whole.iter().map(|e| e.data.as_str()).collect();
        assert_eq!(data, ["a\nb", "c", "d"]);
        // Comments and unknown fields alone dispatch nothing.
        assert!(SseParser::default().feed(b": ping\n\nid: 7\nfoo\n\n").unwrap().is_empty());
        // Endless line is refused.
        assert_eq!(SseParser::default().feed(&vec![b'x'; MAX_LINE + 1]), Err(TooLong));
    }

    #[test]
    fn notices() {
        assert_eq!(Notice::parse(r#"{"refetch":true}"#).unwrap().kinds, vec![]);
        assert_eq!(Notice::parse(r#"{"refetch":true,"kinds":[]}"#).unwrap().kinds, vec![]);
        assert_eq!(
            Notice::parse(r#"{"refetch":true,"kinds":["help","party"]}"#).unwrap().kinds,
            vec![NoticeKind::Help, NoticeKind::Party]
        );
        // Unknown kind: refetch everything.
        assert_eq!(Notice::parse(r#"{"refetch":true,"kinds":["loot","new"]}"#).unwrap().kinds, vec![]);
        assert!(Notice::parse("{}").is_none());
        assert!(Notice::parse(r#"{"refetch":false}"#).is_none());
        assert!(Notice::parse("garbage").is_none());
    }

    #[test]
    fn backoff_is_jittered_exponential_and_capped() {
        let mut b = Backoff::new(BACKOFF_BASE, BACKOFF_CAP);
        let lows: Vec<u64> = (0..12).map(|_| b.next_with(0.0).as_millis() as u64).collect();
        assert_eq!(lows, [500, 1000, 2000, 4000, 8000, 16000, 32000, 64000, 128000, 150000, 150000, 150000]);
        let mut b = Backoff::new(BACKOFF_BASE, BACKOFF_CAP);
        let highs: Vec<u64> = (0..12).map(|_| b.next_with(0.999_999).as_secs()).collect();
        assert_eq!(highs.last(), Some(&299));
        let mut b = Backoff::new(BACKOFF_BASE, BACKOFF_CAP);
        for _ in 0..100 {
            let d = b.next_wait();
            assert!(d >= Duration::from_millis(500) && d <= BACKOFF_CAP);
        }
        b.reset();
        assert!(b.next_wait() <= BACKOFF_BASE);
        // Random jitter really varies.
        let ds: std::collections::HashSet<_> = (0..20).map(|_| Backoff::new(BACKOFF_CAP, BACKOFF_CAP).next_wait()).collect();
        assert!(ds.len() > 10);
        assert_eq!(retry_wait(Some(15000), 0.0), Duration::from_secs(15));
        assert_eq!(retry_wait(Some(5), 0.0), Duration::from_secs(1));
        assert_eq!(retry_wait(None, 1.0), Duration::from_millis(22500));
        assert_eq!(retry_wait(Some(10_000_000), 0.0), Duration::from_secs(60));
    }

    type Log = Arc<Mutex<Vec<StreamEvent>>>;

    fn collector() -> (Log, Arc<dyn Fn(StreamEvent) + Send + Sync>) {
        let log: Log = Arc::default();
        let l = log.clone();
        (log, Arc::new(move |e| l.lock().unwrap().push(e)))
    }

    fn tok() -> Arc<Token> {
        Arc::new(Token::parse(FAKE).unwrap())
    }

    #[test]
    fn stream_delivers_notices_and_stops_at_once() {
        let feed = Arc::new(Feed::default());
        let mock = MockServer::start(vec![Reply::sse(&feed)]);
        let client = Client::for_loopback(mock.port());
        let live = Arc::new(AtomicUsize::new(0));
        let (log, cb) = collector();
        let w = start_alert_stream(&client, tok(), &live, cb).unwrap();
        assert_eq!(live.load(SeqCst), 1);
        feed.push("retry: 15000\nevent: ready\ndata: {}\n\n");
        feed.push(": ping\n\n");
        feed.push("data: {\"refetch\":true,\"kinds\":[\"loot\"]}\n\n");
        assert!(eventually(Duration::from_secs(5), || log.lock().unwrap().len() == 2));
        assert_eq!(
            *log.lock().unwrap(),
            vec![StreamEvent::Connected, StreamEvent::Notice(Notice { kinds: vec![NoticeKind::Loot] })]
        );
        let req = mock.request(0);
        assert!(req.starts_with("GET /api/desktop/alerts/stream "));
        assert!(req.to_ascii_lowercase().contains("accept: text/event-stream"));
        assert_eq!(mock.open(), 1);
        // Stop while the thread is blocked in a read: returns promptly.
        let t0 = std::time::Instant::now();
        w.halt();
        assert!(t0.elapsed() < Duration::from_secs(2), "halt took {:?}", t0.elapsed());
        assert_eq!(live.load(SeqCst), 0, "stream thread still alive");
        assert!(eventually(Duration::from_secs(2), || mock.open() == 0), "socket still open");
        assert_eq!(mock.connections(), 1);
    }

    #[test]
    fn stream_reconnects_after_server_close_and_failures() {
        test_hooks::DIVISOR.store(1000, SeqCst);
        let f1 = Arc::new(Feed::default());
        let f2 = Arc::new(Feed::default());
        let mock = MockServer::start(vec![
            Reply::sse(&f1),
            Reply::json(503, r#"{"success":false,"error":"busy"}"#),
            Reply::Drop,
            Reply::Sse { status: 200, feed: f2.clone(), chunked: false },
        ]);
        let client = Client::for_loopback(mock.port());
        let live = Arc::new(AtomicUsize::new(0));
        let (log, cb) = collector();
        let w = start_alert_stream(&client, tok(), &live, cb).unwrap();
        f1.push("retry: 1000\nevent: ready\ndata: {}\n\n");
        assert!(eventually(Duration::from_secs(5), || log.lock().unwrap().len() == 1));
        f1.end(); // server ends the stream (its 30-min limit)
        f2.push("event: ready\ndata: {}\n\ndata: {\"refetch\":true}\n\n");
        assert!(eventually(Duration::from_secs(10), || log.lock().unwrap().len() == 3), "{:?}", log.lock().unwrap());
        assert_eq!(mock.connections(), 4);
        assert_eq!(log.lock().unwrap()[2], StreamEvent::Notice(Notice::default()));
        w.halt();
        assert_eq!(live.load(SeqCst), 0);
    }

    #[test]
    fn stream_dead_connection_is_detected_by_read_timeout() {
        test_hooks::DIVISOR.store(1000, SeqCst);
        let silent = Arc::new(Feed::default());
        let f2 = Arc::new(Feed::default());
        let mock = MockServer::start(vec![Reply::sse(&silent), Reply::sse(&f2)]);
        let client = Client::for_loopback(mock.port());
        let live = Arc::new(AtomicUsize::new(0));
        let (log, cb) = collector();
        let w = start_alert_stream_with(&client, tok(), &live, cb, Duration::from_millis(300), Backoff::new(BACKOFF_BASE, BACKOFF_CAP))
            .unwrap();
        silent.push("event: ready\ndata: {}\n\n");
        f2.push("event: ready\ndata: {}\n\n");
        assert!(eventually(Duration::from_secs(5), || log.lock().unwrap().len() == 2));
        assert_eq!(mock.connections(), 2);
        w.halt();
    }

    #[test]
    fn stream_stops_for_good_on_401_and_403() {
        for (status, body, want) in [
            (401, r#"{"success":false,"error":"x"}"#, StreamEvent::Unauthorized),
            (403, r#"{"success":false,"error":"x","code":"missing_scope"}"#, StreamEvent::Refused),
        ] {
            let mock = MockServer::start(vec![Reply::json(status, body)]);
            let client = Client::for_loopback(mock.port());
            let live = Arc::new(AtomicUsize::new(0));
            let (log, cb) = collector();
            let _w = start_alert_stream(&client, tok(), &live, cb).unwrap();
            assert!(eventually(Duration::from_secs(5), || live.load(SeqCst) == 0));
            assert_eq!(*log.lock().unwrap(), vec![want]);
            std::thread::sleep(Duration::from_millis(100));
            assert_eq!(mock.connections(), 1, "retried after {status}");
        }
    }

    #[test]
    fn stream_rejects_non_sse_answers() {
        test_hooks::DIVISOR.store(1000, SeqCst);
        let feed = Arc::new(Feed::default());
        let mock = MockServer::start(vec![Reply::json(200, "<html>login</html>"), Reply::sse(&feed)]);
        let client = Client::for_loopback(mock.port());
        let live = Arc::new(AtomicUsize::new(0));
        let (log, cb) = collector();
        let w = start_alert_stream(&client, tok(), &live, cb).unwrap();
        feed.push("event: ready\ndata: {}\n\n");
        assert!(eventually(Duration::from_secs(5), || log.lock().unwrap().len() == 1));
        assert_eq!(mock.connections(), 2);
        w.halt();
    }
}
