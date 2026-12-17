// Typed IPC to the Rust side. Every call is a Tauri command listed in
// src-tauri/capabilities/main.json; the Rust side checks every argument.
// Nothing here ever sees the sign-in token.
import { Channel, invoke } from "@tauri-apps/api/core";

export interface UiError {
  code: "signedOut" | "scope" | "off" | "busy" | "refused" | "network" | "invalid" | "failed" | "app" | "clash" | "same";
  message: string;
}

export function asError(e: unknown): UiError {
  if (e && typeof e === "object" && "code" in e && "message" in e) {
    const x = e as { code: unknown; message: unknown };
    if (typeof x.code === "string" && typeof x.message === "string") return x as UiError;
  }
  return { code: "app", message: "The app could not do that." };
}

async function call<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  try {
    return await invoke<T>(cmd, args);
  } catch (e) {
    throw asError(e);
  }
}

// ── Sign-in, presence, theme (existing commands) ────────────────────────────

export type AuthStatus =
  | { state: "signedOut"; reason: string | null }
  | { state: "signingIn"; userCode: string; verifyUrl: string; expiresIn: number }
  | { state: "signedIn"; username: string | null };

export interface PresenceStatus {
  showAsOffline: boolean;
  sending: string;
}

export const authStatus = () => invoke<AuthStatus>("auth_status");
export const signInStart = () => invoke("sign_in_start");
export const signOut = () => invoke("sign_out");
export const getTheme = () => invoke<string>("get_theme");
export const setThemeIpc = (theme: string) => invoke("set_theme", { theme });
export const presenceSettings = () => invoke<PresenceStatus>("get_presence_settings");
export const setShowAsOffline = (on: boolean) => invoke<PresenceStatus>("set_show_as_offline", { on });

// ── Servers ──────────────────────────────────────────────────────────────────

export interface GuildItem {
  id: string;
  name: string;
  tag: string | null;
  profileName: string;
}
export interface GuildList {
  selected: string | null;
  guilds: GuildItem[];
}
export const listGuilds = () => call<GuildList>("list_guilds");
export const selectGuild = (guildId: string) => call<void>("select_guild", { guildId });

export interface Done {
  message: string;
}

// ── Events ───────────────────────────────────────────────────────────────────

export interface EventRole {
  key: string;
  name: string;
  count: number;
  taken: number;
  waiting: number;
  forMe: boolean;
}
export interface EventMine {
  status: "yes" | "maybe" | "none" | "unknown";
  role: string | null;
  roleName: string | null;
  waitlistRole: string | null;
  waitlistRoleName: string | null;
  waitlistPlace: number | null;
}
export interface EventItem {
  id: string;
  guildId: string;
  name: string;
  hostName: string;
  hostTag: string;
  ally: boolean;
  startTime: string;
  endTime: string | null;
  phase: "cancelled" | "ended" | "live" | "soon" | "upcoming" | "unknown";
  musterPoint: string | null;
  briefingSummary: string | null;
  vcNames: string[];
  yes: number;
  maybe: number;
  slots: number | null;
  roles: EventRole[];
  mine: EventMine;
  canChange: boolean;
}
export interface EventsView {
  serverNow: string;
  serversUnavailable: boolean;
  events: EventItem[];
}
export const eventsList = () => call<EventsView>("events_list");
export const eventRsvp = (guildId: string, eventId: string, role: string | null, tentative: boolean) =>
  call<Done>("event_rsvp", { guildId, eventId, role, tentative });
export const eventUnrsvp = (guildId: string, eventId: string) => call<Done>("event_unrsvp", { guildId, eventId });
export const waitlistJoin = (guildId: string, eventId: string, role: string) =>
  call<Done>("event_waitlist_join", { guildId, eventId, role });
export const waitlistLeave = (guildId: string, eventId: string) => call<Done>("event_waitlist_leave", { guildId, eventId });

// ── Jobs ─────────────────────────────────────────────────────────────────────

export interface JobItem {
  id: string;
  guildId: string;
  guildTag: string;
  kind: string;
  title: string;
  reward: string | null;
  location: string | null;
  whenText: string | null;
  slots: number;
  taken: number;
  poster: string;
  status: string;
  expiresAt: string;
  crew: string[];
  mine: "poster" | "crew" | "none" | "unknown";
  canTake: boolean;
}
export interface JobsView {
  serverNow: string;
  serversUnavailable: boolean;
  open: JobItem[];
  posted: JobItem[];
  crewing: JobItem[];
}
export const jobsList = () => call<JobsView>("jobs_list");
export const jobTake = (guildId: string, jobId: string) => call<Done>("job_take", { guildId, jobId });
export const jobLeave = (guildId: string, jobId: string) => call<Done>("job_leave", { guildId, jobId });

// ── Market ───────────────────────────────────────────────────────────────────

export interface TradeItem {
  tradeId: string;
  itemName: string;
  quantityRequested: number;
  other: string;
  status: string;
  updatedAt: string;
  unread: number;
  lastMessageAt: string | null;
}
export interface TradesView {
  serverNow: string;
  serversUnavailable: boolean;
  incoming: TradeItem[];
  outgoing: TradeItem[];
  pendingIncoming: number;
  unreadTotal: number;
}
export const tradesList = () => call<TradesView>("trades_list");

// ── Loot ─────────────────────────────────────────────────────────────────────

export interface DraftItem {
  itemId: string;
  name: string;
  quantity: number;
  qualityLevel: number | null;
}
export interface DraftView {
  sessionId: string;
  guildId: string;
  guildTag: string;
  eventName: string | null;
  myTurn: boolean;
  picksBeforeMe: number | null;
  round: number;
  totalRounds: number;
  itemsLeftCount: number;
  itemsLeft: DraftItem[];
}
export interface WinItem {
  itemName: string;
  quantity: number;
  guildTag: string;
  eventName: string | null;
  delivered: boolean | null;
  assignedAt: string | null;
}
export interface OpRow {
  itemName: string;
  quantity: number;
  winner: string | null;
  mine: boolean;
  delivered: boolean | null;
}
export interface OpView {
  guildTag: string;
  eventName: string | null;
  status: string;
  completedAt: string | null;
  rows: OpRow[];
  more: number;
}
export interface UndeliveredItem {
  itemName: string;
  quantity: number;
  eventName: string | null;
  winner: string;
  assignedAt: string;
}
export interface LootView {
  serverNow: string;
  serversUnavailable: boolean;
  drafts: DraftView[];
  wins: WinItem[];
  lastOp: OpView | null;
  undelivered: UndeliveredItem[];
}
export const lootList = () => call<LootView>("loot_list");
export const lootPick = (guildId: string, sessionId: string, itemId: string) =>
  call<Done>("loot_pick", { guildId, sessionId, itemId });

// ── Roles, notices ───────────────────────────────────────────────────────────

export interface RolesView {
  serversUnavailable: boolean;
  roles: string[];
}
export interface NoticeItem {
  tag: string;
  name: string;
  notice: string | null;
  noticeUntil: string | null;
  hangout: string | null;
}
export interface NoticesView {
  serverNow: string;
  serversUnavailable: boolean;
  notices: NoticeItem[];
}
export const rolesList = () => call<RolesView>("roles_list");
export const noticesList = () => call<NoticesView>("notices_list");

/** A player in game now (no Discord id). */
export interface PlayerItem {
  name: string;
  rsiHandle: string | null;
  since: string | null;
}
export interface PlayersView {
  serverNow: string;
  serversUnavailable: boolean;
  /** Off = this player chose "Show me as offline". */
  meSharing: boolean;
  players: PlayerItem[];
  more: number;
}
export const playersList = () => call<PlayersView>("players_list");

// ── SOS ──────────────────────────────────────────────────────────────────────

/** "on", or "off" (not switched on for this ASOP yet), or "scope" (sign in again). */
export type Available = "on" | "off" | "scope";
export type HelpKind = "" | "medic" | "backup" | "fuel" | "mining";
export const HELP_KINDS: { id: HelpKind; label: string }[] = [
  { id: "", label: "Help" },
  { id: "medic", label: "Medic" },
  { id: "backup", label: "Backup" },
  { id: "fuel", label: "Fuel" },
  { id: "mining", label: "Mining" },
];
export interface CallItem {
  id: string;
  name: string;
  kind: HelpKind;
  kindLabel: string;
  system: string;
  place: string;
  ship: string;
  shard: string | null;
  handle: string | null;
  openedAt: string;
  expiresAt: string;
  secondsLeft: number | null;
  open: boolean;
  closedWhy: string | null;
  onIt: string[];
  imOnIt: boolean;
  mine: boolean;
  guildTags: string[];
}
export interface HelpPanel {
  available: Available;
  serverNow: string;
  mine: CallItem | null;
  calls: CallItem[];
  serversUnavailable: boolean;
}
export interface SosDraft {
  token: string;
  expiresIn: number;
  inGame: boolean;
  system: string | null;
  place: string;
  shard: string | null;
  handleKnown: boolean;
  openCall: boolean;
}
export const sosStatus = (force: boolean) => call<HelpPanel>("sos_status", { force });
export const sosPrepare = (openCall: boolean) => call<SosDraft>("sos_prepare", { openCall });
export const sosSend = (token: string, kind: HelpKind, place: string, ship: string, shareHandle: boolean) =>
  call<Done>("sos_send", { token, kind, place, ship, shareHandle });
export const sosUpdate = (kind: HelpKind, place: string, ship: string) => call<Done>("sos_update", { kind, place, ship });
export const sosCancel = () => call<Done>("sos_cancel");
export const sosOnMyWay = (callId: string) => call<Done>("sos_on_my_way", { callId });

// ── Party ────────────────────────────────────────────────────────────────────

export interface MemberItem {
  member: string;
  name: string;
  squad: string;
  squadLead: boolean;
  leader: boolean;
  you: boolean;
  state: "online" | "away" | "gone" | "unknown";
  goneMinutes: number | null;
  help: boolean;
}
export interface PartyBox {
  code: string;
  private: boolean;
  youLead: boolean;
  max: number;
  squads: string[];
  members: MemberItem[];
}
export interface AskItem {
  id: string;
  kind: "invite" | "request";
  fromName: string;
  expiresAt: string;
}
export interface PartyPanel {
  available: Available;
  beating: boolean;
  party: PartyBox | null;
  asks: AskItem[];
}
export const SQUADS = ["A", "B", "C", "D", "E", "F"] as const;
export const partyStatus = (force: boolean) => call<PartyPanel>("party_status", { force });
export const partyCreate = (priv: boolean) => call<Done>("party_create", { private: priv });
export const partyJoin = (code: string) => call<Done>("party_join", { code });
export const partyLeave = () => call<Done>("party_leave");
export const partyEnd = () => call<Done>("party_end");
export const partySetPrivate = (priv: boolean) => call<Done>("party_set_private", { private: priv });
export const partyMember = (member: string, action: "lead" | "squad" | "squadLead" | "notSquadLead", squad: string | null = null) =>
  call<Done>("party_member", { member, action, squad });
export const partyTakeOut = (member: string) => call<Done>("party_take_out", { member });
export const partyAnswer = (askId: string, yes: boolean) => call<Done>("party_answer", { askId, yes });

// ── Alert switches ───────────────────────────────────────────────────────────

/** Each alert switch, with what it does (the Settings info tip). Keep `info`
 * true to the code: notify.rs (which alerts each switch lets through) and
 * ASOP's overlayAlerts.ts (which alerts ASOP sends). */
export const AREAS = [
  {
    id: "events",
    label: "Events and sign-ups",
    info: "Alerts you when an event you said Yes to is about to start: from 15 minutes before until 5 minutes after the start. Maybes and events you are not signed up for never alert.",
  },
  {
    id: "jobs",
    label: "Crew Board jobs",
    info: "No effect yet: ASOP does not send job alerts to the app. The Crew Board tab works either way.",
  },
  {
    id: "market",
    label: "Market trades",
    info: "Alerts you when someone asks to trade for an item you listed, for up to 24 hours after they ask.",
  },
  {
    id: "loot",
    label: "Loot",
    info: "Alerts you when loot opens for an event you said Yes to, for up to 2 hours after it opens.",
  },
  {
    id: "roles",
    label: "Roles",
    info: "No effect yet: ASOP does not send role alerts to the app.",
  },
  {
    id: "notices",
    label: "Org notices",
    info: "No effect yet: org notices show in the Notices tab but do not alert you.",
  },
  {
    id: "sos",
    label: "SOS calls from org mates",
    info: "Alerts you when someone in your servers calls for help, and when someone says they are on the way to your own call. Works even with every other switch off.",
  },
  {
    id: "party",
    label: "Party invites and requests",
    info: "Alerts you to party invites, to requests to join a private party you lead, and when you are let in, turned down, taken out, or the party ends.",
  },
  {
    id: "allies",
    label: "SOS calls from allied servers",
    info: "No effect yet: ASOP does not send allied servers' calls. Once it does, this switch decides whether they alert you.",
  },
] as const;
export type AreaId = (typeof AREAS)[number]["id"];
export type Alerts = Record<AreaId, boolean>;
export const getAlerts = () => call<Alerts>("get_alerts");
export const setAlert = (area: AreaId, on: boolean) => call<Alerts>("set_alert", { area, on });

// ── In-game overlay ──────────────────────────────────────────────────────────

/** Overlay switch and layout (logical pixels; the app clamps it onto the monitor). */
export interface OverlaySettings {
  enabled: boolean;
  monitor: number | null;
  x: number | null;
  y: number;
  width: number;
  height: number;
  opacity: number;
}
export interface MonitorInfo {
  index: number;
  width: number;
  height: number;
  primary: boolean;
}
export interface OverlayView {
  overlay: OverlaySettings;
  monitors: MonitorInfo[];
}
export const getOverlay = () => call<OverlayView>("get_overlay");
export const setOverlay = (overlay: OverlaySettings) => call<OverlayView>("set_overlay", { overlay });

// ── In-game hotkeys ──────────────────────────────────────────────────────────

export interface HotkeyItem {
  id: "drawer" | "sos" | "mining";
  label: string;
  binding: string;
  /** off: the game is not running (keys exist only in game with the overlay on). */
  state: "off" | "on" | "inUse" | "clash";
  problem: string | null;
}
export interface HotkeysView {
  items: HotkeyItem[];
  note: string;
}
export const getHotkeys = () => call<HotkeysView>("get_hotkeys");
/** Refused with code "clash" (the game uses it), "same" or "invalid". */
export const setHotkey = (which: HotkeyItem["id"], binding: string) => call<HotkeysView>("set_hotkey", { which, binding });

// ── Mining signature reader ─────────────────────────────────────────────────

/** The area the reader reads: physical pixels of one monitor. */
export interface MiningRegion {
  monitor: number;
  x: number;
  y: number;
  w: number;
  h: number;
}
export interface MiningHit {
  count: number;
  each: number;
  method: "ship" | "roc" | "hand" | "salvage" | string;
  rocks: string[];
  places: string[];
}
export interface MiningReading {
  value: number;
  /** "3,170" */
  text: string;
  hits: MiningHit[];
  /** "2 × Quantanium (Lyria, Wala)" */
  summary: string;
  noData: boolean;
}
export interface MiningView {
  enabled: boolean;
  region: MiningRegion | null;
  hotkey: string;
  /** Reading now (the game runs, switch on, area set). */
  running: boolean;
  last: MiningReading | null;
  problem: string | null;
}
export const getMining = () => call<MiningView>("get_mining");
export const setMining = (enabled: boolean, forgetArea = false) => call<MiningView>("set_mining", { enabled, forgetArea });
/** Start picking the area on the overlay (only while the game runs). */
export const pickMiningArea = () => call<Done>("mining_pick");

// ── Reset and removal ────────────────────────────────────────────────────────

/** Every setting back to its default; the sign-in is kept. */
export const resetSettings = () => call<Done>("reset_settings");
/** Sign out, delete everything the app stored on this PC, then quit. */
export const removeAppData = () => call<Done>("remove_app_data", { confirm: "remove" });

// ── Updates pushed by the app (no polling) ───────────────────────────────────

export type Push = { type: "refetch"; areas: string[] } | { type: "auth" } | { type: "open"; view: string };

export function subscribe(onPush: (p: Push) => void): void {
  const ch = new Channel<Push>(onPush);
  invoke("subscribe_updates", { onUpdate: ch }).catch(() => undefined);
}
