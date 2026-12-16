//! Finding the game, and the ONE game watcher.
//!
//! **Install folders.** [`find_install`] picks one Star Citizen install root
//! (the folder that holds `LIVE`, `PTU`, ...), the way the old Smart Citizen /
//! Toad Uplink app did (`src/utils/install_scanner.py`): the person's manual
//! override from settings first, then roots named in the RSI Launcher's own
//! log (`%APPDATA%\rsilauncher\logs\log.log`, newest mention first), then the
//! common RSI paths on every drive letter. It only reads; nothing is written,
//! no registry is touched, no admin is needed.
//!
//! **The watcher.** [`GameWatcher`] knows when the game starts and stops,
//! without polling while it is closed:
//!
//! - Game closed: ONE thread blocked in ONE `ReadDirectoryChangesW` on the
//!   install root (subtree; file-name, size and last-write changes). The
//!   game creates a new `<channel>\Game.log` as it starts (the old one is
//!   moved to `logbackups`) and writes to it; a change to a
//!   `<channel>\Game.log`, and only that, makes the watcher take one look at
//!   the process list for `StarCitizen.exe` (a few looks over 3 s right after
//!   a NEW Game.log, in case the process list lags). Other changes under the
//!   root (a launcher patch) wake the thread only to be ignored: no look.
//! - Game running: the same thread opens the game process with `SYNCHRONIZE`
//!   (plus the limited query right for its exe path) and blocks in
//!   `WaitForMultipleObjects` on it and the stop event. Exit is an OS event.
//! - At start-up the watcher looks once, in case the game already runs.
//!
//! The channel (`LIVE`, `PTU`, ...) and Game.log's path come from the game's
//! own exe path (`<root>\<channel>\Bin64\StarCitizen.exe`), so a game run from
//! another channel, or from another install, is still read from the right log.
//!
//! Failure modes (documented in the PR too):
//! - Game started from an install other than the watched root: no event
//!   reaches us, so it is only noticed at the next app start (start-up look).
//!   The manual override in settings fixes the root.
//! - `OpenProcess` refused (unusual: same user, no special rights asked): the
//!   watcher falls back to one process-list look every 5 s, ONLY while the
//!   game runs, until it is gone.
//! - The watched folder is deleted or its drive removed: the watch reports
//!   [`GameEvent::WatchLost`] and the thread ends; the app re-arms it when the
//!   person changes the path or restarts.
//! - Change-buffer overflow (a launcher patch writing thousands of files): one
//!   process-list look, as if Game.log had changed.
//!
//! Tests prove the counts: with the game closed the watcher holds exactly one
//! thread and one directory watch, and no process handle.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

/// Channel folder names the game ships under an install root.
pub const CHANNELS: [&str; 5] = ["LIVE", "PTU", "EPTU", "HOTFIX", "TECH-PREVIEW"];
/// The game's exe.
pub const GAME_EXE: &str = "StarCitizen.exe";
/// The game's log, in the channel folder.
pub const GAME_LOG: &str = "Game.log";
/// Common install roots, relative to a drive (from the old app's
/// `install_scanner.COMMON_SC_SUBPATHS`).
pub const COMMON_SUBPATHS: [&str; 4] = [
    r"Program Files\Roberts Space Industries\StarCitizen",
    r"Program Files (x86)\Roberts Space Industries\StarCitizen",
    r"Roberts Space Industries\StarCitizen",
    r"Games\Roberts Space Industries\StarCitizen",
];
/// Most of the RSI Launcher log read (its own log is about 40 KB).
const LAUNCHER_LOG_BUDGET: u64 = 4 * 1024 * 1024;

// ── Install discovery ────────────────────────────────────────────────────────

/// Channel folders that exist directly under `root`, in [`CHANNELS`] order.
pub fn channel_dirs(root: &Path) -> Vec<(&'static str, PathBuf)> {
    CHANNELS.iter().map(|c| (*c, root.join(c))).filter(|(_, p)| p.is_dir()).collect()
}

/// Whether `root` holds at least one channel folder.
pub fn looks_like_root(root: &Path) -> bool {
    !channel_dirs(root).is_empty()
}

/// A manual override may name the root or one channel folder inside it.
pub fn normalise_root(p: &Path) -> PathBuf {
    if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
        if CHANNELS.iter().any(|c| c.eq_ignore_ascii_case(name)) {
            if let Some(parent) = p.parent() {
                return parent.to_path_buf();
            }
        }
    }
    p.to_path_buf()
}

/// Install roots the RSI Launcher's log mentions, newest mention first, as
/// the strings the log holds (Windows paths). Each logged path is cut back to
/// its `StarCitizen` folder: the launcher always installs into
/// `<library>\StarCitizen\<channel>`. Pure text work; the caller checks the
/// folders exist. (Simplified from `install_scanner.parse_launcher_log`.)
pub fn launcher_log_roots(text: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for line in text.lines() {
        if !line.to_ascii_lowercase().contains("starcitizen") {
            continue;
        }
        // The log is JSON: `C:\\a\\b` on disk is `C:\a\b`.
        let line = line.replace("\\\\", "\\");
        let b = line.as_bytes();
        let mut i = 0;
        while i + 2 < b.len() {
            let drive_start = b[i].is_ascii_alphabetic()
                && b[i + 1] == b':'
                && b[i + 2] == b'\\'
                && (i == 0 || !b[i - 1].is_ascii_alphanumeric());
            if !drive_start {
                i += 1;
                continue;
            }
            let rest = &line[i..];
            let end = rest
                .char_indices()
                .skip(3)
                .find(|(j, c)| {
                    matches!(c, '"' | '*' | '?' | '<' | '>' | '|' | '\'' | ',' | ';' | '\r' | '\n')
                        || (rest.as_bytes().get(j + 1) == Some(&b':') && *j > 3)
                })
                .map_or(rest.len(), |(j, _)| j);
            let path = &rest[..end];
            i += end.max(1);
            // Cut at the LAST folder named exactly StarCitizen.
            let parts: Vec<&str> = path.split('\\').collect();
            if let Some(k) = parts.iter().rposition(|p| p.trim().eq_ignore_ascii_case("StarCitizen")) {
                let root = parts[..=k].join("\\");
                found.retain(|r| !r.eq_ignore_ascii_case(&root));
                found.push(root);
            }
        }
    }
    found.reverse();
    found
}

/// Where to look. Tests pass their own; [`Places::from_env`] is the app's.
#[derive(Debug, Clone, Default)]
pub struct Places {
    /// The RSI Launcher's log file.
    pub launcher_log: Option<PathBuf>,
    /// Drive roots (`C:\`, ...) to try [`COMMON_SUBPATHS`] under.
    pub drives: Vec<PathBuf>,
}

impl Places {
    /// `%APPDATA%\rsilauncher\logs\log.log` and drives `C:` to `Z:`.
    pub fn from_env() -> Self {
        let launcher_log = std::env::var_os("APPDATA").map(|a| PathBuf::from(a).join("rsilauncher").join("logs").join("log.log"));
        let drives = if cfg!(windows) { (b'C'..=b'Z').map(|d| PathBuf::from(format!("{}:\\", d as char))).collect() } else { Vec::new() };
        Self { launcher_log, drives }
    }
}

fn read_tail(path: &Path, budget: u64) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    f.seek(SeekFrom::Start(len.saturating_sub(budget))).ok()?;
    let mut buf = Vec::new();
    f.take(budget).read_to_end(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

/// The install root to watch: the override (if it holds a channel folder),
/// else the launcher log's newest root that exists, else the first common
/// path that exists. `None`: no game found; nothing will be watched.
pub fn find_install(manual: Option<&Path>, places: &Places) -> Option<PathBuf> {
    if let Some(m) = manual {
        let root = normalise_root(m);
        if looks_like_root(&root) {
            return Some(root);
        }
    }
    if let Some(text) = places.launcher_log.as_deref().and_then(|p| read_tail(p, LAUNCHER_LOG_BUDGET)) {
        for r in launcher_log_roots(&text) {
            let p = PathBuf::from(r);
            if looks_like_root(&p) {
                return Some(p);
            }
        }
    }
    for d in &places.drives {
        if !d.exists() {
            continue;
        }
        for sub in COMMON_SUBPATHS {
            let p = d.join(sub);
            if looks_like_root(&p) {
                return Some(p);
            }
        }
    }
    None
}

/// For `<root>\<channel>\Bin64\StarCitizen.exe`: the channel folder.
pub fn channel_dir_of_exe(exe: &Path) -> Option<PathBuf> {
    let bin = exe.parent()?;
    if !bin.file_name()?.to_str()?.eq_ignore_ascii_case("Bin64") {
        return None;
    }
    Some(bin.parent()?.to_path_buf())
}

/// For a change under the root: the channel folder name if the change is to
/// `<channel>\Game.log` (any one folder, not only known channels).
pub fn game_log_channel(rel: &str) -> Option<&str> {
    let rel = rel.trim_start_matches(['\\', '/']);
    let (dir, file) = rel.split_once(['\\', '/'])?;
    (file.eq_ignore_ascii_case(GAME_LOG) && !dir.is_empty()).then_some(dir)
}

/// `FILE_NOTIFY_INFORMATION` records: (action, relative name). Reads only
/// within `buf`; a malformed record ends the list.
pub fn parse_notify(buf: &[u8]) -> Vec<(u32, String)> {
    let mut out = Vec::new();
    let mut at = 0usize;
    let u32_at = |i: usize| buf.get(i..i + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    while let (Some(next), Some(action), Some(len)) = (u32_at(at), u32_at(at + 4), u32_at(at + 8)) {
        let start = at + 12;
        let Some(name) = buf.get(start..start + len as usize) else { break };
        let wide: Vec<u16> = name.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        out.push((action, String::from_utf16_lossy(&wide)));
        if next == 0 {
            break;
        }
        at += next as usize;
    }
    out
}

// ── Stop signal ──────────────────────────────────────────────────────────────

/// A one-shot stop signal every blocking wait also waits on: a kernel event
/// on Windows (so `WaitForMultipleObjects` ends at once), a condvar for the
/// portable waits.
pub struct Signal {
    flag: Mutex<bool>,
    cv: Condvar,
    #[cfg(windows)]
    pub(crate) event: crate::winsys::Event,
}

impl Signal {
    pub(crate) fn new() -> io::Result<Self> {
        Ok(Self {
            flag: Mutex::new(false),
            cv: Condvar::new(),
            #[cfg(windows)]
            event: crate::winsys::Event::new()?,
        })
    }
    pub(crate) fn set(&self) {
        *self.flag.lock().unwrap_or_else(|e| e.into_inner()) = true;
        self.cv.notify_all();
        #[cfg(windows)]
        self.event.set();
    }
    pub(crate) fn is_set(&self) -> bool {
        *self.flag.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// Sleep up to `d`; true if stopped.
    pub(crate) fn wait(&self, d: Duration) -> bool {
        let g = self.flag.lock().unwrap_or_else(|e| e.into_inner());
        let (g, _) = self.cv.wait_timeout_while(g, d, |s| !*s).unwrap_or_else(|e| e.into_inner());
        *g
    }
}

// ── OS abstraction ───────────────────────────────────────────────────────────

/// A running game found in the process list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// Process id.
    pub pid: u32,
}

/// One directory watch (Windows: `ReadDirectoryChangesW`).
pub trait DirWatch: Send {
    /// Start listening now, on the calling thread (the watcher's own), so
    /// nothing between this call and the first `wait` is missed.
    fn arm(&mut self) -> io::Result<()> {
        Ok(())
    }
    /// Block until something under the root changed: `Ok(Some(names))`
    /// (relative names, `(action, name)`; empty = overflow, unknown), or the
    /// stop signal was set: `Ok(None)`. `Err`: the watch is gone.
    fn wait(&mut self, stop: &Signal) -> io::Result<Option<Vec<(u32, String)>>>;
}

/// An opened game process.
pub trait GameProcess: Send {
    /// The exe's full path, if known.
    fn exe(&self) -> Option<PathBuf>;
    /// Block until it exits (`true`) or stop is set (`false`).
    fn wait(&mut self, stop: &Signal) -> io::Result<bool>;
}

/// What the watcher needs from the OS. [`system`] is the real one.
pub trait GameOs: Send + Sync + 'static {
    /// Start watching `root` and its subfolders for file-name, size and
    /// last-write changes.
    fn watch(&self, root: &Path) -> io::Result<Box<dyn DirWatch>>;
    /// One look at the process list.
    fn find_game(&self) -> Option<Found>;
    /// Open the process to wait on it.
    fn open(&self, pid: u32) -> io::Result<Box<dyn GameProcess>>;
}

/// `FILE_ACTION_ADDED` / `FILE_ACTION_RENAMED_NEW_NAME`.
pub const ACTION_ADDED: u32 = 1;
/// See [`ACTION_ADDED`].
pub const ACTION_RENAMED_NEW: u32 = 5;

#[cfg(windows)]
mod real {
    use super::*;
    use crate::winsys;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE,
    };

    pub(super) struct Os;

    struct Watch(winsys::DirWatch);
    impl DirWatch for Watch {
        fn arm(&mut self) -> io::Result<()> {
            self.0.ensure_armed()
        }
        fn wait(&mut self, stop: &Signal) -> io::Result<Option<Vec<(u32, String)>>> {
            Ok(self.0.wait(&stop.event)?.map(|b| parse_notify(&b)))
        }
    }

    struct Proc(winsys::Process);
    impl GameProcess for Proc {
        fn exe(&self) -> Option<PathBuf> {
            self.0.image()
        }
        fn wait(&mut self, stop: &Signal) -> io::Result<bool> {
            self.0.wait(&stop.event)
        }
    }

    impl GameOs for Os {
        fn watch(&self, root: &Path) -> io::Result<Box<dyn DirWatch>> {
            // Size and last-write too: covers a game build that truncates
            // Game.log in place instead of creating a new one.
            let filter = FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_SIZE | FILE_NOTIFY_CHANGE_LAST_WRITE;
            Ok(Box::new(Watch(winsys::DirWatch::open(root, true, filter)?)))
        }
        fn find_game(&self) -> Option<Found> {
            winsys::processes_named(GAME_EXE).into_iter().next().map(|pid| Found { pid })
        }
        fn open(&self, pid: u32) -> io::Result<Box<dyn GameProcess>> {
            Ok(Box::new(Proc(winsys::Process::open(pid)?)))
        }
    }
}

/// The real OS: Windows calls. Elsewhere (the core's Linux tests) the watch
/// cannot be opened, so the app simply has no watcher there.
pub fn system() -> Arc<dyn GameOs> {
    #[cfg(windows)]
    {
        Arc::new(real::Os)
    }
    #[cfg(not(windows))]
    {
        struct None_;
        impl GameOs for None_ {
            fn watch(&self, _: &Path) -> io::Result<Box<dyn DirWatch>> {
                Err(io::Error::new(io::ErrorKind::Unsupported, "Windows only"))
            }
            fn find_game(&self) -> Option<Found> {
                None
            }
            fn open(&self, _: u32) -> io::Result<Box<dyn GameProcess>> {
                Err(io::Error::new(io::ErrorKind::Unsupported, "Windows only"))
            }
        }
        Arc::new(None_)
    }
}

// ── The watcher ──────────────────────────────────────────────────────────────

/// One run of the game.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameRun {
    /// Process id.
    pub pid: u32,
    /// Channel folder name (`LIVE`, `PTU`, ...), when known.
    pub channel: Option<String>,
    /// `<channel folder>\Game.log`, when known.
    pub log: Option<PathBuf>,
    /// Seen starting (a new Game.log), not found already running when the
    /// watcher started: its log is new and can be read from the top.
    pub fresh: bool,
}

/// What the watcher reports, on its own thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GameEvent {
    /// The game is running.
    Started(GameRun),
    /// The game has exited.
    Stopped,
    /// The install folder can no longer be watched; the watcher has ended.
    WatchLost,
}

/// Live resources, for tests and diagnostics.
#[derive(Debug, Default)]
pub struct Counters {
    /// Watcher threads.
    pub threads: AtomicUsize,
    /// Open directory watches.
    pub dir_watches: AtomicUsize,
    /// Open game process handles.
    pub process_handles: AtomicUsize,
    /// Process-list looks taken (a look is not a resource; counted to prove
    /// there are none while the game is closed and nothing changes).
    pub looks: AtomicUsize,
}

/// Snapshot of [`Counters`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Counts {
    /// Threads.
    pub threads: usize,
    /// Directory watches.
    pub dir_watches: usize,
    /// Process handles.
    pub process_handles: usize,
}

impl Counters {
    /// Current counts.
    pub fn now(&self) -> Counts {
        Counts {
            threads: self.threads.load(SeqCst),
            dir_watches: self.dir_watches.load(SeqCst),
            process_handles: self.process_handles.load(SeqCst),
        }
    }
}

/// Decrements a counter on drop.
struct Held<'a>(&'a AtomicUsize);
impl<'a> Held<'a> {
    fn new(c: &'a AtomicUsize) -> Self {
        c.fetch_add(1, SeqCst);
        Self(c)
    }
}
impl Drop for Held<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, SeqCst);
    }
}

/// Timings (tests shorten them).
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// After a new Game.log: how long to keep looking for the process.
    pub find_for: Duration,
    /// Gap between those looks.
    pub find_gap: Duration,
    /// Fallback look interval while the game runs and could not be opened.
    pub fallback: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self { find_for: Duration::from_secs(3), find_gap: Duration::from_millis(500), fallback: Duration::from_secs(5) }
    }
}

type OnEvent = Arc<dyn Fn(GameEvent) + Send + Sync>;

/// The ONE game watcher. Dropping it stops and joins its thread.
pub struct GameWatcher {
    stop: Arc<Signal>,
    thread: Option<JoinHandle<()>>,
    counters: Arc<Counters>,
    root: PathBuf,
}

impl fmt::Debug for GameWatcher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GameWatcher").field("counts", &self.counters.now()).finish_non_exhaustive()
    }
}

impl GameWatcher {
    /// Watch `root`. Opens the directory watch here (an error means nothing
    /// was started), then one thread that first looks once for a game that
    /// already runs.
    pub fn start(
        root: PathBuf,
        os: Arc<dyn GameOs>,
        timing: Timing,
        on_event: impl Fn(GameEvent) + Send + Sync + 'static,
    ) -> io::Result<Self> {
        let counters = Arc::new(Counters::default());
        let watch = os.watch(&root)?;
        counters.dir_watches.fetch_add(1, SeqCst);
        let stop = Arc::new(Signal::new()?);
        counters.threads.fetch_add(1, SeqCst);
        let (c, s, r) = (counters.clone(), stop.clone(), root.clone());
        let on: OnEvent = Arc::new(on_event);
        let spawned = std::thread::Builder::new().name("asop-game-watch".into()).spawn(move || {
            let _thread = ThreadGuard(c.clone());
            run(&r, &*os, timing, watch, &s, &c, &on);
        });
        match spawned {
            Ok(t) => Ok(Self { stop, thread: Some(t), counters, root }),
            Err(e) => {
                counters.threads.fetch_sub(1, SeqCst);
                Err(e)
            }
        }
    }

    /// The watched install root.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Live resources.
    pub fn counts(&self) -> Counts {
        self.counters.now()
    }

    /// Process-list looks taken so far.
    pub fn looks(&self) -> usize {
        self.counters.looks.load(SeqCst)
    }
}

impl Drop for GameWatcher {
    fn drop(&mut self) {
        self.stop.set();
        if let Some(t) = self.thread.take() {
            if t.thread().id() != std::thread::current().id() {
                let _ = t.join();
            }
        }
    }
}

struct ThreadGuard(Arc<Counters>);
impl Drop for ThreadGuard {
    fn drop(&mut self) {
        self.0.threads.fetch_sub(1, SeqCst);
    }
}

/// Counts a watch until dropped.
struct CountedWatch<'a> {
    w: Option<Box<dyn DirWatch>>,
    _held: Option<HeldOwned<'a>>,
}
struct HeldOwned<'a>(&'a AtomicUsize);
impl Drop for HeldOwned<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, SeqCst);
    }
}

fn run(root: &Path, os: &dyn GameOs, t: Timing, watch: Box<dyn DirWatch>, stop: &Signal, c: &Counters, on: &OnEvent) {
    // The watch was counted in `start`.
    let mut watch = CountedWatch { w: Some(watch), _held: Some(HeldOwned(&c.dir_watches)) };
    let look = || {
        c.looks.fetch_add(1, SeqCst);
        os.find_game()
    };
    // Listen first, then look: a game starting in between is not missed.
    if watch.w.as_mut().expect("watch present").arm().is_err() {
        drop(watch);
        on(GameEvent::WatchLost);
        return;
    }
    // Already running when the app starts?
    if let Some(g) = look() {
        if !attend_all(root, os, g, false, t, stop, c, on, &look, &mut watch) {
            return;
        }
    }
    loop {
        let w = watch.w.as_mut().expect("watch present");
        let changes = match w.wait(stop) {
            Ok(None) => return,
            Ok(Some(ch)) => ch,
            Err(_) => {
                drop(watch);
                on(GameEvent::WatchLost);
                return;
            }
        };
        let overflow = changes.is_empty();
        let new_log = changes
            .iter()
            .any(|(a, n)| game_log_channel(n).is_some() && (*a == ACTION_ADDED || *a == ACTION_RENAMED_NEW));
        let any_log = changes.iter().any(|(_, n)| game_log_channel(n).is_some());
        if !(overflow || any_log) {
            continue; // something else under the root (a patch, a backup): ignore
        }
        // Look now; after a NEW Game.log keep looking a short while.
        let tries = if new_log { (t.find_for.as_millis() / t.find_gap.as_millis().max(1)).max(1) as usize } else { 1 };
        let mut found = None;
        for i in 0..tries {
            if i > 0 && stop.wait(t.find_gap) {
                return;
            }
            if let Some(g) = look() {
                found = Some(g);
                break;
            }
        }
        if let Some(g) = found {
            if !attend_all(root, os, g, new_log, t, stop, c, on, &look, &mut watch) {
                return;
            }
        }
    }
}

fn rewatch<'a>(root: &Path, os: &dyn GameOs, watch: &mut CountedWatch<'a>, c: &'a Counters) -> bool {
    watch.w = None;
    watch._held = None;
    match os.watch(root).and_then(|mut w| w.arm().map(|_| w)) {
        Ok(w) => {
            c.dir_watches.fetch_add(1, SeqCst);
            watch.w = Some(w);
            watch._held = Some(HeldOwned(&c.dir_watches));
            true
        }
        Err(_) => false,
    }
}

/// Attend `g`, then every game found running right after the one before it
/// exits. False if told to stop meanwhile or the watch was lost.
///
/// After an exit the watch is replaced (changes buffered while the game ran
/// are stale) BEFORE `Stopped` is reported, and then the process list is
/// looked at once. Reporting `Stopped` runs the listeners (presence sends
/// its "not in game" PUT, which can take seconds); a game started in that
/// time, or between the exit and the new watch, would otherwise be missed:
/// the old watch's buffered "new Game.log" was thrown away with it.
#[allow(clippy::too_many_arguments)]
fn attend_all<'a>(
    root: &Path,
    os: &dyn GameOs,
    mut g: Found,
    mut fresh: bool,
    t: Timing,
    stop: &Signal,
    c: &'a Counters,
    on: &OnEvent,
    look: &dyn Fn() -> Option<Found>,
    watch: &mut CountedWatch<'a>,
) -> bool {
    loop {
        if !attend(os, &g, fresh, t, stop, c, on, look) {
            on(GameEvent::Stopped);
            return false;
        }
        // Listen first, then look (as at start-up).
        let watching = rewatch(root, os, watch, c);
        // The pid that just exited can linger in the list for a moment.
        let next = if watching { look().filter(|n| n.pid != g.pid) } else { None };
        on(GameEvent::Stopped);
        if !watching {
            on(GameEvent::WatchLost);
            return false;
        }
        match next {
            Some(n) => {
                // Started after the last one exited: its Game.log is new.
                g = n;
                fresh = true;
            }
            None => return true,
        }
    }
}

/// The game runs: report it and wait for its exit (the caller reports
/// that). False if told to stop meanwhile.
#[allow(clippy::too_many_arguments)]
fn attend(os: &dyn GameOs, g: &Found, fresh: bool, t: Timing, stop: &Signal, c: &Counters, on: &OnEvent, look: &dyn Fn() -> Option<Found>) -> bool {
    match os.open(g.pid) {
        Ok(mut p) => {
            let _held = Held::new(&c.process_handles);
            let run = run_of(g.pid, p.exe(), fresh);
            on(GameEvent::Started(run));
            let exited = p.wait(stop).unwrap_or(true);
            exited && !stop.is_set()
        }
        Err(_) => {
            // Fallback: look again every few seconds, only while it runs.
            on(GameEvent::Started(run_of(g.pid, None, fresh)));
            loop {
                if stop.wait(t.fallback) {
                    return false;
                }
                if look().map(|f| f.pid) != Some(g.pid) {
                    return true;
                }
            }
        }
    }
}

fn run_of(pid: u32, exe: Option<PathBuf>, fresh: bool) -> GameRun {
    let dir = exe.as_deref().and_then(channel_dir_of_exe);
    let channel = dir.as_ref().and_then(|d| d.file_name()).and_then(|n| n.to_str()).map(str::to_owned);
    let log = dir.map(|d| d.join(GAME_LOG));
    GameRun { pid, channel, log, fresh }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::testutil::eventually;
    use std::collections::VecDeque;
    use std::sync::atomic::AtomicBool;

    pub(crate) struct TempDir(pub PathBuf);
    impl TempDir {
        pub(crate) fn new(tag: &str) -> Self {
            static N: AtomicUsize = AtomicUsize::new(0);
            let p = std::env::temp_dir().join(format!("asop-{tag}-{}-{}", std::process::id(), N.fetch_add(1, SeqCst)));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    // ── discovery ────────────────────────────────────────────────────────────

    #[test]
    fn launcher_log_roots_are_cut_at_starcitizen_newest_first() {
        let log = concat!(
            r#"{ "t":"2026-07-11 14:47:35.478", "[main][info] ": "Installing to C:\\Program Files\\Roberts Space Industries\\StarCitizen\\LIVE\\Data.p4k" }"#,
            "\n",
            r#"{ "t":"2026-07-12 10:00:00.000", "[main][info] ": "copy 'F:\\Old\\StarCitizen\\PTU' to 'G:\\Games\\StarCitizen\\LIVE'" }"#,
            "\n",
            r#"{ "t":"2026-07-12 10:00:01.000", "[main][info] ": "[validate] D:\\a,D:\\b\\StarCitizen,E:\\nothing" }"#,
            "\n",
            r#"{ "t":"x", "[main]": "no path here StarCitizen" }"#,
            "\n",
            r#"{ "t":"x", "[main]": "C:\\ProgramData\\rsilauncher\\cache" }"#,
        );
        assert_eq!(
            launcher_log_roots(log),
            vec![
                r"D:\b\StarCitizen".to_string(),
                r"G:\Games\StarCitizen".into(),
                r"F:\Old\StarCitizen".into(),
                r"C:\Program Files\Roberts Space Industries\StarCitizen".into(),
            ]
        );
        // Mentioned again later: moves to the front, once.
        let again = format!("{log}\n\"C:\\\\Program Files\\\\Roberts Space Industries\\\\StarCitizen\\\\LIVE\"");
        let r = launcher_log_roots(&again);
        assert_eq!(r[0], r"C:\Program Files\Roberts Space Industries\StarCitizen");
        assert_eq!(r.len(), 4);
        assert!(launcher_log_roots("").is_empty());
    }

    #[test]
    fn find_install_order_override_then_launcher_then_common() {
        let d = TempDir::new("find");
        let manual = d.0.join("Manual").join("StarCitizen");
        std::fs::create_dir_all(manual.join("PTU")).unwrap();
        let drive = d.0.join("drive");
        let common = drive.join(COMMON_SUBPATHS[2]);
        std::fs::create_dir_all(common.join("LIVE")).unwrap();
        let from_log = d.0.join("Lib").join("StarCitizen");
        std::fs::create_dir_all(from_log.join("LIVE")).unwrap();
        let log = d.0.join("log.log");
        std::fs::write(&log, format!("{{\"m\":\"{}\"}}\n", from_log.join("LIVE").display())).unwrap();
        // launcher_log_roots works on Windows paths; on Linux the test path
        // has no drive, so the launcher tier is checked on Windows only.
        let places = Places { launcher_log: Some(log), drives: vec![drive.clone()] };

        // Override wins, and may name the channel folder.
        assert_eq!(find_install(Some(&manual.join("PTU")), &places), Some(manual.clone()));
        assert_eq!(find_install(Some(&manual), &places), Some(manual.clone()));
        // A bad override is skipped.
        let next = find_install(Some(&d.0.join("nope")), &places).unwrap();
        if cfg!(windows) {
            assert_eq!(next, from_log);
        } else {
            assert_eq!(next, common);
        }
        // Nothing anywhere.
        assert_eq!(find_install(None, &Places::default()), None);
        assert!(!looks_like_root(&d.0));
    }

    #[test]
    fn exe_path_gives_channel_and_log() {
        let exe = PathBuf::from("root").join("PTU").join("Bin64").join("StarCitizen.exe");
        let r = run_of(7, Some(exe), true);
        assert_eq!(r.channel.as_deref(), Some("PTU"));
        assert_eq!(r.log, Some(PathBuf::from("root").join("PTU").join("Game.log")));
        assert_eq!(run_of(7, Some(PathBuf::from("x").join("StarCitizen.exe")), false).channel, None);
        assert_eq!(game_log_channel(r"LIVE\Game.log"), Some("LIVE"));
        assert_eq!(game_log_channel(r"PTU\game.LOG"), Some("PTU"));
        assert_eq!(game_log_channel(r"LIVE\logbackups\Game.log"), None);
        assert_eq!(game_log_channel("Game.log"), None);
        assert_eq!(game_log_channel(r"LIVE\Data.p4k"), None);
    }

    #[test]
    fn notify_records_parse_and_stay_in_bounds() {
        fn rec(next: u32, action: u32, name: &str) -> Vec<u8> {
            let w: Vec<u8> = name.encode_utf16().flat_map(|c| c.to_le_bytes()).collect();
            let mut v = Vec::new();
            v.extend(next.to_le_bytes());
            v.extend(action.to_le_bytes());
            v.extend((w.len() as u32).to_le_bytes());
            v.extend(w);
            while v.len() % 4 != 0 {
                v.push(0);
            }
            v
        }
        let a = rec(0, 1, r"LIVE\Game.log");
        let mut buf = rec(0, 2, r"LIVE\logbackups\x.log");
        let first_len = buf.len() as u32;
        buf[0..4].copy_from_slice(&first_len.to_le_bytes());
        buf.extend(&a);
        let got = parse_notify(&buf);
        assert_eq!(got, vec![(2, r"LIVE\logbackups\x.log".into()), (1, r"LIVE\Game.log".into())]);
        // Truncated / hostile buffers do not panic.
        for cut in 0..buf.len() {
            let _ = parse_notify(&buf[..cut]);
        }
        let mut bad = rec(0, 1, "x");
        bad[8..12].copy_from_slice(&9999u32.to_le_bytes());
        assert!(parse_notify(&bad).is_empty());
    }

    // ── watcher logic with a fake OS ─────────────────────────────────────────

    #[derive(Default)]
    pub(crate) struct FakeState {
        pub(crate) changes: Mutex<VecDeque<Vec<(u32, String)>>>,
        pub(crate) game: Mutex<Option<u32>>,
        pub(crate) exe: Mutex<Option<PathBuf>>,
        pub(crate) open_fails: AtomicBool,
        pub(crate) watch_fails: AtomicBool,
        pub(crate) watches_open: AtomicUsize,
        pub(crate) procs_open: AtomicUsize,
    }

    #[derive(Clone, Default)]
    pub(crate) struct FakeOs(pub(crate) Arc<FakeState>);

    struct FakeWatch(Arc<FakeState>);
    impl Drop for FakeWatch {
        fn drop(&mut self) {
            self.0.watches_open.fetch_sub(1, SeqCst);
        }
    }
    impl DirWatch for FakeWatch {
        fn wait(&mut self, stop: &Signal) -> io::Result<Option<Vec<(u32, String)>>> {
            loop {
                if self.0.watch_fails.load(SeqCst) {
                    return Err(io::Error::other("gone"));
                }
                if let Some(c) = self.0.changes.lock().unwrap().pop_front() {
                    return Ok(Some(c));
                }
                if stop.wait(Duration::from_millis(5)) {
                    return Ok(None);
                }
            }
        }
    }
    struct FakeProc(Arc<FakeState>, u32);
    impl Drop for FakeProc {
        fn drop(&mut self) {
            self.0.procs_open.fetch_sub(1, SeqCst);
        }
    }
    impl GameProcess for FakeProc {
        fn exe(&self) -> Option<PathBuf> {
            self.0.exe.lock().unwrap().clone()
        }
        fn wait(&mut self, stop: &Signal) -> io::Result<bool> {
            loop {
                if *self.0.game.lock().unwrap() != Some(self.1) {
                    return Ok(true);
                }
                if stop.wait(Duration::from_millis(5)) {
                    return Ok(false);
                }
            }
        }
    }
    impl GameOs for FakeOs {
        fn watch(&self, _: &Path) -> io::Result<Box<dyn DirWatch>> {
            if self.0.watch_fails.load(SeqCst) {
                return Err(io::Error::other("no folder"));
            }
            self.0.watches_open.fetch_add(1, SeqCst);
            // A new watch starts with no changes buffered (as on Windows).
            self.0.changes.lock().unwrap().clear();
            Ok(Box::new(FakeWatch(self.0.clone())))
        }
        fn find_game(&self) -> Option<Found> {
            self.0.game.lock().unwrap().map(|pid| Found { pid })
        }
        fn open(&self, pid: u32) -> io::Result<Box<dyn GameProcess>> {
            if self.0.open_fails.load(SeqCst) {
                return Err(io::Error::other("refused"));
            }
            self.0.procs_open.fetch_add(1, SeqCst);
            Ok(Box::new(FakeProc(self.0.clone(), pid)))
        }
    }
    impl FakeOs {
        pub(crate) fn launch(&self, pid: u32, channel: &str) {
            *self.0.exe.lock().unwrap() = Some(PathBuf::from("root").join(channel).join("Bin64").join(GAME_EXE));
            *self.0.game.lock().unwrap() = Some(pid);
            self.0.changes.lock().unwrap().push_back(vec![(ACTION_ADDED, format!("{channel}\\Game.log"))]);
        }
        pub(crate) fn exit(&self) {
            *self.0.game.lock().unwrap() = None;
        }
    }

    pub(crate) fn fast() -> Timing {
        Timing { find_for: Duration::from_millis(300), find_gap: Duration::from_millis(50), fallback: Duration::from_millis(50) }
    }

    fn recorder() -> (Arc<Mutex<Vec<GameEvent>>>, impl Fn(GameEvent) + Send + Sync + 'static) {
        let ev: Arc<Mutex<Vec<GameEvent>>> = Arc::default();
        let e = ev.clone();
        (ev, move |x| e.lock().unwrap().push(x))
    }

    const T: Duration = Duration::from_secs(5);

    #[test]
    fn closed_game_holds_one_thread_one_watch_and_never_looks() {
        let os = FakeOs::default();
        let (ev, on) = recorder();
        let w = GameWatcher::start(PathBuf::from("root"), Arc::new(os.clone()), fast(), on).unwrap();
        assert!(eventually(T, || w.looks() == 1), "one look at start");
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(w.counts(), Counts { threads: 1, dir_watches: 1, process_handles: 0 });
        assert_eq!(w.looks(), 1, "looked at the process list with nothing changed");
        // Unrelated changes under the root (a patch) cause no look.
        os.0.changes.lock().unwrap().push_back(vec![(3, r"LIVE\Data.p4k".into()), (1, r"LIVE\logbackups\Game.log".into())]);
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(w.looks(), 1);
        assert!(ev.lock().unwrap().is_empty());
        drop(w);
        assert_eq!(os.0.watches_open.load(SeqCst), 0);
    }

    #[test]
    fn start_and_stop_sequence_and_counts() {
        let os = FakeOs::default();
        let (ev, on) = recorder();
        let w = GameWatcher::start(PathBuf::from("root"), Arc::new(os.clone()), fast(), on).unwrap();
        assert!(eventually(T, || w.looks() == 1));
        for round in 0..3u32 {
            os.launch(100 + round, "PTU");
            assert!(eventually(T, || ev.lock().unwrap().len() == 1 + 2 * round as usize));
            let started = ev.lock().unwrap().last().cloned().unwrap();
            assert_eq!(
                started,
                GameEvent::Started(GameRun {
                    pid: 100 + round,
                    channel: Some("PTU".into()),
                    log: Some(PathBuf::from("root").join("PTU").join("Game.log")),
                    fresh: true,
                })
            );
            assert_eq!(w.counts().process_handles, 1);
            assert_eq!(w.counts().threads, 1);
            os.exit();
            assert!(eventually(T, || ev.lock().unwrap().len() == 2 + 2 * round as usize));
            assert_eq!(ev.lock().unwrap().last(), Some(&GameEvent::Stopped));
            assert!(eventually(T, || w.counts() == Counts { threads: 1, dir_watches: 1, process_handles: 0 }));
            assert_eq!(os.0.procs_open.load(SeqCst), 0);
            assert_eq!(os.0.watches_open.load(SeqCst), 1);
        }
        drop(w);
        assert_eq!(os.0.watches_open.load(SeqCst), 0);
    }

    /// The race behind a Windows CI failure: a game launched while the
    /// `Stopped` listeners still run (presence's exit PUT can take seconds)
    /// created its Game.log under the OLD watch, which was then thrown away
    /// for a fresh one, so the new game was never seen. Forced here: the
    /// listener itself launches the next game when it hears `Stopped`.
    #[test]
    fn game_launched_while_stopped_listeners_run_is_seen() {
        let os = FakeOs::default();
        let ev: Arc<Mutex<Vec<GameEvent>>> = Arc::default();
        let (e, o) = (ev.clone(), os.clone());
        let w = GameWatcher::start(PathBuf::from("root"), Arc::new(os.clone()), fast(), move |x| {
            let relaunch = x == GameEvent::Stopped && e.lock().unwrap().len() == 1;
            e.lock().unwrap().push(x);
            if relaunch {
                o.launch(8, "LIVE");
                std::thread::sleep(Duration::from_millis(50)); // a slow listener
            }
        })
        .unwrap();
        assert!(eventually(T, || w.looks() == 1));
        os.launch(7, "LIVE");
        assert!(eventually(T, || ev.lock().unwrap().len() == 1));
        os.exit();
        assert!(eventually(T, || ev.lock().unwrap().len() == 3), "second game not seen: {:?}", ev.lock().unwrap());
        assert!(matches!(&ev.lock().unwrap()[2], GameEvent::Started(r) if r.pid == 8 && r.fresh));
        assert_eq!(w.counts(), Counts { threads: 1, dir_watches: 1, process_handles: 1 });
        // Its exit is seen too, and nothing else follows.
        os.exit();
        assert!(eventually(T, || ev.lock().unwrap().len() == 4));
        assert_eq!(ev.lock().unwrap()[3], GameEvent::Stopped);
        let looks = w.looks();
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(w.looks(), looks, "looking after exit");
        assert_eq!(ev.lock().unwrap().len(), 4);
        drop(w);
        assert_eq!(os.0.watches_open.load(SeqCst), 0);
    }

    #[test]
    fn game_already_running_at_start_is_attached() {
        let os = FakeOs::default();
        *os.0.game.lock().unwrap() = Some(42);
        let (ev, on) = recorder();
        let w = GameWatcher::start(PathBuf::from("root"), Arc::new(os.clone()), fast(), on).unwrap();
        assert!(eventually(T, || ev.lock().unwrap().len() == 1));
        assert!(matches!(&ev.lock().unwrap()[0], GameEvent::Started(r) if r.pid == 42 && !r.fresh));
        // Stop while the game runs: Stopped is reported and all is released.
        drop(w);
        assert_eq!(ev.lock().unwrap().last(), Some(&GameEvent::Stopped));
        assert_eq!(os.0.procs_open.load(SeqCst), 0);
        assert_eq!(os.0.watches_open.load(SeqCst), 0);
    }

    #[test]
    fn process_list_lag_is_covered_by_a_short_retry() {
        let os = FakeOs::default();
        let (ev, on) = recorder();
        let w = GameWatcher::start(PathBuf::from("root"), Arc::new(os.clone()), fast(), on).unwrap();
        assert!(eventually(T, || w.looks() == 1));
        // Game.log appears before the process is listed.
        os.0.changes.lock().unwrap().push_back(vec![(ACTION_ADDED, r"LIVE\Game.log".into())]);
        std::thread::sleep(Duration::from_millis(100));
        *os.0.game.lock().unwrap() = Some(5);
        assert!(eventually(T, || ev.lock().unwrap().len() == 1));
        // A Game.log with no game at all: a few looks, then quiet.
        os.exit();
        assert!(eventually(T, || ev.lock().unwrap().len() == 2));
        let before = w.looks();
        os.0.changes.lock().unwrap().push_back(vec![(ACTION_ADDED, r"LIVE\Game.log".into())]);
        std::thread::sleep(Duration::from_millis(600));
        let after = w.looks();
        assert!(after > before && after <= before + 7, "{before} -> {after}");
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(w.looks(), after, "kept looking with nothing changing");
    }

    #[test]
    fn refused_open_falls_back_to_looks_while_running_only() {
        let os = FakeOs::default();
        os.0.open_fails.store(true, SeqCst);
        let (ev, on) = recorder();
        let w = GameWatcher::start(PathBuf::from("root"), Arc::new(os.clone()), fast(), on).unwrap();
        assert!(eventually(T, || w.looks() == 1));
        os.launch(9, "LIVE");
        assert!(eventually(T, || ev.lock().unwrap().len() == 1));
        assert!(matches!(&ev.lock().unwrap()[0], GameEvent::Started(r) if r.pid == 9 && r.channel.is_none()));
        os.exit();
        assert!(eventually(T, || ev.lock().unwrap().len() == 2));
        let n = w.looks();
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(w.looks(), n, "fallback kept looking after the game exited");
    }

    #[test]
    fn lost_watch_ends_the_thread() {
        let os = FakeOs::default();
        let (ev, on) = recorder();
        let w = GameWatcher::start(PathBuf::from("root"), Arc::new(os.clone()), fast(), on).unwrap();
        os.0.watch_fails.store(true, SeqCst);
        assert!(eventually(T, || ev.lock().unwrap().as_slice() == [GameEvent::WatchLost]));
        assert!(eventually(T, || w.counts() == Counts { threads: 0, dir_watches: 0, process_handles: 0 }));
        // A root that cannot be watched starts nothing.
        assert!(GameWatcher::start(PathBuf::from("root"), Arc::new(os.clone()), fast(), |_| {}).is_err());
    }

    // ── the real Windows implementation ──────────────────────────────────────

    /// A stand-in game: Windows' ping.exe copied as
    /// `<root>\LIVE\Bin64\StarCitizen.exe`, pinging loopback for 2 minutes.
    #[cfg(windows)]
    pub(crate) fn fake_game(root: &Path) -> std::process::Child {
        let bin = root.join("LIVE").join("Bin64");
        std::fs::create_dir_all(&bin).unwrap();
        let exe = bin.join(GAME_EXE);
        let sys = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        std::fs::copy(sys.join("System32").join("PING.EXE"), &exe).unwrap();
        std::process::Command::new(&exe)
            .args(["-n", "120", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap()
    }

    /// One test (not several) because the real watcher looks for ANY
    /// StarCitizen.exe: parallel tests would see each other's fake game.
    #[cfg(windows)]
    #[test]
    fn real_windows_watcher_with_a_fake_game_process() {
        let d = TempDir::new("realgame");
        let root = d.0.join("StarCitizen");
        std::fs::create_dir_all(root.join("LIVE")).unwrap();
        std::fs::create_dir_all(root.join("PTU")).unwrap();
        let (ev, on) = recorder();
        // Started from a thread that then exits (the app starts it on a pool
        // thread): Windows cancels I/O issued by an exiting thread, so the
        // watch must still work afterwards.
        let r2 = root.clone();
        let w = std::thread::spawn(move || GameWatcher::start(r2, system(), Timing::default(), on).unwrap()).join().unwrap();
        assert_eq!(w.counts(), Counts { threads: 1, dir_watches: 1, process_handles: 0 });
        // Closed and quiet: no look beyond the start-up one.
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(w.looks(), 1);
        // Writes elsewhere under the root: no look.
        std::fs::write(root.join("PTU").join("other.txt"), b"x").unwrap();
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(w.looks(), 1, "looked for the game without a Game.log change");

        // Launch: process first, then its new Game.log (as the game does).
        let mut child = fake_game(&root);
        std::fs::write(root.join("LIVE").join("Game.log"), b"<2026-12-15T10:00:00.000Z> Log started\n").unwrap();
        assert!(eventually(Duration::from_secs(10), || ev.lock().unwrap().len() == 1), "start not seen");
        let run = match ev.lock().unwrap()[0].clone() {
            GameEvent::Started(r) => r,
            other => panic!("{other:?}"),
        };
        assert_eq!(run.pid, child.id());
        assert_eq!(run.channel.as_deref(), Some("LIVE"));
        assert!(run.fresh);
        assert_eq!(run.log.as_deref().map(|p| p.ends_with(r"LIVE\Game.log")), Some(true));
        assert_eq!(w.counts(), Counts { threads: 1, dir_watches: 1, process_handles: 1 });

        // Exit: seen through the process handle.
        child.kill().unwrap();
        let _ = child.wait();
        assert!(eventually(Duration::from_secs(10), || ev.lock().unwrap().len() == 2), "exit not seen");
        assert_eq!(ev.lock().unwrap()[1], GameEvent::Stopped);
        assert!(eventually(T, || w.counts() == Counts { threads: 1, dir_watches: 1, process_handles: 0 }));
        let looks = w.looks();
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(w.looks(), looks, "looking after exit");

        // A game build that truncates Game.log in place (no new file): the
        // size / last-write change is seen too.
        let mut child = fake_game(&root);
        {
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new().write(true).truncate(true).open(root.join("LIVE").join("Game.log")).unwrap();
            f.write_all(b"<2026-12-15T11:00:00.000Z> Log started\n").unwrap();
        }
        assert!(eventually(Duration::from_secs(10), || ev.lock().unwrap().len() == 3), "in-place start not seen");
        assert!(matches!(&ev.lock().unwrap()[2], GameEvent::Started(r) if r.pid == child.id()));
        child.kill().unwrap();
        let _ = child.wait();
        assert!(eventually(Duration::from_secs(10), || ev.lock().unwrap().len() == 4));
        assert_eq!(ev.lock().unwrap()[3], GameEvent::Stopped);

        // Already running when the watcher starts.
        drop(w);
        let mut child = fake_game(&root);
        std::thread::sleep(Duration::from_millis(300));
        let (ev2, on2) = recorder();
        let w = GameWatcher::start(root.clone(), system(), Timing::default(), on2).unwrap();
        assert!(eventually(Duration::from_secs(10), || ev2.lock().unwrap().len() == 1));
        assert!(matches!(&ev2.lock().unwrap()[0], GameEvent::Started(r) if r.pid == child.id()));
        // Stop the watcher while the game runs: released at once.
        drop(w);
        assert_eq!(ev2.lock().unwrap().last(), Some(&GameEvent::Stopped));
        child.kill().unwrap();
        let _ = child.wait();

        // Folder deleted while watched: WatchLost, thread ends.
        let (ev3, on3) = recorder();
        let gone = d.0.join("Gone");
        std::fs::create_dir_all(gone.join("LIVE")).unwrap();
        let w = GameWatcher::start(gone.clone(), system(), Timing::default(), on3).unwrap();
        let _ = std::fs::remove_dir_all(&gone);
        if eventually(Duration::from_secs(5), || !ev3.lock().unwrap().is_empty()) {
            assert_eq!(ev3.lock().unwrap()[0], GameEvent::WatchLost);
            assert!(eventually(T, || w.counts().threads == 0));
        }
        drop(w);
    }
}
