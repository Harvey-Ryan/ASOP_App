//! Types for the ASOP desktop API, hand-written from the pinned contract
//! (`contract/openapi/desktop.json` and `desktop-tabs.json`, ASOP Terminal
//! v1.79.0). Only the routes the app uses are here.
//!
//! Rules that keep these in step with the contract (checked by the tests in
//! [`crate::contract_check`], which read the pinned JSON):
//! - every field the contract marks required is a plain field; a field that
//!   may be `null` is an `Option`;
//! - fields the contract does not require are `Option` + `#[serde(default)]`;
//! - unknown fields are ignored (ASOP may add fields at any time);
//! - string enums have an `Unknown` catch-all, so a new value on the server
//!   does not break an older app.
//!
//! Dates stay as the ISO 8601 strings ASOP sends. Nothing here is a secret:
//! the sign-in token lives in [`crate::auth::Token`], never in these types.

use serde::{Deserialize, Serialize};

/// `{ "success": true, "data": T }`, the shape of every OK answer.
#[derive(Debug, Clone, Deserialize)]
pub struct Envelope<T> {
    /// Always `true` on a 2xx answer.
    pub success: bool,
    /// The payload.
    pub data: T,
}

/// `{ "success": true }` with no data.
#[derive(Debug, Clone, Deserialize)]
pub struct OkAnswer {
    /// Always `true`.
    pub success: bool,
}

/// Machine-readable refusal codes (`ErrorEnvelope.code`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// The token lacks the route's scope.
    MissingScope,
    /// The server has this feature switched off.
    NotEnabled,
    /// Loot pick: not the reader's turn.
    NotYourTurn,
    /// Job is full.
    JobFull,
    /// Item or job already taken.
    AlreadyTaken,
    /// Not on the job's crew.
    NotOnCrew,
    /// The thing is gone.
    Gone,
    /// Too many requests.
    RateLimited,
    /// Bad request.
    BadRequest,
    /// Models: no model.
    NoModel,
    /// Temporarily unavailable.
    Unavailable,
    /// Models: not an uploader.
    NotUploader,
    /// A code this build does not know.
    #[serde(other)]
    Unknown,
}

/// `ErrorEnvelope`. Only the code is kept: the free-text `error` is never
/// read, so it can never end up in an app error, log or IPC answer.
#[derive(Debug, Clone, Deserialize)]
pub struct ErrorEnvelope {
    /// Always `false`.
    pub success: bool,
    /// Optional machine-readable code.
    #[serde(default)]
    pub code: Option<ErrorCode>,
}

// ── Sign-in ──────────────────────────────────────────────────────────────────

/// Body of `POST /desktop/device/start`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceStartBody {
    /// Shown to the person on the website's device list.
    pub label: String,
    /// App version.
    pub app_version: String,
}

/// Scopes a desktop token can carry (`Scope`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Serialize)]
pub enum Scope {
    /// `blueprints:read`
    #[serde(rename = "blueprints:read")]
    BlueprintsRead,
    /// `blueprints:write`
    #[serde(rename = "blueprints:write")]
    BlueprintsWrite,
    /// `alerts:read`
    #[serde(rename = "alerts:read")]
    AlertsRead,
    /// `events:read`
    #[serde(rename = "events:read")]
    EventsRead,
    /// `events:write`
    #[serde(rename = "events:write")]
    EventsWrite,
    /// `loot:read`
    #[serde(rename = "loot:read")]
    LootRead,
    /// `presence:read`
    #[serde(rename = "presence:read")]
    PresenceRead,
    /// `presence:write`
    #[serde(rename = "presence:write")]
    PresenceWrite,
    /// `market:read`
    #[serde(rename = "market:read")]
    MarketRead,
    /// `jobs:read`
    #[serde(rename = "jobs:read")]
    JobsRead,
    /// `jobs:write`
    #[serde(rename = "jobs:write")]
    JobsWrite,
    /// `loot:write`
    #[serde(rename = "loot:write")]
    LootWrite,
    /// `web:link`
    #[serde(rename = "web:link")]
    WebLink,
    /// `roles:read`
    #[serde(rename = "roles:read")]
    RolesRead,
    /// `help:read`
    #[serde(rename = "help:read")]
    HelpRead,
    /// `help:write`
    #[serde(rename = "help:write")]
    HelpWrite,
    /// `party:read`
    #[serde(rename = "party:read")]
    PartyRead,
    /// `party:write`
    #[serde(rename = "party:write")]
    PartyWrite,
    /// `models:read`
    #[serde(rename = "models:read")]
    ModelsRead,
    /// `models:write`
    #[serde(rename = "models:write")]
    ModelsWrite,
    /// A scope this build does not know.
    #[serde(other)]
    Unknown,
}

impl Scope {
    /// The wire name, e.g. `"alerts:read"`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BlueprintsRead => "blueprints:read",
            Self::BlueprintsWrite => "blueprints:write",
            Self::AlertsRead => "alerts:read",
            Self::EventsRead => "events:read",
            Self::EventsWrite => "events:write",
            Self::LootRead => "loot:read",
            Self::PresenceRead => "presence:read",
            Self::PresenceWrite => "presence:write",
            Self::MarketRead => "market:read",
            Self::JobsRead => "jobs:read",
            Self::JobsWrite => "jobs:write",
            Self::LootWrite => "loot:write",
            Self::WebLink => "web:link",
            Self::RolesRead => "roles:read",
            Self::HelpRead => "help:read",
            Self::HelpWrite => "help:write",
            Self::PartyRead => "party:read",
            Self::PartyWrite => "party:write",
            Self::ModelsRead => "models:read",
            Self::ModelsWrite => "models:write",
            Self::Unknown => "unknown",
        }
    }
}

/// `DeviceLinkStart`. The device code is wrapped in
/// [`crate::auth::DeviceCode`] straight away by the client.
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceLinkStart {
    /// Secret the app polls with.
    pub device_code: String,
    /// Code the person types or confirms on the website (`ABCD-EFGH`).
    pub user_code: String,
    /// The website's page for it. The app does NOT use this address; it
    /// builds its own from [`crate::net::ASOP_HOST`].
    pub verify_url: String,
    /// Seconds the code is valid.
    pub expires_in: i64,
    /// Seconds between polls.
    pub interval: i64,
}

impl std::fmt::Debug for DeviceLinkStart {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceLinkStart")
            .field("device_code", &"[redacted]")
            .field("user_code", &self.user_code)
            .field("expires_in", &self.expires_in)
            .field("interval", &self.interval)
            .finish()
    }
}

/// `DeviceToken`: the answer that carries the token. Never kept: the client
/// turns it into [`crate::auth::TokenGrant`] at once.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceToken {
    /// The bearer token (`asopd_…`).
    pub token: String,
    /// Device id on ASOP.
    pub device_id: String,
    /// Granted scopes.
    pub scopes: Vec<Scope>,
    /// Discord id (personal data: read, never stored or shown).
    pub discord_id: String,
    /// Display name.
    pub username: String,
}

impl std::fmt::Debug for DeviceToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DeviceToken([redacted])")
    }
}

// ── Account ──────────────────────────────────────────────────────────────────

/// Tier in a server (`Access.tier`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Tier {
    /// Manager.
    Manager,
    /// Event creator.
    Creator,
    /// Viewer.
    Viewer,
    /// Member.
    Member,
    /// Unknown tier.
    #[serde(other)]
    Unknown,
}

/// Module switches in one server (`Access.modules`).
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AccessModules {
    /// Events module on.
    pub events: bool,
    /// Loot module on.
    pub loot: bool,
    /// Job board on.
    pub jobs: bool,
    /// Marketplace on.
    pub market: bool,
}

/// `Access`: one ASOP server the person is in.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Access {
    /// Server id.
    pub guild_id: String,
    /// Server name.
    pub name: String,
    /// Ally tag.
    pub tag: String,
    /// The person's tier there.
    pub tier: Tier,
    /// Module switches.
    pub modules: AccessModules,
}

/// `Me` (`GET /desktop/me`).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Me {
    /// Discord id.
    pub discord_id: String,
    /// Display name.
    pub username: String,
    /// Device id.
    pub device_id: String,
    /// Granted scopes.
    pub scopes: Vec<Scope>,
    /// One entry per ASOP server.
    pub access: Vec<Access>,
    /// Discord could not list every server.
    pub servers_unavailable: bool,
}

/// `BlueprintGuild` (`GET /desktop/guilds`): the person's ASOP servers.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Guild {
    /// Server id.
    pub guild_id: String,
    /// Server name.
    pub name: String,
    /// Can see blueprints there.
    pub can_view_blueprints: bool,
    /// The person shares blueprints there.
    pub sharing: bool,
    /// The person's server profile name there. NOT in the pinned contract
    /// (1.79.0) yet: ASOP is adding it as an optional field, so it is read
    /// when present and `None` otherwise. Shown as "nickname, else Discord
    /// username".
    #[serde(default)]
    pub nickname: Option<String>,
}

// ── Alerts ───────────────────────────────────────────────────────────────────

/// `Alert.kind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub enum AlertKind {
    /// An event the person signed up for is starting.
    #[serde(rename = "event.starting")]
    EventStarting,
    /// A trade request.
    #[serde(rename = "trade.request")]
    TradeRequest,
    /// A loot session opened.
    #[serde(rename = "loot.open")]
    LootOpen,
    /// Unknown kind.
    #[serde(other)]
    Unknown,
}

/// `Alert`.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Alert {
    /// `kind:entity:version`.
    pub id: String,
    /// Kind.
    pub kind: AlertKind,
    /// Title.
    pub title: String,
    /// Body text.
    pub body: String,
    /// Server, if any.
    pub guild_id: Option<String>,
    /// When.
    pub at: String,
    /// Expiry.
    pub expires_at: String,
    /// Website link, if any.
    pub url: Option<String>,
}

/// `GET /desktop/alerts` (serverNow sits beside `data`).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AlertsAnswer {
    /// Always `true`.
    pub success: bool,
    /// Alerts to show now.
    pub data: Vec<Alert>,
    /// ASOP's clock.
    pub server_now: String,
}

/// Body of `POST /desktop/alerts/ack`.
#[derive(Debug, Clone, Serialize)]
pub struct AckBody<'a> {
    /// Alert id.
    pub id: &'a str,
}

// ── Presence ─────────────────────────────────────────────────────────────────

/// `PresenceMe`.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PresenceMe {
    /// Sharing presence.
    pub sharing: bool,
    /// In game.
    pub in_game: bool,
}

/// `PresencePlayer`.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PresencePlayer {
    /// Discord id.
    pub discord_id: String,
    /// Display name.
    pub username: String,
    /// RSI handle.
    pub rsi_handle: Option<String>,
    /// Shared server tags.
    pub guild_tags: Vec<String>,
    /// In game since.
    pub since: Option<String>,
    /// Last seen.
    pub last_seen: String,
}

/// `Presence` (`GET /desktop/presence`).
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Presence {
    /// ASOP's clock.
    pub server_now: String,
    /// Servers left out.
    pub hidden_guilds: i64,
    /// Discord could not list every server.
    pub servers_unavailable: bool,
    /// The reader.
    pub me: PresenceMe,
    /// Players in game.
    pub players: Vec<PresencePlayer>,
}

/// Body of `PUT /desktop/presence`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PresenceBody {
    /// In game now.
    pub in_game: bool,
    /// Share presence.
    pub sharing: bool,
}

/// `PresenceWritten`.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PresenceWritten {
    /// ASOP's clock.
    pub server_now: String,
    /// The reader.
    pub me: PresenceMe,
    /// Whether a row was written.
    pub written: bool,
}

// ── Events ───────────────────────────────────────────────────────────────────

/// `EventRow.phase`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum EventPhase {
    /// Cancelled.
    Cancelled,
    /// Ended.
    Ended,
    /// Live.
    Live,
    /// Starting soon.
    Soon,
    /// Upcoming.
    Upcoming,
    /// Unknown.
    #[serde(other)]
    Unknown,
}

/// `EventRole`.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventRole {
    /// Role key.
    pub key: String,
    /// Role name.
    pub name: String,
    /// Slots.
    pub count: i64,
    /// Taken.
    pub taken: i64,
    /// Waiting.
    pub waiting: i64,
    /// The reader holds it.
    pub for_me: bool,
}

/// `EventRow.mine.status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RsvpStatus {
    /// Signed up.
    Yes,
    /// Maybe.
    Maybe,
    /// Not signed up.
    None,
    /// Unknown.
    #[serde(other)]
    Unknown,
}

/// `EventRow.mine`.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventMine {
    /// Sign-up status.
    pub status: RsvpStatus,
    /// Role key.
    pub role: Option<String>,
    /// Role name.
    pub role_name: Option<String>,
    /// Waitlist role key.
    pub waitlist_role: Option<String>,
    /// Waitlist role name.
    pub waitlist_role_name: Option<String>,
    /// Place on the waitlist.
    pub waitlist_place: Option<i64>,
}

/// `EventRow`.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventRow {
    /// Event id.
    pub id: String,
    /// Name.
    pub name: String,
    /// Host server.
    pub host_guild_id: String,
    /// Host server name.
    pub host_name: String,
    /// Host tag.
    pub host_tag: String,
    /// The reader's server the event is seen through (per-guild writes go here).
    pub guild_id: String,
    /// Every one of the reader's servers the event shows in (host and accepted
    /// allies), `guild_id` first. Missing from ASOP before it was added: empty.
    #[serde(default)]
    pub guild_ids: Vec<String>,
    /// Start.
    pub start_time: String,
    /// End.
    pub end_time: Option<String>,
    /// Phase.
    pub phase: EventPhase,
    /// Start version (alerts).
    pub start_version: String,
    /// Muster point.
    pub muster_point: Option<String>,
    /// Briefing summary.
    pub briefing_summary: Option<String>,
    /// Voice channels.
    pub vc_names: Vec<String>,
    /// Discord thread.
    pub thread_url: Option<String>,
    /// Website page.
    pub web_url: String,
    /// Briefing page.
    pub briefing_url: Option<String>,
    /// Yes count.
    pub yes: i64,
    /// Maybe count.
    pub maybe: i64,
    /// Slots.
    pub slots: Option<i64>,
    /// Roles.
    pub roles: Vec<EventRole>,
    /// The reader's sign-up.
    pub mine: EventMine,
    /// The reader may change it.
    pub can_change: bool,
}

/// `EventsTab` (`GET /desktop/events`).
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventsTab {
    /// ASOP's clock.
    pub server_now: String,
    /// Events.
    pub events: Vec<EventRow>,
    /// More not listed.
    pub more: i64,
    /// Servers left out.
    pub hidden_servers: i64,
    /// Discord could not list every server.
    pub servers_unavailable: bool,
}

/// Body of `PUT …/rsvp`.
#[derive(Debug, Clone, Serialize)]
pub struct RsvpBody {
    /// Role key, or none.
    pub role: Option<String>,
    /// Maybe instead of yes.
    pub tentative: bool,
}

/// Body of `PUT …/waitlist`.
#[derive(Debug, Clone, Serialize)]
pub struct WaitlistBody {
    /// Role key.
    pub role: String,
}

/// `WebsiteEvent`: the website's event after a change. The app reads the
/// list again instead of using it.
#[derive(Debug, Clone, Deserialize)]
pub struct WebsiteEvent {
    /// Event id.
    pub id: String,
}

// ── Shared tab parts ─────────────────────────────────────────────────────────

/// `Person`.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Person {
    /// Discord id.
    pub discord_id: String,
    /// Display name.
    pub username: String,
}

/// `Meta`: carried by every tab answer.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Meta {
    /// ASOP's clock.
    pub server_now: String,
    /// Discord could not list every server.
    pub servers_unavailable: bool,
    /// Servers left out.
    pub hidden_guilds: i64,
}

// ── Jobs ─────────────────────────────────────────────────────────────────────

/// `JobRow.kind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum JobKind {
    /// Hauling.
    Hauling,
    /// Escort.
    Escort,
    /// Mining.
    Mining,
    /// Salvage.
    Salvage,
    /// Crafting.
    Crafting,
    /// Bounty.
    Bounty,
    /// Medical.
    Medical,
    /// Other.
    Other,
    /// Unknown.
    #[serde(other)]
    Unknown,
}

/// `JobRow.status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum JobStatus {
    /// Open.
    Open,
    /// Done.
    Done,
    /// Cancelled.
    Cancelled,
    /// Expired.
    Expired,
    /// Unknown.
    #[serde(other)]
    Unknown,
}

/// `JobRow.mine`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum JobMine {
    /// The reader posted it.
    Poster,
    /// The reader crews it.
    Crew,
    /// Neither.
    None,
    /// Unknown.
    #[serde(other)]
    Unknown,
}

/// `JobRow`.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JobRow {
    /// Job id.
    pub id: String,
    /// The reader's server the job is seen through; take/leave go through it.
    pub guild_id: String,
    /// Server tag.
    pub guild_tag: String,
    /// Kind.
    pub kind: JobKind,
    /// Title.
    pub title: String,
    /// Reward.
    pub reward: Option<String>,
    /// Location.
    pub location: Option<String>,
    /// When.
    pub when_text: Option<String>,
    /// Slots.
    pub slots: i64,
    /// Taken.
    pub taken: i64,
    /// Poster.
    pub poster: Person,
    /// Status.
    pub status: JobStatus,
    /// Expiry.
    pub expires_at: String,
    /// Created.
    pub created_at: String,
    /// Crew.
    pub crew: Vec<Person>,
    /// The reader's relation.
    pub mine: JobMine,
    /// The reader may take it.
    pub can_take: bool,
    /// Website page.
    pub web_url: String,
}

/// `JobsTab` (`GET /desktop/jobs`).
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JobsTab {
    /// Meta.
    #[serde(flatten)]
    pub meta: Meta,
    /// Open jobs.
    pub open: Vec<JobRow>,
    /// The reader's jobs.
    pub posted: Vec<JobRow>,
    /// Jobs the reader crews.
    pub crewing: Vec<JobRow>,
}

// ── Loot ─────────────────────────────────────────────────────────────────────

/// `DraftItem`.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftItem {
    /// Item id (send it to the pick route).
    pub item_id: String,
    /// Name.
    pub name: String,
    /// Quantity.
    pub quantity: i64,
    /// Quality.
    pub quality_level: Option<i64>,
}

/// `Draft`.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Draft {
    /// Session id.
    pub session_id: String,
    /// Server id.
    pub guild_id: String,
    /// Server tag.
    pub guild_tag: String,
    /// Event id.
    pub event_id: Option<String>,
    /// Event name.
    pub event_name: Option<String>,
    /// The reader picks now.
    pub my_turn: bool,
    /// Picks before the reader's.
    pub picks_before_me: Option<i64>,
    /// Round.
    pub round: i64,
    /// Rounds.
    pub total_rounds: i64,
    /// Items left.
    pub items_left_count: i64,
    /// Items left (first 25).
    pub items_left: Vec<DraftItem>,
    /// Pick route path.
    pub pick_path: String,
}

/// `LootRow`.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LootRow {
    /// Item.
    pub item_name: String,
    /// Quantity.
    pub quantity: i64,
    /// Winner.
    pub winner: Option<Person>,
    /// The reader won it.
    pub mine: bool,
    /// Delivered (creators and managers only).
    pub delivered: Option<bool>,
    /// Assigned at.
    pub assigned_at: Option<String>,
}

/// One of the reader's wins (`LootRow` + server and event).
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LootWin {
    /// The row.
    #[serde(flatten)]
    pub row: LootRow,
    /// Server tag.
    pub guild_tag: String,
    /// Event name.
    pub event_name: Option<String>,
}

/// `LootOp.status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum LootOpStatus {
    /// Open.
    Open,
    /// Completed.
    Completed,
    /// Unknown.
    #[serde(other)]
    Unknown,
}

/// `LootOp`.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LootOp {
    /// Session id.
    pub session_id: String,
    /// Server id.
    pub guild_id: String,
    /// Server tag.
    pub guild_tag: String,
    /// Event id.
    pub event_id: Option<String>,
    /// Event name.
    pub event_name: Option<String>,
    /// Status.
    pub status: LootOpStatus,
    /// Completed at.
    pub completed_at: Option<String>,
    /// Rows.
    pub rows: Vec<LootRow>,
    /// Rows not listed.
    pub more: i64,
}

/// `Undelivered`.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Undelivered {
    /// Server id.
    pub guild_id: String,
    /// Server tag.
    pub guild_tag: String,
    /// Session id.
    pub session_id: String,
    /// Event name.
    pub event_name: Option<String>,
    /// Item.
    pub item_name: String,
    /// Quantity.
    pub quantity: i64,
    /// Winner.
    pub winner: Person,
    /// Assigned at.
    pub assigned_at: String,
}

/// `LootTab` (`GET /desktop/loot`).
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LootTab {
    /// Meta.
    #[serde(flatten)]
    pub meta: Meta,
    /// Open drafts with the reader in them.
    pub drafts: Vec<Draft>,
    /// The reader's wins.
    pub wins: Vec<LootWin>,
    /// Newest loot session.
    pub last_op: Option<LootOp>,
    /// Undelivered items.
    pub undelivered: Vec<Undelivered>,
    /// The reader may see undelivered items.
    pub can_see_undelivered: bool,
}

/// Body of the loot pick route.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PickBody {
    /// Item id.
    pub item_id: String,
}

// ── Trades ───────────────────────────────────────────────────────────────────

/// `TradeRow.status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum TradeStatus {
    /// Pending.
    Pending,
    /// Accepted.
    Accepted,
    /// Declined.
    Declined,
    /// Cancelled.
    Cancelled,
    /// Unknown.
    #[serde(other)]
    Unknown,
}

/// `TradeRow`.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TradeRow {
    /// Trade id.
    pub trade_id: String,
    /// The listing's server.
    pub guild_id: String,
    /// Item.
    pub item_name: String,
    /// Quantity asked for.
    pub quantity_requested: f64,
    /// The other party.
    pub other: Person,
    /// Status.
    pub status: TradeStatus,
    /// Updated.
    pub updated_at: String,
    /// Unread messages.
    pub unread: i64,
    /// Last message.
    pub last_message_at: Option<String>,
    /// Website page.
    pub web_url: String,
}

/// `TradesTab` (`GET /desktop/trades`).
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TradesTab {
    /// Meta.
    #[serde(flatten)]
    pub meta: Meta,
    /// Requests on the reader's listings.
    pub incoming: Vec<TradeRow>,
    /// The reader's requests.
    pub outgoing: Vec<TradeRow>,
    /// Pending incoming.
    pub pending_incoming: i64,
    /// Unread total.
    pub unread_total: i64,
}

// ── Writes (jobs take/leave, loot pick) ──────────────────────────────────────

/// `WriteResult.data`.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WriteData {
    /// ASOP's clock.
    pub server_now: String,
    /// Audit ref shown to the person.
    pub audit_ref: String,
    /// The job after the change.
    #[serde(default)]
    pub job: Option<JobRow>,
    /// The draft after the pick.
    #[serde(default)]
    pub draft: Option<Draft>,
}

// ── Roles, notices ───────────────────────────────────────────────────────────

/// `Role`.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Role {
    /// Role id.
    pub id: String,
    /// Name.
    pub name: String,
}

/// `ServerRoles`.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerRoles {
    /// Server id.
    pub guild_id: String,
    /// The reader's roles there.
    pub roles: Vec<Role>,
}

/// `Roles` (`GET /desktop/roles`).
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Roles {
    /// ASOP's clock.
    pub server_now: String,
    /// Per server.
    pub servers: Vec<ServerRoles>,
    /// Discord could not list every server.
    pub servers_unavailable: bool,
}

/// `OrgNotice`.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgNotice {
    /// Server id.
    pub guild_id: String,
    /// Ally tag or name.
    pub tag: String,
    /// Name.
    pub name: String,
    /// Notice text.
    pub notice: Option<String>,
    /// Notice expiry.
    pub notice_until: Option<String>,
    /// Hangout.
    pub hangout: Option<String>,
}

/// `OrgNotices` (`GET /desktop/org-notices`).
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgNotices {
    /// ASOP's clock.
    pub server_now: String,
    /// Per server.
    pub servers: Vec<OrgNotice>,
    /// Discord could not list every server.
    pub servers_unavailable: bool,
}

// ── Help calls ───────────────────────────────────────────────────────────────

/// `HelpVitals` / `PartyVitals`: whole per cent, open calls / live members only.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Vitals {
    /// Health.
    #[serde(default)]
    pub health: Option<i64>,
    /// Oxygen.
    #[serde(default)]
    pub oxygen: Option<i64>,
    /// Fuel.
    #[serde(default)]
    pub fuel: Option<i64>,
}

/// `HelpOnIt`.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HelpOnIt {
    /// Discord id.
    pub discord_id: String,
    /// Name.
    pub username: String,
    /// Since.
    pub at: String,
}

/// `HelpCall.kind` (`""` = a plain call).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub enum HelpKind {
    /// A plain call.
    #[serde(rename = "")]
    Plain,
    /// Medic.
    #[serde(rename = "medic")]
    Medic,
    /// Backup.
    #[serde(rename = "backup")]
    Backup,
    /// Fuel.
    #[serde(rename = "fuel")]
    Fuel,
    /// Mining.
    #[serde(rename = "mining")]
    Mining,
    /// Unknown.
    #[serde(other)]
    Unknown,
}

/// `HelpCall.closedWhy`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum HelpClosedWhy {
    /// Cancelled.
    Cancelled,
    /// Timed out.
    Timeout,
    /// Unknown.
    #[serde(other)]
    Unknown,
}

/// `HelpCall`.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HelpCall {
    /// Call id.
    pub id: String,
    /// Caller's Discord id.
    pub discord_id: String,
    /// Caller's name.
    pub username: String,
    /// Kind.
    pub kind: HelpKind,
    /// System.
    pub system: String,
    /// Place.
    pub place: String,
    /// Ship.
    pub ship: String,
    /// Seen at.
    pub seen_at: Option<String>,
    /// In-game name (open calls only).
    pub handle: Option<String>,
    /// Game server (open calls only).
    pub shard: Option<String>,
    /// Vitals (open calls only).
    pub vitals: Option<Vitals>,
    /// Vitals time.
    pub vitals_at: Option<String>,
    /// Opened.
    pub opened_at: String,
    /// Expires.
    pub expires_at: String,
    /// Closed.
    pub closed_at: Option<String>,
    /// Why closed.
    pub closed_why: Option<HelpClosedWhy>,
    /// People on their way.
    pub on_it: Vec<HelpOnIt>,
    /// The reader's own call.
    pub mine: bool,
    /// The reader is on it.
    pub im_on_it: bool,
    /// Shared server tags.
    pub guild_tags: Vec<String>,
}

/// `Help` (`GET /desktop/help`).
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Help {
    /// ASOP's clock.
    pub server_now: String,
    /// The reader's open call.
    pub mine: Option<HelpCall>,
    /// Calls the reader can see.
    pub calls: Vec<HelpCall>,
    /// Servers left out.
    pub hidden_guilds: i64,
    /// Discord could not list every server.
    pub servers_unavailable: bool,
}

// ── Party ────────────────────────────────────────────────────────────────────

/// `PartyMember.state`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum MemberState {
    /// Online.
    Online,
    /// Away.
    Away,
    /// Gone.
    Gone,
    /// Unknown.
    #[serde(other)]
    Unknown,
}

/// `PartyMember`.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PartyMember {
    /// Discord id.
    pub discord_id: String,
    /// Name.
    pub username: String,
    /// Squad letter or `""`.
    pub squad: String,
    /// Squad lead.
    pub squad_lead: bool,
    /// Party leader.
    pub leader: bool,
    /// The reader.
    pub you: bool,
    /// State.
    pub state: MemberState,
    /// Minutes gone.
    pub gone_minutes: Option<i64>,
    /// Vitals.
    pub vitals: Option<Vitals>,
    /// Vitals time.
    pub vitals_at: Option<String>,
    /// Has an open help call.
    pub help: bool,
}

/// `PartyView`.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PartyView {
    /// Join code.
    pub code: String,
    /// Private.
    pub private: bool,
    /// The reader leads.
    pub you_lead: bool,
    /// Leader's Discord id.
    pub leader_id: String,
    /// Leader's squad.
    pub lead_squad: String,
    /// Max members.
    pub max: i64,
    /// Squads.
    pub squads: Vec<String>,
    /// Members.
    pub members: Vec<PartyMember>,
}

/// `PartyAsk.kind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PartyAskKind {
    /// Invite.
    Invite,
    /// Join request.
    Request,
    /// Yes note.
    Yes,
    /// No note.
    No,
    /// Taken out.
    Out,
    /// Party ended.
    Ended,
    /// Unknown.
    #[serde(other)]
    Unknown,
}

/// `PartyAsk`.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PartyAsk {
    /// Ask id.
    pub id: String,
    /// Kind.
    pub kind: PartyAskKind,
    /// From (Discord id).
    pub from_id: String,
    /// From (name).
    pub from_name: String,
    /// At.
    pub at: String,
    /// Expires.
    pub expires_at: String,
}

/// `PartyEvent.kind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PartyEventKind {
    /// Call.
    Call,
    /// Emote.
    Emote,
    /// Callout.
    Callout,
    /// Unknown.
    #[serde(other)]
    Unknown,
}

/// `PartyEvent`.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PartyEvent {
    /// Event id.
    pub id: i64,
    /// Kind.
    pub kind: PartyEventKind,
    /// What.
    pub what: String,
    /// From (Discord id).
    pub from_id: String,
    /// From (name).
    pub from_name: String,
    /// Sent by the reader.
    pub you: bool,
    /// To (Discord id).
    pub to_id: Option<String>,
    /// To the reader.
    pub to_you: bool,
    /// To a squad.
    pub to_squad: Option<String>,
    /// At.
    pub at: String,
}

/// `PartyState` (`GET /desktop/party`).
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PartyState {
    /// ASOP's clock.
    pub server_now: String,
    /// The reader's party.
    pub party: Option<PartyView>,
    /// Asks.
    pub asks: Vec<PartyAsk>,
    /// Heartbeat interval while in a party.
    pub beat_ms: i64,
    /// New events.
    pub events: Vec<PartyEvent>,
    /// Newest event id.
    pub events_top: i64,
}

// ── Help calls and party: request bodies and write answers ───────────────────

/// Body of `POST` / `PATCH /desktop/help` (`HelpBody`). Every field is
/// optional and left out when `None` (ASOP leaves such a field as it is).
///
/// `vitals` is part of the contract, so the type can carry it once the app
/// reads telemetry (Phase 4); until then the app never fills it (tested in
/// `sos`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HelpBody {
    /// Kind (`""` = plain).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<HelpKind>,
    /// Star system (one of ASOP's `HELP_SYSTEMS`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system: Option<String>,
    /// Place, at most 60 characters.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub place: Option<String>,
    /// Ship, at most 60 characters.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ship: Option<String>,
    /// In-game name (2-60 of `[A-Za-z0-9_-]`); only when the player ticks
    /// "share my in-game name".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub handle: Option<String>,
    /// Game server id from the Game.log; never an address.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shard: Option<String>,
    /// Health, oxygen, fuel. Never set before Phase 4.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vitals: Option<Vitals>,
}

/// `HelpOpened` (`POST /desktop/help`).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HelpOpened {
    /// ASOP's clock.
    pub server_now: String,
    /// The person already had an open call; it was updated.
    pub again: bool,
    /// The call.
    pub call: HelpCall,
}

/// `HelpUpdated` (`PATCH /desktop/help`).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HelpUpdated {
    /// ASOP's clock.
    pub server_now: String,
    /// `None` when the person has no open call.
    pub call: Option<HelpCall>,
}

/// `HelpCancelled` (`DELETE /desktop/help`).
#[derive(Debug, Clone, Deserialize)]
pub struct HelpCancelled {
    /// A call was open and is now cancelled.
    pub cancelled: bool,
}

/// `PartyWrite.done`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum PartyDone {
    /// Made a new party.
    New,
    /// Joined.
    Joined,
    /// Asked to join a private party.
    Asked,
    /// Already in it.
    Already,
    /// Left.
    Left,
    /// Ask withdrawn.
    Unasked,
    /// Nothing to do.
    None,
    /// Party ended.
    Ended,
    /// Made private.
    Private,
    /// Made open.
    Open,
    /// Member changed.
    Changed,
    /// Member taken out.
    Out,
    /// Invited.
    Invited,
    /// Said no.
    No,
    /// Let in.
    LetIn,
    /// Unknown.
    #[serde(other)]
    Unknown,
}

/// `PartyWrite` (every party write).
#[derive(Debug, Clone, Deserialize)]
pub struct PartyWrite {
    /// What happened.
    pub done: PartyDone,
    /// The party as it is now.
    pub state: PartyState,
}

/// Body of `POST /desktop/party` and `PATCH /desktop/party`.
#[derive(Debug, Clone, Serialize)]
pub struct PartyPrivateBody {
    /// Private party (joining asks the leader).
    pub private: bool,
}

/// Body of `POST /desktop/party/join`.
#[derive(Debug, Clone, Serialize)]
pub struct PartyJoinBody {
    /// The 6-character code.
    pub code: String,
}

/// Body of `PUT /desktop/party/beat`. No vitals before Phase 4 (the
/// contract's `vitals` is optional; a beat without it empties them), and no
/// `since` (the app does not show crew calls yet, so it asks for none).
#[derive(Debug, Clone, Serialize)]
pub struct PartyBeatBody {
    /// The game is not running.
    pub away: bool,
}

/// Body of `PATCH /desktop/party/members/{discordId}`.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PartyMemberBody {
    /// Squad `""` or `A`-`F`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub squad: Option<String>,
    /// Squad lead.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub squad_lead: Option<bool>,
    /// Hand over the party lead (only `true`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub leader: Option<bool>,
}

/// Body of `POST /desktop/party/asks/{id}`.
#[derive(Debug, Clone, Serialize)]
pub struct PartyAnswerBody {
    /// Accept.
    pub yes: bool,
}
