//! SOS help calls and the party actions (ASOP
//! `docs/features/desktop/help-calls.md` v1.74.0 and `parties.md` v1.75.0).
//! Both are behind ASOP server flags (`DESKTOP_HELP=on`,
//! `DESKTOP_PARTIES=on`); when off, ASOP answers 404 `not_enabled`.
//!
//! - **Sending an SOS takes two steps.** [`Sos::prepare`] hands the window a
//!   one-time confirm token (valid [`SosConfig::confirm_ttl`]) with what the
//!   call will carry; [`Sos::send`] refuses, without touching the network,
//!   unless it gets that token back. A stray click or a crafted IPC call can
//!   never send an SOS on its own.
//! - **What a call carries:** the kind the player picked, the star system and
//!   game server id (shard) from the Game.log, a place and ship the player can
//!   edit, and the in-game name only if the player ticks "share my in-game
//!   name". Never vitals (Phase 4), never an address. Text is cleaned to
//!   ASOP's rules before it leaves.
//! - **Who sees it:** ASOP decides (org mates in servers the caller is in).
//!   Allied servers need an ASOP change only; the app shows what ASOP sends.
//! - **Switched off on ASOP:** `not_enabled` is remembered for
//!   [`SosConfig::off_recheck`]; until then the views say so without asking
//!   ASOP again (no retries, no hammering). `missing_scope` is remembered
//!   until the next sign-in.
//! - **No Discord ids and no vitals reach the window.**

use crate::asop::ApiError;
use crate::contract::*;
use crate::party::{parse_code, Party, PartyPanel};
use crate::presence::GameInfo;
use crate::session::Session;
use crate::settings::plain_id;
use crate::views::{Done, UiError, UiResult};
use serde::Serialize;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

// ── Source ───────────────────────────────────────────────────────────────────

/// What the live features (SOS, party, notifications) read and write.
/// Implemented by [`Session`] (the token never leaves it) and, for CI
/// screenshots only, by `demo::Demo`.
pub trait LiveSource: Send + Sync {
    /// `GET /desktop/alerts`.
    fn alerts(&self) -> Result<AlertsAnswer, ApiError>;
    /// `GET /desktop/help`.
    fn help(&self) -> Result<Help, ApiError>;
    /// `POST /desktop/help`.
    fn open_help(&self, b: &HelpBody) -> Result<HelpOpened, ApiError>;
    /// `PATCH /desktop/help`.
    fn update_help(&self, b: &HelpBody) -> Result<HelpUpdated, ApiError>;
    /// `DELETE /desktop/help`.
    fn cancel_help(&self) -> Result<HelpCancelled, ApiError>;
    /// `POST /desktop/help/{id}/onit`.
    fn help_on_it(&self, id: &str) -> Result<HelpCall, ApiError>;
    /// `GET /desktop/party`.
    fn party(&self) -> Result<PartyState, ApiError>;
    /// `POST /desktop/party`.
    fn party_create(&self, private: bool) -> Result<PartyWrite, ApiError>;
    /// `PATCH /desktop/party`.
    fn party_set_private(&self, private: bool) -> Result<PartyWrite, ApiError>;
    /// `POST /desktop/party/join`.
    fn party_join(&self, code: &str) -> Result<PartyWrite, ApiError>;
    /// `POST /desktop/party/leave`.
    fn party_leave(&self) -> Result<PartyWrite, ApiError>;
    /// `POST /desktop/party/end`.
    fn party_end(&self) -> Result<PartyWrite, ApiError>;
    /// `PATCH /desktop/party/members/{discordId}`.
    fn party_member(&self, member: &str, b: &PartyMemberBody) -> Result<PartyWrite, ApiError>;
    /// `DELETE /desktop/party/members/{discordId}`.
    fn party_take_out(&self, member: &str) -> Result<PartyWrite, ApiError>;
    /// `POST /desktop/party/asks/{id}`.
    fn party_answer(&self, ask: &str, yes: bool) -> Result<PartyWrite, ApiError>;
}

impl LiveSource for Session {
    fn alerts(&self) -> Result<AlertsAnswer, ApiError> {
        self.call(|c, t| c.alerts(t))
    }
    fn help(&self) -> Result<Help, ApiError> {
        self.call(|c, t| c.help(t))
    }
    fn open_help(&self, b: &HelpBody) -> Result<HelpOpened, ApiError> {
        self.call(|c, t| c.open_help(t, b))
    }
    fn update_help(&self, b: &HelpBody) -> Result<HelpUpdated, ApiError> {
        self.call(|c, t| c.update_help(t, b))
    }
    fn cancel_help(&self) -> Result<HelpCancelled, ApiError> {
        self.call(|c, t| c.cancel_help(t))
    }
    fn help_on_it(&self, id: &str) -> Result<HelpCall, ApiError> {
        self.call(|c, t| c.help_on_it(t, id))
    }
    fn party(&self) -> Result<PartyState, ApiError> {
        self.call(|c, t| c.party(t, None))
    }
    fn party_create(&self, private: bool) -> Result<PartyWrite, ApiError> {
        self.call(|c, t| c.party_create(t, private))
    }
    fn party_set_private(&self, private: bool) -> Result<PartyWrite, ApiError> {
        self.call(|c, t| c.party_set_private(t, private))
    }
    fn party_join(&self, code: &str) -> Result<PartyWrite, ApiError> {
        self.call(|c, t| c.party_join(t, code))
    }
    fn party_leave(&self) -> Result<PartyWrite, ApiError> {
        self.call(|c, t| c.party_leave(t))
    }
    fn party_end(&self) -> Result<PartyWrite, ApiError> {
        self.call(|c, t| c.party_end(t))
    }
    fn party_member(&self, member: &str, b: &PartyMemberBody) -> Result<PartyWrite, ApiError> {
        self.call(|c, t| c.party_member(t, member, b))
    }
    fn party_take_out(&self, member: &str) -> Result<PartyWrite, ApiError> {
        self.call(|c, t| c.party_take_out(t, member))
    }
    fn party_answer(&self, ask: &str, yes: bool) -> Result<PartyWrite, ApiError> {
        self.call(|c, t| c.party_answer(t, ask, yes))
    }
}

// ── Rules shared with ASOP (packages/shared/src/desktopHelp.ts) ──────────────

/// Star systems a call may name (`HELP_SYSTEMS`).
pub const HELP_SYSTEMS: [&str; 6] = ["Stanton", "Pyro", "Nyx", "Castra", "Magnus", "Terra"];
/// The kinds the player picks from (`""` = plain help), with labels.
pub const KINDS: [(&str, &str); 5] = [("", "Help"), ("medic", "Medic"), ("backup", "Backup"), ("fuel", "Fuel"), ("mining", "Mining")];

/// The wire name of a kind.
pub fn kind_name(k: HelpKind) -> &'static str {
    match k {
        HelpKind::Plain | HelpKind::Unknown => "",
        HelpKind::Medic => "medic",
        HelpKind::Backup => "backup",
        HelpKind::Fuel => "fuel",
        HelpKind::Mining => "mining",
    }
}

/// What the person reads for a kind.
pub fn kind_label(k: HelpKind) -> &'static str {
    KINDS.iter().find(|(n, _)| *n == kind_name(k)).map_or("Help", |(_, l)| l)
}

fn parse_kind(s: &str) -> Option<HelpKind> {
    Some(match s {
        "" => HelpKind::Plain,
        "medic" => HelpKind::Medic,
        "backup" => HelpKind::Backup,
        "fuel" => HelpKind::Fuel,
        "mining" => HelpKind::Mining,
        _ => return None,
    })
}

/// A short text as ASOP keeps it (`helpText`): letters, digits, spaces and
/// `.,'()-#/:&+` only, spaces collapsed, at most 60 characters.
pub fn clean_text(v: &str) -> String {
    let kept: String = v.chars().map(|c| if c.is_whitespace() { ' ' } else { c }).filter(|c| c.is_alphanumeric() || " .,'()-#/:&+".contains(*c)).collect();
    let joined = kept.split(' ').filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
    joined.chars().take(60).collect::<String>().trim_end().to_owned()
}

fn handle_ok(h: &str) -> bool {
    (2..=60).contains(&h.len()) && h.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn shard_ok(s: &str) -> bool {
    (3..=80).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// A place to start from: the planet or moon the Game.log named, else its
/// last location token made readable.
fn place_from(g: &GameInfo) -> String {
    g.near.clone().or_else(|| g.location.as_ref().map(|l| l.replace('_', " "))).map(|p| clean_text(&p)).unwrap_or_default()
}

fn system_from(g: &GameInfo) -> Option<String> {
    g.system.as_deref().and_then(|s| HELP_SYSTEMS.iter().find(|x| x.eq_ignore_ascii_case(s))).map(|s| (*s).to_owned())
}

/// Milliseconds since 1970 for ASOP's `YYYY-MM-DDTHH:MM:SS(.fff)Z`.
pub fn iso_ms(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || b[10] != b'T' || b[13] != b':' || b[16] != b':' || !s.ends_with('Z') {
        return None;
    }
    let n = |r: std::ops::Range<usize>| s.get(r).and_then(|x| x.parse::<i64>().ok());
    let (y, mo, d, h, mi, se) = (n(0..4)?, n(5..7)?, n(8..10)?, n(11..13)?, n(14..16)?, n(17..19)?);
    let frac = match b[19] {
        b'.' => {
            let f = &s[20..s.len() - 1];
            if f.is_empty() || f.len() > 9 || !f.bytes().all(|c| c.is_ascii_digit()) {
                return None;
            }
            format!("{f:0<3}")[..3].parse::<i64>().ok()?
        }
        b'Z' if b.len() == 20 => 0,
        _ => return None,
    };
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || se > 60 {
        return None;
    }
    // Days from civil (Howard Hinnant).
    let y2 = if mo <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let mp = (mo + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(((days * 24 + h) * 60 + mi) * 60_000 + se * 1000 + frac)
}

/// Seconds from `now` to `until` (both ISO), at least 0.
pub fn seconds_left(until: &str, now: &str) -> Option<i64> {
    Some(((iso_ms(until)? - iso_ms(now)?) / 1000).max(0))
}

// ── Config and availability ──────────────────────────────────────────────────

/// Timings.
#[derive(Debug, Clone, Copy)]
pub struct SosConfig {
    /// How long a confirm token stays good.
    pub confirm_ttl: Duration,
    /// How long `not_enabled` is believed before asking ASOP again.
    pub off_recheck: Duration,
}

impl Default for SosConfig {
    fn default() -> Self {
        Self { confirm_ttl: Duration::from_secs(60), off_recheck: Duration::from_secs(600) }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Avail {
    On,
    Off(Instant),
    Scope,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Feature {
    Help,
    Party,
}

type GameFn = Arc<dyn Fn() -> GameInfo + Send + Sync>;

struct SState {
    confirm: Option<(String, Instant)>,
    help: Avail,
    party: Avail,
}

/// The SOS and party service behind the window's commands and the
/// notification hub.
pub struct Sos {
    src: Arc<dyn LiveSource>,
    game: GameFn,
    party: Party,
    cfg: SosConfig,
    st: Arc<Mutex<SState>>,
}

impl std::fmt::Debug for Sos {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sos").finish_non_exhaustive()
    }
}

// ── What the window gets ─────────────────────────────────────────────────────

/// The SOS view.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HelpPanel {
    /// `on`, `off` (not switched on for this ASOP yet), `scope` (sign in again).
    pub available: &'static str,
    /// ASOP's clock.
    pub server_now: String,
    /// The player's own open call.
    pub mine: Option<CallItem>,
    /// Calls the player can see (open first, then recently closed).
    pub calls: Vec<CallItem>,
    /// Discord could not list every server.
    pub servers_unavailable: bool,
}

/// One call (no Discord ids, no vitals).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CallItem {
    /// Call id ("on my way" uses it).
    pub id: String,
    /// Caller's name.
    pub name: String,
    /// Kind wire name.
    pub kind: &'static str,
    /// Kind label.
    pub kind_label: &'static str,
    /// Star system, `""` when unknown.
    pub system: String,
    /// Place.
    pub place: String,
    /// Ship.
    pub ship: String,
    /// Game server id (open calls only).
    pub shard: Option<String>,
    /// In-game name, if the caller shared it (open calls only).
    pub handle: Option<String>,
    /// Opened.
    pub opened_at: String,
    /// Closes by itself (30 minutes after opening).
    pub expires_at: String,
    /// Seconds until it closes (0 when closed).
    pub seconds_left: Option<i64>,
    /// Still open.
    pub open: bool,
    /// `cancelled` or `timeout` once closed.
    pub closed_why: Option<&'static str>,
    /// Names of the people on their way.
    pub on_it: Vec<String>,
    /// The player said they are on their way.
    pub im_on_it: bool,
    /// It is the player's own call.
    pub mine: bool,
    /// The player's servers the caller is in.
    pub guild_tags: Vec<String>,
}

fn call_item(c: &HelpCall, now: &str) -> CallItem {
    let open = c.closed_at.is_none();
    CallItem {
        id: c.id.clone(),
        name: c.username.clone(),
        kind: kind_name(c.kind),
        kind_label: kind_label(c.kind),
        system: c.system.clone(),
        place: c.place.clone(),
        ship: c.ship.clone(),
        shard: c.shard.clone().filter(|s| open && shard_ok(s)),
        handle: c.handle.clone().filter(|h| open && handle_ok(h)),
        opened_at: c.opened_at.clone(),
        expires_at: c.expires_at.clone(),
        seconds_left: if open { seconds_left(&c.expires_at, now) } else { Some(0) },
        open,
        closed_why: c.closed_why.map(|w| match w {
            HelpClosedWhy::Cancelled => "cancelled",
            HelpClosedWhy::Timeout => "timeout",
            HelpClosedWhy::Unknown => "closed",
        }),
        on_it: c.on_it.iter().map(|o| o.username.clone()).collect(),
        im_on_it: c.im_on_it,
        mine: c.mine,
        guild_tags: c.guild_tags.clone(),
    }
}

/// Shape `GET /desktop/help` for the window.
pub fn help_panel(h: &Help) -> HelpPanel {
    HelpPanel {
        available: "on",
        server_now: h.server_now.clone(),
        mine: h.mine.as_ref().filter(|c| plain_id(&c.id)).map(|c| call_item(c, &h.server_now)),
        calls: h.calls.iter().filter(|c| !c.mine && plain_id(&c.id)).map(|c| call_item(c, &h.server_now)).collect(),
        servers_unavailable: h.servers_unavailable,
    }
}

/// What [`Sos::prepare`] hands the window: the confirm token and what the
/// call will carry.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SosDraft {
    /// One-time token for [`Sos::send`].
    pub token: String,
    /// Seconds the token stays good.
    pub expires_in: u64,
    /// The game runs.
    pub in_game: bool,
    /// Star system from the Game.log.
    pub system: Option<String>,
    /// Suggested place (editable).
    pub place: String,
    /// Game server id from the Game.log.
    pub shard: Option<String>,
    /// The Game.log named the in-game name (offer "share my in-game name").
    pub handle_known: bool,
    /// The player already has an open call (sending updates it).
    pub open_call: bool,
}

// ── The service ──────────────────────────────────────────────────────────────

const HELP_OFF: &str = "SOS calls are not switched on for this ASOP yet.";
const PARTY_OFF: &str = "Parties are not switched on for this ASOP yet.";

impl Sos {
    /// A service; starts nothing. `game` reads what the Game.log reader knows.
    /// With a session, sign-out forgets the confirm token and what ASOP said
    /// about the features.
    pub fn new(
        src: Arc<dyn LiveSource>,
        game: impl Fn() -> GameInfo + Send + Sync + 'static,
        party: Party,
        session: Option<&Session>,
        cfg: SosConfig,
    ) -> Self {
        let st = Arc::new(Mutex::new(SState { confirm: None, help: Avail::On, party: Avail::On }));
        if let Some(s) = session {
            let weak: Weak<Mutex<SState>> = Arc::downgrade(&st);
            s.add_status_listener(move |_| {
                if let Some(st) = weak.upgrade() {
                    let mut g = st.lock().unwrap_or_else(|e| e.into_inner());
                    *g = SState { confirm: None, help: Avail::On, party: Avail::On };
                }
            });
        }
        Self { src, game: Arc::new(game), party, cfg, st }
    }

    /// The party service.
    pub fn party(&self) -> &Party {
        &self.party
    }

    /// The source (the hub fetches alerts through it).
    pub fn source(&self) -> &dyn LiveSource {
        self.src.as_ref()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, SState> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn avail(&self, f: Feature) -> Avail {
        let mut st = self.lock();
        let slot = match f {
            Feature::Help => &mut st.help,
            Feature::Party => &mut st.party,
        };
        if let Avail::Off(at) = *slot {
            if at.elapsed() >= self.cfg.off_recheck {
                *slot = Avail::On;
            }
        }
        *slot
    }

    fn set_avail(&self, f: Feature, a: Avail) {
        let mut st = self.lock();
        match f {
            Feature::Help => st.help = a,
            Feature::Party => st.party = a,
        }
    }

    /// Whether to ask ASOP at all (`force`: the player pressed "check again").
    fn ask(&self, f: Feature, force: bool) -> Result<(), &'static str> {
        match self.avail(f) {
            Avail::On => Ok(()),
            Avail::Off(_) if force => {
                self.set_avail(f, Avail::On);
                Ok(())
            }
            Avail::Off(_) => Err("off"),
            Avail::Scope => Err("scope"),
        }
    }

    /// Map an error, remembering `not_enabled` / `missing_scope`.
    fn err(&self, f: Feature, e: ApiError) -> UiError {
        let (off, what) = match f {
            Feature::Help => (HELP_OFF, "SOS calls"),
            Feature::Party => (PARTY_OFF, "parties"),
        };
        match e {
            ApiError::NotEnabled => {
                self.set_avail(f, Avail::Off(Instant::now()));
                UiError { code: "off", message: off.into() }
            }
            ApiError::MissingScope => {
                self.set_avail(f, Avail::Scope);
                UiError { code: "scope", message: format!("Your sign-in predates {what}. Sign out and sign in again on Home.") }
            }
            ApiError::Refused { code: Some(ErrorCode::Gone), .. } => {
                UiError { code: "refused", message: "That is no longer there (closed, ended or run out).".into() }
            }
            ApiError::Refused { code: Some(ErrorCode::BadRequest), .. } => {
                UiError { code: "refused", message: "ASOP refused that request.".into() }
            }
            ApiError::RateLimited | ApiError::Refused { code: Some(ErrorCode::RateLimited), .. } => {
                UiError { code: "busy", message: "Too many tries just now. Wait a moment and try again.".into() }
            }
            other => other.into(),
        }
    }

    fn gate(&self, f: Feature) -> UiResult<()> {
        self.ask(f, false).map_err(|why| match (why, f) {
            ("off", Feature::Help) => UiError { code: "off", message: HELP_OFF.into() },
            ("off", Feature::Party) => UiError { code: "off", message: PARTY_OFF.into() },
            _ => UiError { code: "scope", message: "Your sign-in does not allow this. Sign out and sign in again on Home.".into() },
        })
    }

    // ── Help calls ───────────────────────────────────────────────────────────

    /// The SOS view. With ASOP's feature off (remembered), answers `off`
    /// without a request unless `force`.
    pub fn help_view(&self, force: bool) -> UiResult<HelpPanel> {
        if let Err(why) = self.ask(Feature::Help, force) {
            return Ok(HelpPanel { available: why, server_now: String::new(), mine: None, calls: Vec::new(), servers_unavailable: false });
        }
        match self.src.help() {
            Ok(h) => Ok(help_panel(&h)),
            Err(e) => {
                let ui = self.err(Feature::Help, e);
                match ui.code {
                    "off" | "scope" => Ok(HelpPanel {
                        available: ui.code,
                        server_now: String::new(),
                        mine: None,
                        calls: Vec::new(),
                        servers_unavailable: false,
                    }),
                    _ => Err(ui),
                }
            }
        }
    }

    /// `GET /desktop/help` for the notification hub (`None` when off or failed).
    pub(crate) fn help_for_hub(&self) -> Option<Help> {
        self.ask(Feature::Help, false).ok()?;
        self.src.help().map_err(|e| self.err(Feature::Help, e)).ok()
    }

    /// Step 1 of sending: a one-time confirm token and what the call will
    /// carry. A new prepare replaces the previous token.
    pub fn prepare(&self, has_open_call: bool) -> UiResult<SosDraft> {
        self.gate(Feature::Help)?;
        let g = (self.game)();
        let token = format!("{:016x}{:016x}", crate::random_u64(), crate::random_u64());
        self.lock().confirm = Some((token.clone(), Instant::now()));
        Ok(SosDraft {
            token,
            expires_in: self.cfg.confirm_ttl.as_secs(),
            in_game: g.running,
            system: system_from(&g),
            place: place_from(&g),
            shard: g.shard.clone().filter(|s| shard_ok(s)),
            handle_known: g.handle().is_some_and(handle_ok),
            open_call: has_open_call,
        })
    }

    /// Take the confirm token if it matches and is fresh (one use only).
    fn take_token(&self, token: &str) -> bool {
        let mut st = self.lock();
        let Some((want, at)) = st.confirm.take() else { return false };
        let same = want.len() == token.len() && want.bytes().zip(token.bytes()).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0;
        same && at.elapsed() <= self.cfg.confirm_ttl
    }

    /// The body for an SOS (no vitals, ever, before Phase 4).
    fn body(&self, kind: HelpKind, place: &str, ship: &str, share_handle: bool) -> HelpBody {
        let g = (self.game)();
        let place = clean_text(place);
        let ship = clean_text(ship);
        HelpBody {
            kind: Some(kind),
            system: system_from(&g),
            place: (!place.is_empty()).then_some(place),
            ship: (!ship.is_empty()).then_some(ship),
            handle: if share_handle { g.handle().filter(|h| handle_ok(h)).map(str::to_owned) } else { None },
            shard: g.shard.clone().filter(|s| shard_ok(s)),
            vitals: None,
        }
    }

    fn check_text(place: &str, ship: &str) -> UiResult<()> {
        if place.chars().count() > 200 || ship.chars().count() > 200 {
            return Err(UiError::invalid());
        }
        Ok(())
    }

    /// Step 2: send the SOS. Refused (nothing sent) without the token from
    /// [`Sos::prepare`]; the token works once.
    pub fn send(&self, token: &str, kind: &str, place: &str, ship: &str, share_handle: bool) -> UiResult<Done> {
        let kind = parse_kind(kind).ok_or_else(UiError::invalid)?;
        Self::check_text(place, ship)?;
        if !self.take_token(token) {
            return Err(UiError { code: "confirm", message: "Press Send SOS and confirm it first.".into() });
        }
        self.gate(Feature::Help)?;
        let body = self.body(kind, place, ship, share_handle);
        let opened = self.src.open_help(&body).map_err(|e| self.err(Feature::Help, e))?;
        Ok(Done {
            message: if opened.again {
                "Your open SOS was updated.".into()
            } else {
                "SOS sent. Org mates can see it for 30 minutes.".into()
            },
        })
    }

    /// Change the open call (kind, place, ship; system and server from the
    /// Game.log again). The call is already out, so no confirm step.
    pub fn update(&self, kind: &str, place: &str, ship: &str) -> UiResult<Done> {
        let kind = parse_kind(kind).ok_or_else(UiError::invalid)?;
        Self::check_text(place, ship)?;
        self.gate(Feature::Help)?;
        let mut body = self.body(kind, place, ship, false);
        body.handle = None; // left as it is
        let r = self.src.update_help(&body).map_err(|e| self.err(Feature::Help, e))?;
        Ok(Done { message: if r.call.is_some() { "SOS updated.".into() } else { "You have no open SOS.".into() } })
    }

    /// Cancel the player's call.
    pub fn cancel(&self) -> UiResult<Done> {
        self.gate(Feature::Help)?;
        let r = self.src.cancel_help().map_err(|e| self.err(Feature::Help, e))?;
        Ok(Done { message: if r.cancelled { "SOS cancelled.".into() } else { "You had no open SOS.".into() } })
    }

    /// "On my way" to someone's call.
    pub fn on_my_way(&self, call: &str) -> UiResult<Done> {
        if !plain_id(call) {
            return Err(UiError::invalid());
        }
        self.gate(Feature::Help)?;
        let c = self.src.help_on_it(call).map_err(|e| self.err(Feature::Help, e))?;
        Ok(Done { message: format!("{} can see you are on your way.", c.username) })
    }

    // ── Party ────────────────────────────────────────────────────────────────

    /// The Party view (fetches, and starts or stops the heartbeat to match).
    pub fn party_view(&self, force: bool) -> UiResult<PartyPanel> {
        if let Err(why) = self.ask(Feature::Party, force) {
            return Ok(Party::empty_panel(why));
        }
        match self.src.party() {
            Ok(ps) => {
                self.party.sync(&ps);
                Ok(self.party.panel(&ps, "on"))
            }
            Err(e) => {
                let ui = self.err(Feature::Party, e);
                match ui.code {
                    "off" | "scope" => {
                        self.party.stop();
                        Ok(Party::empty_panel(ui.code))
                    }
                    _ => Err(ui),
                }
            }
        }
    }

    /// `GET /desktop/party` for the hub (syncs the heartbeat).
    pub(crate) fn party_for_hub(&self) -> Option<PartyState> {
        self.ask(Feature::Party, false).ok()?;
        match self.src.party() {
            Ok(ps) => {
                self.party.sync(&ps);
                Some(ps)
            }
            Err(e) => {
                if matches!(self.err(Feature::Party, e).code, "off" | "scope") {
                    self.party.stop();
                }
                None
            }
        }
    }

    fn party_write(&self, w: impl FnOnce(&dyn LiveSource) -> Result<PartyWrite, ApiError>) -> UiResult<Done> {
        self.gate(Feature::Party)?;
        let w = w(self.src.as_ref()).map_err(|e| self.err(Feature::Party, e))?;
        self.party.sync(&w.state);
        Ok(Done { message: done_text(w.done).into() })
    }

    /// Make a party (leaves any other).
    pub fn party_create(&self, private: bool) -> UiResult<Done> {
        self.party_write(|s| s.party_create(private))
    }

    /// Join by code (`ABC-DEF`, any case).
    pub fn party_join(&self, code: &str) -> UiResult<Done> {
        let Some(code) = parse_code(code) else {
            return Err(UiError { code: "invalid", message: "A party code is 6 letters and numbers, like 7K2-QMX.".into() });
        };
        self.party_write(|s| s.party_join(&code))
    }

    /// Leave the party.
    pub fn party_leave(&self) -> UiResult<Done> {
        self.party_write(|s| s.party_leave())
    }

    /// End the party for everyone (leader).
    pub fn party_end(&self) -> UiResult<Done> {
        self.party_write(|s| s.party_end())
    }

    /// Private or open (leader).
    pub fn party_set_private(&self, private: bool) -> UiResult<Done> {
        self.party_write(|s| s.party_set_private(private))
    }

    /// A leader action on a member: `lead` (hand over the lead), `squad`
    /// (with `squad` = `""` or `A`-`F`), `squadLead`, `notSquadLead`.
    pub fn party_member(&self, member: &str, action: &str, squad: Option<&str>) -> UiResult<Done> {
        let body = match (action, squad) {
            ("lead", None) => PartyMemberBody { leader: Some(true), ..Default::default() },
            ("squad", Some(q)) if q.is_empty() || (q.len() == 1 && ("A"..="F").contains(&q)) => {
                PartyMemberBody { squad: Some(q.to_owned()), ..Default::default() }
            }
            ("squadLead", None) => PartyMemberBody { squad_lead: Some(true), ..Default::default() },
            ("notSquadLead", None) => PartyMemberBody { squad_lead: Some(false), ..Default::default() },
            _ => return Err(UiError::invalid()),
        };
        let id = self.party.resolve(member).ok_or_else(UiError::invalid)?;
        self.party_write(|s| s.party_member(&id, &body))
    }

    /// Take a member out (leader).
    pub fn party_take_out(&self, member: &str) -> UiResult<Done> {
        let id = self.party.resolve(member).ok_or_else(UiError::invalid)?;
        self.party_write(|s| s.party_take_out(&id))
    }

    /// Accept or decline an invite or a join request.
    pub fn party_answer(&self, ask: &str, yes: bool) -> UiResult<Done> {
        if !plain_id(ask) {
            return Err(UiError::invalid());
        }
        self.party_write(|s| s.party_answer(ask, yes))
    }
}

fn done_text(d: PartyDone) -> &'static str {
    match d {
        PartyDone::New => "Party made. Share its code.",
        PartyDone::Joined => "You joined the party.",
        PartyDone::Asked => "Asked the leader to let you in.",
        PartyDone::Already => "You are already in that party.",
        PartyDone::Left => "You left the party.",
        PartyDone::Unasked => "Request withdrawn.",
        PartyDone::None => "Nothing to change.",
        PartyDone::Ended => "Party ended.",
        PartyDone::Private => "The party is private now.",
        PartyDone::Open => "The party is open now.",
        PartyDone::Changed => "Done.",
        PartyDone::Out => "Taken out of the party.",
        PartyDone::Invited => "Invited.",
        PartyDone::No => "Declined.",
        PartyDone::LetIn => "Let in.",
        PartyDone::Unknown => "Done.",
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::auth::tests::FAKE;
    use crate::party::tests::{env, fast, signed_in, state, M1, M2};
    use crate::testutil::{MockServer, Reply};

    pub(crate) fn call(id: &str, mine: bool, open: bool) -> String {
        let closed = if open { "null".to_owned() } else { r#""2026-12-03T20:20:00.000Z""#.to_owned() };
        let why = if open { "null" } else { r#""cancelled""# };
        format!(
            r#"{{"id":"{id}","discordId":"{M2}","username":"Wing","kind":"medic","system":"Stanton","place":"Daymar","ship":"Cutlass Red","seenAt":null,"handle":"Wing_Pilot","shard":"pub_euw1b_1234_100","vitals":{{"health":12,"oxygen":40}},"vitalsAt":null,"openedAt":"2026-12-03T20:10:00.000Z","expiresAt":"2026-12-03T20:40:00.000Z","closedAt":{closed},"closedWhy":{why},"onIt":[{{"discordId":"{M1}","username":"Toad","at":"2026-12-03T20:12:00.000Z"}}],"mine":{mine},"imOnIt":false,"guildTags":["F919"]}}"#
        )
    }

    pub(crate) fn help(mine: Option<&str>, calls: &[String]) -> String {
        format!(
            r#"{{"serverNow":"2026-12-03T20:15:00.000Z","mine":{},"calls":[{}],"hiddenGuilds":0,"serversUnavailable":false}}"#,
            mine.unwrap_or("null"),
            calls.join(",")
        )
    }

    const OFF: &str = r#"{"success":false,"error":"Not enabled","code":"not_enabled"}"#;
    const SCOPE: &str = r#"{"success":false,"error":"x","code":"missing_scope"}"#;

    fn game() -> GameInfo {
        let mut g = GameInfo::default();
        g.running = true;
        g.channel = Some("LIVE".into());
        g.logged_in = true;
        g.in_universe = true;
        g.shard = Some("pub_euw1b_1234_100".into());
        g.location = Some("RR_HUR_LEO".into());
        g.near = Some("Daymar".into());
        g.system = Some("Stanton".into());
        g.set_handle("Toad_Pilot");
        g
    }

    fn sos(s: &Session, cfg: SosConfig) -> Sos {
        let party = Party::new(Some(s.clone()), || false, |_| {}, fast());
        Sos::new(Arc::new(s.clone()), game, party, Some(s), cfg)
    }

    fn calls(mock: &MockServer) -> Vec<String> {
        mock.requests().iter().skip(1).map(|r| r.lines().next().unwrap_or("").to_owned()).collect()
    }

    fn opened(again: bool) -> String {
        env(&format!(r#"{{"serverNow":"2026-12-03T20:15:00.000Z","again":{again},"call":{}}}"#, call("c1", true, true)))
    }

    /// Whatever goes to ASOP or the window: no token in a body, no vitals, no
    /// Discord ids to the window.
    fn assert_clean_window<T: Serialize>(v: &T) {
        let json = serde_json::to_string(v).unwrap();
        for leak in [FAKE, "asopd_", M1, M2, "discordId", "vitals", "health", "oxygen", "Bearer"] {
            assert!(!json.contains(leak), "{leak} in {json}");
        }
    }

    #[test]
    fn send_without_the_confirm_token_is_refused_and_sends_nothing() {
        let (mock, s) = signed_in(vec![]);
        let sos = sos(&s, SosConfig::default());
        let before = mock.connections();
        // No prepare at all.
        assert_eq!(sos.send("", "medic", "x", "", false).unwrap_err().code, "confirm");
        assert_eq!(sos.send("0123456789abcdef0123456789abcdef", "medic", "x", "", false).unwrap_err().code, "confirm");
        // A prepare, then a wrong token: refused, and the real one is spent.
        let d = sos.prepare(false).unwrap();
        assert_eq!(d.token.len(), 32);
        assert_eq!(sos.send("not-the-token", "", "", "", false).unwrap_err().code, "confirm");
        assert_eq!(sos.send(&d.token, "", "", "", false).unwrap_err().code, "confirm", "a token survives a wrong guess");
        // An expired token.
        let quick = Sos::new(Arc::new(s.clone()), game, Party::new(None, || false, |_| {}, fast()), None, SosConfig {
            confirm_ttl: Duration::from_millis(10),
            ..SosConfig::default()
        });
        let d = quick.prepare(false).unwrap();
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(quick.send(&d.token, "", "", "", false).unwrap_err().code, "confirm");
        // Bad kind or oversized text: refused before the token is even looked at.
        let d = sos.prepare(false).unwrap();
        assert_eq!(sos.send(&d.token, "pizza", "", "", false).unwrap_err(), UiError::invalid());
        assert_eq!(sos.send(&d.token, "", &"x".repeat(201), "", false).unwrap_err(), UiError::invalid());
        assert_eq!(mock.connections(), before, "a refused SOS reached the network");
        // Sign-out forgets the token.
        let d = sos.prepare(false).unwrap();
        s.sign_out().unwrap();
        assert_eq!(sos.send(&d.token, "", "", "", false).unwrap_err().code, "confirm");
    }

    #[test]
    fn open_again_update_cancel_and_on_my_way() {
        let upd = env(&format!(r#"{{"serverNow":"2026-12-03T20:15:00.000Z","call":{}}}"#, call("c1", true, true)));
        let upd_none = env(r#"{"serverNow":"2026-12-03T20:15:00.000Z","call":null}"#);
        let (mock, s) = signed_in(vec![
            Reply::json(200, &opened(false)),
            Reply::json(200, &opened(true)),
            Reply::json(200, &upd),
            Reply::json(200, &upd_none),
            Reply::json(200, &env(r#"{"cancelled":true}"#)),
            Reply::json(200, &env(r#"{"cancelled":false}"#)),
            Reply::json(200, &env(&call("c9", false, true))),
            Reply::json(404, r#"{"success":false,"error":"That help call is gone.","code":"gone"}"#),
            Reply::json(409, r#"{"success":false,"error":"closed","code":"gone"}"#),
            Reply::json(429, r#"{"success":false,"error":"slow","code":"rate_limited"}"#),
        ]);
        let sos = sos(&s, SosConfig::default());
        let d = sos.prepare(false).unwrap();
        assert_eq!((d.system.as_deref(), d.place.as_str(), d.shard.as_deref()), (Some("Stanton"), "Daymar", Some("pub_euw1b_1234_100")));
        assert!(d.handle_known && d.in_game);
        assert_clean_window(&d);
        let ok = sos.send(&d.token, "medic", "Daymar <script> near  Shubin\tSAL-2", "Cutlass Red", false).unwrap();
        assert_eq!(ok.message, "SOS sent. Org mates can see it for 30 minutes.");
        // The token is spent.
        assert_eq!(sos.send(&d.token, "medic", "", "", false).unwrap_err().code, "confirm");
        let d = sos.prepare(true).unwrap();
        assert_eq!(sos.send(&d.token, "backup", "", "", true).unwrap().message, "Your open SOS was updated.");
        assert_eq!(sos.update("fuel", "Lorville", "").unwrap().message, "SOS updated.");
        assert_eq!(sos.update("fuel", "", "").unwrap().message, "You have no open SOS.");
        assert_eq!(sos.cancel().unwrap().message, "SOS cancelled.");
        assert_eq!(sos.cancel().unwrap().message, "You had no open SOS.");
        assert_eq!(sos.on_my_way("c9").unwrap().message, "Wing can see you are on your way.");
        let gone = sos.on_my_way("c8").unwrap_err();
        assert_eq!(gone.code, "refused");
        assert!(!gone.message.contains("help call is gone"), "ASOP's free text never reaches the window");
        assert_eq!(sos.on_my_way("c7").unwrap_err().code, "refused");
        assert_eq!(sos.on_my_way("c6").unwrap_err().code, "busy");
        for bad in ["", "../me", "a/b", "c 1", &"c".repeat(65)] {
            assert_eq!(sos.on_my_way(bad).unwrap_err(), UiError::invalid());
        }
        assert_eq!(
            calls(&mock),
            [
                "POST /api/desktop/help HTTP/1.1",
                "POST /api/desktop/help HTTP/1.1",
                "PATCH /api/desktop/help HTTP/1.1",
                "PATCH /api/desktop/help HTTP/1.1",
                "DELETE /api/desktop/help HTTP/1.1",
                "DELETE /api/desktop/help HTTP/1.1",
                "POST /api/desktop/help/c9/onit HTTP/1.1",
                "POST /api/desktop/help/c8/onit HTTP/1.1",
                "POST /api/desktop/help/c7/onit HTTP/1.1",
                "POST /api/desktop/help/c6/onit HTTP/1.1",
            ]
        );
        let reqs = mock.requests();
        // What an SOS carries: kind, system, cleaned place, ship, shard. No
        // handle unless asked; never vitals; never the token in the body.
        let body = |i: usize| reqs[i].split("\r\n\r\n").nth(1).unwrap_or("").to_owned();
        assert_eq!(
            body(1),
            r#"{"kind":"medic","system":"Stanton","place":"Daymar script near Shubin SAL-2","ship":"Cutlass Red","shard":"pub_euw1b_1234_100"}"#
        );
        assert_eq!(body(2), r#"{"kind":"backup","system":"Stanton","handle":"Toad_Pilot","shard":"pub_euw1b_1234_100"}"#);
        assert_eq!(body(3), r#"{"kind":"fuel","system":"Stanton","place":"Lorville","shard":"pub_euw1b_1234_100"}"#);
        for i in 1..=10 {
            let b = body(i);
            assert!(!b.contains("vitals") && !b.contains(FAKE) && !b.contains("asopd_"), "{b}");
        }
        assert!(reqs[1].contains(&format!("Bearer {FAKE}")));
    }

    #[test]
    fn not_enabled_is_remembered_and_not_retried() {
        let (mock, s) = signed_in(vec![Reply::json(404, OFF), Reply::json(404, OFF)]);
        let sos = sos(&s, SosConfig::default());
        let v = sos.help_view(false).unwrap();
        assert_eq!(v.available, "off");
        let n = mock.connections();
        // Views, writes and the hub: no request while it is known to be off.
        for _ in 0..5 {
            assert_eq!(sos.help_view(false).unwrap().available, "off");
        }
        assert_eq!(sos.prepare(false).unwrap_err().code, "off");
        assert_eq!(sos.cancel().unwrap_err().code, "off");
        assert_eq!(sos.on_my_way("c1").unwrap_err().code, "off");
        assert!(sos.help_for_hub().is_none());
        assert_eq!(mock.connections(), n, "asked ASOP again while the feature is off");
        // "Check again" asks once.
        assert_eq!(sos.help_view(true).unwrap().available, "off");
        assert_eq!(mock.connections(), n + 1);
        // After the recheck time it asks again by itself.
        let (mock, s) = signed_in(vec![Reply::json(404, OFF), Reply::json(200, &env(&help(None, &[])))]);
        let sos = sos_with(&s, Duration::from_millis(30));
        assert_eq!(sos.help_view(false).unwrap().available, "off");
        std::thread::sleep(Duration::from_millis(60));
        assert_eq!(sos.help_view(false).unwrap().available, "on");
        drop(mock);
    }

    fn sos_with(s: &Session, recheck: Duration) -> Sos {
        sos(s, SosConfig { off_recheck: recheck, ..SosConfig::default() })
    }

    #[test]
    fn missing_scope_until_the_next_sign_in() {
        let (mock, s) = signed_in(vec![Reply::json(403, SCOPE), Reply::json(403, SCOPE)]);
        let sos = sos(&s, SosConfig::default());
        assert_eq!(sos.help_view(false).unwrap().available, "scope");
        assert_eq!(sos.party_view(false).unwrap().available, "scope");
        let n = mock.connections();
        assert_eq!(sos.help_view(false).unwrap().available, "scope");
        assert_eq!(sos.party_create(false).unwrap_err().code, "scope");
        assert_eq!(mock.connections(), n);
        assert!(s.is_signed_in(), "403 is not a sign-out");
    }

    #[test]
    fn help_view_is_shaped_without_ids_or_vitals() {
        let h = help(Some(&call("c1", true, true)), &[call("c2", false, true), call("c3", false, false), call("../x", false, true)]);
        let (_mock, s) = signed_in(vec![Reply::json(200, &env(&h))]);
        let sos = sos(&s, SosConfig::default());
        let v = sos.help_view(false).unwrap();
        assert_eq!(v.available, "on");
        assert_eq!(v.mine.as_ref().unwrap().id, "c1");
        let ids: Vec<&str> = v.calls.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["c2", "c3"], "crafted ids dropped");
        let open = &v.calls[0];
        assert_eq!((open.kind, open.kind_label, open.seconds_left), ("medic", "Medic", Some(25 * 60)));
        assert_eq!(open.on_it, ["Toad"]);
        assert_eq!(open.shard.as_deref(), Some("pub_euw1b_1234_100"));
        let closed = &v.calls[1];
        assert!(!closed.open && closed.shard.is_none() && closed.handle.is_none());
        assert_eq!((closed.closed_why, closed.seconds_left), (Some("cancelled"), Some(0)));
        assert_clean_window(&v);
    }

    #[test]
    fn party_actions_resolve_references_and_drive_the_beat() {
        let w = |done: &str, in_party: bool| env(&format!(r#"{{"done":"{done}","state":{}}}"#, state(in_party, 5000)));
        let (mock, s) = signed_in(vec![
            Reply::json(200, &env(&state(true, 5000))),
            Reply::json(200, &w("changed", true)),
            Reply::json(200, &w("out", true)),
            Reply::json(200, &w("let-in", true)),
            Reply::json(200, &w("left", false)),
            Reply::json(404, OFF),
        ]);
        // Slow beats, so no beat takes a scripted answer meant for a write.
        let slow = crate::party::PartyConfig { min_beat: Duration::from_secs(20), max_beat: Duration::from_secs(20), ..fast() };
        let party = Party::new(Some(s.clone()), || false, |_| {}, slow);
        let sos = Sos::new(Arc::new(s.clone()), game, party, Some(&s), SosConfig::default());
        let v = sos.party_view(false).unwrap();
        assert_clean_window(&v);
        assert!(sos.party().beating(), "in a party: the beat runs");
        let wing = v.party.as_ref().unwrap().members[1].member.clone();
        assert_eq!(sos.party_member(&wing, "lead", None).unwrap().message, "Done.");
        // Bad actions and references: refused before any request.
        let n = mock.requests().iter().filter(|r| !r.starts_with("PUT")).count();
        for (m, a, q) in [(wing.as_str(), "squad", Some("G")), (wing.as_str(), "boss", None), (M2, "lead", None), ("m1", "lead", None)] {
            assert_eq!(sos.party_member(m, a, q).unwrap_err(), UiError::invalid(), "{m} {a}");
        }
        assert_eq!(sos.party_take_out(M2).unwrap_err(), UiError::invalid());
        assert_eq!(sos.party_answer("../x", true).unwrap_err(), UiError::invalid());
        assert_eq!(sos.party_join("nope").unwrap_err().code, "invalid");
        assert_eq!(mock.requests().iter().filter(|r| !r.starts_with("PUT")).count(), n);
        assert_eq!(sos.party_take_out(&wing).unwrap().message, "Taken out of the party.");
        assert_eq!(sos.party_answer("ask_1", true).unwrap().message, "Let in.");
        assert_eq!(sos.party_leave().unwrap().message, "You left the party.");
        assert_eq!(sos.party().live_threads(), 0, "left: no beat thread");
        let reqs: Vec<String> = mock.requests().into_iter().filter(|r| !r.starts_with("PUT")).skip(1).collect();
        assert!(reqs[1].starts_with(&format!("PATCH /api/desktop/party/members/{M2} ")), "{}", reqs[1]);
        assert!(reqs[1].ends_with(r#"{"leader":true}"#));
        assert!(reqs[2].starts_with(&format!("DELETE /api/desktop/party/members/{M2} ")));
        assert!(reqs[3].starts_with("POST /api/desktop/party/asks/ask_1 ") && reqs[3].ends_with(r#"{"yes":true}"#));
        assert!(reqs[4].starts_with("POST /api/desktop/party/leave "));
        // Off on ASOP: the view says so and the beat stays stopped.
        assert_eq!(sos.party_join("7k2-qmx").unwrap_err().code, "off");
        assert_eq!(sos.party_view(false).unwrap().available, "off");
        assert_eq!(sos.party().live_threads(), 0);
    }

    #[test]
    fn text_cleaning_and_times() {
        assert_eq!(clean_text("  Port   Olisar\n<b>  "), "Port Olisar b");
        assert_eq!(clean_text("ARC-L1 #3 (Wide Forest)"), "ARC-L1 #3 (Wide Forest)");
        assert_eq!(clean_text(&"é".repeat(100)).chars().count(), 60);
        assert_eq!(clean_text("a\"b;c{}"), "abc");
        assert_eq!(iso_ms("1970-01-01T00:00:00.000Z"), Some(0));
        assert_eq!(iso_ms("2026-12-03T20:15:00.000Z"), Some(1_796_328_900_000));
        assert_eq!(iso_ms("2026-12-03T20:15:00Z"), Some(1_796_328_900_000));
        assert_eq!(iso_ms("2026-12-03T20:15:00.5Z"), Some(1_796_328_900_500));
        for bad in ["", "2026-12-03", "2026-13-03T20:15:00Z", "2026-12-03T20:15:00+01:00", "x026-12-03T20:15:00Z"] {
            assert_eq!(iso_ms(bad), None, "{bad}");
        }
        assert_eq!(seconds_left("2026-12-03T20:40:00.000Z", "2026-12-03T20:15:00.000Z"), Some(1500));
        assert_eq!(seconds_left("2026-12-03T20:00:00.000Z", "2026-12-03T20:15:00.000Z"), Some(0));
    }
}
