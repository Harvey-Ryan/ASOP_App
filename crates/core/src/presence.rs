//! "In game" presence on ASOP, and the glue between the game watcher, the
//! Game.log reader and presence ([`GameServices`]).
//!
//! The contract (`PUT /desktop/presence`, scope `presence:write`) carries two
//! booleans, `inGame` and `sharing`. ASOP shows a player while their last
//! heartbeat is under 180 s old (`PRESENCE_TTL_MS`), skips writing a
//! heartbeat that changes nothing within 20 s (`PRESENCE_MIN_WRITE_MS`), and
//! limits every desktop route to 600 calls per 15 minutes per token. ASOP's
//! own description (`docs/features/desktop/home-panels.md`): the app sends
//! `{inGame, sharing}` every 60 s while sharing and the game runs, and once
//! with `inGame: false` when it stops; `sharing: false` drops the player from
//! every list at once.
//!
//! What this sends (same rules as the old app's `asop_presence.Heartbeat`):
//! - signed in, game running, not hidden: `{inGame: true, sharing: true}`,
//!   [`PresenceConfig::debounce`] after the change that made it so, then
//!   every [`PresenceConfig::heartbeat`];
//! - game exit, after an in-game heartbeat: `{inGame: false, sharing: true}`;
//! - sign-out, after an in-game heartbeat: `{inGame: false, sharing: false}`,
//!   sent BEFORE the token is revoked;
//! - "show as offline" switched on after an in-game heartbeat: once
//!   `{inGame: false, sharing: false}` (the contract's explicit hidden form,
//!   so nobody sees a stale "in game"), then nothing at all;
//! - "show as offline" on from the start, signed out, or game closed:
//!   nothing.
//!
//! Every PUT is at least [`PresenceConfig::min_gap`] after the previous one;
//! 429 waits [`PresenceConfig::rate_limited`]; 403 `missing_scope` stops
//! sending until the next sign-in; 401 signs the session out (as every call).
//!
//! Threads: none while the game is closed. While it runs, ONE presence
//! thread (it sleeps on a condvar between heartbeats). The Game.log reader
//! runs then too, because presence subscribes to keep [`GameInfo`] (channel,
//! universe/menu, shard, location) for the UI. Shard and location are not
//! sent: the contract has no field for them (a contract change on ASOP's side
//! comes first, per `docs/ARCHITECTURE.md`).

use crate::asop::ApiError;
use crate::game::{GameEvent, GameOs, GameRun, GameWatcher, Timing};
use crate::gamelog::{GameLog, LineEvent, Parsed, Subscription};
use crate::session::Session;
use serde::Serialize;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Timings.
#[derive(Debug, Clone, Copy)]
pub struct PresenceConfig {
    /// Wait after a change before sending (collapses quick toggles and a
    /// game that crashes at launch).
    pub debounce: Duration,
    /// Least time between two PUTs.
    pub min_gap: Duration,
    /// In-game heartbeat (ASOP's TTL is 180 s).
    pub heartbeat: Duration,
    /// Retry after a network or server error.
    pub retry: Duration,
    /// Wait after 429.
    pub rate_limited: Duration,
}

impl Default for PresenceConfig {
    fn default() -> Self {
        Self {
            debounce: Duration::from_secs(3),
            min_gap: Duration::from_secs(5),
            heartbeat: Duration::from_secs(60),
            retry: Duration::from_secs(15),
            rate_limited: Duration::from_secs(60),
        }
    }
}

/// What the app knows about the running game (for the UI). No RSI handle:
/// it stays in memory only.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GameInfo {
    /// The game runs.
    pub running: bool,
    /// `LIVE`, `PTU`, ...
    pub channel: Option<String>,
    /// Signed in to the game (login line seen).
    pub logged_in: bool,
    /// In the universe (not the menu).
    pub in_universe: bool,
    /// Game server id.
    pub shard: Option<String>,
    /// Last location token the game named.
    pub location: Option<String>,
    /// Last planet or moon the player came near (`Daymar`).
    pub near: Option<String>,
    /// Star system of that planet or moon (`Stanton`, `Pyro`, `Nyx`).
    pub system: Option<String>,
    #[serde(skip)]
    handle: Option<String>,
}

impl GameInfo {
    fn apply(&mut self, p: &Parsed) {
        match p {
            Parsed::Login { handle } => {
                self.logged_in = true;
                self.handle = Some(handle.clone());
            }
            Parsed::JoinPu { shard } => {
                self.in_universe = true;
                if shard.is_some() {
                    self.shard = shard.clone();
                }
            }
            Parsed::Shard { shard } => self.shard = Some(shard.clone()),
            Parsed::FrontEnd => self.in_universe = false,
            Parsed::Location { token } => self.location = Some(token.clone()),
            Parsed::Near { name, system, .. } => {
                self.near = Some(name.clone());
                self.system = Some(system.clone());
            }
        }
    }

    /// The RSI handle from the login line (in memory only; never logged or
    /// sent to the UI).
    pub fn handle(&self) -> Option<&str> {
        self.handle.as_deref()
    }

    /// Tests only: set the in-memory handle.
    #[cfg(test)]
    pub(crate) fn set_handle(&mut self, h: &str) {
        self.handle = Some(h.to_owned());
    }
}

/// For `get_presence_settings`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PresenceStatus {
    /// The setting.
    pub show_as_offline: bool,
    /// `gameClosed`, `signedOut`, `hidden`, `needsSignIn` (token lacks
    /// `presence:write`), `waiting` (about to send), `live` (last PUT said
    /// in game).
    pub sending: &'static str,
    /// The game, as far as the app knows.
    pub game: GameInfo,
}

#[derive(Default)]
struct PState {
    hidden: bool,
    game: Option<GameRun>,
    info: GameInfo,
    last_sent: Option<(bool, bool)>,
    last_at: Option<Instant>,
    changed_at: Option<Instant>,
    retry_at: Option<Instant>,
    blocked: bool,
    /// Between "sign-out started" and the session saying signed out.
    signing_out: bool,
    stopping: bool,
    worker: Option<JoinHandle<()>>,
    sub: Option<Subscription>,
}

struct PInner {
    session: Session,
    log: GameLog,
    cfg: PresenceConfig,
    state: Mutex<PState>,
    cv: Condvar,
    live: Arc<AtomicUsize>,
    puts: AtomicUsize,
    /// One PUT at a time, so an "in game" in flight can never land after
    /// the "offline" that follows it.
    send_lock: Mutex<()>,
}

impl PInner {
    fn lock(&self) -> MutexGuard<'_, PState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// The presence service. Cheap to clone (shared).
#[derive(Clone)]
pub struct Presence {
    inner: Arc<PInner>,
}

impl std::fmt::Debug for Presence {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Presence").field("live_threads", &self.live_threads()).finish_non_exhaustive()
    }
}

/// The body wanted now, if any.
fn desired(st: &PState, signed_in: bool) -> Option<(bool, bool)> {
    if !signed_in || st.blocked || st.signing_out || st.game.is_none() {
        return None;
    }
    if st.hidden {
        // Only to take back an "in game" we said; otherwise silence.
        return (st.last_sent.map(|b| b.0) == Some(true)).then_some((false, false));
    }
    Some((true, true))
}

impl Presence {
    /// A presence service; starts nothing.
    pub fn new(session: Session, log: GameLog, show_as_offline: bool, cfg: PresenceConfig) -> Self {
        let p = Self {
            inner: Arc::new(PInner {
                session: session.clone(),
                log,
                cfg,
                state: Mutex::new(PState { hidden: show_as_offline, ..PState::default() }),
                cv: Condvar::new(),
                live: Arc::new(AtomicUsize::new(0)),
                puts: AtomicUsize::new(0),
                send_lock: Mutex::new(()),
            }),
        };
        let weak = Arc::downgrade(&p.inner);
        session.add_status_listener(move |_| {
            if let Some(i) = weak.upgrade() {
                let signed_in = i.session.is_signed_in();
                let mut st = i.lock();
                st.signing_out = false;
                if signed_in {
                    st.blocked = false;
                }
                st.changed_at = Some(Instant::now());
                i.cv.notify_all();
            }
        });
        let weak = Arc::downgrade(&p.inner);
        session.add_before_sign_out(move |_| {
            if let Some(i) = weak.upgrade() {
                Presence { inner: i }.offline_before_sign_out();
            }
        });
        p
    }

    /// Presence threads alive (0 while the game is closed).
    pub fn live_threads(&self) -> usize {
        self.inner.live.load(SeqCst)
    }

    /// PUTs that ASOP accepted so far.
    pub fn puts(&self) -> usize {
        self.inner.puts.load(SeqCst)
    }

    /// Change "show as offline". Takes effect after the debounce.
    pub fn set_show_as_offline(&self, on: bool) {
        let mut st = self.inner.lock();
        if st.hidden != on {
            st.hidden = on;
            st.changed_at = Some(Instant::now());
            self.inner.cv.notify_all();
        }
    }

    /// For the UI.
    pub fn status(&self) -> PresenceStatus {
        let signed_in = self.inner.session.is_signed_in();
        let st = self.inner.lock();
        let sending = if st.game.is_none() {
            "gameClosed"
        } else if !signed_in {
            "signedOut"
        } else if st.blocked {
            "needsSignIn"
        } else if st.hidden {
            "hidden"
        } else if st.last_sent == Some((true, true)) {
            "live"
        } else {
            "waiting"
        };
        PresenceStatus { show_as_offline: st.hidden, sending, game: st.info.clone() }
    }

    /// The game started: begin reading its log (for [`GameInfo`]) and start
    /// the presence thread.
    pub fn game_started(&self, run: &GameRun) {
        // Subscribe outside our lock: the reader's callback takes it.
        let weak = Arc::downgrade(&self.inner);
        let sub = self.inner.log.subscribe(move |ev| {
            let Some(i) = weak.upgrade() else { return };
            let mut st = i.lock();
            match ev {
                LineEvent::Restarted => {
                    let channel = st.info.channel.clone();
                    st.info = GameInfo { running: true, channel, ..GameInfo::default() };
                }
                LineEvent::Line { parsed: Some(p), .. } => st.info.apply(p),
                LineEvent::Line { .. } => {}
            }
        });
        let old_sub;
        {
            let mut st = self.inner.lock();
            st.game = Some(run.clone());
            st.info = GameInfo { running: true, channel: run.channel.clone(), ..GameInfo::default() };
            st.changed_at = Some(Instant::now());
            st.stopping = false;
            old_sub = st.sub.replace(sub);
            if st.worker.is_none() {
                self.inner.live.fetch_add(1, SeqCst);
                let inner = self.inner.clone();
                match std::thread::Builder::new().name("asop-presence".into()).spawn(move || {
                    worker(&inner);
                    inner.live.fetch_sub(1, SeqCst);
                }) {
                    Ok(t) => st.worker = Some(t),
                    Err(_) => {
                        self.inner.live.fetch_sub(1, SeqCst);
                    }
                }
            }
            self.inner.cv.notify_all();
        }
        drop(old_sub);
    }

    /// The game exited: say so (if we had said "in game"), stop the thread
    /// and the log subscription. Blocks until done.
    pub fn game_stopped(&self) {
        let (worker, sub) = {
            let mut st = self.inner.lock();
            st.stopping = true;
            self.inner.cv.notify_all();
            (st.worker.take(), st.sub.take())
        };
        drop(sub);
        if let Some(w) = worker {
            if w.thread().id() != std::thread::current().id() {
                let _ = w.join();
            }
        }
        let mut st = self.inner.lock();
        st.game = None;
        st.info = GameInfo::default();
        st.stopping = false;
        st.retry_at = None;
    }

    /// Called by the session at the start of sign-out (token still valid).
    fn offline_before_sign_out(&self) {
        let send = {
            let mut st = self.inner.lock();
            st.signing_out = true; // the worker sends nothing more
            st.last_sent.map(|b| b.0) == Some(true) && !st.blocked
        };
        // Waits for a PUT in flight; then ours is the last word.
        let _one = self.inner.send_lock.lock().unwrap_or_else(|e| e.into_inner());
        let send = send || self.inner.lock().last_sent.map(|b| b.0) == Some(true);
        if send {
            put(&self.inner, (false, false));
        }
    }
}

/// The worker's PUT: one at a time, and only if `body` is still wanted.
fn send_put(inner: &PInner, body: (bool, bool), check: bool) {
    let _one = inner.send_lock.lock().unwrap_or_else(|e| e.into_inner());
    if check {
        let signed_in = inner.session.is_signed_in();
        let st = inner.lock();
        if desired(&st, signed_in) != Some(body) && !st.stopping {
            return;
        }
    }
    put(inner, body);
}

/// One PUT (caller holds `send_lock`); updates the state from the answer.
fn put(inner: &PInner, body: (bool, bool)) {
    let r = inner.session.call(|c, t| c.put_presence(t, body.0, body.1));
    let mut st = inner.lock();
    let now = Instant::now();
    match r {
        Ok(_) => {
            st.last_sent = Some(body);
            st.last_at = Some(now);
            st.retry_at = None;
            inner.puts.fetch_add(1, SeqCst);
        }
        Err(ApiError::MissingScope) => st.blocked = true,
        Err(ApiError::Unauthorized) => st.last_sent = None, // signed out by ASOP
        Err(ApiError::RateLimited) => st.retry_at = Some(now + inner.cfg.rate_limited),
        Err(_) => st.retry_at = Some(now + inner.cfg.retry),
    }
    // Any attempt counts against the gap.
    if st.last_at.is_none_or(|t| t < now) {
        st.last_at = Some(now);
    }
}

fn worker(inner: &PInner) {
    let cfg = inner.cfg;
    let mut st = inner.lock();
    loop {
        if st.stopping {
            break;
        }
        let signed_in = inner.session.is_signed_in();
        let now = Instant::now();
        let want = desired(&st, signed_in);
        let gap_ok = st.last_at.map_or(now, |t| t + cfg.min_gap);
        let retry_ok = st.retry_at.unwrap_or(now);
        let due = match want {
            None => None,
            Some(b) if Some(b) != st.last_sent => {
                let deb = st.changed_at.map_or(now, |t| t + cfg.debounce);
                Some(deb.max(gap_ok).max(retry_ok))
            }
            Some(b) if b.0 => Some(st.last_at.map_or(now, |t| t + cfg.heartbeat).max(retry_ok)),
            Some(_) => None,
        };
        match (want, due) {
            (Some(b), Some(d)) if d <= now => {
                drop(st);
                send_put(inner, b, true);
                st = inner.lock();
            }
            (_, Some(d)) => {
                st = inner.cv.wait_timeout(st, d - now).unwrap_or_else(|e| e.into_inner()).0;
            }
            (_, None) => {
                st = inner.cv.wait(st).unwrap_or_else(|e| e.into_inner());
            }
        }
    }
    // Game exit: take back an "in game".
    drop(st);
    let _one = inner.send_lock.lock().unwrap_or_else(|e| e.into_inner());
    let st = inner.lock();
    let fin = (st.last_sent.map(|b| b.0) == Some(true) && !st.blocked && !st.signing_out).then_some((false, !st.hidden));
    drop(st);
    if let Some(b) = fin {
        if inner.session.is_signed_in() {
            put(inner, b);
        }
    }
}

// ── The glue ─────────────────────────────────────────────────────────────────

/// Counts of everything game-related that is alive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceCounts {
    /// Game watcher threads (1 while a folder is watched).
    pub watcher_threads: usize,
    /// Directory watches (1 while a folder is watched).
    pub dir_watches: usize,
    /// Game process handles (1 while the game runs).
    pub process_handles: usize,
    /// Game.log reader threads.
    pub log_threads: usize,
    /// Presence threads.
    pub presence_threads: usize,
}

/// Told `true` when the game starts and `false` when it stops.
type GameListener = Arc<dyn Fn(bool) + Send + Sync>;

/// The ONE game watcher, ONE Game.log reader and presence, wired together.
pub struct GameServices {
    log: GameLog,
    presence: Presence,
    os: Arc<dyn GameOs>,
    timing: Timing,
    watcher: Mutex<Option<GameWatcher>>,
    listeners: Arc<Mutex<Vec<GameListener>>>,
}

impl std::fmt::Debug for GameServices {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GameServices").field("counts", &self.counts()).finish_non_exhaustive()
    }
}

impl GameServices {
    /// Build the services. Nothing runs until [`GameServices::watch`].
    pub fn new(session: Session, show_as_offline: bool, os: Arc<dyn GameOs>, timing: Timing, cfg: PresenceConfig) -> Self {
        let log = GameLog::new();
        let presence = Presence::new(session, log.clone(), show_as_offline, cfg);
        Self { log, presence, os, timing, watcher: Mutex::new(None), listeners: Arc::default() }
    }

    #[cfg(test)]
    fn with_log(session: Session, log: GameLog, os: Arc<dyn GameOs>, timing: Timing, cfg: PresenceConfig, hidden: bool) -> Self {
        let presence = Presence::new(session, log.clone(), hidden, cfg);
        Self { log, presence, os, timing, watcher: Mutex::new(None), listeners: Arc::default() }
    }

    /// Call `f(true)` when the game starts and `f(false)` when it stops, on
    /// the watcher's own events (after the Game.log reader and presence have
    /// heard them): no thread, no polling. `f` runs on the watcher thread and
    /// must return quickly (the overlay hands it to the main thread).
    pub fn add_game_listener(&self, f: impl Fn(bool) + Send + Sync + 'static) {
        self.listeners.lock().unwrap_or_else(|e| e.into_inner()).push(Arc::new(f));
    }

    /// Presence.
    pub fn presence(&self) -> &Presence {
        &self.presence
    }

    /// The Game.log reader (modules subscribe here).
    pub fn game_log(&self) -> &GameLog {
        &self.log
    }

    /// Watch `root` (replacing any earlier watch), or nothing with `None`.
    pub fn watch(&self, root: Option<PathBuf>) -> io::Result<()> {
        let old = self.watcher.lock().unwrap_or_else(|e| e.into_inner()).take();
        drop(old); // reports Stopped if a game was running
        let Some(root) = root else { return Ok(()) };
        let (log, presence, listeners) = (self.log.clone(), self.presence.clone(), self.listeners.clone());
        let tell = move |running: bool| {
            let all: Vec<GameListener> = listeners.lock().unwrap_or_else(|e| e.into_inner()).clone();
            for f in all {
                f(running);
            }
        };
        let w = GameWatcher::start(root, self.os.clone(), self.timing, move |ev| match ev {
            GameEvent::Started(run) => {
                if let Some(path) = run.log.clone() {
                    log.game_started(path, run.fresh);
                }
                presence.game_started(&run);
                tell(true);
            }
            GameEvent::Stopped => {
                presence.game_stopped();
                log.game_stopped();
                tell(false);
            }
            GameEvent::WatchLost => {}
        })?;
        *self.watcher.lock().unwrap_or_else(|e| e.into_inner()) = Some(w);
        Ok(())
    }

    /// The watched install root.
    pub fn root(&self) -> Option<PathBuf> {
        self.watcher.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|w| w.root().to_path_buf())
    }

    /// Stop everything (app exit): a running game is reported stopped, so
    /// presence takes back its "in game".
    pub fn shutdown(&self) {
        let _ = self.watch(None);
    }

    /// What is alive.
    pub fn counts(&self) -> ServiceCounts {
        let w = self.watcher.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|w| w.counts());
        ServiceCounts {
            watcher_threads: w.map_or(0, |c| c.threads),
            dir_watches: w.map_or(0, |c| c.dir_watches),
            process_handles: w.map_or(0, |c| c.process_handles),
            log_threads: self.log.live_threads(),
            presence_threads: self.presence.live_threads(),
        }
    }
}

impl Drop for GameServices {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asop::Client;
    use crate::auth::tests::FAKE;
    use crate::auth::{MemoryStore, StoreError, Token, TokenStore};
    use crate::game::tests::{fast, FakeOs, TempDir};
    use crate::testutil::{eventually, Feed, MockServer, Reply};

    const OK: &str = r#"{"success":true,"data":{"serverNow":"2026-12-15T20:00:00.000Z","me":{"sharing":true,"inGame":true},"written":true}}"#;

    #[derive(Clone, Default)]
    struct Shared(Arc<MemoryStore>);
    impl TokenStore for Shared {
        fn load(&self) -> Result<Option<Token>, StoreError> {
            self.0.load()
        }
        fn save(&self, t: &Token) -> Result<(), StoreError> {
            self.0.save(t)
        }
        fn delete(&self) -> Result<(), StoreError> {
            self.0.delete()
        }
    }

    fn cfg() -> PresenceConfig {
        PresenceConfig {
            debounce: Duration::from_millis(150),
            min_gap: Duration::from_millis(50),
            heartbeat: Duration::from_millis(500),
            retry: Duration::from_millis(300),
            rate_limited: Duration::from_millis(800),
        }
    }

    struct Rig {
        mock: MockServer,
        _feed: Arc<Feed>,
        session: Session,
        store: Shared,
        os: FakeOs,
        svc: GameServices,
        _dir: TempDir,
    }

    /// Signed in (stream on the mock), services watching a fake OS.
    fn rig(signed_in: bool, hidden: bool, fallback: Reply) -> Rig {
        let feed = Arc::new(Feed::default());
        let mock = MockServer::start(vec![Reply::sse(&feed)]);
        mock.set_fallback(fallback);
        let store = Shared::default();
        let session = Session::new(Client::for_loopback(mock.port()), Box::new(store.clone()), |_| {});
        if signed_in {
            store.save(&Token::parse(FAKE).unwrap()).unwrap();
            session.restore().unwrap();
            assert!(eventually(Duration::from_secs(5), || mock.connections() == 1));
        }
        let dir = TempDir::new("presence");
        let os = FakeOs::default();
        let log = GameLog::with_safety(Duration::from_millis(20));
        let svc = GameServices::with_log(session.clone(), log, Arc::new(os.clone()), fast(), cfg(), hidden);
        svc.watch(Some(dir.0.clone())).unwrap();
        Rig { mock, _feed: feed, session, store, os, svc, _dir: dir }
    }

    /// PUT bodies, in order.
    fn puts(mock: &MockServer) -> Vec<String> {
        mock.requests()
            .iter()
            .filter(|r| r.starts_with("PUT /api/desktop/presence "))
            .map(|r| r.split("\r\n\r\n").nth(1).unwrap_or("").to_owned())
            .collect()
    }

    const IN: &str = r#"{"inGame":true,"sharing":true}"#;
    const EXITED: &str = r#"{"inGame":false,"sharing":true}"#;
    const HIDDEN: &str = r#"{"inGame":false,"sharing":false}"#;
    const T: Duration = Duration::from_secs(5);

    #[test]
    fn game_closed_holds_only_the_watch() {
        let r = rig(true, false, Reply::json(200, OK));
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(
            r.svc.counts(),
            ServiceCounts { watcher_threads: 1, dir_watches: 1, process_handles: 0, log_threads: 0, presence_threads: 0 }
        );
        assert!(puts(&r.mock).is_empty());
        assert_eq!(r.svc.presence().status().sending, "gameClosed");
        // No folder to watch: nothing at all.
        r.svc.watch(None).unwrap();
        assert_eq!(r.svc.counts(), ServiceCounts { watcher_threads: 0, dir_watches: 0, process_handles: 0, log_threads: 0, presence_threads: 0 });
    }

    #[test]
    fn start_heartbeat_and_exit_with_debounce() {
        let r = rig(true, false, Reply::json(200, OK));
        // Write a Game.log the fake game "creates".
        let log = r._dir.0.join("LIVE").join("Game.log");
        std::fs::create_dir_all(log.parent().unwrap()).unwrap();
        std::fs::write(&log, "<t> <Legacy login response> [CIG-net] User Login Success - Handle[Test_Pilot] - Time[1]\n").unwrap();
        *r.os.0.exe.lock().unwrap() = Some(r._dir.0.join("LIVE").join("Bin64").join("StarCitizen.exe"));
        *r.os.0.game.lock().unwrap() = Some(77);
        r.os.0.changes.lock().unwrap().push_back(vec![(1, r"LIVE\Game.log".into())]);
        let t0 = Instant::now();
        assert!(eventually(T, || {
            let c = r.svc.counts();
            (c.process_handles, c.log_threads, c.presence_threads) == (1, 1, 1)
        }));
        // Debounced (150 ms): nothing in the first 100 ms.
        std::thread::sleep(Duration::from_millis(100).saturating_sub(t0.elapsed()));
        assert!(puts(&r.mock).is_empty(), "sent before the debounce");
        assert!(eventually(T, || puts(&r.mock).len() == 1));
        assert_eq!(puts(&r.mock)[0], IN);
        assert!(eventually(T, || r.svc.presence().status().sending == "live"));
        // Game.log facts reach GameInfo; the handle is not serialised.
        std::fs::OpenOptions::new().append(true).open(&log).and_then(|mut f| {
            use std::io::Write;
            f.write_all(b"<t> [Notice] <Join PU> address[x] port[y] shard[pub_euw1b_9] locationId[1]\n<t> <RequestLocationInventory> Player[x] requested Location[RR_HUR_LEO]\n")
        }).unwrap();
        assert!(eventually(T, || r.svc.presence().status().game.location.as_deref() == Some("RR_HUR_LEO")));
        let info = r.svc.presence().status().game;
        assert_eq!((info.logged_in, info.in_universe, info.shard.as_deref(), info.channel.as_deref()), (true, true, Some("pub_euw1b_9"), Some("LIVE")));
        let json = serde_json::to_string(&r.svc.presence().status()).unwrap();
        assert!(!json.contains("Test_Pilot"), "{json}");
        // Heartbeat every 500 ms.
        assert!(eventually(T, || puts(&r.mock).len() >= 3));
        // Exit: one "inGame false", then everything ends.
        r.os.exit();
        assert!(eventually(T, || r.svc.counts().presence_threads == 0));
        let p = puts(&r.mock);
        assert_eq!(p.last().map(String::as_str), Some(EXITED));
        assert!(p[..p.len() - 1].iter().all(|b| b == IN));
        assert_eq!(
            r.svc.counts(),
            ServiceCounts { watcher_threads: 1, dir_watches: 1, process_handles: 0, log_threads: 0, presence_threads: 0 }
        );
        let n = puts(&r.mock).len();
        std::thread::sleep(Duration::from_millis(800));
        assert_eq!(puts(&r.mock).len(), n, "sent after the game exited");
        assert_eq!(r.svc.presence().status().game, GameInfo::default());
    }

    #[test]
    fn game_listeners_hear_start_and_stop_once_each() {
        let r = rig(false, false, Reply::json(200, OK));
        let heard = Arc::new(Mutex::new(Vec::new()));
        let h = heard.clone();
        r.svc.add_game_listener(move |running| h.lock().unwrap().push(running));
        std::thread::sleep(Duration::from_millis(200));
        assert!(heard.lock().unwrap().is_empty(), "nothing while the game is closed");
        r.os.launch(5, "LIVE");
        assert!(eventually(T, || *heard.lock().unwrap() == [true]));
        assert!(r.svc.presence().status().game.running, "presence heard it first");
        r.os.exit();
        assert!(eventually(T, || *heard.lock().unwrap() == [true, false]));
        // Stopping the watch while the game runs reports the stop too.
        r.os.launch(6, "LIVE");
        assert!(eventually(T, || heard.lock().unwrap().len() == 3));
        r.svc.shutdown();
        assert_eq!(*heard.lock().unwrap(), [true, false, true, false]);
    }

    #[test]
    fn crash_at_launch_inside_the_debounce_sends_nothing() {
        let r = rig(true, false, Reply::json(200, OK));
        r.os.launch(5, "LIVE");
        assert!(eventually(T, || r.svc.counts().presence_threads == 1));
        r.os.exit();
        assert!(eventually(T, || r.svc.counts().presence_threads == 0));
        std::thread::sleep(Duration::from_millis(300));
        assert!(puts(&r.mock).is_empty());
    }

    #[test]
    fn show_as_offline_sends_nothing() {
        let r = rig(true, true, Reply::json(200, OK));
        r.os.launch(5, "LIVE");
        assert!(eventually(T, || r.svc.counts().presence_threads == 1));
        std::thread::sleep(Duration::from_millis(1200)); // > 2 heartbeats
        assert!(puts(&r.mock).is_empty(), "hidden, yet sent {:?}", puts(&r.mock));
        assert_eq!(r.svc.presence().status().sending, "hidden");
        r.os.exit();
        assert!(eventually(T, || r.svc.counts().presence_threads == 0));
        std::thread::sleep(Duration::from_millis(300));
        assert!(puts(&r.mock).is_empty());
        assert_eq!(r.mock.connections(), 1, "only the alert stream");
    }

    #[test]
    fn hiding_mid_game_sends_the_hidden_form_once_and_toggles_are_debounced() {
        let r = rig(true, false, Reply::json(200, OK));
        r.os.launch(5, "LIVE");
        assert!(eventually(T, || puts(&r.mock).len() == 1));
        // Quick toggles inside the debounce: one change, sent once.
        let p = r.svc.presence();
        p.set_show_as_offline(true);
        p.set_show_as_offline(false);
        p.set_show_as_offline(true);
        assert!(eventually(T, || puts(&r.mock).len() == 2));
        assert_eq!(puts(&r.mock)[1], HIDDEN);
        std::thread::sleep(Duration::from_millis(1200));
        assert_eq!(puts(&r.mock).len(), 2, "kept sending while hidden");
        // Exit while hidden: nothing more.
        r.os.exit();
        assert!(eventually(T, || r.svc.counts().presence_threads == 0));
        assert_eq!(puts(&r.mock).len(), 2);
        // Visible again next game.
        p.set_show_as_offline(false);
        r.os.launch(6, "LIVE");
        assert!(eventually(T, || puts(&r.mock).len() == 3));
        assert_eq!(puts(&r.mock)[2], IN);
    }

    #[test]
    fn sign_out_takes_back_in_game_before_revoking() {
        let r = rig(true, false, Reply::json(200, OK));
        r.os.launch(5, "LIVE");
        assert!(eventually(T, || puts(&r.mock).len() == 1));
        r.session.sign_out().unwrap();
        let reqs: Vec<String> = r.mock.requests().iter().map(|q| q.lines().next().unwrap_or("").to_owned()).collect();
        let n = reqs.len();
        assert!(reqs[n - 2].starts_with("PUT /api/desktop/presence "), "{reqs:?}");
        assert!(reqs[n - 1].starts_with("POST /api/desktop/sign-out "), "{reqs:?}");
        assert_eq!(puts(&r.mock).last().map(String::as_str), Some(HIDDEN));
        std::thread::sleep(Duration::from_millis(1000));
        assert_eq!(puts(&r.mock).len(), 2, "sent while signed out");
        assert_eq!(r.svc.presence().status().sending, "signedOut");
        // Signing in again while the game runs: in game again.
        r.store.save(&Token::parse(FAKE).unwrap()).unwrap();
        r.session.restore().unwrap();
        assert!(eventually(T, || puts(&r.mock).len() == 3));
        assert_eq!(puts(&r.mock)[2], IN);
    }

    #[test]
    fn signed_out_sends_nothing() {
        let r = rig(false, false, Reply::json(200, OK));
        r.os.launch(5, "LIVE");
        assert!(eventually(T, || r.svc.counts().presence_threads == 1));
        std::thread::sleep(Duration::from_millis(800));
        assert_eq!(r.mock.connections(), 0);
        r.os.exit();
        assert!(eventually(T, || r.svc.counts().presence_threads == 0));
        assert_eq!(r.mock.connections(), 0);
    }

    #[test]
    fn missing_scope_stops_and_rate_limit_backs_off() {
        let r = rig(true, false, Reply::json(403, r#"{"success":false,"error":"x","code":"missing_scope"}"#));
        r.os.launch(5, "LIVE");
        assert!(eventually(T, || puts(&r.mock).len() == 1));
        assert!(eventually(T, || r.svc.presence().status().sending == "needsSignIn"));
        std::thread::sleep(Duration::from_millis(1200));
        assert_eq!(puts(&r.mock).len(), 1, "kept trying without the scope");
        r.os.exit();
        assert!(eventually(T, || r.svc.counts().presence_threads == 0));

        let r = rig(true, false, Reply::json(429, "{}"));
        r.os.launch(5, "LIVE");
        assert!(eventually(T, || puts(&r.mock).len() == 1));
        let t0 = Instant::now();
        assert!(eventually(T, || puts(&r.mock).len() == 2));
        assert!(t0.elapsed() >= Duration::from_millis(600), "429 retried after {:?}", t0.elapsed());
        r.os.exit();
        assert!(eventually(T, || r.svc.counts().presence_threads == 0));
    }

    #[test]
    fn status_json_shape() {
        let s = PresenceStatus { show_as_offline: true, sending: "hidden", game: GameInfo { running: true, channel: Some("PTU".into()), handle: Some("x".into()), ..GameInfo::default() } };
        assert_eq!(
            serde_json::to_string(&s).unwrap(),
            r#"{"showAsOffline":true,"sending":"hidden","game":{"running":true,"channel":"PTU","loggedIn":false,"inUniverse":false,"shard":null,"location":null,"near":null,"system":null}}"#
        );
    }
}
