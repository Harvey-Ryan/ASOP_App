//! The ONE HTTPS client for the ASOP desktop API (`/api/desktop`).
//!
//! - Every request URL passes [`crate::net::Allowlist::check`] before ureq
//!   sees it, so a non-allowlisted host fails before any DNS lookup or socket.
//! - TLS: rustls with the ring provider and the Windows certificate verifier
//!   (`rustls-platform-verifier`). No native-tls, no verification overrides.
//! - `https` only, no redirects followed (a 3xx is an error, so a redirect
//!   can never lead off the allowlist), no proxy from the environment, no
//!   pooled idle connections (a socket lives only while a call or the alert
//!   stream needs it).
//! - Errors ([`ApiError`]) carry a status and ASOP's machine code at most:
//!   never the token, a URL or a response body.
//!
//! Calls block; callers run them off the UI thread. Each needs the
//! [`Token`] except the two sign-in routes.

use crate::auth::{classify_token_answer, DeviceCode, Pending, PollResponse, Token};
use crate::contract::*;
use crate::net::{self, Allowlist, NetError};
use serde::de::DeserializeOwned;
use serde::Serialize;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;
use ureq::http;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
use ureq::Agent;

/// Largest JSON answer read (tab answers are a few kB).
const MAX_BODY: u64 = 4 * 1024 * 1024;
/// ASOP's public mining data (`/api/game-tools/mining`, outside the
/// desktop contract): rocks, places, lasers and modules, sent uncompressed.
pub const MINING_PATH: &str = "/api/game-tools/mining";
/// Largest mining answer read.
const MAX_MINING_BODY: u64 = 12 * 1024 * 1024;
/// Whole-call limit for ordinary calls.
const CALL_TIMEOUT: Duration = Duration::from_secs(30);
/// Connect limit.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// How far ahead the Events tab looks, in days: ASOP's most (`DESKTOP_EVENTS_MAX_DAYS`);
/// without it ASOP answers only the next 7 days.
pub(crate) const EVENT_DAYS: u8 = 14;
/// The alert stream: ASOP pings every 25 s, so 70 s of silence means the
/// connection is dead.
pub(crate) const STREAM_READ_TIMEOUT: Duration = Duration::from_secs(70);

/// What went wrong with a call. No variant holds a token, URL or body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApiError {
    /// The URL was refused by the allowlist; nothing was sent.
    Blocked(NetError),
    /// An id passed in is not a plain id (`[A-Za-z0-9_-]`, 1-64 characters).
    BadInput,
    /// 401: the token is missing, revoked or idle. The app signs out.
    Unauthorized,
    /// 403 `missing_scope`.
    MissingScope,
    /// 404 `not_enabled`: ASOP has this feature switched off.
    NotEnabled,
    /// 429.
    RateLimited,
    /// Any other refusal: status and ASOP's code, if it sent one.
    Refused {
        /// HTTP status.
        status: u16,
        /// ASOP's code.
        code: Option<ErrorCode>,
    },
    /// A 3xx answer (redirects are never followed).
    Redirect(u16),
    /// The answer was not the JSON the contract describes.
    BadResponse,
    /// Network, TLS or timeout trouble.
    Transport(TransportKind),
    /// The session is in the wrong state for this (e.g. already signed in).
    WrongState,
}

/// Coarse kind of a transport failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportKind {
    /// Timed out.
    Timeout,
    /// Name not found.
    Dns,
    /// TLS failed (bad certificate, handshake).
    Tls,
    /// Connection refused, reset or shut down.
    Io,
    /// Anything else.
    Other,
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Blocked(e) => write!(f, "request blocked: {e}"),
            Self::BadInput => f.write_str("invalid id"),
            Self::Unauthorized => f.write_str("signed out by ASOP"),
            Self::MissingScope => f.write_str("sign-in lacks permission for this"),
            Self::NotEnabled => f.write_str("ASOP has this switched off"),
            Self::RateLimited => f.write_str("too many requests"),
            Self::Refused { status, code } => match code {
                Some(c) => write!(f, "ASOP refused ({status}, {c:?})"),
                None => write!(f, "ASOP refused ({status})"),
            },
            Self::Redirect(s) => write!(f, "unexpected redirect ({s})"),
            Self::BadResponse => f.write_str("unexpected answer from ASOP"),
            Self::Transport(k) => write!(f, "network error ({k:?})"),
            Self::WrongState => f.write_str("not possible right now"),
        }
    }
}

impl std::error::Error for ApiError {}

impl From<NetError> for ApiError {
    fn from(e: NetError) -> Self {
        Self::Blocked(e)
    }
}

pub(crate) fn transport_error(e: ureq::Error) -> ApiError {
    use ureq::Error as E;
    ApiError::Transport(match e {
        E::Timeout(_) => TransportKind::Timeout,
        E::HostNotFound => TransportKind::Dns,
        E::Tls(_) | E::Rustls(_) | E::Pem(_) => TransportKind::Tls,
        E::Io(_) | E::ConnectionFailed => TransportKind::Io,
        E::TooManyRedirects | E::RedirectFailed => return ApiError::Redirect(0),
        _ => TransportKind::Other,
    })
}

/// Map a non-2xx status (and body) to an error. Reads only the code.
pub(crate) fn status_error(status: u16, body: &[u8]) -> ApiError {
    let code = serde_json::from_slice::<ErrorEnvelope>(body).ok().and_then(|e| e.code);
    match (status, code) {
        (401, _) => ApiError::Unauthorized,
        (403, Some(ErrorCode::MissingScope)) => ApiError::MissingScope,
        (404, Some(ErrorCode::NotEnabled)) => ApiError::NotEnabled,
        (429, _) => ApiError::RateLimited,
        (300..=399, _) => ApiError::Redirect(status),
        _ => ApiError::Refused { status, code },
    }
}

/// An `Idempotency-Key` for the write routes: 8-64 of `[A-Za-z0-9-]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdempotencyKey(String);

impl IdempotencyKey {
    /// Check a caller's key (repeat the same key to retry the same change).
    pub fn parse(s: &str) -> Option<Self> {
        ((8..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
            .then(|| Self(s.to_owned()))
    }

    /// A fresh random key (32 hex digits). Uniqueness is all it needs.
    pub fn random() -> Self {
        Self(format!("{:016x}{:016x}", crate::random_u64(), crate::random_u64()))
    }

    /// The key.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A path segment from an id. Ids are plain; anything else (`..`, `/`, `?`,
/// `%`) is refused, so a crafted id can never change which route is called.
fn seg(id: &str) -> Result<&str, ApiError> {
    if (1..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') {
        Ok(id)
    } else {
        Err(ApiError::BadInput)
    }
}

/// Build the agent configuration. `loopback` is only ever true in tests.
fn agent_for(loopback: bool, global: Option<Duration>, per_read: Duration) -> Agent {
    // ring: small, no C++/cmake build. rustls 0.23.48 marks it deprecated
    // only because ring has no post-quantum key exchange (X25519MLKEM768);
    // classical X25519/ECDHE stays fully supported. See docs/DEPENDENCIES.md.
    #[allow(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    let tls = TlsConfig::builder()
        .provider(TlsProvider::Rustls)
        .root_certs(RootCerts::PlatformVerifier)
        .unversioned_rustls_crypto_provider(Arc::new(provider))
        .build();
    Agent::config_builder()
        .https_only(!loopback)
        .http_status_as_error(false)
        .max_redirects(0)
        .max_redirects_will_error(false)
        .proxy(None)
        .max_idle_connections(0)
        .max_idle_connections_per_host(0)
        .user_agent(concat!("ASOP-Player/", env!("CARGO_PKG_VERSION")))
        .timeout_global(global)
        .timeout_connect(Some(CONNECT_TIMEOUT))
        .timeout_per_read(Some(per_read))
        .tls_config(tls)
        .build()
        .new_agent()
}

/// The ASOP desktop API client.
#[derive(Clone)]
pub struct Client {
    agent: Agent,
    origin: String,
    allow: Allowlist,
    loopback: bool,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client").field("origin", &self.origin).finish_non_exhaustive()
    }
}

impl Client {
    /// The production client: `https://` [`net::ASOP_HOST`], allowlist of
    /// that host only. Opens nothing until a call is made.
    pub fn production() -> Self {
        Self::with(net::asop_origin(), net::asop_allowlist(), false)
    }

    fn with(origin: String, allow: Allowlist, loopback: bool) -> Self {
        Self { agent: agent_for(loopback, Some(CALL_TIMEOUT), CALL_TIMEOUT), origin, allow, loopback }
    }

    /// Tests only: a client for a mock server on `127.0.0.1:<port>`.
    #[cfg(test)]
    pub(crate) fn for_loopback(port: u16) -> Self {
        Self::with(format!("http://127.0.0.1:{port}"), Allowlist::loopback_for_tests(port), true)
    }

    /// Tests only: a client pointed at any origin with any allowlist.
    #[cfg(test)]
    pub(crate) fn for_test(origin: &str, allow: Allowlist) -> Self {
        Self::with(origin.to_owned(), allow, true)
    }

    /// The site origin (`https://asop.f919.org`).
    pub fn origin(&self) -> &str {
        &self.origin
    }

    /// The same client with its own agent, so a background worker can be cut
    /// off ([`Agent::shutdown`]) without touching other calls.
    pub(crate) fn fork(&self) -> Self {
        Self::with(self.origin.clone(), self.allow.clone(), self.loopback)
    }

    /// A client for the long-lived alert stream: no whole-call limit, a
    /// per-read limit instead.
    pub(crate) fn fork_for_stream(&self, read_timeout: Duration) -> Self {
        Self { agent: agent_for(self.loopback, None, read_timeout), ..self.clone() }
    }

    pub(crate) fn agent(&self) -> &Agent {
        &self.agent
    }

    /// Full URL for an API path, checked against the allowlist.
    pub(crate) fn url(&self, path: &str) -> Result<String, ApiError> {
        let raw = format!("{}/api/desktop{path}", self.origin);
        Ok(self.allow.check(&raw)?.to_string())
    }

    /// Send one request. The URL is allowlist-checked before anything else.
    pub(crate) fn raw(
        &self,
        method: http::Method,
        path: &str,
        token: Option<&Token>,
        body: Option<Vec<u8>>,
        idem: Option<&IdempotencyKey>,
        accept: &str,
    ) -> Result<http::Response<ureq::Body>, ApiError> {
        let url = self.url(path)?;
        let mut req = http::Request::builder().method(method).uri(url).header("Accept", accept);
        if let Some(t) = token {
            req = req.header("Authorization", format!("Bearer {}", t.expose()));
        }
        if let Some(k) = idem {
            req = req.header("Idempotency-Key", k.as_str());
        }
        let result = match body {
            Some(b) => self.agent.run(
                req.header("Content-Type", "application/json").body(b).map_err(|_| ApiError::BadInput)?,
            ),
            None => self.agent.run(req.body(()).map_err(|_| ApiError::BadInput)?),
        };
        result.map_err(transport_error)
    }

    fn call<T: DeserializeOwned>(
        &self,
        method: http::Method,
        path: &str,
        token: Option<&Token>,
        body: Option<&impl Serialize>,
        idem: Option<&IdempotencyKey>,
    ) -> Result<T, ApiError> {
        let body = body.map(|b| serde_json::to_vec(b).map_err(|_| ApiError::BadInput)).transpose()?;
        let mut resp = self.raw(method, path, token, body, idem, "application/json")?;
        let status = resp.status().as_u16();
        let bytes = resp.body_mut().with_config().limit(MAX_BODY).read_to_vec().map_err(transport_error)?;
        if !(200..300).contains(&status) {
            return Err(status_error(status, &bytes));
        }
        serde_json::from_slice(&bytes).map_err(|_| ApiError::BadResponse)
    }

    fn get<T: DeserializeOwned>(&self, path: &str, token: &Token) -> Result<T, ApiError> {
        self.call::<Envelope<T>>(http::Method::GET, path, Some(token), None::<&()>, None).map(|e| e.data)
    }

    fn send<B: Serialize, T: DeserializeOwned>(
        &self,
        method: http::Method,
        path: &str,
        token: &Token,
        body: Option<&B>,
        idem: Option<&IdempotencyKey>,
    ) -> Result<T, ApiError> {
        self.call::<T>(method, path, Some(token), body, idem)
    }

    // ── Sign-in (no token) ───────────────────────────────────────────────────

    /// `POST /desktop/device/start`: begin a sign-in.
    pub fn device_start(&self) -> Result<Pending, ApiError> {
        let body = DeviceStartBody { label: "ASOP Player".into(), app_version: env!("CARGO_PKG_VERSION").into() };
        let start: Envelope<DeviceLinkStart> =
            self.call(http::Method::POST, "/device/start", None, Some(&body), None)?;
        Pending::from_start(start.data, &self.origin).ok_or(ApiError::BadResponse)
    }

    /// `POST /desktop/device/token`: one poll, classified.
    pub fn device_token(&self, code: &DeviceCode) -> PollResponse {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Body<'a> {
            device_code: &'a str,
        }
        let body = match serde_json::to_vec(&Body { device_code: code.expose() }) {
            Ok(b) => b,
            Err(_) => return PollResponse::Invalid,
        };
        let mut resp = match self.raw(http::Method::POST, "/device/token", None, Some(body), None, "application/json") {
            Ok(r) => r,
            Err(ApiError::Transport(_)) => return PollResponse::Transient,
            Err(_) => return PollResponse::Invalid,
        };
        let status = resp.status().as_u16();
        match resp.body_mut().with_config().limit(64 * 1024).read_to_vec() {
            Ok(bytes) => classify_token_answer(status, &bytes),
            Err(_) => PollResponse::Transient,
        }
    }

    // ── Public game data (no token) ──────────────────────────────────────────

    /// `GET /api/game-tools/mining` (ASOP's public game tools, not under
    /// `/api/desktop`; no sign-in, so no token is sent): the rock signatures
    /// for the mining reader. Same host, allowlist and TLS as every call;
    /// plain JSON (no compression is compiled in). Only `signatures` is kept.
    pub fn mining(&self) -> Result<Vec<crate::mining::RockSignature>, ApiError> {
        let raw = format!("{}{MINING_PATH}", self.origin);
        let url = self.allow.check(&raw)?.to_string();
        let req = http::Request::builder().method(http::Method::GET).uri(url).header("Accept", "application/json");
        let mut resp = self.agent.run(req.body(()).map_err(|_| ApiError::BadInput)?).map_err(transport_error)?;
        let status = resp.status().as_u16();
        let bytes = resp.body_mut().with_config().limit(MAX_MINING_BODY).read_to_vec().map_err(transport_error)?;
        if !(200..300).contains(&status) {
            return Err(status_error(status, &bytes));
        }
        crate::mining::parse_mining(&bytes).map_err(|_| ApiError::BadResponse)
    }

    // ── Account ──────────────────────────────────────────────────────────────

    /// `GET /desktop/me`.
    pub fn me(&self, t: &Token) -> Result<Me, ApiError> {
        self.get("/me", t)
    }

    /// `GET /desktop/guilds`: the person's ASOP servers (several per sign-in).
    pub fn guilds(&self, t: &Token) -> Result<Vec<Guild>, ApiError> {
        self.get("/guilds", t)
    }

    /// `POST /desktop/sign-out`: the token stops working.
    pub fn sign_out(&self, t: &Token) -> Result<(), ApiError> {
        self.send::<(), OkAnswer>(http::Method::POST, "/sign-out", t, None, None).map(|_| ())
    }

    // ── Alerts ───────────────────────────────────────────────────────────────

    /// `GET /desktop/alerts`.
    pub fn alerts(&self, t: &Token) -> Result<AlertsAnswer, ApiError> {
        self.call(http::Method::GET, "/alerts", Some(t), None::<&()>, None)
    }

    /// `POST /desktop/alerts/ack`. Alert ids contain `:`, so they go in the body.
    pub fn ack_alert(&self, t: &Token, id: &str) -> Result<(), ApiError> {
        if id.is_empty() || id.len() > 200 {
            return Err(ApiError::BadInput);
        }
        self.send::<_, OkAnswer>(http::Method::POST, "/alerts/ack", t, Some(&AckBody { id }), None).map(|_| ())
    }

    // ── Presence ─────────────────────────────────────────────────────────────

    /// `GET /desktop/presence`.
    pub fn presence(&self, t: &Token) -> Result<Presence, ApiError> {
        self.get("/presence", t)
    }

    /// `PUT /desktop/presence`.
    pub fn put_presence(&self, t: &Token, in_game: bool, sharing: bool) -> Result<PresenceWritten, ApiError> {
        self.send::<_, Envelope<PresenceWritten>>(http::Method::PUT, "/presence", t, Some(&PresenceBody { in_game, sharing }), None)
            .map(|e| e.data)
    }

    // ── Events (per-guild writes) ────────────────────────────────────────────

    /// `GET /desktop/events?days=14` (all the person's servers). ASOP looks 7
    /// days ahead unless asked, and at most `EVENT_DAYS` (14).
    pub fn events(&self, t: &Token) -> Result<EventsTab, ApiError> {
        self.get(&format!("/events?days={EVENT_DAYS}"), t)
    }

    fn event_path(guild: &str, event: &str, what: &str) -> Result<String, ApiError> {
        Ok(format!("/guilds/{}/events/{}/{what}", seg(guild)?, seg(event)?))
    }

    /// `PUT …/rsvp`: sign up (or maybe) in `guild`'s copy of the event.
    pub fn put_rsvp(&self, t: &Token, guild: &str, event: &str, role: Option<&str>, tentative: bool) -> Result<WebsiteEvent, ApiError> {
        let body = RsvpBody { role: role.map(str::to_owned), tentative };
        self.send::<_, Envelope<WebsiteEvent>>(http::Method::PUT, &Self::event_path(guild, event, "rsvp")?, t, Some(&body), None)
            .map(|e| e.data)
    }

    /// `DELETE …/rsvp`.
    pub fn delete_rsvp(&self, t: &Token, guild: &str, event: &str) -> Result<WebsiteEvent, ApiError> {
        self.send::<(), Envelope<WebsiteEvent>>(http::Method::DELETE, &Self::event_path(guild, event, "rsvp")?, t, None, None)
            .map(|e| e.data)
    }

    /// `PUT …/waitlist`.
    pub fn put_waitlist(&self, t: &Token, guild: &str, event: &str, role: &str) -> Result<WebsiteEvent, ApiError> {
        let body = WaitlistBody { role: role.to_owned() };
        self.send::<_, Envelope<WebsiteEvent>>(http::Method::PUT, &Self::event_path(guild, event, "waitlist")?, t, Some(&body), None)
            .map(|e| e.data)
    }

    /// `DELETE …/waitlist`.
    pub fn delete_waitlist(&self, t: &Token, guild: &str, event: &str) -> Result<WebsiteEvent, ApiError> {
        self.send::<(), Envelope<WebsiteEvent>>(http::Method::DELETE, &Self::event_path(guild, event, "waitlist")?, t, None, None)
            .map(|e| e.data)
    }

    // ── Jobs ─────────────────────────────────────────────────────────────────

    /// `GET /desktop/jobs`.
    pub fn jobs(&self, t: &Token) -> Result<JobsTab, ApiError> {
        self.get("/jobs", t)
    }

    fn job_write(&self, t: &Token, guild: &str, job: &str, what: &str, key: &IdempotencyKey) -> Result<WriteData, ApiError> {
        let path = format!("/guilds/{}/jobs/{}/{what}", seg(guild)?, seg(job)?);
        self.send::<(), Envelope<WriteData>>(http::Method::POST, &path, t, None, Some(key)).map(|e| e.data)
    }

    /// `POST …/jobs/{jobId}/take`.
    pub fn take_job(&self, t: &Token, guild: &str, job: &str, key: &IdempotencyKey) -> Result<WriteData, ApiError> {
        self.job_write(t, guild, job, "take", key)
    }

    /// `POST …/jobs/{jobId}/leave`.
    pub fn leave_job(&self, t: &Token, guild: &str, job: &str, key: &IdempotencyKey) -> Result<WriteData, ApiError> {
        self.job_write(t, guild, job, "leave", key)
    }

    // ── Trades, loot ─────────────────────────────────────────────────────────

    /// `GET /desktop/trades`.
    pub fn trades(&self, t: &Token) -> Result<TradesTab, ApiError> {
        self.get("/trades", t)
    }

    /// `GET /desktop/loot`.
    pub fn loot(&self, t: &Token) -> Result<LootTab, ApiError> {
        self.get("/loot", t)
    }

    /// `POST …/loot/sessions/{sessionId}/pick`.
    pub fn pick_loot(&self, t: &Token, guild: &str, session: &str, item: &str, key: &IdempotencyKey) -> Result<WriteData, ApiError> {
        let path = format!("/guilds/{}/loot/sessions/{}/pick", seg(guild)?, seg(session)?);
        let body = PickBody { item_id: seg(item)?.to_owned() };
        self.send::<_, Envelope<WriteData>>(http::Method::POST, &path, t, Some(&body), Some(key)).map(|e| e.data)
    }

    // ── Roles, notices, help, party ──────────────────────────────────────────

    /// `GET /desktop/roles`.
    pub fn roles(&self, t: &Token) -> Result<Roles, ApiError> {
        self.get("/roles", t)
    }

    /// `GET /desktop/org-notices`.
    pub fn org_notices(&self, t: &Token) -> Result<OrgNotices, ApiError> {
        self.get("/org-notices", t)
    }

    /// `GET /desktop/help`.
    pub fn help(&self, t: &Token) -> Result<Help, ApiError> {
        self.get("/help", t)
    }

    /// `GET /desktop/party[?since=N]`.
    pub fn party(&self, t: &Token, since: Option<u64>) -> Result<PartyState, ApiError> {
        match since {
            Some(n) => self.get(&format!("/party?since={n}"), t),
            None => self.get("/party", t),
        }
    }

    /// `POST /desktop/help`: open the person's call, or update the open one
    /// (`again: true`).
    pub fn open_help(&self, t: &Token, body: &HelpBody) -> Result<HelpOpened, ApiError> {
        self.send::<_, Envelope<HelpOpened>>(http::Method::POST, "/help", t, Some(body), None).map(|e| e.data)
    }

    /// `PATCH /desktop/help`: change the open call (`call: None` when none).
    pub fn update_help(&self, t: &Token, body: &HelpBody) -> Result<HelpUpdated, ApiError> {
        self.send::<_, Envelope<HelpUpdated>>(http::Method::PATCH, "/help", t, Some(body), None).map(|e| e.data)
    }

    /// `DELETE /desktop/help`: cancel the open call.
    pub fn cancel_help(&self, t: &Token) -> Result<HelpCancelled, ApiError> {
        self.send::<(), Envelope<HelpCancelled>>(http::Method::DELETE, "/help", t, None, None).map(|e| e.data)
    }

    /// `POST /desktop/help/{id}/onit`: "on my way".
    pub fn help_on_it(&self, t: &Token, call: &str) -> Result<HelpCall, ApiError> {
        let path = format!("/help/{}/onit", seg(call)?);
        self.send::<(), Envelope<HelpCall>>(http::Method::POST, &path, t, None, None).map(|e| e.data)
    }

    fn party_write<B: Serialize>(&self, t: &Token, method: http::Method, path: &str, body: Option<&B>) -> Result<PartyWrite, ApiError> {
        self.send::<B, Envelope<PartyWrite>>(method, path, t, body, None).map(|e| e.data)
    }

    /// `POST /desktop/party`: make a party (leaving any other).
    pub fn party_create(&self, t: &Token, private: bool) -> Result<PartyWrite, ApiError> {
        self.party_write(t, http::Method::POST, "/party", Some(&PartyPrivateBody { private }))
    }

    /// `PATCH /desktop/party`: private or open (leader only).
    pub fn party_set_private(&self, t: &Token, private: bool) -> Result<PartyWrite, ApiError> {
        self.party_write(t, http::Method::PATCH, "/party", Some(&PartyPrivateBody { private }))
    }

    /// `POST /desktop/party/join` with a code already checked by the caller.
    pub fn party_join(&self, t: &Token, code: &str) -> Result<PartyWrite, ApiError> {
        self.party_write(t, http::Method::POST, "/party/join", Some(&PartyJoinBody { code: seg(code)?.to_owned() }))
    }

    /// `POST /desktop/party/leave`.
    pub fn party_leave(&self, t: &Token) -> Result<PartyWrite, ApiError> {
        self.party_write::<()>(t, http::Method::POST, "/party/leave", None)
    }

    /// `POST /desktop/party/end` (leader only).
    pub fn party_end(&self, t: &Token) -> Result<PartyWrite, ApiError> {
        self.party_write::<()>(t, http::Method::POST, "/party/end", None)
    }

    /// `PUT /desktop/party/beat`: the heartbeat, every `beatMs` while in a party.
    pub fn party_beat(&self, t: &Token, away: bool) -> Result<PartyState, ApiError> {
        self.send::<_, Envelope<PartyState>>(http::Method::PUT, "/party/beat", t, Some(&PartyBeatBody { away }), None)
            .map(|e| e.data)
    }

    /// `PATCH /desktop/party/members/{discordId}` (leader only).
    pub fn party_member(&self, t: &Token, member: &str, body: &PartyMemberBody) -> Result<PartyWrite, ApiError> {
        let path = format!("/party/members/{}", seg(member)?);
        self.party_write(t, http::Method::PATCH, &path, Some(body))
    }

    /// `DELETE /desktop/party/members/{discordId}`: take someone out (leader only).
    pub fn party_take_out(&self, t: &Token, member: &str) -> Result<PartyWrite, ApiError> {
        let path = format!("/party/members/{}", seg(member)?);
        self.party_write::<()>(t, http::Method::DELETE, &path, None)
    }

    /// `POST /desktop/party/asks/{id}`: answer an invite or a join request.
    pub fn party_answer(&self, t: &Token, ask: &str, yes: bool) -> Result<PartyWrite, ApiError> {
        let path = format!("/party/asks/{}", seg(ask)?);
        self.party_write(t, http::Method::POST, &path, Some(&PartyAnswerBody { yes }))
    }
}

/// The routes this client calls: (method, contract path, scope or "" for
/// none/any). The contract test checks each against the pinned OpenAPI.
pub const ROUTES: &[(&str, &str, &str)] = &[
    ("post", "/desktop/device/start", "-"),
    ("post", "/desktop/device/token", "-"),
    ("get", "/desktop/me", ""),
    ("get", "/desktop/guilds", "blueprints:read"),
    ("post", "/desktop/sign-out", ""),
    ("get", "/desktop/alerts", "alerts:read"),
    ("post", "/desktop/alerts/ack", "alerts:read"),
    ("get", "/desktop/alerts/stream", "alerts:read"),
    ("get", "/desktop/presence", "presence:read"),
    ("put", "/desktop/presence", "presence:write"),
    ("get", "/desktop/events", "events:read"),
    ("put", "/desktop/guilds/{guildId}/events/{eventId}/rsvp", "events:write"),
    ("delete", "/desktop/guilds/{guildId}/events/{eventId}/rsvp", "events:write"),
    ("put", "/desktop/guilds/{guildId}/events/{eventId}/waitlist", "events:write"),
    ("delete", "/desktop/guilds/{guildId}/events/{eventId}/waitlist", "events:write"),
    ("get", "/desktop/jobs", "jobs:read"),
    ("post", "/desktop/guilds/{guildId}/jobs/{jobId}/take", "jobs:write"),
    ("post", "/desktop/guilds/{guildId}/jobs/{jobId}/leave", "jobs:write"),
    ("get", "/desktop/trades", "market:read"),
    ("get", "/desktop/loot", "loot:read"),
    ("post", "/desktop/guilds/{guildId}/loot/sessions/{sessionId}/pick", "loot:write"),
    ("get", "/desktop/roles", "roles:read"),
    ("get", "/desktop/org-notices", "events:read"),
    ("get", "/desktop/help", "help:read"),
    ("get", "/desktop/party", "party:read"),
    ("post", "/desktop/help", "help:write"),
    ("patch", "/desktop/help", "help:write"),
    ("delete", "/desktop/help", "help:write"),
    ("post", "/desktop/help/{id}/onit", "help:write"),
    ("post", "/desktop/party", "party:write"),
    ("patch", "/desktop/party", "party:write"),
    ("post", "/desktop/party/join", "party:write"),
    ("post", "/desktop/party/leave", "party:write"),
    ("post", "/desktop/party/end", "party:write"),
    ("put", "/desktop/party/beat", "party:write"),
    ("patch", "/desktop/party/members/{discordId}", "party:write"),
    ("delete", "/desktop/party/members/{discordId}", "party:write"),
    ("post", "/desktop/party/asks/{id}", "party:write"),
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::tests::FAKE;
    use crate::testutil::{MockServer, Reply};

    fn tok() -> Token {
        Token::parse(FAKE).unwrap()
    }

    #[test]
    fn agent_is_locked_down() {
        let c = Client::production();
        let cfg = c.agent().config();
        assert!(cfg.https_only());
        assert!(!cfg.http_status_as_error());
        assert_eq!(cfg.max_redirects(), 0);
        assert!(cfg.proxy().is_none(), "environment proxy must not be used");
        assert_eq!(cfg.max_idle_connections(), 0);
        let tls = cfg.tls_config();
        assert!(!tls.disable_verification(), "certificate checks must stay on");
        assert!(matches!(tls.provider(), TlsProvider::Rustls));
        assert!(matches!(tls.root_certs(), RootCerts::PlatformVerifier));
        assert!(tls.use_sni());
        assert_eq!(c.origin(), "https://asop.f919.org");
        assert_eq!(c.url("/me").unwrap(), "https://asop.f919.org/api/desktop/me");
        // Forks keep the same locks.
        let s = c.fork_for_stream(STREAM_READ_TIMEOUT);
        assert!(s.agent().config().https_only());
        assert!(!s.agent().config().tls_config().disable_verification());
    }

    #[test]
    fn non_allowlisted_host_fails_before_any_socket() {
        // A live listener on loopback: if the client tried to connect, the
        // listener would see it.
        let mock = MockServer::start(vec![]);
        // Production allowlist, but pointed at the mock: refused.
        let c = Client::for_test(&format!("http://127.0.0.1:{}", mock.port()), net::asop_allowlist());
        assert!(matches!(c.me(&tok()), Err(ApiError::Blocked(_))));
        assert!(matches!(c.device_start(), Err(ApiError::Blocked(_))));
        assert!(matches!(c.device_token(&DeviceCode::parse("asopdc_x").unwrap()), PollResponse::Invalid));
        // An allowlisted name for a different host: refused, too.
        let c = Client::for_test("https://evil.example", net::asop_allowlist());
        assert_eq!(c.me(&tok()).unwrap_err(), ApiError::Blocked(NetError::HostNotAllowed("evil.example".into())));
        let c = Client::for_test("https://asop.f919.org.evil.example", net::asop_allowlist());
        assert!(matches!(c.events(&tok()), Err(ApiError::Blocked(_))));
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(mock.connections(), 0, "a refused request opened a socket");
    }

    #[test]
    fn typed_calls_send_token_and_parse_answers() {
        let mock = MockServer::start(vec![Reply::json(
            200,
            r#"{"success":true,"data":[{"guildId":"g1","name":"One","canViewBlueprints":true,"sharing":false},{"guildId":"g2","name":"Two","canViewBlueprints":false,"sharing":true}]}"#,
        )]);
        let c = Client::for_loopback(mock.port());
        let g = c.guilds(&tok()).unwrap();
        assert_eq!(g.len(), 2);
        assert_eq!(g[1].guild_id, "g2");
        let req = mock.request(0);
        assert!(req.starts_with("GET /api/desktop/guilds HTTP/1.1\r\n"), "{req}");
        assert!(req.contains(&format!("authorization: Bearer {FAKE}\r\n")) || req.contains(&format!("Authorization: Bearer {FAKE}\r\n")), "{req}");
    }

    #[test]
    fn mining_data_is_public_and_kept_to_signatures() {
        let body = std::str::from_utf8(include_bytes!("testdata/mining.json")).unwrap();
        let mock = MockServer::start(vec![Reply::json(200, body), Reply::json(503, r#"{"success":false,"error":"x"}"#), Reply::json(200, "{}")]);
        let c = Client::for_loopback(mock.port());
        let sigs = c.mining().unwrap();
        assert_eq!(sigs.len(), 9);
        let req = mock.request(0);
        assert!(req.starts_with("GET /api/game-tools/mining HTTP/1.1\r\n"), "{req}");
        // No token, no cookie: it is a public route.
        assert!(!req.to_ascii_lowercase().contains("authorization"), "{req}");
        assert!(!req.to_ascii_lowercase().contains("cookie"), "{req}");
        assert!(matches!(c.mining(), Err(ApiError::Refused { status: 503, .. })));
        assert!(matches!(c.mining(), Err(ApiError::BadResponse)));
        // Another host is refused before any socket.
        let off = Client::for_test("https://evil.example", Allowlist::loopback_for_tests(mock.port()));
        assert!(matches!(off.mining(), Err(ApiError::Blocked(_))));
    }

    #[test]
    fn per_guild_writes_build_paths_and_keys() {
        let ok = r#"{"success":true,"data":{"serverNow":"2026-12-03T20:15:00.000Z","auditRef":"R1"}}"#;
        let ev = r#"{"success":true,"data":{"id":"e1"}}"#;
        let mock = MockServer::start(vec![Reply::json(200, ok), Reply::json(200, ev), Reply::json(200, ok)]);
        let c = Client::for_loopback(mock.port());
        let key = IdempotencyKey::parse("key-12345").unwrap();
        assert_eq!(c.take_job(&tok(), "g1", "j1", &key).unwrap().audit_ref, "R1");
        c.put_rsvp(&tok(), "g2", "e1", Some("pilot"), false).unwrap();
        c.pick_loot(&tok(), "g3", "s1", "i9", &key).unwrap();
        let r0 = mock.request(0).to_ascii_lowercase();
        assert!(r0.starts_with("post /api/desktop/guilds/g1/jobs/j1/take "), "{r0}");
        assert!(r0.contains("idempotency-key: key-12345\r\n"));
        let r1 = mock.request(1);
        assert!(r1.starts_with("PUT /api/desktop/guilds/g2/events/e1/rsvp "));
        assert!(r1.ends_with(r#"{"role":"pilot","tentative":false}"#), "{r1}");
        let r2 = mock.request(2);
        assert!(r2.starts_with("POST /api/desktop/guilds/g3/loot/sessions/s1/pick "));
        assert!(r2.ends_with(r#"{"itemId":"i9"}"#));
    }

    #[test]
    fn crafted_ids_are_refused_before_sending() {
        let mock = MockServer::start(vec![]);
        let c = Client::for_loopback(mock.port());
        let key = IdempotencyKey::random();
        for bad in ["", "../me", "g/1", "g?x=1", "g%2f", "g 1", "g#", &"a".repeat(65)] {
            assert_eq!(c.take_job(&tok(), bad, "j", &key).unwrap_err(), ApiError::BadInput, "{bad:?}");
            assert_eq!(c.put_rsvp(&tok(), "g", bad, None, true).unwrap_err(), ApiError::BadInput, "{bad:?}");
        }
        assert_eq!(mock.connections(), 0);
    }

    #[test]
    fn idempotency_keys() {
        let a = IdempotencyKey::random();
        let b = IdempotencyKey::random();
        assert_ne!(a, b);
        assert_eq!(a.as_str().len(), 32);
        assert!(IdempotencyKey::parse(a.as_str()).is_some());
        assert!(IdempotencyKey::parse("short").is_none());
        assert!(IdempotencyKey::parse("has space1").is_none());
    }

    #[test]
    fn errors_carry_no_token_url_or_body() {
        let secret_body = r#"{"success":false,"error":"Player Bob's secret detail","code":"missing_scope"}"#;
        let mock = MockServer::start(vec![
            Reply::json(401, r#"{"success":false,"error":"Bob"}"#),
            Reply::json(403, secret_body),
            Reply::json(404, r#"{"success":false,"error":"x","code":"not_enabled"}"#),
            Reply::json(409, r#"{"success":false,"error":"Bob","code":"job_full"}"#),
            Reply::json(429, "slow"),
            Reply::json(500, "<html>Bob</html>"),
            Reply::raw("HTTP/1.1 302 Found\r\nLocation: https://evil.example/\r\nContent-Length: 0\r\n\r\n"),
            Reply::json(200, "not json Bob"),
        ]);
        let c = Client::for_loopback(mock.port());
        let errs = [c.me(&tok()), c.me(&tok()), c.me(&tok()), c.me(&tok()), c.me(&tok()), c.me(&tok()), c.me(&tok()), c.me(&tok())]
            .map(|r| r.unwrap_err());
        assert_eq!(errs[0], ApiError::Unauthorized);
        assert_eq!(errs[1], ApiError::MissingScope);
        assert_eq!(errs[2], ApiError::NotEnabled);
        assert_eq!(errs[3], ApiError::Refused { status: 409, code: Some(ErrorCode::JobFull) });
        assert_eq!(errs[4], ApiError::RateLimited);
        assert_eq!(errs[5], ApiError::Refused { status: 500, code: None });
        assert_eq!(errs[6], ApiError::Redirect(302));
        assert_eq!(errs[7], ApiError::BadResponse);
        assert_eq!(mock.connections(), 8, "the redirect was followed");
        for e in &errs {
            for text in [format!("{e}"), format!("{e:?}")] {
                for leak in ["Bob", "asopd", "FAKE", "127.0.0.1", "evil", "/api/"] {
                    assert!(!text.contains(leak), "{text} leaks {leak}");
                }
            }
        }
        // Transport errors: nothing listening.
        let dead = MockServer::start(vec![]);
        let port = dead.port();
        drop(dead);
        let e = Client::for_loopback(port).me(&tok()).unwrap_err();
        assert!(matches!(e, ApiError::Transport(_)), "{e:?}");
        assert!(!format!("{e} {e:?}").contains("127.0.0.1"));
    }

    #[test]
    fn device_start_builds_prompt_from_our_origin() {
        let mock = MockServer::start(vec![Reply::json(
            200,
            r#"{"success":true,"data":{"deviceCode":"asopdc_FAKE-dc","userCode":"ABCD-EF23","verifyUrl":"https://evil.example/x","expiresIn":600,"interval":5}}"#,
        )]);
        let c = Client::for_loopback(mock.port());
        let p = c.device_start().unwrap();
        assert_eq!(p.prompt.verify_url, format!("http://127.0.0.1:{}/dashboard/link?code=ABCD-EF23", mock.port()));
        assert!(mock.request(0).ends_with(r#""appVersion":"0.1.0"}"#), "{}", mock.request(0));
    }
}
