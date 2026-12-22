// The overlay drawer: opened only by the player's drawer hotkey (Rust makes
// the window take the mouse while it is open). Compact read views of the
// selected server, plus the player's own quick actions the overlay is
// allowed: sign up for an event or withdraw, "on my way" to an SOS, answer
// a party invite, and the mining reader (switch, pick its area, the last
// reading; one command, `overlay_mining`). Every command here is in src-tauri/capabilities/overlay.json;
// sign-in, settings, SOS sending (only the SOS hotkey sends, in Rust) and
// party leader actions are not. No innerHTML: text goes in as text nodes.
import { invoke } from "@tauri-apps/api/core";
import type {
  CallItem,
  Done,
  EventItem,
  EventsView,
  HelpPanel,
  JobItem,
  JobsView,
  LootView,
  MiningView,
  PartyPanel,
  TradeItem,
  TradesView,
  UiError,
} from "../app/ipc";

type TabId = "events" | "loot" | "market" | "jobs" | "sos" | "party" | "mining";
const TABS: { id: TabId; label: string }[] = [
  { id: "events", label: "Events" },
  { id: "loot", label: "Loot" },
  { id: "market", label: "Market" },
  { id: "jobs", label: "Jobs" },
  { id: "sos", label: "SOS" },
  { id: "party", label: "Party" },
  { id: "mining", label: "Mining" },
];
/** Rows per list: the drawer is a glance, the main window has the rest. */
const ROWS = 6;

function h<K extends keyof HTMLElementTagNameMap>(tag: K, cls?: string | null, ...kids: (Node | string | null)[]): HTMLElementTagNameMap[K] {
  const n = document.createElement(tag);
  if (cls) n.className = cls;
  for (const k of kids) if (k !== null) n.append(k);
  return n;
}

function errText(e: unknown): string {
  if (e && typeof e === "object" && "message" in e && typeof (e as UiError).message === "string") return (e as UiError).message;
  return "The app could not do that.";
}

function when(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return "";
  return d.toLocaleString(undefined, { weekday: "short", hour: "2-digit", minute: "2-digit" });
}

const root = document.getElementById("drawer") as HTMLElement;
const body = h("div", "drawer-body");
const status = h("p", "drawer-status");
const tabBar = h("nav", "drawer-tabs");
const sectionTitle = h("h2", "drawer-section");
let current: TabId = "events";
let hint = "";
let miningKey = "";

/** A button that runs `act`, shows its answer and reloads the tab. */
function action(label: string, act: () => Promise<Done>, cls = "dbtn"): HTMLButtonElement {
  const b = h("button", cls, label);
  b.type = "button";
  b.addEventListener("click", () => {
    b.disabled = true;
    act()
      .then((d) => say(d.message))
      .catch((e) => say(errText(e)))
      .finally(() => void load(current));
  });
  return b;
}

function say(text: string): void {
  status.textContent = text;
}

function empty(text: string): HTMLElement {
  return h("p", "drawer-empty", text);
}

function row(title: string, meta: string, ...buttons: HTMLElement[]): HTMLElement {
  return h("li", "drow", h("div", "drow-text", h("p", "drow-title", title), meta ? h("p", "drow-meta", meta) : null), buttons.length ? h("div", "drow-actions", ...buttons) : null);
}

function list(rows: HTMLElement[], none: string): HTMLElement {
  if (!rows.length) return empty(none);
  return h("ul", "dlist", ...rows.slice(0, ROWS));
}

function eventRow(e: EventItem): HTMLElement {
  const meta = [when(e.startTime), e.phase === "live" ? "Live now" : "", `${e.yes} going`, e.mine.status === "yes" ? "You are going" : e.mine.status === "maybe" ? "You said maybe" : ""].filter(Boolean).join(" · ");
  const buttons: HTMLElement[] = [];
  if (e.canChange && e.phase !== "ended" && e.phase !== "cancelled") {
    if (e.mine.status === "yes" || e.mine.status === "maybe") {
      buttons.push(action("Withdraw", () => invoke<Done>("event_unrsvp", { guildId: e.guildId, eventId: e.id }), "dbtn dbtn-quiet"));
    } else {
      buttons.push(action("Sign up", () => invoke<Done>("event_rsvp", { guildId: e.guildId, eventId: e.id, role: null, tentative: false })));
    }
  }
  return row(e.name, meta, ...buttons);
}

async function events(): Promise<HTMLElement> {
  const v = await invoke<EventsView>("events_list");
  const open = v.events.filter((e) => e.phase !== "ended" && e.phase !== "cancelled");
  return list(open.map(eventRow), "No events coming up.");
}

async function loot(): Promise<HTMLElement> {
  const v = await invoke<LootView>("loot_list");
  const rows: HTMLElement[] = [];
  for (const d of v.drafts) rows.push(row(d.eventName ?? "Loot draft", d.myTurn ? "Your turn to pick (pick in the main window)" : `${d.itemsLeftCount} items left · round ${d.round} of ${d.totalRounds}`));
  for (const w of v.wins) rows.push(row(`${w.quantity} × ${w.itemName}`, [w.eventName ?? "", w.delivered === false ? "Not handed over yet" : ""].filter(Boolean).join(" · ")));
  return list(rows, "No loot for you right now.");
}

function tradeRow(t: TradeItem, dir: string): HTMLElement {
  return row(`${t.quantityRequested} × ${t.itemName}`, [dir, t.other, t.status, t.unread ? `${t.unread} unread` : ""].filter(Boolean).join(" · "));
}

async function market(): Promise<HTMLElement> {
  const v = await invoke<TradesView>("trades_list");
  return list([...v.incoming.map((t) => tradeRow(t, "Asked of you")), ...v.outgoing.map((t) => tradeRow(t, "You asked"))], "No trades open.");
}

function jobRow(j: JobItem): HTMLElement {
  return row(j.title, [j.kind, j.reward ?? "", j.location ?? "", `${j.taken}/${j.slots} crew`].filter(Boolean).join(" · "));
}

async function jobs(): Promise<HTMLElement> {
  const v = await invoke<JobsView>("jobs_list");
  return list([...v.crewing, ...v.open].map(jobRow), "No open jobs.");
}

function callRow(c: CallItem): HTMLElement {
  const where = [c.system, c.place].filter(Boolean).join(" · ");
  const meta = [c.kindLabel, where, c.onIt.length ? `${c.onIt.length} on the way` : ""].filter(Boolean).join(" · ");
  const buttons = c.open && !c.mine && !c.imOnIt ? [action("On my way", () => invoke<Done>("sos_on_my_way", { callId: c.id }))] : [];
  return row(c.mine ? "Your SOS is open" : `${c.name} needs help`, meta, ...buttons);
}

async function sos(): Promise<HTMLElement> {
  const v = await invoke<HelpPanel>("sos_status", { force: false });
  if (v.available === "off") return empty("SOS calls are not switched on for this ASOP yet.");
  if (v.available === "scope") return empty("Sign in again in the main window to use SOS.");
  const rows = [...(v.mine ? [callRow(v.mine)] : []), ...v.calls.filter((c) => c.open).map(callRow)];
  const box = h("div", null, list(rows, "No open calls."));
  box.append(h("p", "drawer-hint", hint ? `To send an SOS, press ${hint} twice.` : "To send an SOS, press the SOS key twice."));
  return box;
}

async function party(): Promise<HTMLElement> {
  const v = await invoke<PartyPanel>("party_status", { force: false });
  if (v.available === "off") return empty("Parties are not switched on for this ASOP yet.");
  if (v.available === "scope") return empty("Sign in again in the main window to use parties.");
  const rows: HTMLElement[] = v.asks
    .filter((a) => a.kind === "invite")
    .map((a) =>
      row(`${a.fromName} invites you`, "Party invite", action("Join", () => invoke<Done>("party_answer", { askId: a.id, yes: true })), action("No", () => invoke<Done>("party_answer", { askId: a.id, yes: false }), "dbtn dbtn-quiet")),
    );
  if (v.party) {
    for (const m of v.party.members) rows.push(row(m.name + (m.you ? " (you)" : ""), [m.leader ? "Leader" : "", m.squad ? `Squad ${m.squad}` : "", m.state, m.help ? "Needs help" : ""].filter(Boolean).join(" · ")));
  }
  return list(rows, "You are not in a party.");
}

function miningPanel(v: MiningView): HTMLElement {
  const box = h("div", null);
  const state = v.running ? "Reading the scan number." : v.enabled ? "On, waiting for the game and an area." : "Off.";
  box.append(h("p", "drow-meta", `Mining reader: ${state}`));
  if (v.last) {
    box.append(h("p", "mining-value", `Signature ${v.last.text}`));
    const rows = v.last.hits.map((x) => {
      const names = x.rocks.length === 1 ? x.rocks[0] : x.rocks.join(", ");
      const what = x.method === "salvage" ? "salvage" : names;
      return row(`${x.count} × ${what}`, x.places.join(", "));
    });
    box.append(list(rows, v.last.noData ? "The rock list is not loaded, so there is no match." : "No known rock adds up to this."));
  } else {
    box.append(empty("No reading yet. Point your scanner at rocks."));
  }
  if (v.problem) box.append(h("p", "drawer-hint", v.problem));
  const toggle = action(v.enabled ? "Switch off" : "Switch on", async () => {
    const n = await invoke<MiningView>("overlay_mining", { action: "toggle", area: null });
    return { message: n.enabled ? "Mining reader on." : "Mining reader off." };
  }, v.enabled ? "dbtn dbtn-quiet" : "dbtn");
  const pick = h("button", "dbtn dbtn-quiet", v.region ? "Pick the area again" : "Pick the area");
  pick.type = "button";
  pick.addEventListener("click", () => {
    invoke("overlay_mining", { action: "pick", area: null }).catch((e) => say(errText(e)));
  });
  box.append(h("div", "mining-actions", toggle, pick));
  box.append(h("p", "drawer-hint", `${miningKey || "The mining key"} switches it on or off in game. It reads only the area you pick, on this PC; nothing is sent.`));
  return box;
}

async function mining(): Promise<HTMLElement> {
  return miningPanel(await invoke<MiningView>("overlay_mining", { action: "status", area: null }));
}

const VIEWS: Record<TabId, () => Promise<HTMLElement>> = { events, loot, market, jobs, sos, party, mining };

let seq = 0;
async function load(tab: TabId): Promise<void> {
  const mine = ++seq;
  current = tab;
  for (const b of tabBar.querySelectorAll("button")) b.setAttribute("aria-selected", String(b.dataset.tab === tab));
  sectionTitle.textContent = TABS.find((t) => t.id === tab)?.label ?? "";
  try {
    const view = await VIEWS[tab]();
    if (mine === seq) body.replaceChildren(view);
  } catch (e) {
    if (mine === seq) body.replaceChildren(empty(errText(e)));
  }
}

/** Build the drawer once (hidden until opened). */
export function initDrawer(): void {
  for (const t of TABS) {
    const b = h("button", "dtab", t.label);
    b.type = "button";
    b.dataset.tab = t.id;
    b.setAttribute("role", "tab");
    b.addEventListener("click", () => void load(t.id));
    tabBar.append(b);
  }
  const close = h("button", "dbtn dbtn-quiet", "Close");
  close.type = "button";
  close.addEventListener("click", () => void invoke("overlay_drawer_close").catch(() => undefined));
  tabBar.setAttribute("role", "tablist");
  tabBar.setAttribute("aria-orientation", "vertical");
  const head = h("header", "drawer-head", h("h1", "drawer-title", "ASOP"), sectionTitle, close);
  root.replaceChildren(head, tabBar, body, status);
}

/** The keys' names, for the hints. */
export function setDrawerHint(sosKey: string, mining: string): void {
  hint = sosKey;
  miningKey = mining;
}

/** The reader changed: redraw the Mining tab if it is showing. */
export function setMiningView(v: MiningView): void {
  if (current === "mining" && !root.hidden) body.replaceChildren(miningPanel(v));
}

/** Show or hide the drawer (the app says when). Opening loads the current tab. */
export function setDrawerOpen(open: boolean): void {
  root.hidden = !open;
  document.body.classList.toggle("drawer-open", open);
  if (open) {
    say("");
    void load(current);
  } else {
    body.replaceChildren();
  }
}
