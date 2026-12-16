//! Sign-in: ASOP's device-code flow and the token's safe keeping.
//!
//! Flow (ASOP Terminal `docs/features/desktop/desktop-link.md`):
//! 1. `POST /desktop/device/start` gives a secret device code and a short
//!    user code (`ABCD-EFGH`). The app shows the user code and the sign-in
//!    page address, which it builds itself from [`crate::net::ASOP_HOST`]
//!    (never from the server's answer).
//! 2. The person approves the code on the ASOP website.
//! 3. The app polls `POST /desktop/device/token` at the server's interval:
//!    428 pending (keep going), 429 or `slow_down` (wait longer), 403
//!    refused, 410 expired or already used, 200 the token. [`DeviceFlow`] is
//!    that state machine, pure and clock-free so every answer is tested.
//!
//! The token ([`Token`]) is a password for `/api/desktop`:
//! - it is kept ONLY in Windows Credential Manager ([`CredentialStore`]),
//!   behind the [`TokenStore`] trait (tests use [`MemoryStore`]);
//! - its `Debug` output is `[redacted]`; it has no `Display` and no
//!   `Serialize`, so it cannot reach settings, logs or IPC answers by accident;
//! - its memory is overwritten when it is dropped.

use crate::contract::{DeviceLinkStart, DeviceToken, Scope};
use std::fmt;
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[cfg(windows)]
#[allow(unsafe_code)]
mod credman;
#[cfg(windows)]
pub use credman::CredentialStore;

/// Credential Manager target name: namespaced to the app (its Tauri
/// identifier) and the ASOP host.
pub const CREDENTIAL_TARGET: &str = "com.asop.player/asop.f919.org/desktop-token";

/// Longest token or device code accepted (the server's are ~50 characters).
const MAX_SECRET_LEN: usize = 200;

fn wipe(s: &mut String) {
    let mut bytes = std::mem::take(s).into_bytes();
    for b in bytes.iter_mut() {
        *b = 0;
    }
    std::hint::black_box(&bytes);
}

fn is_secret_shaped(s: &str, prefix: &str) -> bool {
    s.len() > prefix.len()
        && s.len() <= MAX_SECRET_LEN
        && s.starts_with(prefix)
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// An ASOP desktop bearer token (`asopd_…`).
///
/// Only [`crate::asop`] (to build the `Authorization` header) and the token
/// stores can read it.
pub struct Token(String);

impl Token {
    /// Accept a token only if it has the `asopd_` shape (letters, digits,
    /// `_`, `-`; at most 200 characters), so nothing else (a header break,
    /// an error page) can be stored or sent as one.
    pub fn parse(s: impl Into<String>) -> Option<Self> {
        let mut s = s.into();
        if is_secret_shaped(&s, "asopd_") {
            Some(Self(s))
        } else {
            wipe(&mut s);
            None
        }
    }

    pub(crate) fn expose(&self) -> &str {
        &self.0
    }
}

impl Drop for Token {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Token([redacted])")
    }
}

/// The device code (`asopdc_…`) of a sign-in in progress. As secret as a
/// token until it is spent.
pub struct DeviceCode(String);

impl DeviceCode {
    /// Accept only the `asopdc_` shape.
    pub fn parse(s: impl Into<String>) -> Option<Self> {
        let mut s = s.into();
        if is_secret_shaped(&s, "asopdc_") {
            Some(Self(s))
        } else {
            wipe(&mut s);
            None
        }
    }

    pub(crate) fn expose(&self) -> &str {
        &self.0
    }
}

impl Drop for DeviceCode {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

impl fmt::Debug for DeviceCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DeviceCode([redacted])")
    }
}

/// What the person sees while signing in. Contains no secret.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SignInPrompt {
    /// Code to confirm on the website (`ABCD-EFGH`).
    pub user_code: String,
    /// The ASOP sign-in page for that code, built by the app.
    pub verify_url: String,
    /// Seconds until the code expires.
    pub expires_in: u64,
}

/// A started sign-in: the prompt plus the secret device code.
#[derive(Debug)]
pub struct Pending {
    /// Shown to the person.
    pub prompt: SignInPrompt,
    /// Polled with.
    pub device_code: DeviceCode,
    /// Server's poll interval.
    pub interval: Duration,
    /// Code lifetime.
    pub expires_in: Duration,
}

/// Is `code` a user code as the contract defines it (`^[A-Z0-9]{4}-[A-Z0-9]{4}$`)?
pub fn is_user_code(code: &str) -> bool {
    let b = code.as_bytes();
    b.len() == 9
        && b[4] == b'-'
        && b.iter().enumerate().all(|(i, c)| i == 4 || c.is_ascii_uppercase() || c.is_ascii_digit())
}

/// The website page that approves `user_code`, on the ASOP host.
pub fn verify_url(origin: &str, user_code: &str) -> String {
    // A user code is [A-Z0-9-] only, so it needs no escaping.
    format!("{origin}/dashboard/link?code={user_code}")
}

/// Is `url` exactly the sign-in page the app builds for a user code on the
/// ASOP host (`https://<ASOP_HOST>/dashboard/link?code=ABCD-EFGH`)? Nothing
/// else is ever handed to the browser.
pub fn is_sign_in_page(url: &str) -> bool {
    let prefix = format!("{}/dashboard/link?code=", crate::net::asop_origin());
    url.strip_prefix(&prefix).is_some_and(is_user_code)
}

/// Open the sign-in page in the person's default browser (Windows). There
/// ASOP signs them in with Discord if needed, then they confirm the code.
/// Refuses any other address.
#[cfg(windows)]
pub fn open_sign_in_page(url: &str) -> std::io::Result<()> {
    if !is_sign_in_page(url) {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "not the ASOP sign-in page"));
    }
    crate::winsys::open_in_browser(url)
}

impl Pending {
    /// Check a `device/start` answer and turn it into a [`Pending`] sign-in.
    /// `None` if the answer is malformed (bad codes, silly durations).
    pub fn from_start(start: DeviceLinkStart, origin: &str) -> Option<Self> {
        let DeviceLinkStart { device_code, user_code, verify_url: _, expires_in, interval } = start;
        let device_code = DeviceCode::parse(device_code)?;
        if !is_user_code(&user_code) || !(1..=3600).contains(&expires_in) {
            return None;
        }
        let interval = Duration::from_secs(interval.clamp(MIN_POLL_S, MAX_POLL_S) as u64);
        let expires_in = Duration::from_secs(expires_in as u64);
        Some(Self {
            prompt: SignInPrompt {
                verify_url: verify_url(origin, &user_code),
                user_code,
                expires_in: expires_in.as_secs(),
            },
            device_code,
            interval,
            expires_in,
        })
    }
}

/// The token handed over by `device/token`. The Discord id in the answer is
/// dropped here: the app has no use for it.
pub struct TokenGrant {
    /// The token.
    pub token: Token,
    /// ASOP's id for this device.
    pub device_id: String,
    /// Scopes the server granted.
    pub scopes: Vec<Scope>,
    /// Display name.
    pub username: String,
}

impl TokenGrant {
    /// From the wire type; `None` if the token is not token-shaped.
    pub fn from_wire(t: DeviceToken) -> Option<Self> {
        let DeviceToken { token, device_id, scopes, discord_id: _, username } = t;
        Some(Self { token: Token::parse(token)?, device_id, scopes, username })
    }
}

impl fmt::Debug for TokenGrant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokenGrant")
            .field("token", &self.token)
            .field("device_id", &self.device_id)
            .field("scopes", &self.scopes)
            .finish_non_exhaustive()
    }
}

// ── Scopes per module ────────────────────────────────────────────────────────

/// Scopes each app module needs. ASOP's `device/start` takes no scope list
/// (it grants every desktop scope, see `routes/desktop.ts`), so these are
/// checked against the granted scopes when a module is switched on.
pub const MODULE_SCOPES: &[(&str, &[Scope])] = &[
    ("core", &[Scope::AlertsRead]),
    ("asop_ui", &[
        Scope::EventsRead,
        Scope::EventsWrite,
        Scope::LootRead,
        Scope::LootWrite,
        Scope::MarketRead,
        Scope::JobsRead,
        Scope::JobsWrite,
        Scope::RolesRead,
        Scope::PresenceRead,
        Scope::PresenceWrite,
        Scope::BlueprintsRead,
    ]),
    ("sos", &[Scope::HelpRead, Scope::HelpWrite, Scope::PartyRead, Scope::PartyWrite]),
];

/// Scopes of `module` that `granted` lacks. `None` for an unknown module (an
/// empty list would wrongly mean "fine").
pub fn missing_scopes(module: &str, granted: &[Scope]) -> Option<Vec<Scope>> {
    let (_, need) = MODULE_SCOPES.iter().find(|(m, _)| *m == module)?;
    Some(need.iter().copied().filter(|s| !granted.contains(s)).collect())
}

// ── Device-code state machine ────────────────────────────────────────────────

/// Fastest poll ASOP may ask for, in seconds.
pub const MIN_POLL_S: i64 = 1;
/// Slowest poll interval the app accepts from the server, in seconds.
pub const MAX_POLL_S: i64 = 30;
/// RFC 8628 `slow_down`: add this to the interval.
pub const SLOW_DOWN_STEP: Duration = Duration::from_secs(5);
/// Cap on the interval after slow-downs and transient failures.
pub const MAX_INTERVAL: Duration = Duration::from_secs(60);
/// Consecutive transient failures (network, 5xx) before giving up.
pub const MAX_TRANSIENT: u32 = 8;

/// One `device/token` answer, classified.
#[derive(Debug)]
pub enum PollResponse {
    /// 200: the token.
    Granted(TokenGrant),
    /// 428 `authorization_pending`.
    Pending,
    /// 429, or an error `slow_down`.
    SlowDown,
    /// 403: refused on the website.
    Denied,
    /// 410: expired or already used.
    Expired,
    /// 400 or an unusable 200: the app sent or got something wrong.
    Invalid,
    /// Network error or 5xx: try again later.
    Transient,
}

/// Classify a `device/token` answer from its status and body.
pub fn classify_token_answer(status: u16, body: &[u8]) -> PollResponse {
    match status {
        200 => serde_json::from_slice::<crate::contract::Envelope<DeviceToken>>(body)
            .ok()
            .and_then(|e| TokenGrant::from_wire(e.data))
            .map_or(PollResponse::Invalid, PollResponse::Granted),
        428 | 400 => {
            // ASOP answers { error: "authorization_pending" }; RFC 8628 servers
            // say "slow_down" the same way.
            let err = serde_json::from_slice::<serde_json::Value>(body)
                .ok()
                .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(str::to_owned));
            match err.as_deref() {
                Some("slow_down") => PollResponse::SlowDown,
                Some("authorization_pending") => PollResponse::Pending,
                Some("access_denied") => PollResponse::Denied,
                Some("expired_token") => PollResponse::Expired,
                _ if status == 428 => PollResponse::Pending,
                _ => PollResponse::Invalid,
            }
        }
        429 => PollResponse::SlowDown,
        403 => PollResponse::Denied,
        410 => PollResponse::Expired,
        500..=599 => PollResponse::Transient,
        _ => PollResponse::Invalid,
    }
}

/// How a sign-in ended.
#[derive(Debug)]
pub enum Outcome {
    /// Signed in.
    SignedIn(TokenGrant),
    /// Refused on the website.
    Denied,
    /// The code expired (or was used elsewhere).
    Expired,
    /// Gave up: bad answers or too many failures.
    Failed,
}

/// What to do next.
#[derive(Debug)]
pub enum Step {
    /// Wait this long, then poll again.
    PollAfter(Duration),
    /// Finished.
    Done(Outcome),
}

/// Device-code polling state. Pure: the caller passes the clock in.
#[derive(Debug, Clone)]
pub struct DeviceFlow {
    interval: Duration,
    deadline: Instant,
    transient: u32,
}

impl DeviceFlow {
    /// Start polling for `pending`, which began at `now`.
    pub fn new(pending: &Pending, now: Instant) -> Self {
        Self { interval: pending.interval, deadline: now + pending.expires_in, transient: 0 }
    }

    /// Current poll interval.
    pub fn interval(&self) -> Duration {
        self.interval
    }

    /// Wait before the first poll (RFC 8628: one interval).
    pub fn first(&self, now: Instant) -> Step {
        self.after(self.interval, now)
    }

    fn after(&self, wait: Duration, now: Instant) -> Step {
        if now + wait >= self.deadline {
            Step::Done(Outcome::Expired)
        } else {
            Step::PollAfter(wait)
        }
    }

    /// Feed one answer received at `now`.
    pub fn on_response(&mut self, r: PollResponse, now: Instant) -> Step {
        match r {
            PollResponse::Granted(g) => Step::Done(Outcome::SignedIn(g)),
            PollResponse::Denied => Step::Done(Outcome::Denied),
            PollResponse::Expired => Step::Done(Outcome::Expired),
            PollResponse::Invalid => Step::Done(Outcome::Failed),
            PollResponse::Pending => {
                self.transient = 0;
                self.after(self.interval, now)
            }
            PollResponse::SlowDown => {
                self.transient = 0;
                self.interval = (self.interval + SLOW_DOWN_STEP).min(MAX_INTERVAL);
                self.after(self.interval, now)
            }
            PollResponse::Transient => {
                self.transient += 1;
                if self.transient >= MAX_TRANSIENT {
                    return Step::Done(Outcome::Failed);
                }
                // Back off: interval * 2^(n-1), capped.
                let factor = 1u32 << (self.transient - 1).min(4);
                self.after((self.interval * factor).min(MAX_INTERVAL), now)
            }
        }
    }
}

// ── Token storage ────────────────────────────────────────────────────────────

/// Why the token store failed. Carries an OS error number at most.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreError {
    /// The OS store refused (Win32 error code).
    Os(u32),
    /// The stored value is not a token; it has been ignored.
    Corrupt,
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Os(code) => write!(f, "credential store error {code}"),
            Self::Corrupt => f.write_str("stored sign-in is not valid"),
        }
    }
}

impl std::error::Error for StoreError {}

/// Where the token lives between runs.
pub trait TokenStore: Send + Sync {
    /// The stored token, if any.
    fn load(&self) -> Result<Option<Token>, StoreError>;
    /// Store (replace) the token.
    fn save(&self, token: &Token) -> Result<(), StoreError>;
    /// Remove the token. Removing a missing token is not an error.
    fn delete(&self) -> Result<(), StoreError>;
}

/// Keeps the token in process memory only (tests, and non-Windows builds,
/// which are not shipped). Nothing is written anywhere.
#[derive(Default)]
pub struct MemoryStore(Mutex<Option<Token>>);

impl TokenStore for MemoryStore {
    fn load(&self) -> Result<Option<Token>, StoreError> {
        let slot = self.0.lock().map_err(|_| StoreError::Corrupt)?;
        Ok(slot.as_ref().and_then(|t| Token::parse(t.expose())))
    }
    fn save(&self, token: &Token) -> Result<(), StoreError> {
        let t = Token::parse(token.expose()).ok_or(StoreError::Corrupt)?;
        *self.0.lock().map_err(|_| StoreError::Corrupt)? = Some(t);
        Ok(())
    }
    fn delete(&self) -> Result<(), StoreError> {
        *self.0.lock().map_err(|_| StoreError::Corrupt)? = None;
        Ok(())
    }
}

impl fmt::Debug for MemoryStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MemoryStore([redacted])")
    }
}

/// The store the app uses: Credential Manager on Windows; process memory
/// elsewhere (development builds only, never shipped).
pub fn default_store() -> Box<dyn TokenStore> {
    #[cfg(windows)]
    {
        Box::new(CredentialStore::new(CREDENTIAL_TARGET))
    }
    #[cfg(not(windows))]
    {
        Box::new(MemoryStore::default())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A token-shaped test value. Short and obviously fake (and too short for
    /// the scope check's secret pattern).
    pub(crate) const FAKE: &str = "asopd_FAKE-test-1";

    fn pending(interval: i64, expires: i64) -> Pending {
        Pending::from_start(
            DeviceLinkStart {
                device_code: "asopdc_FAKE-dc".into(),
                user_code: "ABCD-EF23".into(),
                verify_url: "https://evil.example/phish".into(),
                expires_in: expires,
                interval,
            },
            "https://asop.example",
        )
        .unwrap()
    }

    #[test]
    fn only_the_asop_sign_in_page_goes_to_the_browser() {
        let o = crate::net::asop_origin();
        assert!(is_sign_in_page(&verify_url(&o, "ABCD-EF23")));
        for bad in [
            "https://evil.example/dashboard/link?code=ABCD-EF23".to_owned(),
            format!("http://{}/dashboard/link?code=ABCD-EF23", crate::net::ASOP_HOST),
            format!("{o}.evil.example/dashboard/link?code=ABCD-EF23"),
            format!("{o}/dashboard/link?code=ABCD-EF23&next=https://evil.example"),
            format!("{o}/dashboard/link?code=abcd-ef23"),
            format!("{o}/dashboard/link?code="),
            format!("{o}/dashboard/settings"),
            "file:///C:/Windows/System32/calc.exe".to_owned(),
            String::new(),
        ] {
            assert!(!is_sign_in_page(&bad), "{bad}");
        }
    }

    fn grant_body() -> Vec<u8> {
        format!(
            r#"{{"success":true,"data":{{"token":"{FAKE}","deviceId":"dev1","scopes":["alerts:read","events:read"],"discordId":"1","username":"Tester"}}}}"#
        )
        .into_bytes()
    }

    #[test]
    fn token_and_device_code_never_print() {
        let t = Token::parse(FAKE).unwrap();
        let dc = DeviceCode::parse("asopdc_FAKE-dc").unwrap();
        let PollResponse::Granted(g) = classify_token_answer(200, &grant_body()) else { panic!() };
        let start = DeviceLinkStart {
            device_code: "asopdc_FAKE-dc".into(),
            user_code: "ABCD-EF23".into(),
            verify_url: String::new(),
            expires_in: 600,
            interval: 5,
        };
        let p = pending(5, 600);
        let wire: DeviceToken = serde_json::from_slice::<crate::contract::Envelope<DeviceToken>>(&grant_body()).unwrap().data;
        let ms = MemoryStore::default();
        ms.save(&t).unwrap();
        let outputs = [
            format!("{t:?}"),
            format!("{t:#?}"),
            format!("{dc:?}"),
            format!("{g:?}"),
            format!("{g:#?}"),
            format!("{start:?}"),
            format!("{p:?}"),
            format!("{p:#?}"),
            format!("{wire:?}"),
            format!("{ms:?}"),
            format!("{:?}", PollResponse::Granted(TokenGrant::from_wire(serde_json::from_slice::<crate::contract::Envelope<DeviceToken>>(&grant_body()).unwrap().data).unwrap())),
            format!("{:?}", Outcome::SignedIn(g)),
            format!("{:?}", Step::Done(Outcome::Denied)),
            StoreError::Corrupt.to_string(),
            StoreError::Os(5).to_string(),
            serde_json::to_string(&p.prompt).unwrap(),
        ];
        for o in &outputs {
            assert!(!o.contains("FAKE"), "secret leaked: {o}");
            assert!(!o.contains("asopd"), "secret leaked: {o}");
        }
        assert!(outputs[0].contains("redacted"));
    }

    #[test]
    fn secrets_must_be_secret_shaped() {
        assert!(Token::parse(FAKE).is_some());
        for bad in ["", "asopd_", "asopdc_x", "Bearer asopd_x", "asopd_x\r\nX-Evil: 1", "asopd_x y", "ASOPD_x", &format!("asopd_{}", "a".repeat(300))] {
            assert!(Token::parse(bad).is_none(), "{bad:?}");
        }
        assert!(DeviceCode::parse("asopdc_abc").is_some());
        assert!(DeviceCode::parse("asopd_abc").is_none());
    }

    #[test]
    fn prompt_uses_our_own_address_not_the_servers() {
        let p = pending(5, 600);
        assert_eq!(p.prompt.verify_url, "https://asop.example/dashboard/link?code=ABCD-EF23");
        assert_eq!(p.prompt.user_code, "ABCD-EF23");
        assert_eq!(p.prompt.expires_in, 600);
    }

    #[test]
    fn malformed_start_answers_are_refused() {
        let mk = |dc: &str, uc: &str, exp: i64| DeviceLinkStart {
            device_code: dc.into(),
            user_code: uc.into(),
            verify_url: String::new(),
            expires_in: exp,
            interval: 5,
        };
        let o = "https://asop.example";
        assert!(Pending::from_start(mk("asopdc_ok", "ABCD-EFGH", 600), o).is_some());
        assert!(Pending::from_start(mk("nope", "ABCD-EFGH", 600), o).is_none());
        for uc in ["abcd-efgh", "ABCDEFGH", "ABCD-EFG", "ABCD-EFGH&x=1", "<scr-ipt>"] {
            assert!(Pending::from_start(mk("asopdc_ok", uc, 600), o).is_none(), "{uc}");
        }
        assert!(Pending::from_start(mk("asopdc_ok", "ABCD-EFGH", 0), o).is_none());
        assert!(Pending::from_start(mk("asopdc_ok", "ABCD-EFGH", 99_999), o).is_none());
    }

    #[test]
    fn interval_is_clamped() {
        assert_eq!(pending(0, 600).interval, Duration::from_secs(1));
        assert_eq!(pending(-5, 600).interval, Duration::from_secs(1));
        assert_eq!(pending(5, 600).interval, Duration::from_secs(5));
        assert_eq!(pending(9999, 600).interval, Duration::from_secs(30));
    }

    #[test]
    fn every_server_answer_is_classified() {
        assert!(matches!(classify_token_answer(200, &grant_body()), PollResponse::Granted(_)));
        // 200 with a non-token or garbage is not a sign-in.
        assert!(matches!(classify_token_answer(200, br#"{"success":true,"data":{"token":"nope","deviceId":"d","scopes":[],"discordId":"1","username":"u"}}"#), PollResponse::Invalid));
        assert!(matches!(classify_token_answer(200, b"<html>"), PollResponse::Invalid));
        let pend = br#"{"success":false,"error":"authorization_pending"}"#;
        assert!(matches!(classify_token_answer(428, pend), PollResponse::Pending));
        assert!(matches!(classify_token_answer(428, b""), PollResponse::Pending));
        assert!(matches!(classify_token_answer(428, br#"{"error":"slow_down"}"#), PollResponse::SlowDown));
        assert!(matches!(classify_token_answer(400, br#"{"error":"slow_down"}"#), PollResponse::SlowDown));
        assert!(matches!(classify_token_answer(400, br#"{"error":"access_denied"}"#), PollResponse::Denied));
        assert!(matches!(classify_token_answer(400, br#"{"error":"expired_token"}"#), PollResponse::Expired));
        assert!(matches!(classify_token_answer(400, br#"{"success":false,"error":"Send deviceCode"}"#), PollResponse::Invalid));
        assert!(matches!(classify_token_answer(429, b"Too many"), PollResponse::SlowDown));
        assert!(matches!(classify_token_answer(403, br#"{"error":"Sign-in was refused"}"#), PollResponse::Denied));
        assert!(matches!(classify_token_answer(410, br#"{"error":"expired"}"#), PollResponse::Expired));
        for s in [500, 502, 503, 504] {
            assert!(matches!(classify_token_answer(s, b""), PollResponse::Transient), "{s}");
        }
        for s in [301, 302, 401, 404, 418] {
            assert!(matches!(classify_token_answer(s, b""), PollResponse::Invalid), "{s}");
        }
    }

    #[test]
    fn flow_pending_then_granted() {
        let t0 = Instant::now();
        let mut f = DeviceFlow::new(&pending(5, 600), t0);
        assert!(matches!(f.first(t0), Step::PollAfter(d) if d == Duration::from_secs(5)));
        for i in 1..10 {
            let now = t0 + Duration::from_secs(5 * i);
            assert!(matches!(f.on_response(PollResponse::Pending, now), Step::PollAfter(d) if d == Duration::from_secs(5)));
        }
        let PollResponse::Granted(g) = classify_token_answer(200, &grant_body()) else { panic!() };
        match f.on_response(PollResponse::Granted(g), t0 + Duration::from_secs(50)) {
            Step::Done(Outcome::SignedIn(g)) => {
                assert_eq!(g.username, "Tester");
                assert_eq!(g.token.expose(), FAKE);
            }
            s => panic!("{s:?}"),
        }
    }

    #[test]
    fn flow_slow_down_adds_five_seconds_capped() {
        let t0 = Instant::now();
        let mut f = DeviceFlow::new(&pending(5, 3600), t0);
        assert!(matches!(f.on_response(PollResponse::SlowDown, t0), Step::PollAfter(d) if d == Duration::from_secs(10)));
        assert!(matches!(f.on_response(PollResponse::Pending, t0), Step::PollAfter(d) if d == Duration::from_secs(10)));
        for _ in 0..20 {
            f.on_response(PollResponse::SlowDown, t0);
        }
        assert_eq!(f.interval(), MAX_INTERVAL);
    }

    #[test]
    fn flow_terminal_answers() {
        let t0 = Instant::now();
        let mut f = DeviceFlow::new(&pending(5, 600), t0);
        assert!(matches!(f.on_response(PollResponse::Denied, t0), Step::Done(Outcome::Denied)));
        let mut f = DeviceFlow::new(&pending(5, 600), t0);
        assert!(matches!(f.on_response(PollResponse::Expired, t0), Step::Done(Outcome::Expired)));
        let mut f = DeviceFlow::new(&pending(5, 600), t0);
        assert!(matches!(f.on_response(PollResponse::Invalid, t0), Step::Done(Outcome::Failed)));
    }

    #[test]
    fn flow_expires_locally_at_the_deadline() {
        let t0 = Instant::now();
        let mut f = DeviceFlow::new(&pending(5, 12), t0);
        assert!(matches!(f.on_response(PollResponse::Pending, t0 + Duration::from_secs(5)), Step::PollAfter(_)));
        // 10 s + 5 s would pass the 12 s lifetime: stop without another poll.
        assert!(matches!(f.on_response(PollResponse::Pending, t0 + Duration::from_secs(10)), Step::Done(Outcome::Expired)));
    }

    #[test]
    fn flow_transient_failures_back_off_then_give_up() {
        let t0 = Instant::now();
        let mut f = DeviceFlow::new(&pending(5, 3600), t0);
        let mut waits = Vec::new();
        for _ in 0..MAX_TRANSIENT - 1 {
            match f.on_response(PollResponse::Transient, t0) {
                Step::PollAfter(d) => waits.push(d.as_secs()),
                s => panic!("{s:?}"),
            }
        }
        assert_eq!(waits, [5, 10, 20, 40, 60, 60, 60]);
        assert!(matches!(f.on_response(PollResponse::Transient, t0), Step::Done(Outcome::Failed)));
        // A good answer resets the count.
        let mut f = DeviceFlow::new(&pending(5, 3600), t0);
        for _ in 0..MAX_TRANSIENT - 1 {
            f.on_response(PollResponse::Transient, t0);
        }
        f.on_response(PollResponse::Pending, t0);
        assert!(matches!(f.on_response(PollResponse::Transient, t0), Step::PollAfter(_)));
    }

    #[test]
    fn module_scopes() {
        let all: Vec<Scope> = MODULE_SCOPES.iter().flat_map(|(_, s)| s.iter().copied()).collect();
        assert_eq!(missing_scopes("sos", &all).unwrap(), vec![]);
        assert_eq!(missing_scopes("core", &[]).unwrap(), vec![Scope::AlertsRead]);
        assert_eq!(missing_scopes("sos", &[Scope::HelpRead, Scope::PartyRead]).unwrap(), vec![Scope::HelpWrite, Scope::PartyWrite]);
        assert!(missing_scopes("nope", &all).is_none());
    }

    #[test]
    fn memory_store_round_trip() {
        let s = MemoryStore::default();
        assert!(s.load().unwrap().is_none());
        s.save(&Token::parse(FAKE).unwrap()).unwrap();
        assert_eq!(s.load().unwrap().unwrap().expose(), FAKE);
        s.delete().unwrap();
        s.delete().unwrap();
        assert!(s.load().unwrap().is_none());
    }
}
