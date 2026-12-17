//! What the main window's ASOP views get over IPC, and the checks on what
//! they send.
//!
//! - Every id from the UI is checked here ([`plain_id`]) before any request
//!   is built; a role key must be 1-64 printable characters. Nothing the UI
//!   sends ever becomes part of a URL unchecked.
//! - Answers are re-shaped into small view types that carry only what the
//!   window shows: no token (the token never leaves [`crate::session`]), no
//!   Discord user ids, no website links (the window cannot open them).
//! - Lists are filtered to the selected ASOP server.
//! - Errors become a [`UiError`]: a short code and a sentence. Never ASOP's
//!   free text, a URL or a body.
//!
//! The data comes from a [`Source`]: the signed-in [`Session`] in the app;
//! tests use a session on the loopback mock.

use crate::asop::{ApiError, IdempotencyKey};
use crate::contract::*;
use crate::session::Session;
use crate::settings::plain_id;
use crate::stream::{Notice, NoticeKind};
use serde::Serialize;

// ── Source ───────────────────────────────────────────────────────────────────

/// Where the views' data comes from: one method per ASOP call the views
/// make. Implemented by [`Session`] (the signed-in token, never exposed).
pub trait Source: Send + Sync {
    /// `GET /desktop/me`.
    fn me(&self) -> Result<Me, ApiError>;
    /// `GET /desktop/guilds`.
    fn guilds(&self) -> Result<Vec<Guild>, ApiError>;
    /// `GET /desktop/events`.
    fn events(&self) -> Result<EventsTab, ApiError>;
    /// `GET /desktop/jobs`.
    fn jobs(&self) -> Result<JobsTab, ApiError>;
    /// `GET /desktop/trades`.
    fn trades(&self) -> Result<TradesTab, ApiError>;
    /// `GET /desktop/loot`.
    fn loot(&self) -> Result<LootTab, ApiError>;
    /// `GET /desktop/roles`.
    fn roles(&self) -> Result<Roles, ApiError>;
    /// `GET /desktop/org-notices`.
    fn org_notices(&self) -> Result<OrgNotices, ApiError>;
    /// `GET /desktop/presence`.
    fn presence(&self) -> Result<Presence, ApiError>;
    /// `PUT …/rsvp`.
    fn put_rsvp(&self, guild: &str, event: &str, role: Option<&str>, tentative: bool) -> Result<(), ApiError>;
    /// `DELETE …/rsvp`.
    fn delete_rsvp(&self, guild: &str, event: &str) -> Result<(), ApiError>;
    /// `PUT …/waitlist`.
    fn put_waitlist(&self, guild: &str, event: &str, role: &str) -> Result<(), ApiError>;
    /// `DELETE …/waitlist`.
    fn delete_waitlist(&self, guild: &str, event: &str) -> Result<(), ApiError>;
    /// `POST …/jobs/{id}/take`.
    fn take_job(&self, guild: &str, job: &str, key: &IdempotencyKey) -> Result<WriteData, ApiError>;
    /// `POST …/jobs/{id}/leave`.
    fn leave_job(&self, guild: &str, job: &str, key: &IdempotencyKey) -> Result<WriteData, ApiError>;
    /// `POST …/loot/sessions/{id}/pick`.
    fn pick_loot(&self, guild: &str, session: &str, item: &str, key: &IdempotencyKey) -> Result<WriteData, ApiError>;
}

impl Source for Session {
    fn me(&self) -> Result<Me, ApiError> {
        self.call(|c, t| c.me(t))
    }
    fn guilds(&self) -> Result<Vec<Guild>, ApiError> {
        self.call(|c, t| c.guilds(t))
    }
    fn events(&self) -> Result<EventsTab, ApiError> {
        self.call(|c, t| c.events(t))
    }
    fn jobs(&self) -> Result<JobsTab, ApiError> {
        self.call(|c, t| c.jobs(t))
    }
    fn trades(&self) -> Result<TradesTab, ApiError> {
        self.call(|c, t| c.trades(t))
    }
    fn loot(&self) -> Result<LootTab, ApiError> {
        self.call(|c, t| c.loot(t))
    }
    fn roles(&self) -> Result<Roles, ApiError> {
        self.call(|c, t| c.roles(t))
    }
    fn org_notices(&self) -> Result<OrgNotices, ApiError> {
        self.call(|c, t| c.org_notices(t))
    }
    fn presence(&self) -> Result<Presence, ApiError> {
        self.call(|c, t| c.presence(t))
    }
    fn put_rsvp(&self, guild: &str, event: &str, role: Option<&str>, tentative: bool) -> Result<(), ApiError> {
        self.call(|c, t| c.put_rsvp(t, guild, event, role, tentative)).map(|_| ())
    }
    fn delete_rsvp(&self, guild: &str, event: &str) -> Result<(), ApiError> {
        self.call(|c, t| c.delete_rsvp(t, guild, event)).map(|_| ())
    }
    fn put_waitlist(&self, guild: &str, event: &str, role: &str) -> Result<(), ApiError> {
        self.call(|c, t| c.put_waitlist(t, guild, event, role)).map(|_| ())
    }
    fn delete_waitlist(&self, guild: &str, event: &str) -> Result<(), ApiError> {
        self.call(|c, t| c.delete_waitlist(t, guild, event)).map(|_| ())
    }
    fn take_job(&self, guild: &str, job: &str, key: &IdempotencyKey) -> Result<WriteData, ApiError> {
        self.call(|c, t| c.take_job(t, guild, job, key))
    }
    fn leave_job(&self, guild: &str, job: &str, key: &IdempotencyKey) -> Result<WriteData, ApiError> {
        self.call(|c, t| c.leave_job(t, guild, job, key))
    }
    fn pick_loot(&self, guild: &str, session: &str, item: &str, key: &IdempotencyKey) -> Result<WriteData, ApiError> {
        self.call(|c, t| c.pick_loot(t, guild, session, item, key))
    }
}

// ── Errors ───────────────────────────────────────────────────────────────────

/// An error the UI can show. `code` lets it pick a state (`signedOut` shows
/// the sign-in prompt); `message` is a plain sentence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UiError {
    /// `signedOut`, `scope`, `off`, `busy`, `refused`, `network`, `invalid`, `failed`.
    pub code: &'static str,
    /// What to tell the person.
    pub message: String,
}

impl UiError {
    fn new(code: &'static str, message: &str) -> Self {
        Self { code, message: message.to_owned() }
    }

    /// The UI sent something that is not acceptable.
    pub fn invalid() -> Self {
        Self::new("invalid", "That request was not valid.")
    }

    /// Something in the app itself failed (settings, a worker).
    pub fn failed(message: &str) -> Self {
        Self::new("failed", message)
    }
}

impl From<ApiError> for UiError {
    fn from(e: ApiError) -> Self {
        match e {
            ApiError::Unauthorized => Self::new("signedOut", "You are signed out. Sign in on Home."),
            ApiError::MissingScope => {
                Self::new("scope", "Your sign-in does not allow this. Sign out and sign in again on Home.")
            }
            ApiError::NotEnabled => Self::new("off", "This is switched off on ASOP for your server."),
            ApiError::RateLimited => Self::new("busy", "Too many requests. Try again in a minute."),
            ApiError::BadInput => Self::invalid(),
            ApiError::Transport(_) => Self::new("network", "Cannot reach ASOP. Check your connection."),
            ApiError::Refused { code: Some(c), .. } => Self::new(
                "refused",
                match c {
                    ErrorCode::JobFull => "That job is full.",
                    ErrorCode::AlreadyTaken => "Someone already took that.",
                    ErrorCode::NotOnCrew => "You are not on that crew.",
                    ErrorCode::NotYourTurn => "It is not your turn to pick yet.",
                    ErrorCode::Gone => "That is no longer there.",
                    ErrorCode::RateLimited => "Too many requests. Try again in a minute.",
                    ErrorCode::Unavailable => "ASOP is busy. Try again shortly.",
                    ErrorCode::MissingScope => "Your sign-in does not allow this.",
                    ErrorCode::NotEnabled => "This is switched off on ASOP for your server.",
                    _ => "ASOP refused that.",
                },
            ),
            ApiError::Refused { status, code: None } if status >= 500 => {
                Self::new("network", "ASOP had a problem. Try again shortly.")
            }
            ApiError::Refused { .. } => Self::new("refused", "ASOP refused that."),
            ApiError::Blocked(_) | ApiError::Redirect(_) | ApiError::BadResponse => {
                Self::new("failed", "Unexpected answer from ASOP.")
            }
            ApiError::WrongState => Self::new("failed", "Not possible right now."),
        }
    }
}

/// Result of a view call.
pub type UiResult<T> = Result<T, UiError>;

fn id(s: &str) -> UiResult<&str> {
    if plain_id(s) {
        Ok(s)
    } else {
        Err(UiError::invalid())
    }
}

/// Whether a role key is acceptable: 1-64 characters, none of them control
/// characters. (It goes in a JSON body, never in a URL.)
pub fn role_ok(s: &str) -> bool {
    (1..=64).contains(&s.chars().count()) && !s.chars().any(char::is_control)
}

/// The server filter: rows of other servers are dropped. `None` shows all.
#[derive(Debug, Clone, Default)]
pub struct Filter {
    /// Selected server id.
    pub guild: Option<String>,
    /// Its ally tag, when known (loot wins carry only a tag).
    pub tag: Option<String>,
}

impl Filter {
    /// A filter for one server.
    pub fn new(guild: Option<&str>, tag: Option<&str>) -> Self {
        Self { guild: guild.map(str::to_owned), tag: tag.map(str::to_owned) }
    }

    fn keeps(&self, guild_id: &str) -> bool {
        self.guild.as_deref().is_none_or(|g| g == guild_id)
    }

    fn keeps_tag(&self, tag: &str) -> bool {
        match (&self.guild, &self.tag) {
            (None, _) => true,
            (Some(_), Some(t)) => t == tag,
            // Selected, tag unknown: cannot tell, keep (each row shows its tag).
            (Some(_), None) => true,
        }
    }
}

/// A short "done" line for a write.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Done {
    /// What to show on the result line.
    pub message: String,
}

impl Done {
    fn new(m: &str) -> Self {
        Self { message: m.to_owned() }
    }
    fn with_ref(m: &str, w: &WriteData) -> Self {
        Self { message: format!("{m} Ref {}.", w.audit_ref) }
    }
}

// ── Servers ──────────────────────────────────────────────────────────────────

/// The person's ASOP servers.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuildList {
    /// The server the window shows (`None` only when there is none).
    pub selected: Option<String>,
    /// Every server.
    pub guilds: Vec<GuildItem>,
}

/// One server.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuildItem {
    /// Server id.
    pub id: String,
    /// Server name.
    pub name: String,
    /// Ally tag, when known.
    pub tag: Option<String>,
    /// The person's name there: server nickname, else Discord username.
    pub profile_name: String,
}

/// `GET /desktop/guilds` plus `GET /desktop/me` (tags and the username). If
/// the guild list is refused, the servers from `/me` are used.
pub fn guild_list(src: &(impl Source + ?Sized), stored: Option<&str>) -> UiResult<GuildList> {
    let me = src.me();
    let guilds = src.guilds();
    let (username, access) = match &me {
        Ok(m) => (m.username.clone(), m.access.clone()),
        Err(_) => (String::new(), Vec::new()),
    };
    let tag_of = |g: &str| access.iter().find(|a| a.guild_id == g).map(|a| a.tag.clone()).filter(|t| !t.is_empty());
    let items: Vec<GuildItem> = match guilds {
        Ok(list) => list
            .into_iter()
            .filter(|g| plain_id(&g.guild_id))
            .map(|g| GuildItem {
                tag: tag_of(&g.guild_id),
                profile_name: g
                    .nickname
                    .as_deref()
                    .map(str::trim)
                    .filter(|n| !n.is_empty())
                    .unwrap_or(&username)
                    .to_owned(),
                id: g.guild_id,
                name: g.name,
            })
            .collect(),
        Err(e) => {
            if me.is_err() {
                return Err(e.into());
            }
            access
                .iter()
                .filter(|a| plain_id(&a.guild_id))
                .map(|a| GuildItem {
                    id: a.guild_id.clone(),
                    name: a.name.clone(),
                    tag: Some(a.tag.clone()).filter(|t| !t.is_empty()),
                    profile_name: username.clone(),
                })
                .collect()
        }
    };
    let selected = stored
        .filter(|s| items.iter().any(|g| g.id == *s))
        .map(str::to_owned)
        .or_else(|| items.first().map(|g| g.id.clone()));
    Ok(GuildList { selected, guilds: items })
}

// ── Events ───────────────────────────────────────────────────────────────────

/// The Events view.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventsView {
    /// ASOP's clock.
    pub server_now: String,
    /// Discord could not list every server.
    pub servers_unavailable: bool,
    /// Events of the selected server, soonest first (ASOP's order).
    pub events: Vec<EventItem>,
}

/// One event.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventItem {
    /// Event id.
    pub id: String,
    /// The server whose copy this is (writes go there).
    pub guild_id: String,
    /// Title.
    pub name: String,
    /// Hosting server's name and tag.
    pub host_name: String,
    /// Hosting server's tag.
    pub host_tag: String,
    /// Shared by an ally (hosted by another server).
    pub ally: bool,
    /// Start (ISO 8601).
    pub start_time: String,
    /// End, if set.
    pub end_time: Option<String>,
    /// Phase.
    pub phase: EventPhase,
    /// Where to meet.
    pub muster_point: Option<String>,
    /// Short briefing.
    pub briefing_summary: Option<String>,
    /// Voice channels.
    pub vc_names: Vec<String>,
    /// Signed up.
    pub yes: i64,
    /// Maybe.
    pub maybe: i64,
    /// Places, if limited.
    pub slots: Option<i64>,
    /// Roles.
    pub roles: Vec<EventRole>,
    /// The person's own sign-up.
    pub mine: EventMine,
    /// Whether the person may change their sign-up.
    pub can_change: bool,
}

/// Shape the events tab for the window.
pub fn events_view(tab: EventsTab, f: &Filter) -> EventsView {
    EventsView {
        server_now: tab.server_now,
        servers_unavailable: tab.servers_unavailable,
        events: tab
            .events
            .into_iter()
            .filter_map(|mut e| {
                // Shown under every server it is in (an ally's event shared into the
                // selected server, even when the person is also in the host); sign-ups
                // then go through the selected server, as on the website.
                let shown_in = if e.guild_ids.is_empty() { std::slice::from_ref(&e.guild_id) } else { &e.guild_ids[..] };
                let here = match f.guild.as_deref() {
                    None => e.guild_id.clone(),
                    Some(g) => shown_in.iter().find(|id| *id == g)?.clone(),
                };
                e.guild_id = here;
                Some(e)
            })
            .map(|e| EventItem {
                ally: e.host_guild_id != e.guild_id,
                id: e.id,
                guild_id: e.guild_id,
                name: e.name,
                host_name: e.host_name,
                host_tag: e.host_tag,
                start_time: e.start_time,
                end_time: e.end_time,
                phase: e.phase,
                muster_point: e.muster_point,
                briefing_summary: e.briefing_summary,
                vc_names: e.vc_names,
                yes: e.yes,
                maybe: e.maybe,
                slots: e.slots,
                roles: e.roles,
                mine: e.mine,
                can_change: e.can_change,
            })
            .collect(),
    }
}

/// `GET /desktop/events`, shaped.
pub fn events(src: &(impl Source + ?Sized), f: &Filter) -> UiResult<EventsView> {
    Ok(events_view(src.events()?, f))
}

/// Sign up (`tentative` = maybe), optionally for a role.
pub fn rsvp(src: &(impl Source + ?Sized), guild: &str, event: &str, role: Option<&str>, tentative: bool) -> UiResult<Done> {
    let (g, e) = (id(guild)?, id(event)?);
    if role.is_some_and(|r| !role_ok(r)) {
        return Err(UiError::invalid());
    }
    src.put_rsvp(g, e, role, tentative)?;
    Ok(Done::new(if tentative { "Marked as maybe." } else { "Signed up." }))
}

/// Withdraw a sign-up.
pub fn unrsvp(src: &(impl Source + ?Sized), guild: &str, event: &str) -> UiResult<Done> {
    let (g, e) = (id(guild)?, id(event)?);
    src.delete_rsvp(g, e)?;
    Ok(Done::new("Sign-up withdrawn."))
}

/// Join a role's waitlist.
pub fn waitlist_join(src: &(impl Source + ?Sized), guild: &str, event: &str, role: &str) -> UiResult<Done> {
    let (g, e) = (id(guild)?, id(event)?);
    if !role_ok(role) {
        return Err(UiError::invalid());
    }
    src.put_waitlist(g, e, role)?;
    Ok(Done::new("On the waitlist."))
}

/// Leave the waitlist.
pub fn waitlist_leave(src: &(impl Source + ?Sized), guild: &str, event: &str) -> UiResult<Done> {
    let (g, e) = (id(guild)?, id(event)?);
    src.delete_waitlist(g, e)?;
    Ok(Done::new("Left the waitlist."))
}

// ── Jobs ─────────────────────────────────────────────────────────────────────

/// The Jobs view.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JobsView {
    /// ASOP's clock.
    pub server_now: String,
    /// Discord could not list every server.
    pub servers_unavailable: bool,
    /// Open jobs.
    pub open: Vec<JobItem>,
    /// Jobs the person posted.
    pub posted: Vec<JobItem>,
    /// Jobs the person crews.
    pub crewing: Vec<JobItem>,
}

/// One job.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JobItem {
    /// Job id.
    pub id: String,
    /// Server id (writes go there).
    pub guild_id: String,
    /// Server tag.
    pub guild_tag: String,
    /// Kind.
    pub kind: JobKind,
    /// Title.
    pub title: String,
    /// Reward text.
    pub reward: Option<String>,
    /// Where.
    pub location: Option<String>,
    /// When (free text).
    pub when_text: Option<String>,
    /// Crew places.
    pub slots: i64,
    /// Places taken.
    pub taken: i64,
    /// Poster's name.
    pub poster: String,
    /// Status.
    pub status: JobStatus,
    /// Expiry.
    pub expires_at: String,
    /// Crew names.
    pub crew: Vec<String>,
    /// The person's relation to it.
    pub mine: JobMine,
    /// ASOP says the person may take it.
    pub can_take: bool,
}

fn job_item(j: JobRow) -> JobItem {
    JobItem {
        id: j.id,
        guild_id: j.guild_id,
        guild_tag: j.guild_tag,
        kind: j.kind,
        title: j.title,
        reward: j.reward,
        location: j.location,
        when_text: j.when_text,
        slots: j.slots,
        taken: j.taken,
        poster: j.poster.username,
        status: j.status,
        expires_at: j.expires_at,
        crew: j.crew.into_iter().map(|p| p.username).collect(),
        mine: j.mine,
        can_take: j.can_take,
    }
}

/// Shape the jobs tab for the window.
pub fn jobs_view(tab: JobsTab, f: &Filter) -> JobsView {
    let keep = |v: Vec<JobRow>| v.into_iter().filter(|j| f.keeps(&j.guild_id)).map(job_item).collect();
    JobsView {
        server_now: tab.meta.server_now,
        servers_unavailable: tab.meta.servers_unavailable,
        open: keep(tab.open),
        posted: keep(tab.posted),
        crewing: keep(tab.crewing),
    }
}

/// `GET /desktop/jobs`, shaped.
pub fn jobs(src: &(impl Source + ?Sized), f: &Filter) -> UiResult<JobsView> {
    Ok(jobs_view(src.jobs()?, f))
}

/// Take a job (a fresh idempotency key per call).
pub fn job_take(src: &(impl Source + ?Sized), guild: &str, job: &str) -> UiResult<Done> {
    let (g, j) = (id(guild)?, id(job)?);
    let key = IdempotencyKey::random();
    let w = src.take_job(g, j, &key)?;
    Ok(Done::with_ref("Taken.", &w))
}

/// Leave a job's crew.
pub fn job_leave(src: &(impl Source + ?Sized), guild: &str, job: &str) -> UiResult<Done> {
    let (g, j) = (id(guild)?, id(job)?);
    let key = IdempotencyKey::random();
    let w = src.leave_job(g, j, &key)?;
    Ok(Done::with_ref("Left the crew.", &w))
}

// ── Market ───────────────────────────────────────────────────────────────────

/// The Market view.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TradesView {
    /// ASOP's clock.
    pub server_now: String,
    /// Discord could not list every server.
    pub servers_unavailable: bool,
    /// Requests to the person.
    pub incoming: Vec<TradeItem>,
    /// The person's requests.
    pub outgoing: Vec<TradeItem>,
    /// Incoming still waiting for an answer (in this server).
    pub pending_incoming: i64,
    /// Unread messages (in this server).
    pub unread_total: i64,
}

/// One trade.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TradeItem {
    /// Trade id.
    pub trade_id: String,
    /// Item.
    pub item_name: String,
    /// Quantity.
    pub quantity_requested: f64,
    /// The other person's name.
    pub other: String,
    /// Status.
    pub status: TradeStatus,
    /// Last change.
    pub updated_at: String,
    /// Unread messages.
    pub unread: i64,
    /// Last message.
    pub last_message_at: Option<String>,
}

/// Shape the trades tab for the window.
pub fn trades_view(tab: TradesTab, f: &Filter) -> TradesView {
    let keep = |v: Vec<TradeRow>| -> Vec<TradeItem> {
        v.into_iter()
            .filter(|r| f.keeps(&r.guild_id))
            .map(|r| TradeItem {
                trade_id: r.trade_id,
                item_name: r.item_name,
                quantity_requested: r.quantity_requested,
                other: r.other.username,
                status: r.status,
                updated_at: r.updated_at,
                unread: r.unread,
                last_message_at: r.last_message_at,
            })
            .collect()
    };
    let incoming = keep(tab.incoming);
    let outgoing = keep(tab.outgoing);
    let pending_incoming = incoming.iter().filter(|t| t.status == TradeStatus::Pending).count() as i64;
    let unread_total = incoming.iter().chain(&outgoing).map(|t| t.unread.max(0)).sum();
    TradesView {
        server_now: tab.meta.server_now,
        servers_unavailable: tab.meta.servers_unavailable,
        incoming,
        outgoing,
        pending_incoming,
        unread_total,
    }
}

/// `GET /desktop/trades`, shaped.
pub fn trades(src: &(impl Source + ?Sized), f: &Filter) -> UiResult<TradesView> {
    Ok(trades_view(src.trades()?, f))
}

// ── Loot ─────────────────────────────────────────────────────────────────────

/// The Loot view.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LootView {
    /// ASOP's clock.
    pub server_now: String,
    /// Discord could not list every server.
    pub servers_unavailable: bool,
    /// Open picking sessions.
    pub drafts: Vec<DraftView>,
    /// The person's wins.
    pub wins: Vec<WinItem>,
    /// The last finished or open session.
    pub last_op: Option<OpView>,
    /// Wins not yet handed over (managers only).
    pub undelivered: Vec<UndeliveredItem>,
}

/// One open picking session.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftView {
    /// Session id.
    pub session_id: String,
    /// Server id (picks go there).
    pub guild_id: String,
    /// Server tag.
    pub guild_tag: String,
    /// Event it belongs to.
    pub event_name: Option<String>,
    /// The person may pick now.
    pub my_turn: bool,
    /// Picks before the person's turn.
    pub picks_before_me: Option<i64>,
    /// Round.
    pub round: i64,
    /// Rounds.
    pub total_rounds: i64,
    /// Items left in all.
    pub items_left_count: i64,
    /// Items left (first ones).
    pub items_left: Vec<DraftItem>,
}

/// One win.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WinItem {
    /// Item.
    pub item_name: String,
    /// Quantity.
    pub quantity: i64,
    /// Server tag.
    pub guild_tag: String,
    /// Event.
    pub event_name: Option<String>,
    /// Handed over.
    pub delivered: Option<bool>,
    /// When it was won.
    pub assigned_at: Option<String>,
}

/// The last session.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OpView {
    /// Server tag.
    pub guild_tag: String,
    /// Event.
    pub event_name: Option<String>,
    /// Status.
    pub status: LootOpStatus,
    /// Finished at.
    pub completed_at: Option<String>,
    /// Who got what.
    pub rows: Vec<OpRow>,
    /// Rows not listed.
    pub more: i64,
}

/// One row of the last session.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OpRow {
    /// Item.
    pub item_name: String,
    /// Quantity.
    pub quantity: i64,
    /// Winner's name.
    pub winner: Option<String>,
    /// The person won it.
    pub mine: bool,
    /// Handed over.
    pub delivered: Option<bool>,
}

/// One undelivered win.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UndeliveredItem {
    /// Item.
    pub item_name: String,
    /// Quantity.
    pub quantity: i64,
    /// Event.
    pub event_name: Option<String>,
    /// Winner's name.
    pub winner: String,
    /// When.
    pub assigned_at: String,
}

/// Shape the loot tab for the window.
pub fn loot_view(tab: LootTab, f: &Filter) -> LootView {
    LootView {
        server_now: tab.meta.server_now,
        servers_unavailable: tab.meta.servers_unavailable,
        drafts: tab
            .drafts
            .into_iter()
            .filter(|d| f.keeps(&d.guild_id))
            .map(|d| DraftView {
                session_id: d.session_id,
                guild_id: d.guild_id,
                guild_tag: d.guild_tag,
                event_name: d.event_name,
                my_turn: d.my_turn,
                picks_before_me: d.picks_before_me,
                round: d.round,
                total_rounds: d.total_rounds,
                items_left_count: d.items_left_count,
                items_left: d.items_left,
            })
            .collect(),
        wins: tab
            .wins
            .into_iter()
            .filter(|w| f.keeps_tag(&w.guild_tag))
            .map(|w| WinItem {
                item_name: w.row.item_name,
                quantity: w.row.quantity,
                guild_tag: w.guild_tag,
                event_name: w.event_name,
                delivered: w.row.delivered,
                assigned_at: w.row.assigned_at,
            })
            .collect(),
        last_op: tab.last_op.filter(|o| f.keeps(&o.guild_id)).map(|o| OpView {
            guild_tag: o.guild_tag,
            event_name: o.event_name,
            status: o.status,
            completed_at: o.completed_at,
            rows: o
                .rows
                .into_iter()
                .map(|r| OpRow {
                    item_name: r.item_name,
                    quantity: r.quantity,
                    winner: r.winner.map(|p| p.username),
                    mine: r.mine,
                    delivered: r.delivered,
                })
                .collect(),
            more: o.more,
        }),
        undelivered: if tab.can_see_undelivered {
            tab.undelivered
                .into_iter()
                .filter(|u| f.keeps(&u.guild_id))
                .map(|u| UndeliveredItem {
                    item_name: u.item_name,
                    quantity: u.quantity,
                    event_name: u.event_name,
                    winner: u.winner.username,
                    assigned_at: u.assigned_at,
                })
                .collect()
        } else {
            Vec::new()
        },
    }
}

/// `GET /desktop/loot`, shaped.
pub fn loot(src: &(impl Source + ?Sized), f: &Filter) -> UiResult<LootView> {
    Ok(loot_view(src.loot()?, f))
}

/// Pick an item in a session (a fresh idempotency key per call).
pub fn loot_pick(src: &(impl Source + ?Sized), guild: &str, session: &str, item: &str) -> UiResult<Done> {
    let (g, s, i) = (id(guild)?, id(session)?, id(item)?);
    let key = IdempotencyKey::random();
    let w = src.pick_loot(g, s, i, &key)?;
    Ok(Done::with_ref("Picked.", &w))
}

// ── Roles, notices ───────────────────────────────────────────────────────────

/// The person's roles in the selected server (names only).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RolesView {
    /// Discord could not list every server.
    pub servers_unavailable: bool,
    /// Role names.
    pub roles: Vec<String>,
}

/// Shape the roles answer for the window.
pub fn roles_view(r: Roles, f: &Filter) -> RolesView {
    RolesView {
        servers_unavailable: r.servers_unavailable,
        roles: r
            .servers
            .into_iter()
            .filter(|s| f.keeps(&s.guild_id))
            .flat_map(|s| s.roles.into_iter().map(|r| r.name))
            .collect(),
    }
}

/// `GET /desktop/roles`, shaped.
pub fn roles(src: &(impl Source + ?Sized), f: &Filter) -> UiResult<RolesView> {
    Ok(roles_view(src.roles()?, f))
}

/// Org notices of the selected server.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NoticesView {
    /// ASOP's clock.
    pub server_now: String,
    /// Discord could not list every server.
    pub servers_unavailable: bool,
    /// One per server shown.
    pub notices: Vec<NoticeItem>,
}

/// One server's notice.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NoticeItem {
    /// Tag (else name).
    pub tag: String,
    /// Server name.
    pub name: String,
    /// Notice text.
    pub notice: Option<String>,
    /// Shown until.
    pub notice_until: Option<String>,
    /// Hangout.
    pub hangout: Option<String>,
}

/// Shape the notices answer for the window.
pub fn notices_view(n: OrgNotices, f: &Filter) -> NoticesView {
    NoticesView {
        server_now: n.server_now,
        servers_unavailable: n.servers_unavailable,
        notices: n
            .servers
            .into_iter()
            .filter(|s| f.keeps(&s.guild_id))
            .map(|s| NoticeItem { tag: s.tag, name: s.name, notice: s.notice, notice_until: s.notice_until, hangout: s.hangout })
            .collect(),
    }
}

/// `GET /desktop/org-notices`, shaped.
pub fn notices(src: &(impl Source + ?Sized), f: &Filter) -> UiResult<NoticesView> {
    Ok(notices_view(src.org_notices()?, f))
}

// ── Online players ───────────────────────────────────────────────────────────

/// Most players the window lists (the rest are counted in `more`).
pub const PLAYERS_MAX: usize = 50;

/// Who is in game now in the selected server (players who share it).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayersView {
    /// ASOP's clock.
    pub server_now: String,
    /// Discord could not list every server (the list may be short).
    pub servers_unavailable: bool,
    /// Whether the reader shares being in game (off = "Show me as offline").
    pub me_sharing: bool,
    /// Players in game, longest in game first.
    pub players: Vec<PlayerItem>,
    /// Players left out past [`PLAYERS_MAX`].
    pub more: usize,
}

/// One player in game. Never their Discord id.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayerItem {
    /// Their name in a shared server.
    pub name: String,
    /// RSI handle, only as verified by ASOP.
    pub rsi_handle: Option<String>,
    /// In game since.
    pub since: Option<String>,
}

/// Shape the presence answer for the window: only players in the selected
/// server (by its tag), no Discord ids, at most [`PLAYERS_MAX`].
pub fn players_view(p: Presence, f: &Filter) -> PlayersView {
    let mut players: Vec<PlayerItem> = p
        .players
        .into_iter()
        .filter(|x| x.guild_tags.iter().any(|t| f.keeps_tag(t)) || f.guild.is_none())
        .map(|x| PlayerItem {
            name: x.username,
            rsi_handle: x.rsi_handle.filter(|h| !h.trim().is_empty()),
            since: x.since,
        })
        .collect();
    // ISO-8601 UTC times sort as text; unknown "since" last.
    players.sort_by(|a, b| match (&a.since, &b.since) {
        (Some(x), Some(y)) => x.cmp(y),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
    });
    let more = players.len().saturating_sub(PLAYERS_MAX);
    players.truncate(PLAYERS_MAX);
    PlayersView {
        server_now: p.server_now,
        servers_unavailable: p.servers_unavailable,
        me_sharing: p.me.sharing,
        players,
        more,
    }
}

/// `GET /desktop/presence`, shaped.
pub fn players(src: &(impl Source + ?Sized), f: &Filter) -> UiResult<PlayersView> {
    Ok(players_view(src.presence()?, f))
}

// ── Push to the window ───────────────────────────────────────────────────────

/// What the app pushes to an open main window (over a Tauri channel).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Push {
    /// Fetch these views again (`"all"` = every view).
    Refetch {
        /// View names.
        areas: Vec<&'static str>,
    },
    /// The sign-in state changed: read `auth_status` again.
    Auth,
    /// Show this view (a toast was clicked while the window was open).
    Open {
        /// View name (one of `notify::VIEWS`).
        view: &'static str,
    },
}

/// The push for an alert-stream notice, if any view shows that data.
pub fn push_for(n: &Notice) -> Option<Push> {
    if n.kinds.is_empty() {
        return Some(Push::Refetch { areas: vec!["all"] });
    }
    let mut areas = Vec::new();
    for k in &n.kinds {
        let add: &[&'static str] = match k {
            // Org notices share the events scope on ASOP.
            NoticeKind::Events => &["events", "notices", "home"],
            NoticeKind::Loot => &["loot", "home"],
            NoticeKind::Help => &["sos"],
            NoticeKind::Party => &["party"],
        };
        for a in add {
            if !areas.contains(a) {
                areas.push(*a);
            }
        }
    }
    (!areas.is_empty()).then_some(Push::Refetch { areas })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::tests::FAKE;
    use crate::asop::Client;
    use crate::auth::{MemoryStore, Token, TokenStore};
    use crate::testutil::{MockServer, Reply};

    const G1: &str = "1100000000000000919";
    const G2: &str = "1200000000000000777";

    fn ex(name: &str) -> String {
        let p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../contract/openapi/examples").join(name);
        std::fs::read_to_string(p).unwrap()
    }

    /// A signed-in session on the mock: the stored token is restored. The
    /// first scripted reply goes to the alert stream (a 403 ends it at once,
    /// keeping the session); the rest answer the calls in order.
    fn signed_in(replies: Vec<Reply>) -> (MockServer, Session) {
        let mut script = vec![Reply::json(403, r#"{"success":false,"error":"x","code":"missing_scope"}"#)];
        script.extend(replies);
        let mock = MockServer::start(script);
        let store = MemoryStore::default();
        store.save(&Token::parse(FAKE).unwrap()).unwrap();
        let s = Session::new(Client::for_loopback(mock.port()), Box::new(store), |_| {});
        s.restore().unwrap();
        assert!(crate::testutil::eventually(std::time::Duration::from_secs(5), || mock.connections() == 1));
        (mock, s)
    }

    fn signed_out() -> (MockServer, Session) {
        let mock = MockServer::start(vec![]);
        let s = Session::new(Client::for_loopback(mock.port()), Box::new(MemoryStore::default()), |_| {});
        (mock, s)
    }

    /// The JSON the window gets carries no token, no Discord user id and no
    /// website link.
    fn assert_clean<T: Serialize>(v: &T) {
        let json = serde_json::to_string(v).unwrap();
        for leak in [FAKE, "asopd_", "discordId", "1300000000000000", "1400000000000000", "webUrl", "http", "pickPath", "Bearer"] {
            assert!(!json.contains(leak), "{leak} in {json}");
        }
    }

    /// Request lines after the alert stream's.
    fn calls(mock: &MockServer) -> Vec<String> {
        mock.requests().iter().skip(1).map(|r| r.lines().next().unwrap_or("").to_owned()).collect()
    }

    fn f1() -> Filter {
        Filter::new(Some(G1), Some("F919"))
    }

    const OK_WRITE: &str = r#"{"success":true,"data":{"serverNow":"2026-12-03T20:15:00.000Z","auditRef":"R77"}}"#;
    const EV_WRITE: &str = r#"{"success":true,"data":{"id":"e1"}}"#;
    const BAD_IDS: [&str; 9] = ["", "../me", "g/1", "g?x=1", "g%2f", "g 1", "g#", "é", "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"];

    #[test]
    fn signed_out_calls_say_so_and_send_nothing() {
        let (mock, s) = signed_out();
        let f = f1();
        let errs = [
            events(&s, &f).unwrap_err(),
            jobs(&s, &f).unwrap_err(),
            trades(&s, &f).unwrap_err(),
            loot(&s, &f).unwrap_err(),
            roles(&s, &f).unwrap_err(),
            notices(&s, &f).unwrap_err(),
            guild_list(&s, None).unwrap_err(),
            job_take(&s, G1, "j1").unwrap_err(),
        ];
        for e in errs {
            assert_eq!(e.code, "signedOut");
        }
        assert_eq!(mock.connections(), 0);
    }

    #[test]
    fn every_write_refuses_bad_ids_before_sending() {
        let (mock, s) = signed_in(vec![]);
        let before = mock.connections();
        for bad in BAD_IDS {
            let errs = [
                rsvp(&s, bad, "e1", None, false),
                rsvp(&s, G1, bad, Some("pilot"), true),
                unrsvp(&s, bad, "e1"),
                unrsvp(&s, G1, bad),
                waitlist_join(&s, bad, "e1", "pilot"),
                waitlist_join(&s, G1, bad, "pilot"),
                waitlist_leave(&s, bad, "e1"),
                waitlist_leave(&s, G1, bad),
                job_take(&s, bad, "j1"),
                job_take(&s, G1, bad),
                job_leave(&s, bad, "j1"),
                job_leave(&s, G1, bad),
                loot_pick(&s, bad, "s1", "i1"),
                loot_pick(&s, G1, bad, "i1"),
                loot_pick(&s, G1, "s1", bad),
            ];
            for e in errs {
                assert_eq!(e.unwrap_err(), UiError::invalid(), "{bad:?}");
            }
        }
        // Role keys: printable, 1-64 characters.
        for bad in ["", "a\nb", "\u{0}", "tab\there", &"r".repeat(65)] {
            assert_eq!(rsvp(&s, G1, "e1", Some(bad), false).unwrap_err(), UiError::invalid(), "{bad:?}");
            assert_eq!(waitlist_join(&s, G1, "e1", bad).unwrap_err(), UiError::invalid(), "{bad:?}");
        }
        assert!(role_ok("Salvage crew") && role_ok("pilot") && role_ok(&"r".repeat(64)));
        assert_eq!(mock.connections(), before, "a refused input reached the network");
    }

    #[test]
    fn writes_send_the_right_requests_and_say_what_happened() {
        let (mock, s) = signed_in(vec![
            Reply::json(200, EV_WRITE),
            Reply::json(200, EV_WRITE),
            Reply::json(200, EV_WRITE),
            Reply::json(200, EV_WRITE),
            Reply::json(200, EV_WRITE),
            Reply::json(200, OK_WRITE),
            Reply::json(200, OK_WRITE),
            Reply::json(200, OK_WRITE),
        ]);
        let done = [
            rsvp(&s, G1, "e1", Some("Salvage crew"), false).unwrap(),
            rsvp(&s, G1, "e1", None, true).unwrap(),
            unrsvp(&s, G1, "e1").unwrap(),
            waitlist_join(&s, G1, "e1", "pilot").unwrap(),
            waitlist_leave(&s, G1, "e1").unwrap(),
            job_take(&s, G1, "j1").unwrap(),
            job_leave(&s, G2, "j_2").unwrap(),
            loot_pick(&s, G1, "s1", "i-9").unwrap(),
        ];
        let msgs: Vec<&str> = done.iter().map(|d| d.message.as_str()).collect();
        assert_eq!(
            msgs,
            [
                "Signed up.",
                "Marked as maybe.",
                "Sign-up withdrawn.",
                "On the waitlist.",
                "Left the waitlist.",
                "Taken. Ref R77.",
                "Left the crew. Ref R77.",
                "Picked. Ref R77."
            ]
        );
        for d in &done {
            assert_clean(d);
        }
        assert_eq!(
            calls(&mock),
            [
                format!("PUT /api/desktop/guilds/{G1}/events/e1/rsvp HTTP/1.1"),
                format!("PUT /api/desktop/guilds/{G1}/events/e1/rsvp HTTP/1.1"),
                format!("DELETE /api/desktop/guilds/{G1}/events/e1/rsvp HTTP/1.1"),
                format!("PUT /api/desktop/guilds/{G1}/events/e1/waitlist HTTP/1.1"),
                format!("DELETE /api/desktop/guilds/{G1}/events/e1/waitlist HTTP/1.1"),
                format!("POST /api/desktop/guilds/{G1}/jobs/j1/take HTTP/1.1"),
                format!("POST /api/desktop/guilds/{G2}/jobs/j_2/leave HTTP/1.1"),
                format!("POST /api/desktop/guilds/{G1}/loot/sessions/s1/pick HTTP/1.1"),
            ]
        );
        let reqs = mock.requests();
        assert!(reqs[1].ends_with(r#"{"role":"Salvage crew","tentative":false}"#), "{}", reqs[1]);
        assert!(reqs[2].ends_with(r#"{"role":null,"tentative":true}"#), "{}", reqs[2]);
        assert!(reqs[4].ends_with(r#"{"role":"pilot"}"#));
        assert!(reqs[8].ends_with(r#"{"itemId":"i-9"}"#));
        // Jobs and loot writes carry a fresh idempotency key each.
        let key = |r: &str| r.lines().find(|l| l.to_ascii_lowercase().starts_with("idempotency-key:")).map(str::to_owned);
        let keys: Vec<_> = [6, 7, 8].iter().map(|i| key(&reqs[*i]).expect("idempotency key")).collect();
        assert!(keys[0] != keys[1] && keys[1] != keys[2]);
    }

    #[test]
    fn refusals_become_plain_sentences() {
        let (_mock, s) = signed_in(vec![
            Reply::json(409, r#"{"success":false,"error":"Bob's job is full","code":"job_full"}"#),
            Reply::json(409, r#"{"success":false,"error":"x","code":"not_your_turn"}"#),
            Reply::json(403, r#"{"success":false,"error":"x","code":"missing_scope"}"#),
            Reply::json(404, r#"{"success":false,"error":"x","code":"not_enabled"}"#),
            Reply::json(500, "Bob"),
            Reply::json(401, "{}"),
        ]);
        let a = job_take(&s, G1, "j1").unwrap_err();
        assert_eq!((a.code, a.message.as_str()), ("refused", "That job is full."));
        let b = loot_pick(&s, G1, "s1", "i1").unwrap_err();
        assert_eq!((b.code, b.message.as_str()), ("refused", "It is not your turn to pick yet."));
        assert_eq!(events(&s, &f1()).unwrap_err().code, "scope");
        assert_eq!(trades(&s, &f1()).unwrap_err().code, "off");
        assert_eq!(jobs(&s, &f1()).unwrap_err().code, "network");
        assert_eq!(loot(&s, &f1()).unwrap_err().code, "signedOut");
        assert!(!s.is_signed_in(), "401 signs out");
        for e in [a, b] {
            assert!(!e.message.contains("Bob"));
        }
    }

    #[test]
    fn events_are_filtered_and_shaped() {
        let (mock, s) = signed_in(vec![Reply::json(200, &ex("events.json")), Reply::json(200, &ex("events.json"))]);
        let v = events(&s, &f1()).unwrap();
        assert!(!v.events.is_empty());
        assert!(v.events.iter().all(|e| e.guild_id == G1));
        let first = &v.events[0];
        assert_eq!(first.name, "Pyro salvage op");
        assert!(!first.ally);
        assert_eq!(first.mine.waitlist_place, Some(1));
        assert!(v.events.iter().any(|e| e.ally), "the ally-hosted event is marked");
        assert_clean(&v);
        let all = events(&s, &Filter::default()).unwrap();
        assert!(all.events.len() >= v.events.len());
        let other = events_view(serde_json::from_str::<Envelope<EventsTab>>(&ex("events.json")).unwrap().data, &Filter::new(Some("nope"), None));
        assert!(other.events.is_empty());
        assert_eq!(calls(&mock), ["GET /api/desktop/events?days=14 HTTP/1.1", "GET /api/desktop/events?days=14 HTTP/1.1"]);
        assert!(mock.requests().iter().skip(1).all(|r| r.contains(&format!("Bearer {FAKE}"))), "token sent to ASOP");
    }

    #[test]
    fn shared_events_show_under_every_server_they_are_in() {
        // An ally's event shared into G1, read by someone who is also in the host:
        // ASOP sees it through the host, and lists both servers in guildIds.
        let tab = || {
            let mut t = serde_json::from_str::<Envelope<EventsTab>>(&ex("events.json")).unwrap().data;
            let e = t.events.iter_mut().find(|e| e.host_guild_id != G1).expect("the example has an ally-hosted event");
            e.guild_id = e.host_guild_id.clone();
            e.guild_ids = vec![e.host_guild_id.clone(), G1.to_owned()];
            let (id, host) = (e.id.clone(), e.host_guild_id.clone());
            (t, id, host)
        };
        let (t, id, host) = tab();
        let v = events_view(t, &f1());
        let row = v.events.iter().find(|e| e.id == id).expect("shown under the server it is shared into");
        assert_eq!(row.guild_id, G1, "sign-ups go through the selected server");
        assert!(row.ally, "marked as shared by its host");
        // Also under the host, as the host's own.
        let (t, _, _) = tab();
        let v = events_view(t, &Filter::new(Some(&host), None));
        let row = v.events.iter().find(|e| e.id == id).expect("shown under the host");
        assert_eq!(row.guild_id, host);
        assert!(!row.ally);
        // All servers: once, through the server ASOP picked.
        let (t, _, _) = tab();
        let v = events_view(t, &Filter::default());
        assert_eq!(v.events.iter().filter(|e| e.id == id).count(), 1);
        assert_eq!(v.events.iter().find(|e| e.id == id).unwrap().guild_id, host);
        // A server it is not in: hidden.
        let (t, _, _) = tab();
        assert!(events_view(t, &Filter::new(Some("nope"), None)).events.iter().all(|e| e.id != id));
        // An ASOP without guildIds: the old one-server rule.
        let (mut t, _, _) = tab();
        for e in &mut t.events {
            e.guild_ids.clear();
        }
        assert!(events_view(t, &f1()).events.iter().all(|e| e.id != id));
    }

    #[test]
    fn jobs_trades_loot_are_filtered_and_shaped() {
        let (_mock, s) = signed_in(vec![
            Reply::json(200, &ex("jobs.json")),
            Reply::json(200, &ex("trades.json")),
            Reply::json(200, &ex("loot.json")),
        ]);
        let f = f1();
        let j = jobs(&s, &f).unwrap();
        assert!(j.open.iter().chain(&j.posted).chain(&j.crewing).all(|x| x.guild_id == G1));
        assert!(!j.open.is_empty());
        assert!(j.open.iter().all(|x| !x.poster.is_empty()));
        assert_clean(&j);
        let t = trades(&s, &f).unwrap();
        assert_eq!(t.pending_incoming, t.incoming.iter().filter(|x| x.status == TradeStatus::Pending).count() as i64);
        assert_clean(&t);
        let l = loot(&s, &f).unwrap();
        assert!(l.drafts.iter().all(|d| d.guild_id == G1));
        assert!(l.drafts.iter().any(|d| d.my_turn));
        assert!(l.wins.iter().all(|w| w.guild_tag == "F919"));
        assert_clean(&l);
        // Undelivered only for those allowed to see it.
        let mut tab: LootTab = serde_json::from_str::<Envelope<LootTab>>(&ex("loot.json")).unwrap().data;
        tab.can_see_undelivered = false;
        assert!(loot_view(tab, &Filter::default()).undelivered.is_empty());
    }

    #[test]
    fn online_players_for_the_selected_server_without_ids() {
        let body = r#"{"success":true,"data":{"serverNow":"2026-12-03T20:15:00.000Z","hiddenGuilds":0,"serversUnavailable":true,"me":{"sharing":false,"inGame":true},"players":[
            {"discordId":"1300000000000000001","username":"Late","rsiHandle":"LateOne","guildTags":["F919"],"since":"2026-12-03T20:10:00.000Z","lastSeen":"2026-12-03T20:14:00.000Z"},
            {"discordId":"1300000000000000002","username":"Early","rsiHandle":"  ","guildTags":["ALY","F919"],"since":"2026-12-03T18:00:00.000Z","lastSeen":"2026-12-03T20:14:00.000Z"},
            {"discordId":"1300000000000000003","username":"AllyOnly","rsiHandle":null,"guildTags":["ALY"],"since":"2026-12-03T19:00:00.000Z","lastSeen":"2026-12-03T20:14:00.000Z"},
            {"discordId":"1300000000000000004","username":"NoSince","rsiHandle":null,"guildTags":["F919"],"since":null,"lastSeen":"2026-12-03T20:14:00.000Z"}]}}"#;
        let (mock, s) = signed_in(vec![Reply::json(200, body)]);
        let p = players(&s, &f1()).unwrap();
        let names: Vec<&str> = p.players.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(names, ["Early", "Late", "NoSince"], "selected server only, longest in game first");
        assert_eq!(p.players[0].rsi_handle, None, "a blank handle is not shown");
        assert_eq!(p.players[1].rsi_handle.as_deref(), Some("LateOne"));
        assert!(p.servers_unavailable);
        assert!(!p.me_sharing);
        assert_eq!(p.more, 0);
        assert_clean(&p);
        assert_eq!(calls(&mock), ["GET /api/desktop/presence HTTP/1.1"]);
        // All servers: everyone. Another server: its tag only.
        let all = players_view(serde_json::from_str::<Envelope<Presence>>(body).unwrap().data, &Filter::default());
        assert_eq!(all.players.len(), 4);
        let ally = players_view(serde_json::from_str::<Envelope<Presence>>(body).unwrap().data, &Filter::new(Some(G2), Some("ALY")));
        assert_eq!(ally.players.iter().map(|x| x.name.as_str()).collect::<Vec<_>>(), ["Early", "AllyOnly"]);
    }

    #[test]
    fn online_players_are_capped() {
        let many: Vec<String> = (0..PLAYERS_MAX + 7)
            .map(|i| format!(r#"{{"discordId":"13000000000000{i:05}","username":"P{i}","rsiHandle":null,"guildTags":["F919"],"since":"2026-12-03T19:{:02}:00.000Z","lastSeen":"2026-12-03T20:14:00.000Z"}}"#, i % 60))
            .collect();
        let body = format!(
            r#"{{"serverNow":"2026-12-03T20:15:00.000Z","hiddenGuilds":0,"serversUnavailable":false,"me":{{"sharing":true,"inGame":false}},"players":[{}]}}"#,
            many.join(",")
        );
        let p = players_view(serde_json::from_str(&body).unwrap(), &f1());
        assert_eq!(p.players.len(), PLAYERS_MAX);
        assert_eq!(p.more, 7);
    }

    #[test]
    fn roles_and_notices_for_the_selected_server() {
        let roles_json = format!(
            r#"{{"success":true,"data":{{"serverNow":"2026-12-03T20:15:00.000Z","serversUnavailable":false,"servers":[{{"guildId":"{G1}","roles":[{{"id":"1500000000000000001","name":"Pilot"}}]}},{{"guildId":"{G2}","roles":[{{"id":"1500000000000000002","name":"Ally"}}]}}]}}}}"#
        );
        let notices_json = format!(
            r#"{{"success":true,"data":{{"serverNow":"2026-12-03T20:15:00.000Z","serversUnavailable":true,"servers":[{{"guildId":"{G1}","tag":"F919","name":"Fleet 919","notice":"Ops at 20:00","noticeUntil":null,"hangout":"Seraphim"}},{{"guildId":"{G2}","tag":"ALY","name":"Ally","notice":null,"noticeUntil":null,"hangout":null}}]}}}}"#
        );
        let (_mock, s) = signed_in(vec![Reply::json(200, &roles_json), Reply::json(200, &notices_json)]);
        let r = roles(&s, &f1()).unwrap();
        assert_eq!(r.roles, ["Pilot"]);
        let json = serde_json::to_string(&r).unwrap();
        assert!(!json.contains("150000"), "role ids are not sent to the window");
        assert_clean(&r);
        let n = notices(&s, &f1()).unwrap();
        assert_eq!(n.notices.len(), 1);
        assert_eq!(n.notices[0].notice.as_deref(), Some("Ops at 20:00"));
        assert!(n.servers_unavailable);
        assert_clean(&n);
    }

    #[test]
    fn guild_list_uses_nickname_else_username() {
        let me = format!(
            r#"{{"success":true,"data":{{"discordId":"1300000000000000001","username":"toadpilot","deviceId":"d1","scopes":["events:read"],"serversUnavailable":false,"access":[{{"guildId":"{G1}","name":"Fleet 919","tag":"F919","tier":"member","modules":{{"events":true,"loot":true,"jobs":true,"market":true}}}},{{"guildId":"{G2}","name":"Ally Corp","tag":"ALY","tier":"member","modules":{{"events":true,"loot":false,"jobs":false,"market":false}}}}]}}}}"#
        );
        // The second server has no nickname field at all (pinned contract shape);
        // a blank nickname counts as none; a crafted id is dropped.
        let guilds = format!(
            r#"{{"success":true,"data":[{{"guildId":"{G1}","name":"Fleet 919","canViewBlueprints":true,"sharing":false,"nickname":"Cmdr Toad"}},{{"guildId":"{G2}","name":"Ally Corp","canViewBlueprints":false,"sharing":false}},{{"guildId":"g3","name":"Blank","canViewBlueprints":false,"sharing":false,"nickname":"  "}},{{"guildId":"../x","name":"Evil","canViewBlueprints":false,"sharing":false}}]}}"#
        );
        let (mock, s) = signed_in(vec![Reply::json(200, &me), Reply::json(200, &guilds)]);
        let l = guild_list(&s, Some(G2)).unwrap();
        assert_eq!(l.selected.as_deref(), Some(G2));
        let names: Vec<(&str, &str, Option<&str>)> =
            l.guilds.iter().map(|g| (g.id.as_str(), g.profile_name.as_str(), g.tag.as_deref())).collect();
        assert_eq!(names, [(G1, "Cmdr Toad", Some("F919")), (G2, "toadpilot", Some("ALY")), ("g3", "toadpilot", None)]);
        assert_clean(&l);
        assert_eq!(calls(&mock), ["GET /api/desktop/me HTTP/1.1", "GET /api/desktop/guilds HTTP/1.1"]);

        // A stored selection that is gone falls back to the first server; the
        // guild list refused (no blueprints:read): servers come from /me.
        let (_m, s) = signed_in(vec![
            Reply::json(200, &me),
            Reply::json(403, r#"{"success":false,"error":"x","code":"missing_scope"}"#),
        ]);
        let l = guild_list(&s, Some("gone")).unwrap();
        assert_eq!(l.selected.as_deref(), Some(G1));
        assert_eq!(l.guilds.len(), 2);
        assert_eq!(l.guilds[0].profile_name, "toadpilot");
    }

    #[test]
    fn notices_from_the_stream_map_to_views() {
        let n = |kinds: Vec<NoticeKind>| push_for(&Notice { kinds });
        assert_eq!(n(vec![]), Some(Push::Refetch { areas: vec!["all"] }));
        assert_eq!(n(vec![NoticeKind::Events]), Some(Push::Refetch { areas: vec!["events", "notices", "home"] }));
        assert_eq!(n(vec![NoticeKind::Loot, NoticeKind::Events]), Some(Push::Refetch { areas: vec!["loot", "home", "events", "notices"] }));
        assert_eq!(n(vec![NoticeKind::Help, NoticeKind::Party]), Some(Push::Refetch { areas: vec!["sos", "party"] }));
        assert_eq!(serde_json::to_string(&Push::Open { view: "sos" }).unwrap(), r#"{"type":"open","view":"sos"}"#);
        assert_eq!(serde_json::to_string(&Push::Auth).unwrap(), r#"{"type":"auth"}"#);
        assert_eq!(
            serde_json::to_string(&Push::Refetch { areas: vec!["loot"] }).unwrap(),
            r#"{"type":"refetch","areas":["loot"]}"#
        );
    }
}
