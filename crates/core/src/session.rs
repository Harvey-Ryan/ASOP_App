//! The signed-in session: ties [`crate::auth`], [`crate::asop`] and
//! [`crate::stream`] together.
//!
//! Signed out, a session holds nothing: no thread, no socket, no token in
//! memory. Signing in runs ONE poll thread (only until the sign-in ends);
//! signed in runs ONE alert-stream thread. [`Session::live_threads`] counts
//! them for tests. Every call that gets 401 signs the session out: the
//! credential is deleted and the stream stopped.

use crate::asop::{ApiError, Client};
use crate::auth::{DeviceFlow, Outcome, SignInPrompt, Step, StoreError, Token, TokenStore};
use crate::stream::{start_alert_stream, Notice, StreamEvent, Worker};
use serde::Serialize;
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Instant;

/// What the UI may know about sign-in. Never holds a secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum AuthStatus {
    /// Not signed in. `reason` says why the last sign-in or session ended.
    #[serde(rename_all = "camelCase")]
    SignedOut {
        /// `denied`, `expired`, `failed`, `signedOutByServer`, `storeFailed`.
        reason: Option<&'static str>,
    },
    /// Waiting for the person to approve the code on the website.
    #[serde(rename_all = "camelCase")]
    SigningIn {
        /// Code and page.
        #[serde(flatten)]
        prompt: SignInPrompt,
    },
    /// Signed in.
    #[serde(rename_all = "camelCase")]
    SignedIn {
        /// Display name (known after a sign-in in this run).
        username: Option<String>,
    },
}

type NoticeFn = Arc<dyn Fn(&Notice) + Send + Sync>;
type StatusFn = Arc<dyn Fn(&AuthStatus) + Send + Sync>;
type BeforeSignOutFn = Arc<dyn Fn(&Session) + Send + Sync>;

struct State {
    /// Bumped by every sign-in start and sign-out, so a late worker result
    /// for an abandoned attempt is thrown away.
    gen: u64,
    status: AuthStatus,
    token: Option<Arc<Token>>,
    signin: Option<Worker>,
    stream: Option<Worker>,
}

struct Inner {
    client: Client,
    store: Box<dyn TokenStore>,
    on_notice: NoticeFn,
    live: Arc<AtomicUsize>,
    state: Mutex<State>,
    /// Told of every status change (never with the state lock held).
    on_status: Mutex<Vec<StatusFn>>,
    /// Runs at the start of [`Session::sign_out`], while the token still works
    /// (presence uses it to say "offline").
    before_sign_out: Mutex<Option<BeforeSignOutFn>>,
}

/// The app's ASOP session. Cheap to clone (shared).
#[derive(Clone)]
pub struct Session {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session").field("status", &self.status()).finish_non_exhaustive()
    }
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Tell the status listener (call without the state lock).
    fn notify(&self) {
        let fs = self.on_status.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if !fs.is_empty() {
            let st = self.lock().status.clone();
            for f in fs {
                f(&st);
            }
        }
    }

    /// Start the stream for the current token (state lock held by caller).
    fn start_stream(self: &Arc<Self>, st: &mut State) {
        let Some(token) = st.token.clone() else { return };
        let weak: Weak<Inner> = Arc::downgrade(self);
        let gen = st.gen;
        let on_event = Arc::new(move |ev: StreamEvent| {
            let Some(inner) = weak.upgrade() else { return };
            match ev {
                StreamEvent::Notice(n) => (inner.on_notice)(&n),
                StreamEvent::Connected => {}
                StreamEvent::Unauthorized => inner.server_signed_out(gen),
                // The token cannot read alerts: keep the session, no stream.
                StreamEvent::Refused => {}
            }
        });
        st.stream = start_alert_stream(&self.client, token, &self.live, on_event).ok();
    }

    /// ASOP said 401: forget the token everywhere.
    fn server_signed_out(&self, gen: u64) {
        let (stream, signin) = {
            let mut st = self.lock();
            if st.gen != gen || !matches!(st.status, AuthStatus::SignedIn { .. }) {
                return;
            }
            st.gen += 1;
            st.token = None;
            st.status = AuthStatus::SignedOut { reason: Some("signedOutByServer") };
            (st.stream.take(), st.signin.take())
        };
        let _ = self.store.delete();
        drop(stream); // halts; detaches instead if this IS the stream thread
        drop(signin);
        self.notify();
    }

    fn finish_sign_in(self: &Arc<Self>, gen: u64, outcome: Outcome) {
        let mut st = self.lock();
        if st.gen != gen {
            drop(st);
            // Abandoned attempt that still got a token: revoke it.
            if let Outcome::SignedIn(g) = outcome {
                let _ = self.client.fork().sign_out(&g.token);
            }
            return;
        }
        let me = st.signin.take(); // this thread's own worker: dropping detaches
        match outcome {
            Outcome::SignedIn(g) => {
                if self.store.save(&g.token).is_err() {
                    st.status = AuthStatus::SignedOut { reason: Some("storeFailed") };
                    drop(st);
                    let _ = self.client.fork().sign_out(&g.token);
                    drop(me);
                    self.notify();
                    return;
                } else {
                    st.token = Some(Arc::new(g.token));
                    st.status = AuthStatus::SignedIn { username: Some(g.username) };
                    self.start_stream(&mut st);
                }
            }
            Outcome::Denied => st.status = AuthStatus::SignedOut { reason: Some("denied") },
            Outcome::Expired => st.status = AuthStatus::SignedOut { reason: Some("expired") },
            Outcome::Failed => st.status = AuthStatus::SignedOut { reason: Some("failed") },
        }
        drop(st);
        drop(me);
        self.notify();
    }
}

impl Session {
    /// A signed-out session. Starts nothing and reads nothing.
    pub fn new(client: Client, store: Box<dyn TokenStore>, on_notice: impl Fn(&Notice) + Send + Sync + 'static) -> Self {
        Self {
            inner: Arc::new(Inner {
                client,
                store,
                on_notice: Arc::new(on_notice),
                live: Arc::new(AtomicUsize::new(0)),
                state: Mutex::new(State {
                    gen: 0,
                    status: AuthStatus::SignedOut { reason: None },
                    token: None,
                    signin: None,
                    stream: None,
                }),
                on_status: Mutex::new(Vec::new()),
                before_sign_out: Mutex::new(None),
            }),
        }
    }

    /// At app start: pick up a stored token (no network until the stream
    /// opens). A stored value that is not a token is deleted.
    pub fn restore(&self) -> Result<(), StoreError> {
        let loaded = self.inner.store.load();
        let mut st = self.inner.lock();
        if !matches!(st.status, AuthStatus::SignedOut { .. }) {
            return Ok(());
        }
        match loaded {
            Ok(Some(t)) => {
                st.token = Some(Arc::new(t));
                st.status = AuthStatus::SignedIn { username: None };
                self.inner.start_stream(&mut st);
                drop(st);
                self.inner.notify();
                Ok(())
            }
            Ok(None) => Ok(()),
            Err(StoreError::Corrupt) => {
                drop(st);
                self.inner.store.delete()
            }
            Err(e) => Err(e),
        }
    }

    /// Be told of every status change (sign-in done, sign-out, signed out by
    /// ASOP). Called on whichever thread made the change, never with the
    /// session's lock held. Listeners add up (presence, the main window's
    /// push); each is told in the order it was added. Listeners must not
    /// hold the session itself strongly (use a weak reference), or the
    /// session is never freed.
    pub fn add_status_listener(&self, f: impl Fn(&AuthStatus) + Send + Sync + 'static) {
        self.inner.on_status.lock().unwrap_or_else(|e| e.into_inner()).push(Arc::new(f));
    }

    /// Run `f` at the start of every [`Session::sign_out`], while the token
    /// still works. One hook; a second call replaces the first.
    pub fn set_before_sign_out(&self, f: impl Fn(&Session) + Send + Sync + 'static) {
        *self.inner.before_sign_out.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(f));
    }

    /// Whether signed in.
    pub fn is_signed_in(&self) -> bool {
        matches!(self.status(), AuthStatus::SignedIn { .. })
    }

    /// Current status (for the UI).
    pub fn status(&self) -> AuthStatus {
        self.inner.lock().status.clone()
    }

    /// Background threads this session is running (0 when signed out).
    pub fn live_threads(&self) -> usize {
        self.inner.live.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Begin a sign-in: asks ASOP for a code (blocking network call) and
    /// starts polling in the background. Returns what to show the person.
    /// While a sign-in is already running, returns its prompt.
    pub fn sign_in_start(&self) -> Result<SignInPrompt, ApiError> {
        match self.status() {
            AuthStatus::SigningIn { prompt } => return Ok(prompt),
            AuthStatus::SignedIn { .. } => return Err(ApiError::WrongState),
            AuthStatus::SignedOut { .. } => {}
        }
        let pending = self.inner.client.device_start()?;
        let prompt = pending.prompt.clone();
        let mut st = self.inner.lock();
        if !matches!(st.status, AuthStatus::SignedOut { .. }) {
            return Err(ApiError::WrongState); // another start won the race
        }
        st.gen += 1;
        let gen = st.gen;
        let weak = Arc::downgrade(&self.inner);
        let worker = Worker::spawn("asop-signin", &self.inner.client.fork(), &self.inner.live, move |client, stop| {
            let mut flow = DeviceFlow::new(&pending, Instant::now());
            let mut step = flow.first(Instant::now());
            let outcome = loop {
                match step {
                    Step::Done(o) => break o,
                    Step::PollAfter(wait) => {
                        if stop.wait(wait) {
                            return;
                        }
                        let answer = client.device_token(&pending.device_code);
                        if stop.is_set() {
                            return;
                        }
                        step = flow.on_response(answer, Instant::now());
                    }
                }
            };
            if let Some(inner) = weak.upgrade() {
                inner.finish_sign_in(gen, outcome);
            }
        })
        .map_err(|_| ApiError::WrongState)?;
        st.signin = Some(worker);
        st.status = AuthStatus::SigningIn { prompt: prompt.clone() };
        Ok(prompt)
    }

    /// Sign out: stop the sign-in or stream, tell ASOP (best effort), delete
    /// the credential. Afterwards the session holds nothing.
    pub fn sign_out(&self) -> Result<(), StoreError> {
        let hook = self.inner.before_sign_out.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(h) = hook {
            if self.is_signed_in() {
                h(self);
            }
        }
        let (token, signin, stream) = {
            let mut st = self.inner.lock();
            st.gen += 1;
            st.status = AuthStatus::SignedOut { reason: None };
            (st.token.take(), st.signin.take(), st.stream.take())
        };
        if let Some(w) = signin {
            w.halt();
        }
        if let Some(w) = stream {
            w.halt();
        }
        if let Some(t) = token {
            let _ = self.inner.client.sign_out(&t);
        }
        self.inner.notify();
        self.inner.store.delete()
    }

    /// Forget the sign-in completely (Settings -> Remove from this PC, and
    /// `--remove-data`). Signed in or signing in: the same as [`Self::sign_out`].
    /// Signed out: a token still stored is revoked on ASOP WITHOUT opening the
    /// alert stream, then the stored credential is deleted. If ASOP cannot be
    /// reached the credential is deleted all the same; an unreadable stored
    /// value is deleted without asking ASOP.
    pub fn forget_sign_in(&self) -> Result<(), StoreError> {
        let idle = matches!(self.inner.lock().status, AuthStatus::SignedOut { .. });
        if !idle {
            return self.sign_out();
        }
        if let Ok(Some(t)) = self.inner.store.load() {
            let _ = self.inner.client.sign_out(&t);
        }
        self.inner.store.delete()
    }

    /// Run an API call with the session's token. 401 signs the session out.
    pub fn call<T>(&self, f: impl FnOnce(&Client, &Token) -> Result<T, ApiError>) -> Result<T, ApiError> {
        let (token, gen) = {
            let st = self.inner.lock();
            (st.token.clone().ok_or(ApiError::Unauthorized)?, st.gen)
        };
        let r = f(&self.inner.client, &token);
        if matches!(r, Err(ApiError::Unauthorized)) {
            self.inner.server_signed_out(gen);
        }
        r
    }
}

/// Makes calls with the session's token on its OWN HTTP agent, for a
/// background worker that must stop at once: shutting that agent (as
/// [`crate::stream::Worker`] does when halted) cuts a call in flight. The
/// token stays inside the session; a call after sign-out answers
/// [`ApiError::Unauthorized`] without touching the network, and a 401 signs
/// the session out like [`Session::call`].
pub(crate) struct Caller {
    inner: Weak<Inner>,
    client: Client,
}

impl Caller {
    /// The agent's client (hand it to [`crate::stream::Worker::spawn`]).
    pub(crate) fn client(&self) -> &Client {
        &self.client
    }

    /// Run one call with the current token.
    pub(crate) fn call<T>(&self, f: impl FnOnce(&Client, &Token) -> Result<T, ApiError>) -> Result<T, ApiError> {
        let inner = self.inner.upgrade().ok_or(ApiError::Unauthorized)?;
        let (token, gen) = {
            let st = inner.lock();
            (st.token.clone().ok_or(ApiError::Unauthorized)?, st.gen)
        };
        let r = f(&self.client, &token);
        if matches!(r, Err(ApiError::Unauthorized)) {
            inner.server_signed_out(gen);
        }
        r
    }
}

impl Session {
    /// A [`Caller`] with its own agent (nothing opens until a call is made).
    pub(crate) fn caller(&self) -> Caller {
        Caller { inner: Arc::downgrade(&self.inner), client: self.inner.client.fork() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::tests::FAKE;
    use crate::auth::MemoryStore;
    use crate::testutil::{eventually, Feed, MockServer, Reply};
    use std::time::Duration;

    const START: &str = r#"{"success":true,"data":{"deviceCode":"asopdc_FAKE-dc","userCode":"WXYZ-2345","verifyUrl":"https://x.example/","expiresIn":600,"interval":1}}"#;
    const PENDING: &str = r#"{"success":false,"error":"authorization_pending"}"#;
    const OK: &str = r#"{"success":true}"#;

    fn granted() -> String {
        format!(r#"{{"success":true,"data":{{"token":"{FAKE}","deviceId":"d1","scopes":["alerts:read"],"discordId":"1","username":"Tester"}}}}"#)
    }

    /// A store shared between the session and the test.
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

    fn session(mock: &MockServer, store: &Shared) -> (Session, Arc<Mutex<Vec<Notice>>>) {
        let notices: Arc<Mutex<Vec<Notice>>> = Arc::default();
        let n = notices.clone();
        let s = Session::new(Client::for_loopback(mock.port()), Box::new(store.clone()), move |x| n.lock().unwrap().push(x.clone()));
        (s, notices)
    }

    fn paths(mock: &MockServer) -> Vec<String> {
        mock.requests().iter().map(|r| r.split(' ').take(2).collect::<Vec<_>>().join(" ")).collect()
    }

    #[test]
    fn signed_out_session_holds_nothing() {
        let mock = MockServer::start(vec![]);
        let store = Shared::default();
        let (s, _) = session(&mock, &store);
        s.restore().unwrap();
        assert_eq!(s.status(), AuthStatus::SignedOut { reason: None });
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(s.live_threads(), 0);
        assert_eq!(mock.connections(), 0, "signed out, yet a socket was opened");
        assert!(matches!(s.call(|c, t| c.me(t)), Err(ApiError::Unauthorized)));
        assert_eq!(mock.connections(), 0);
    }

    #[test]
    fn full_sign_in_stream_and_sign_out() {
        let feed = Arc::new(Feed::default());
        let mock = MockServer::start(vec![
            Reply::json(200, START),
            Reply::json(428, PENDING),
            Reply::json(200, &granted()),
            Reply::sse(&feed),
            Reply::json(200, OK),
        ]);
        let store = Shared::default();
        let (s, notices) = session(&mock, &store);
        let prompt = s.sign_in_start().unwrap();
        assert_eq!(prompt.user_code, "WXYZ-2345");
        assert_eq!(prompt.verify_url, format!("http://127.0.0.1:{}/dashboard/link?code=WXYZ-2345", mock.port()));
        assert!(matches!(s.status(), AuthStatus::SigningIn { .. }));
        assert_eq!(s.sign_in_start().unwrap(), prompt, "second start returns the same prompt");
        assert_eq!(s.live_threads(), 1, "one poll thread");
        assert!(eventually(Duration::from_secs(10), || matches!(s.status(), AuthStatus::SignedIn { .. })));
        assert_eq!(s.status(), AuthStatus::SignedIn { username: Some("Tester".into()) });
        assert_eq!(store.load().unwrap().unwrap().expose(), FAKE, "token not stored");
        feed.push("event: ready\ndata: {}\n\ndata: {\"refetch\":true,\"kinds\":[\"events\"]}\n\n");
        assert!(eventually(Duration::from_secs(5), || notices.lock().unwrap().len() == 1));
        assert!(eventually(Duration::from_secs(2), || s.live_threads() == 1), "poll thread did not end");
        assert_eq!(mock.open(), 1, "exactly the stream socket");
        // IPC-facing status never carries the token.
        let json = serde_json::to_string(&s.status()).unwrap();
        assert_eq!(json, r#"{"state":"signedIn","username":"Tester"}"#);

        s.sign_out().unwrap();
        assert_eq!(s.status(), AuthStatus::SignedOut { reason: None });
        assert_eq!(s.live_threads(), 0, "threads left after sign-out");
        assert!(eventually(Duration::from_secs(2), || mock.open() == 0), "sockets left after sign-out");
        assert!(store.load().unwrap().is_none(), "credential not deleted");
        assert_eq!(
            paths(&mock),
            [
                "POST /api/desktop/device/start",
                "POST /api/desktop/device/token",
                "POST /api/desktop/device/token",
                "GET /api/desktop/alerts/stream",
                "POST /api/desktop/sign-out"
            ]
        );
        assert!(mock.request(4).contains(&format!("Bearer {FAKE}")));
        // And it stays quiet.
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(mock.connections(), 5);
    }

    #[test]
    fn restore_starts_stream_and_401_signs_out() {
        let mock = MockServer::start(vec![Reply::json(401, r#"{"success":false,"error":"revoked"}"#)]);
        let store = Shared::default();
        store.save(&Token::parse(FAKE).unwrap()).unwrap();
        let (s, _) = session(&mock, &store);
        s.restore().unwrap();
        assert!(eventually(Duration::from_secs(5), || s.status() == AuthStatus::SignedOut { reason: Some("signedOutByServer") }));
        assert!(eventually(Duration::from_secs(2), || s.live_threads() == 0));
        assert!(store.load().unwrap().is_none(), "credential kept after 401");
        assert_eq!(mock.connections(), 1);
    }

    #[test]
    fn api_401_signs_out() {
        let feed = Arc::new(Feed::default());
        let mock = MockServer::start(vec![Reply::sse(&feed), Reply::json(401, "{}")]);
        let store = Shared::default();
        store.save(&Token::parse(FAKE).unwrap()).unwrap();
        let (s, _) = session(&mock, &store);
        s.restore().unwrap();
        assert!(eventually(Duration::from_secs(2), || mock.open() == 1));
        assert_eq!(s.call(|c, t| c.me(t)).unwrap_err(), ApiError::Unauthorized);
        assert_eq!(s.status(), AuthStatus::SignedOut { reason: Some("signedOutByServer") });
        assert_eq!(s.live_threads(), 0);
        assert!(eventually(Duration::from_secs(2), || mock.open() == 0));
        assert!(store.load().unwrap().is_none());
    }

    #[test]
    fn denied_and_expired_end_cleanly() {
        for (status, reason) in [(403, "denied"), (410, "expired")] {
            let mock = MockServer::start(vec![Reply::json(200, START), Reply::json(status, r#"{"success":false,"error":"x"}"#)]);
            let store = Shared::default();
            let (s, _) = session(&mock, &store);
            s.sign_in_start().unwrap();
            assert!(eventually(Duration::from_secs(5), || s.status() == AuthStatus::SignedOut { reason: Some(reason) }));
            assert!(eventually(Duration::from_secs(2), || s.live_threads() == 0));
            assert!(store.load().unwrap().is_none());
            assert_eq!(mock.connections(), 2);
        }
    }

    #[test]
    fn sign_out_during_sign_in_stops_polling() {
        let mock = MockServer::start(vec![Reply::json(200, START)]);
        mock.set_fallback(Reply::json(428, PENDING));
        let store = Shared::default();
        let (s, _) = session(&mock, &store);
        s.sign_in_start().unwrap();
        assert_eq!(s.live_threads(), 1);
        let t0 = Instant::now();
        s.sign_out().unwrap();
        assert!(t0.elapsed() < Duration::from_secs(2));
        assert_eq!(s.live_threads(), 0);
        let n = mock.connections();
        std::thread::sleep(Duration::from_millis(1500));
        assert_eq!(mock.connections(), n, "still polling after sign-out");
        assert_eq!(s.status(), AuthStatus::SignedOut { reason: None });
    }

    #[test]
    fn corrupt_stored_value_is_dropped() {
        struct Bad(Mutex<bool>);
        impl TokenStore for Bad {
            fn load(&self) -> Result<Option<Token>, StoreError> {
                Err(StoreError::Corrupt)
            }
            fn save(&self, _: &Token) -> Result<(), StoreError> {
                Ok(())
            }
            fn delete(&self) -> Result<(), StoreError> {
                *self.0.lock().unwrap() = true;
                Ok(())
            }
        }
        let mock = MockServer::start(vec![]);
        let s = Session::new(Client::for_loopback(mock.port()), Box::new(Bad(Mutex::new(false))), |_| {});
        s.restore().unwrap();
        assert_eq!(s.status(), AuthStatus::SignedOut { reason: None });
        assert_eq!(s.live_threads(), 0);
    }

    #[test]
    fn forget_sign_in_revokes_a_stored_token_without_opening_the_stream() {
        let mock = MockServer::start(vec![Reply::json(200, OK)]);
        let store = Shared::default();
        store.save(&Token::parse(FAKE).unwrap()).unwrap();
        let (s, _) = session(&mock, &store);
        s.forget_sign_in().unwrap();
        assert!(store.load().unwrap().is_none(), "credential not deleted");
        assert_eq!(s.live_threads(), 0);
        assert_eq!(paths(&mock), ["POST /api/desktop/sign-out"], "only the revoke, no stream");
        assert!(mock.request(0).contains(&format!("Bearer {FAKE}")));
        // Nothing stored: nothing sent, nothing fails.
        s.forget_sign_in().unwrap();
        assert_eq!(mock.connections(), 1);
    }

    #[test]
    fn forget_sign_in_deletes_the_credential_when_asop_is_unreachable() {
        let mock = MockServer::start(vec![Reply::json(503, "{}")]);
        let store = Shared::default();
        store.save(&Token::parse(FAKE).unwrap()).unwrap();
        let (s, _) = session(&mock, &store);
        s.forget_sign_in().unwrap();
        assert!(store.load().unwrap().is_none(), "credential kept when ASOP failed");
    }

    #[test]
    fn forget_sign_in_while_signed_in_is_a_full_sign_out() {
        let feed = Arc::new(Feed::default());
        let mock = MockServer::start(vec![Reply::sse(&feed), Reply::json(200, OK)]);
        let store = Shared::default();
        store.save(&Token::parse(FAKE).unwrap()).unwrap();
        let (s, _) = session(&mock, &store);
        s.restore().unwrap();
        assert!(eventually(Duration::from_secs(5), || mock.open() == 1), "stream not opened");
        s.forget_sign_in().unwrap();
        assert_eq!(s.status(), AuthStatus::SignedOut { reason: None });
        assert_eq!(s.live_threads(), 0);
        assert!(eventually(Duration::from_secs(2), || mock.open() == 0), "stream left open");
        assert!(store.load().unwrap().is_none());
        assert_eq!(paths(&mock), ["GET /api/desktop/alerts/stream", "POST /api/desktop/sign-out"]);
    }

    #[test]
    fn every_status_listener_is_told() {
        let mock = MockServer::start(vec![Reply::json(200, START)]);
        mock.set_fallback(Reply::json(428, PENDING));
        let store = Shared::default();
        let (s, _) = session(&mock, &store);
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        for who in ["a", "b"] {
            let seen = seen.clone();
            s.add_status_listener(move |st| seen.lock().unwrap().push(format!("{who}:{}", serde_json::to_value(st).unwrap()["state"])));
        }
        s.sign_in_start().unwrap();
        s.sign_out().unwrap();
        assert_eq!(*seen.lock().unwrap(), [r#"a:"signedOut""#, r#"b:"signedOut""#]);
    }

    #[test]
    fn status_json_shapes() {
        let p = SignInPrompt { user_code: "ABCD-EFGH".into(), verify_url: "https://a.example/x".into(), expires_in: 600 };
        assert_eq!(
            serde_json::to_string(&AuthStatus::SigningIn { prompt: p }).unwrap(),
            r#"{"state":"signingIn","userCode":"ABCD-EFGH","verifyUrl":"https://a.example/x","expiresIn":600}"#
        );
        assert_eq!(serde_json::to_string(&AuthStatus::SignedOut { reason: Some("denied") }).unwrap(), r#"{"state":"signedOut","reason":"denied"}"#);
    }
}
