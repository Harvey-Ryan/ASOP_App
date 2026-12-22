// In-game overlay page: a see-through banner of the alerts the app's
// notification hub shows (the same ones as Windows toasts, by the same
// per-area switches). It calls only the two commands in
// src-tauri/capabilities/overlay.json. Items carry area, title and body
// only; each goes away after `layout.seconds` (the page's only timer).
// No framework, no innerHTML: text goes in as text nodes.
import "../theme/themes.css";
import "./overlay.css";
import { Channel, invoke } from "@tauri-apps/api/core";
import { OVERLAY_FALLBACK, THEMES, applyTheme, type ThemeId } from "../theme/themes";
import { initDrawer, setDrawerHint, setDrawerOpen, setMiningView } from "./drawer";
import { initPicker, setPicking } from "./picker";
import type { MiningView } from "../app/ipc";

interface Layout {
  theme: string;
  opacity: number;
  seconds: number;
  drawerKey: string;
  sosKey: string;
  miningKey: string;
}
interface Banner {
  area: string;
  title: string;
  body: string;
  urgent: boolean;
}
type OverlayPush =
  | { type: "banner"; banner: Banner }
  | { type: "layout"; layout: Layout }
  | { type: "drawer"; open: boolean }
  | { type: "sos"; state: "armed" | "sending" | "sent" | "failed"; text: string; seconds: number }
  | { type: "mining"; mining: MiningView }
  | { type: "pick"; open: boolean };

/** How long an item takes to fade out (overlay.css `.item` transition). */
const FADE_MS = 600;
/** The note shown once when the overlay starts with the game. */
const START_NOTE_SECONDS = 5;

/** Most items shown at once (the oldest goes first). */
const MAX_ITEMS = 3;

const list = document.getElementById("banner") as HTMLOListElement;
let seconds = 10;

function applyLayout(l: Layout): void {
  // Light themes are never drawn over the game.
  const t = THEMES.find((x) => x.id === l.theme);
  applyTheme(t && !t.light ? (t.id as ThemeId) : OVERLAY_FALLBACK);
  const pct = Math.min(100, Math.max(30, Math.round(l.opacity)));
  document.documentElement.style.setProperty("--overlay-alpha", String(pct / 100));
  seconds = Math.min(60, Math.max(3, Math.round(l.seconds)));
  setDrawerHint(l.sosKey, l.miningKey);
}

/** The SOS key's state: one urgent line, replaced by the next one. */
let sosItem: HTMLLIElement | null = null;
function showSos(state: string, text: string, secs: number): void {
  sosItem?.remove();
  const titles: Record<string, string> = { armed: "SOS armed", sending: "SOS", sent: "SOS sent", failed: "SOS not sent" };
  sosItem = show({ area: "sos", title: titles[state] ?? "SOS", body: text, urgent: true }, Math.min(60, Math.max(1, Math.round(secs))));
}

function show(b: Banner, secs = seconds): HTMLLIElement {
  const item = document.createElement("li");
  item.className = b.urgent ? "item item-urgent" : "item";
  const mark = document.createElement("span");
  mark.className = "item-mark";
  mark.setAttribute("aria-hidden", "true");
  const text = document.createElement("p");
  text.className = "item-text";
  const title = document.createElement("span");
  title.className = "item-title";
  title.textContent = b.title;
  text.append(title);
  if (b.body) {
    const body = document.createElement("span");
    body.className = "item-body";
    body.textContent = b.body;
    text.append(body);
  }
  item.append(mark, text);
  list.append(item);
  while (list.children.length > MAX_ITEMS) list.firstElementChild?.remove();
  // Fade out, then go: nothing lingers.
  window.setTimeout(() => {
    item.classList.add("leaving");
    window.setTimeout(() => item.remove(), FADE_MS);
  }, Math.max(0, secs * 1000 - FADE_MS));
  return item;
}

async function start(): Promise<void> {
  initDrawer();
  initPicker();
  let drawerKey = "";
  try {
    const l = await invoke<Layout>("overlay_layout");
    applyLayout(l);
    drawerKey = l.drawerKey;
  } catch {
    applyTheme(OVERLAY_FALLBACK);
  }
  // A short note that the overlay is on, then it fades like any alert.
  show({ area: "app", title: "ASOP overlay on", body: drawerKey ? `${drawerKey} opens the drawer` : "", urgent: false }, START_NOTE_SECONDS);
  const ch = new Channel<OverlayPush>();
  ch.onmessage = (p) => {
    if (p.type === "banner") show(p.banner);
    else if (p.type === "layout") applyLayout(p.layout);
    else if (p.type === "drawer") setDrawerOpen(p.open);
    else if (p.type === "sos") showSos(p.state, p.text, p.seconds);
    else if (p.type === "mining") setMiningView(p.mining);
    else if (p.type === "pick") setPicking(p.open);
  };
  await invoke("overlay_subscribe", { onPush: ch }).catch(() => undefined);
}

void start();
