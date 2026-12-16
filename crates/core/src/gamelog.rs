//! The ONE Game.log reader, and the Game.log patterns the app understands.
//!
//! - Reads only while the game runs AND somebody subscribed: no subscriber,
//!   no thread, no file open. [`GameLog::live_threads`] proves it.
//! - Wakes on folder change events (`FindFirstChangeNotificationW` on the
//!   channel folder) plus the 2 s safety read `docs/ARCHITECTURE.md` allows
//!   while the game runs (NTFS reports appends to a file held open late; the
//!   old app measured 4 of 5 appends missed by the folder event alone).
//! - [`LineTail`] reads only new bytes: partial lines are kept as bytes until
//!   their newline (a UTF-8 character split across reads is never garbled),
//!   bad UTF-8 is replaced, a truncated or re-created log starts again from
//!   its top, and attaching to a big log starts at its end (no GB reads). At
//!   most [`READ_BUDGET`] bytes are read per wake.
//! - Subscribers get [`LineEvent`]s on the reader's thread: the raw line and,
//!   if one of [`PATTERNS`] matched, the [`Parsed`] value.
//!
//! The byte handling follows the old app's `src/uplink/services/linetail.py`
//! and `game_log.py`; the patterns its `src/uplink/where.py` (see
//! [`PATTERNS`]). Rewritten in Rust, not copied.

use crate::game::Signal;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::thread::JoinHandle;
use std::time::Duration;

/// Most bytes read in one wake; the rest is read straight after.
pub const READ_BUDGET: usize = 4 * 1024 * 1024;
/// A line longer than this is cut (a log with no newline cannot grow memory).
pub const MAX_LINE: usize = 64 * 1024;
/// Attaching to a log bigger than this starts at its end.
pub const ATTACH_FROM_TOP_MAX: u64 = 2 * 1024 * 1024;
/// Safety read interval while the game runs.
pub const SAFETY_READ: Duration = Duration::from_secs(2);

// ── Patterns ─────────────────────────────────────────────────────────────────

/// What a Game.log line says, for the lines the app understands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Parsed {
    /// Signed in to the game as this RSI handle.
    Login {
        /// The handle (checked: 2-60 of `[A-Za-z0-9_-]`).
        handle: String,
    },
    /// Joined the persistent universe (left the menu).
    JoinPu {
        /// The game server id (`shard[...]`), never an address.
        shard: Option<String>,
    },
    /// Moved to another game server.
    Shard {
        /// The new id.
        shard: String,
    },
    /// Back in the main menu.
    FrontEnd,
    /// The game named the place the player is at (a location token such as
    /// `RR_HUR_LEO`).
    Location {
        /// The token.
        token: String,
    },
    /// The player came near a planet or moon.
    Near {
        /// `Stanton`, `Pyro` or `Nyx`.
        system: String,
        /// Body code, e.g. `stanton2b`.
        body: String,
        /// The name in the log, e.g. `Daymar`.
        name: String,
    },
}

/// One pattern: a cheap marker substring, then the parser.
pub struct Pattern {
    /// Short id.
    pub id: &'static str,
    /// The line must contain this.
    pub marker: &'static str,
    /// Parser (only called on lines with the marker).
    pub parse: fn(&str) -> Option<Parsed>,
    /// Where the old app has this pattern.
    pub source: &'static str,
    /// A synthesised sample line (no real log data) and what it gives.
    pub sample: &'static str,
}

/// Every Game.log pattern the app reads, in one table. Order matters: the
/// first pattern whose marker and parser both match wins (as in `where.py`'s
/// `elif` chain).
pub const PATTERNS: &[Pattern] = &[
    Pattern {
        id: "join_pu",
        marker: "<Join PU>",
        parse: parse_join_pu,
        source: "where.py Where.feed: `<Join PU>` + `shard\\[([A-Za-z0-9_-]{3,80})\\]`",
        sample: "<2026-12-15T20:00:00.000Z> [Notice] <Join PU> address[x] port[y] shard[pub_euw1b_1234_100] locationId[1]",
    },
    Pattern {
        id: "front_end",
        marker: "RequestFrontEnd]",
        parse: parse_front_end,
        source: "where.py Where.feed: `RequestFrontEnd]`",
        sample: "<2026-12-15T20:00:00.000Z> [Notice] <CContextEstablisherTaskFinished::RequestFrontEnd] back to menu",
    },
    Pattern {
        id: "shard",
        marker: "<Update Shard Id>",
        parse: parse_shard,
        source: "where.py Where.feed: `<Update Shard Id> New Shard Id: ([A-Za-z0-9_-]{3,80})(?![A-Za-z0-9_-])`",
        sample: "<2026-12-15T20:00:00.000Z> <Update Shard Id> New Shard Id: pub_use1c_77",
    },
    Pattern {
        id: "login",
        marker: "User Login Success - Handle[",
        parse: parse_login,
        source: "where.py Where.feed / contracts.py _HANDLE_LINE_RE: `User Login Success - Handle\\[([^\\]\\r\\n]{1,80})\\]`, HANDLE_RE `^[A-Za-z0-9_-]{2,60}$`",
        sample: "<2026-12-15T20:00:00.000Z> <Legacy login response> [CIG-net] User Login Success - Handle[Test_Pilot-1] - Time[1]",
    },
    Pattern {
        id: "location",
        marker: "RequestLocationInventory",
        parse: parse_location,
        source: "where.py Where.feed: `RequestLocationInventory.*Location\\[([^\\]]+)\\]`",
        sample: "<2026-12-15T20:00:00.000Z> <RequestLocationInventory> Player[x] requested Location[RR_HUR_LEO]",
    },
    Pattern {
        id: "near",
        marker: "InvalidateAllTerrainCells> Planet OOC_",
        parse: parse_near,
        source: "where.py Where.feed: `InvalidateAllTerrainCells> Planet OOC_(Stanton|Pyro|Nyx)_(\\d+[a-z]?)_(\\w+)`",
        sample: "<2026-12-15T20:00:00.000Z> <InvalidateAllTerrainCells> Planet OOC_Stanton_2b_Daymar",
    },
];

/// The first pattern that matches `line`.
pub fn parse_line(line: &str) -> Option<Parsed> {
    PATTERNS.iter().filter(|p| line.contains(p.marker)).find_map(|p| (p.parse)(line))
}

fn id_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

/// The `[A-Za-z0-9_-]` run at the start of `s`, if its length is in range.
fn id_run(s: &str, min: usize, max: usize) -> Option<&str> {
    let end = s.find(|c: char| !id_char(c)).unwrap_or(s.len());
    (min..=max).contains(&end).then(|| &s[..end])
}

/// Text inside `open...]` after the first `open`, 1..=max chars, no `]`/CR/LF.
fn bracketed<'a>(line: &'a str, open: &str, max: usize) -> Option<&'a str> {
    let rest = &line[line.find(open)? + open.len()..];
    let end = rest.find([']', '\r', '\n'])?;
    if rest.as_bytes()[end] != b']' || end == 0 || rest[..end].chars().count() > max {
        return None;
    }
    Some(&rest[..end])
}

fn parse_join_pu(line: &str) -> Option<Parsed> {
    let after = &line[line.find("<Join PU>")?..];
    let shard = after.find("shard[").and_then(|i| {
        let s = &after[i + 6..];
        let id = id_run(s, 3, 80)?;
        s[id.len()..].starts_with(']').then(|| id.to_owned())
    });
    Some(Parsed::JoinPu { shard })
}

fn parse_front_end(_: &str) -> Option<Parsed> {
    Some(Parsed::FrontEnd)
}

fn parse_shard(line: &str) -> Option<Parsed> {
    const M: &str = "<Update Shard Id> New Shard Id: ";
    let s = &line[line.find(M)? + M.len()..];
    id_run(s, 3, 80).map(|id| Parsed::Shard { shard: id.to_owned() })
}

fn parse_login(line: &str) -> Option<Parsed> {
    let h = bracketed(line, "User Login Success - Handle[", 80)?;
    (h.len() >= 2 && h.len() <= 60 && h.chars().all(id_char)).then(|| Parsed::Login { handle: h.to_owned() })
}

fn parse_location(line: &str) -> Option<Parsed> {
    let after = &line[line.find("RequestLocationInventory")?..];
    let t = bracketed(after, "Location[", 120)?;
    t.chars()
        .all(|c| id_char(c) || c == '.')
        .then(|| Parsed::Location { token: t.to_owned() })
}

fn parse_near(line: &str) -> Option<Parsed> {
    const M: &str = "InvalidateAllTerrainCells> Planet OOC_";
    let s = &line[line.find(M)? + M.len()..];
    let system = ["Stanton", "Pyro", "Nyx"].into_iter().find(|sys| s.starts_with(sys) && s[sys.len()..].starts_with('_'))?;
    let s = &s[system.len() + 1..];
    let digits = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    if digits == 0 {
        return None;
    }
    let mut code_end = digits;
    if s[digits..].starts_with(|c: char| c.is_ascii_lowercase()) {
        code_end += 1;
    }
    let s2 = s[code_end..].strip_prefix('_')?;
    let name_end = s2.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(s2.len());
    if name_end == 0 || name_end > 80 {
        return None;
    }
    Some(Parsed::Near {
        system: system.to_owned(),
        body: format!("{}{}", system.to_ascii_lowercase(), &s[..code_end]),
        name: s2[..name_end].to_owned(),
    })
}

// ── LineTail ─────────────────────────────────────────────────────────────────

/// Where the first read of a file starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Start {
    /// From its first byte.
    Top,
    /// From the top if at most this many bytes, else from the end.
    TopIfAtMost(u64),
}

/// Identity of a file: a re-created Game.log differs from the old one.
fn identity(f: &File) -> Option<(u64, u64)> {
    #[cfg(windows)]
    {
        crate::winsys::file_id(f)
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        f.metadata().ok().map(|m| (m.dev(), m.ino()))
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = f;
        None
    }
}

/// Result of one [`LineTail::read`].
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Batch {
    /// Complete lines read (without `\r\n`).
    pub lines: Vec<String>,
    /// These lines start from a log's first line (new or truncated log).
    pub restarted: bool,
    /// The read budget ran out; more is waiting.
    pub more: bool,
}

/// Reads the lines appended to one log file, and only those.
#[derive(Debug)]
pub struct LineTail {
    path: PathBuf,
    start: Start,
    offset: Option<u64>,
    id: Option<(u64, u64)>,
    partial: Vec<u8>,
    /// Drop bytes up to the next newline (attached mid-line).
    skip_to_newline: bool,
    /// The partial line was cut at MAX_LINE: drop the rest of it.
    cutting: bool,
    budget: usize,
}

impl LineTail {
    /// A tail for `path`. Touches nothing until the first read.
    pub fn new(path: impl Into<PathBuf>, start: Start) -> Self {
        Self { path: path.into(), start, offset: None, id: None, partial: Vec::new(), skip_to_newline: false, cutting: false, budget: READ_BUDGET }
    }

    /// The file this reads.
    pub fn path(&self) -> &Path {
        &self.path
    }

    #[cfg(test)]
    fn with_budget(mut self, b: usize) -> Self {
        self.budget = b;
        self
    }

    fn reset(&mut self) {
        self.offset = Some(0);
        self.partial.clear();
        self.skip_to_newline = false;
        self.cutting = false;
    }

    /// Read what was added since the last call. The file is opened and
    /// closed again within the call (sharing read, write and delete, so the
    /// game can always rename or replace it).
    pub fn read(&mut self) -> io::Result<Batch> {
        let mut out = Batch::default();
        let mut f = match File::open(&self.path) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                // Gone: a log that appears later is new, read it whole.
                self.offset = None;
                self.id = None;
                self.start = Start::Top;
                self.partial.clear();
                return Ok(out);
            }
            Err(e) => return Err(e),
        };
        let len = f.metadata()?.len();
        let id = identity(&f);
        match self.offset {
            None => {
                self.id = id;
                self.partial.clear();
                match self.start {
                    Start::TopIfAtMost(max) if len > max => {
                        self.offset = Some(len);
                        // Mid-line? Then the first bytes are a line's tail.
                        let mut last = [0u8; 1];
                        f.seek(SeekFrom::Start(len - 1))?;
                        f.read_exact(&mut last)?;
                        self.skip_to_newline = last[0] != b'\n';
                    }
                    _ => {
                        self.offset = Some(0);
                        out.restarted = true;
                    }
                }
            }
            Some(off) if id != self.id || len < off => {
                self.id = id;
                self.reset();
                out.restarted = true;
            }
            Some(_) => {}
        }
        let off = self.offset.unwrap_or(0);
        if len <= off {
            return Ok(out);
        }
        f.seek(SeekFrom::Start(off))?;
        let want = (len - off).min(self.budget as u64) as usize;
        let mut buf = vec![0u8; want.min(1 << 20)];
        let mut read_total = 0usize;
        while read_total < want {
            let cap = (want - read_total).min(buf.len());
            let n = f.read(&mut buf[..cap])?;
            if n == 0 {
                break;
            }
            read_total += n;
            self.take(&buf[..n], &mut out.lines);
        }
        self.offset = Some(off + read_total as u64);
        out.more = off + (read_total as u64) < len;
        Ok(out)
    }

    fn take(&mut self, mut bytes: &[u8], lines: &mut Vec<String>) {
        if self.offset == Some(0) && self.partial.is_empty() && lines.is_empty() {
            bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
        }
        while let Some(nl) = bytes.iter().position(|&b| b == b'\n') {
            let (head, rest) = (&bytes[..nl], &bytes[nl + 1..]);
            bytes = rest;
            if self.skip_to_newline {
                self.skip_to_newline = false;
                continue;
            }
            if self.cutting {
                // The end of a line already delivered (cut at MAX_LINE).
                self.cutting = false;
                continue;
            }
            let room = MAX_LINE.saturating_sub(self.partial.len());
            self.partial.extend_from_slice(&head[..head.len().min(room)]);
            let mut line = std::mem::take(&mut self.partial);
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            lines.push(String::from_utf8_lossy(&line).into_owned());
        }
        if self.skip_to_newline || self.cutting {
            return;
        }
        let room = MAX_LINE.saturating_sub(self.partial.len());
        if bytes.len() > room {
            // Over-long line: keep its first MAX_LINE bytes, drop the rest.
            self.partial.extend_from_slice(&bytes[..room]);
            let line = std::mem::take(&mut self.partial);
            lines.push(String::from_utf8_lossy(&line).into_owned());
            self.cutting = true;
        } else {
            self.partial.extend_from_slice(bytes);
        }
    }
}

// ── The reader service ───────────────────────────────────────────────────────

/// What a subscriber receives.
#[derive(Debug, Clone, Copy)]
pub enum LineEvent<'a> {
    /// The following lines start from the top of a (new) log.
    Restarted,
    /// One line.
    Line {
        /// The raw line.
        raw: &'a str,
        /// What it says, if a [`PATTERNS`] entry matched.
        parsed: Option<&'a Parsed>,
    },
}

type Callback = Arc<dyn Fn(LineEvent<'_>) + Send + Sync>;

struct Reader {
    stop: Arc<Signal>,
    thread: Option<JoinHandle<()>>,
}

impl Reader {
    fn halt(mut self) {
        self.stop.set();
        if let Some(t) = self.thread.take() {
            if t.thread().id() != std::thread::current().id() {
                let _ = t.join();
            }
        }
    }
}

struct State {
    next_id: u64,
    subs: Vec<(u64, Callback)>,
    /// The running game's log, if the game runs.
    log: Option<PathBuf>,
    reader: Option<Reader>,
}

struct Inner {
    state: Mutex<State>,
    live: Arc<AtomicUsize>,
    safety: Duration,
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// The ONE Game.log reader. Cheap to clone (shared).
#[derive(Clone)]
pub struct GameLog {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for GameLog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GameLog").field("live_threads", &self.live_threads()).finish_non_exhaustive()
    }
}

impl Default for GameLog {
    fn default() -> Self {
        Self::new()
    }
}

/// Keeps a subscription; dropping it unsubscribes (and stops the reader if
/// it was the last one).
pub struct Subscription {
    inner: Weak<Inner>,
    id: u64,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        let Some(inner) = self.inner.upgrade() else { return };
        let reader = {
            let mut st = inner.lock();
            st.subs.retain(|(i, _)| *i != self.id);
            if st.subs.is_empty() {
                st.reader.take()
            } else {
                None
            }
        };
        if let Some(r) = reader {
            r.halt();
        }
    }
}

impl GameLog {
    /// A reader that reads nothing yet.
    pub fn new() -> Self {
        Self::with_safety(SAFETY_READ)
    }

    /// Tests: a shorter safety read.
    pub(crate) fn with_safety(safety: Duration) -> Self {
        Self {
            inner: Arc::new(Inner {
                state: Mutex::new(State { next_id: 0, subs: Vec::new(), log: None, reader: None }),
                live: Arc::new(AtomicUsize::new(0)),
                safety,
            }),
        }
    }

    /// Reader threads alive (0 or 1).
    pub fn live_threads(&self) -> usize {
        self.inner.live.load(SeqCst)
    }

    /// Hear every new line while the game runs. Callbacks run on the
    /// reader's thread and must be quick.
    pub fn subscribe(&self, f: impl Fn(LineEvent<'_>) + Send + Sync + 'static) -> Subscription {
        let mut st = self.inner.lock();
        st.next_id += 1;
        let id = st.next_id;
        st.subs.push((id, Arc::new(f)));
        self.ensure_reader(&mut st, true);
        Subscription { inner: Arc::downgrade(&self.inner), id }
    }

    /// The game started; `log` is its Game.log. `fresh`: the log was just
    /// created (read it from the top); otherwise attach at the end of a big
    /// log.
    pub fn game_started(&self, log: PathBuf, fresh: bool) {
        let old = {
            let mut st = self.inner.lock();
            st.log = Some(log);
            let old = st.reader.take();
            drop(st);
            old
        };
        if let Some(r) = old {
            r.halt();
        }
        let mut st = self.inner.lock();
        self.ensure_reader(&mut st, fresh);
    }

    /// The game exited: stop reading.
    pub fn game_stopped(&self) {
        let r = {
            let mut st = self.inner.lock();
            st.log = None;
            st.reader.take()
        };
        if let Some(r) = r {
            r.halt();
        }
    }

    fn ensure_reader(&self, st: &mut State, fresh: bool) {
        if st.reader.is_some() || st.subs.is_empty() {
            return;
        }
        let Some(log) = st.log.clone() else { return };
        let Ok(stop) = Signal::new().map(Arc::new) else { return };
        let start = if fresh { Start::TopIfAtMost(ATTACH_FROM_TOP_MAX * 8) } else { Start::TopIfAtMost(ATTACH_FROM_TOP_MAX) };
        let live = self.inner.live.clone();
        live.fetch_add(1, SeqCst);
        let weak = Arc::downgrade(&self.inner);
        let (s, safety) = (stop.clone(), self.inner.safety);
        let spawned = std::thread::Builder::new().name("asop-gamelog".into()).spawn(move || {
            struct Live(Arc<AtomicUsize>);
            impl Drop for Live {
                fn drop(&mut self) {
                    self.0.fetch_sub(1, SeqCst);
                }
            }
            let _live = Live(live);
            read_loop(LineTail::new(log, start), &weak, &s, safety);
        });
        match spawned {
            Ok(t) => st.reader = Some(Reader { stop, thread: Some(t) }),
            Err(_) => {
                self.inner.live.fetch_sub(1, SeqCst);
            }
        }
    }
}

/// Waits for "something changed" in the log's folder or the safety time.
struct Waker {
    #[cfg(windows)]
    notify: Option<crate::winsys::ChangeNotify>,
}

impl Waker {
    fn new(dir: Option<&Path>) -> Self {
        #[cfg(windows)]
        {
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE,
            };
            let filter = FILE_NOTIFY_CHANGE_SIZE | FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_FILE_NAME;
            Self { notify: dir.and_then(|d| crate::winsys::ChangeNotify::open(d, filter).ok()) }
        }
        #[cfg(not(windows))]
        {
            let _ = dir;
            Self {}
        }
    }

    /// True when stopped.
    fn wait(&mut self, stop: &Signal, safety: Duration) -> bool {
        #[cfg(windows)]
        if let Some(n) = self.notify.as_mut() {
            return match n.wait(&stop.event, safety) {
                Ok(crate::winsys::Woke::Stop) => true,
                Ok(_) => stop.is_set(),
                Err(_) => stop.wait(safety),
            };
        }
        stop.wait(safety)
    }
}

fn read_loop(mut tail: LineTail, inner: &Weak<Inner>, stop: &Signal, safety: Duration) {
    let mut waker = Waker::new(tail.path().parent());
    loop {
        if stop.is_set() {
            return;
        }
        let batch = tail.read().unwrap_or_default();
        if batch.restarted || !batch.lines.is_empty() {
            let subs: Vec<Callback> = match inner.upgrade() {
                Some(i) => i.lock().subs.iter().map(|(_, c)| c.clone()).collect(),
                None => return,
            };
            if batch.restarted {
                for s in &subs {
                    s(LineEvent::Restarted);
                }
            }
            for line in &batch.lines {
                let parsed = parse_line(line);
                for s in &subs {
                    s(LineEvent::Line { raw: line, parsed: parsed.as_ref() });
                }
            }
        }
        if batch.more {
            continue;
        }
        if waker.wait(stop, safety) {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::tests::TempDir;
    use crate::testutil::eventually;
    use std::io::Write;

    fn append(p: &Path, b: &[u8]) {
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(p).unwrap();
        f.write_all(b).unwrap();
    }

    // ── patterns ─────────────────────────────────────────────────────────────

    #[test]
    fn every_pattern_parses_its_own_sample() {
        for p in PATTERNS {
            assert!(p.sample.contains(p.marker), "{}", p.id);
            assert!((p.parse)(p.sample).is_some(), "{} sample does not parse", p.id);
            assert!(parse_line(p.sample).is_some(), "{}", p.id);
            assert!(!p.source.is_empty());
        }
    }

    #[test]
    fn pattern_values() {
        let s = |i: usize| PATTERNS[i].sample;
        assert_eq!(parse_line(s(0)), Some(Parsed::JoinPu { shard: Some("pub_euw1b_1234_100".into()) }));
        assert_eq!(parse_line(s(1)), Some(Parsed::FrontEnd));
        assert_eq!(parse_line(s(2)), Some(Parsed::Shard { shard: "pub_use1c_77".into() }));
        assert_eq!(parse_line(s(3)), Some(Parsed::Login { handle: "Test_Pilot-1".into() }));
        assert_eq!(parse_line(s(4)), Some(Parsed::Location { token: "RR_HUR_LEO".into() }));
        assert_eq!(
            parse_line(s(5)),
            Some(Parsed::Near { system: "Stanton".into(), body: "stanton2b".into(), name: "Daymar".into() })
        );
        assert_eq!(
            parse_line("<t> <InvalidateAllTerrainCells> Planet OOC_Pyro_5_Pyro_V"),
            Some(Parsed::Near { system: "Pyro".into(), body: "pyro5".into(), name: "Pyro_V".into() })
        );
    }

    #[test]
    fn near_misses_and_hostile_lines() {
        for line in [
            "",
            "User Login Success - Handle[not a handle!] - Time[1]",
            "User Login Success - Handle[x] - Time[1]",
            "User Login Success - Handle[] - Time[1]",
            "User Login Success - Handle[Unclosed",
            "<Update Shard Id> New Shard Id: ab",
            "<Update Shard Id> New Shard Id: ",
            "<RequestLocationInventory> Location[]",
            "<RequestLocationInventory> Location[a b]",
            "Location[RR_HUR_LEO] but no RequestLocationInventory",
            "<InvalidateAllTerrainCells> Planet OOC_Castra_1_X",
            "<InvalidateAllTerrainCells> Planet OOC_Stanton_b_Daymar",
            "<InvalidateAllTerrainCells> Planet OOC_Stanton_2b_",
            "just a line",
            "\u{feff}<2026> é ü \u{fffd}",
        ] {
            assert_eq!(parse_line(line), None, "{line:?}");
        }
        // Join PU without a valid shard still means "in the universe".
        assert_eq!(parse_line("<Join PU> shard[a]"), Some(Parsed::JoinPu { shard: None }));
        assert_eq!(parse_line("<Join PU> shard[abc def]"), Some(Parsed::JoinPu { shard: None }));
        // A shard id longer than 80 is refused.
        assert_eq!(parse_line(&format!("<Update Shard Id> New Shard Id: {}", "a".repeat(81))), None);
        // Huge line: no panic, bounded.
        let big = format!("User Login Success - Handle[{}]", "a".repeat(100_000));
        assert_eq!(parse_line(&big), None);
    }

    // ── tail ─────────────────────────────────────────────────────────────────

    #[test]
    fn partial_lines_crlf_bom_and_split_utf8() {
        let d = TempDir::new("tail1");
        let p = d.0.join("Game.log");
        let mut t = LineTail::new(&p, Start::Top);
        assert_eq!(t.read().unwrap(), Batch::default(), "no file yet");
        append(&p, b"\xEF\xBB\xBFfirst\r\nsec");
        let b = t.read().unwrap();
        assert_eq!(b.lines, vec!["first"]);
        assert!(b.restarted);
        append(&p, b"ond\n\xC3");
        assert_eq!(t.read().unwrap().lines, vec!["second"]);
        append(&p, b"\xA9t\xE9\xFF\n");
        assert_eq!(t.read().unwrap().lines, vec!["\u{e9}t\u{fffd}\u{fffd}"]);
        assert_eq!(t.read().unwrap(), Batch::default());
    }

    #[test]
    fn truncation_and_recreation_start_again_from_top() {
        let d = TempDir::new("tail2");
        let p = d.0.join("Game.log");
        std::fs::write(&p, b"a\nb\n").unwrap();
        let mut t = LineTail::new(&p, Start::Top);
        assert_eq!(t.read().unwrap().lines, vec!["a", "b"]);
        // Truncated in place.
        std::fs::OpenOptions::new().write(true).truncate(true).open(&p).unwrap();
        append(&p, b"c\n");
        let b = t.read().unwrap();
        assert_eq!((b.lines, b.restarted), (vec!["c".to_string()], true));
        // Re-created (renamed away, new file), and already LONGER than before.
        std::fs::rename(&p, d.0.join("old.log")).unwrap();
        std::fs::write(&p, b"new1\nnew2\nnew3\n").unwrap();
        let b = t.read().unwrap();
        assert_eq!(b.lines, vec!["new1", "new2", "new3"]);
        assert!(b.restarted);
        // Deleted, then appears again: read whole.
        std::fs::remove_file(&p).unwrap();
        assert!(t.read().unwrap().lines.is_empty());
        std::fs::write(&p, b"x\n").unwrap();
        assert_eq!(t.read().unwrap().lines, vec!["x"]);
    }

    #[test]
    fn big_log_attaches_at_end_and_reads_in_budget() {
        let d = TempDir::new("tail3");
        let p = d.0.join("Game.log");
        let line = "x".repeat(99) + "\n";
        std::fs::write(&p, line.repeat(1000) + "half-a-li").unwrap();
        let mut t = LineTail::new(&p, Start::TopIfAtMost(10_000));
        let b = t.read().unwrap();
        assert!(b.lines.is_empty() && !b.restarted, "read an old big log");
        append(&p, b"ne\nnext\n");
        assert_eq!(t.read().unwrap().lines, vec!["next"], "a cut line must not leak through");
        // Ending on a newline: nothing is skipped.
        std::fs::write(d.0.join("b.log"), line.repeat(200)).unwrap();
        let mut t = LineTail::new(d.0.join("b.log"), Start::TopIfAtMost(100)).with_budget(250);
        assert!(t.read().unwrap().lines.is_empty());
        append(&d.0.join("b.log"), line.repeat(5).as_bytes());
        let mut got = 0;
        let mut rounds = 0;
        loop {
            let b = t.read().unwrap();
            assert!(b.lines.iter().all(|l| l.len() == 99));
            got += b.lines.len();
            rounds += 1;
            if !b.more {
                break;
            }
        }
        assert_eq!((got, rounds), (5, 2));
    }

    #[test]
    fn over_long_lines_are_cut() {
        let d = TempDir::new("tail4");
        let p = d.0.join("Game.log");
        let mut t = LineTail::new(&p, Start::Top);
        append(&p, &vec![b'a'; MAX_LINE + 10]);
        let b = t.read().unwrap();
        assert_eq!(b.lines.len(), 1);
        assert_eq!(b.lines[0].len(), MAX_LINE);
        append(&p, &vec![b'a'; MAX_LINE * 3]);
        assert!(t.read().unwrap().lines.is_empty());
        append(&p, b"aaa\nok\n");
        assert_eq!(t.read().unwrap().lines, vec!["ok"]);
    }

    // ── the service ──────────────────────────────────────────────────────────

    type Seen = Arc<Mutex<Vec<String>>>;

    fn sub(log: &GameLog) -> (Seen, Subscription) {
        let seen: Seen = Arc::default();
        let s = seen.clone();
        let subn = log.subscribe(move |ev| match ev {
            LineEvent::Restarted => s.lock().unwrap().push("<top>".into()),
            LineEvent::Line { raw, parsed } => s.lock().unwrap().push(match parsed {
                Some(Parsed::Shard { shard }) => format!("shard:{shard}"),
                _ => raw.to_owned(),
            }),
        });
        (seen, subn)
    }

    const T: Duration = Duration::from_secs(5);

    #[test]
    fn no_game_or_no_subscriber_means_no_reading() {
        let d = TempDir::new("svc1");
        let p = d.0.join("Game.log");
        std::fs::write(&p, b"a\n").unwrap();
        let log = GameLog::with_safety(Duration::from_millis(20));
        // Subscribed, game closed: nothing.
        let (seen, s) = sub(&log);
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(log.live_threads(), 0);
        drop(s);
        // Game running, no subscriber: nothing.
        log.game_started(p.clone(), true);
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(log.live_threads(), 0);
        assert!(seen.lock().unwrap().is_empty());
        // Subscribe: reads; unsubscribe: stops at once.
        let (seen, s) = sub(&log);
        assert_eq!(log.live_threads(), 1);
        assert!(eventually(T, || seen.lock().unwrap().as_slice() == ["<top>", "a"]));
        drop(s);
        assert_eq!(log.live_threads(), 0);
        // Game stops: thread ends even with subscribers.
        let (_seen, s) = sub(&log);
        assert_eq!(log.live_threads(), 1);
        log.game_stopped();
        assert_eq!(log.live_threads(), 0);
        drop(s);
    }

    #[test]
    fn game_session_with_recreated_log() {
        let d = TempDir::new("svc2");
        let p = d.0.join("Game.log");
        let log = GameLog::with_safety(Duration::from_millis(20));
        let (seen, _s) = sub(&log);
        // Old big log from last time, then the game re-creates it.
        std::fs::write(&p, "old\n".repeat(10)).unwrap();
        std::fs::rename(&p, d.0.join("backup.log")).unwrap();
        std::fs::write(&p, b"<t> Log started\n").unwrap();
        log.game_started(p.clone(), true);
        assert!(eventually(T, || seen.lock().unwrap().len() == 2));
        append(&p, b"<t> <Update Shard Id> New Shard Id: pub_x_1\npart");
        assert!(eventually(T, || seen.lock().unwrap().len() == 3));
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(seen.lock().unwrap().len(), 3, "partial line delivered early");
        append(&p, b"ial\n");
        assert!(eventually(T, || seen.lock().unwrap().len() == 4));
        assert_eq!(seen.lock().unwrap().as_slice(), ["<top>", "<t> Log started", "shard:pub_x_1", "partial"]);
        log.game_stopped();
        assert_eq!(log.live_threads(), 0);
        // Next game: new log.
        std::fs::write(&p, b"second game\n").unwrap();
        log.game_started(p.clone(), true);
        assert!(eventually(T, || seen.lock().unwrap().len() == 6));
        assert_eq!(&seen.lock().unwrap()[4..], ["<top>", "second game"]);
    }

    #[test]
    fn unsubscribing_from_inside_a_callback_does_not_deadlock() {
        let d = TempDir::new("svc3");
        let p = d.0.join("Game.log");
        std::fs::write(&p, b"a\nb\n").unwrap();
        let log = GameLog::with_safety(Duration::from_millis(20));
        let slot: Arc<Mutex<Option<Subscription>>> = Arc::default();
        let s2 = slot.clone();
        *slot.lock().unwrap() = Some(log.subscribe(move |_| {
            s2.lock().unwrap().take();
        }));
        log.game_started(p, true);
        assert!(eventually(T, || log.live_threads() == 0));
    }

    /// Windows: the real folder notification wakes the reader well before
    /// the safety read (set to 30 s here, so only the event can explain it).
    #[cfg(windows)]
    #[test]
    fn windows_change_notification_wakes_reader() {
        let d = TempDir::new("svcwin");
        let p = d.0.join("Game.log");
        std::fs::write(&p, b"start\n").unwrap();
        let log = GameLog::with_safety(Duration::from_secs(30));
        let (seen, _s) = sub(&log);
        log.game_started(p.clone(), true);
        assert!(eventually(T, || seen.lock().unwrap().len() == 2));
        // Write with a fresh handle each time (the folder notice fires when
        // the handle closes); within 5 s, far below the 30 s safety read.
        append(&p, b"one\n");
        assert!(eventually(Duration::from_secs(5), || seen.lock().unwrap().len() == 3), "change event did not wake the reader");
        let t0 = std::time::Instant::now();
        log.game_stopped();
        assert!(t0.elapsed() < Duration::from_secs(2), "stop did not interrupt the wait");
        assert_eq!(log.live_threads(), 0);
    }
}
