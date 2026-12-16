// Typed IPC to the Rust side. Every call is a Tauri command listed in
// src-tauri/capabilities/main.json; the Rust side checks every argument.
// Nothing here ever sees the sign-in token.
import { Channel, invoke } from "@tauri-apps/api/core";

export interface UiError {
  code: "signedOut" | "scope" | "off" | "busy" | "refused" | "network" | "invalid" | "failed" | "app";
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

// ── Alert switches ───────────────────────────────────────────────────────────

export const AREAS = [
  { id: "events", label: "Events and sign-ups" },
  { id: "jobs", label: "Crew Board jobs" },
  { id: "market", label: "Market trades" },
  { id: "loot", label: "Loot" },
  { id: "roles", label: "Roles" },
  { id: "notices", label: "Org notices" },
] as const;
export type AreaId = (typeof AREAS)[number]["id"];
export type Alerts = Record<AreaId, boolean>;
export const getAlerts = () => call<Alerts>("get_alerts");
export const setAlert = (area: AreaId, on: boolean) => call<Alerts>("set_alert", { area, on });

// ── Updates pushed by the app (no polling) ───────────────────────────────────

export type Push = { type: "refetch"; areas: string[] } | { type: "auth" };

export function subscribe(onPush: (p: Push) => void): void {
  const ch = new Channel<Push>(onPush);
  invoke("subscribe_updates", { onUpdate: ch }).catch(() => undefined);
}
