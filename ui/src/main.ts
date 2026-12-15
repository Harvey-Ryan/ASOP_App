// Main window shell: top bar, left rail, content area, live theme picker.
// No framework, no innerHTML: the DOM is built with createElement only.
import { invoke } from "@tauri-apps/api/core";
import "./theme/themes.css";
import "./theme/shell.css";
import { THEMES, DEFAULT_THEME, applyTheme, type ThemeId } from "./theme/themes";

type View = "home" | "settings";

function el<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  props: Partial<HTMLElementTagNameMap[K]> & { cls?: string } = {},
  ...children: (Node | string)[]
): HTMLElementTagNameMap[K] {
  const { cls, ...rest } = props;
  const node = Object.assign(document.createElement(tag), rest);
  if (cls) node.className = cls;
  node.append(...children);
  return node;
}

function isTheme(id: string): id is ThemeId {
  return THEMES.some((t) => t.id === id);
}

let current: ThemeId = DEFAULT_THEME;
applyTheme(current);

const status = el("span", { cls: "status", role: "status" } as Partial<HTMLSpanElement>);
const content = el("main", { cls: "content", id: "content" });
const railButtons = new Map<View, HTMLButtonElement>();

function railItem(view: View, label: string): HTMLButtonElement {
  const b = el("button", { cls: "rail-item", type: "button" }, label);
  b.addEventListener("click", () => show(view));
  railButtons.set(view, b);
  return b;
}

// ── ASOP sign-in (minimal hook; the real Account page comes later) ──────────

type AuthStatus =
  | { state: "signedOut"; reason: string | null }
  | { state: "signingIn"; userCode: string; verifyUrl: string; expiresIn: number }
  | { state: "signedIn"; username: string | null };

const REASONS: Record<string, string> = {
  denied: "Sign-in was refused on the ASOP website.",
  expired: "The sign-in code expired. Start again.",
  failed: "Sign-in failed. Try again.",
  signedOutByServer: "ASOP signed this app out.",
  storeFailed: "Could not save the sign-in to Windows Credential Manager.",
};

const account = el("div", { cls: "account" });
// Re-reads the status every 3 s only while a sign-in is waiting AND this
// window exists (the window, and this timer, are destroyed on close).
let authTimer: number | undefined;

function renderAuth(s: AuthStatus): void {
  window.clearTimeout(authTimer);
  authTimer = undefined;
  const parts: (Node | string)[] = [];
  if (s.state === "signedIn") {
    parts.push(el("p", {}, s.username ? `Signed in to ASOP as ${s.username}.` : "Signed in to ASOP."));
    const out = el("button", { type: "button" }, "Sign out");
    out.addEventListener("click", () => void authAction("sign_out"));
    parts.push(out);
  } else if (s.state === "signingIn") {
    const link = el("input", { readOnly: true, value: s.verifyUrl, size: 48 });
    link.setAttribute("aria-label", "Sign-in page");
    parts.push(
      el("p", {}, "Open this page in your browser and confirm the code:"),
      link,
      el("p", {}, "Code: ", el("strong", {}, s.userCode)),
    );
    const cancel = el("button", { type: "button" }, "Cancel");
    cancel.addEventListener("click", () => void authAction("sign_out"));
    parts.push(cancel);
    authTimer = window.setTimeout(() => void refreshAuth(), 3000);
  } else {
    if (s.reason) parts.push(el("p", { cls: "muted" }, REASONS[s.reason] ?? "Signed out."));
    const go = el("button", { type: "button" }, "Sign in to ASOP");
    go.addEventListener("click", () => void authAction("sign_in_start"));
    parts.push(go);
  }
  account.replaceChildren(...parts);
}

async function refreshAuth(): Promise<void> {
  try {
    renderAuth(await invoke<AuthStatus>("auth_status"));
  } catch {
    status.textContent = "Sign-in status unavailable";
  }
}

async function authAction(cmd: "sign_in_start" | "sign_out"): Promise<void> {
  try {
    await invoke(cmd);
    status.textContent = "";
  } catch (e) {
    status.textContent = typeof e === "string" ? e : "Could not reach ASOP";
  }
  await refreshAuth();
}

function homeView(): HTMLElement {
  void refreshAuth();
  return el(
    "section",
    { cls: "panel" },
    el("h1", {}, "ASOP Player"),
    el("p", { cls: "muted" }, "The app lives in the tray; closing this window frees it completely."),
    el("h2", {}, "ASOP account"),
    account,
  );
}

function settingsView(): HTMLElement {
  const grid = el("div", { cls: "theme-grid", role: "radiogroup" } as Partial<HTMLDivElement>);
  grid.setAttribute("aria-label", "Theme");
  for (const t of THEMES) {
    const b = el(
      "button",
      { cls: "theme-swatch", type: "button" },
      el("span", { cls: "swatch-bar" }),
      el("span", { cls: "swatch-label" }, t.label),
    );
    // The swatch previews its own theme: theme selectors match any element.
    b.dataset.theme = t.id;
    b.dataset.look = t.look;
    b.dataset.id = t.id;
    b.setAttribute("role", "radio");
    b.setAttribute("aria-checked", String(t.id === current));
    b.addEventListener("click", () => void chooseTheme(t.id));
    grid.append(b);
  }
  return el(
    "section",
    { cls: "panel" },
    el("h1", {}, "Settings"),
    el("h2", {}, "Theme"),
    grid,
  );
}

function show(view: View): void {
  for (const [v, b] of railButtons) {
    if (v === view) b.setAttribute("aria-current", "page");
    else b.removeAttribute("aria-current");
  }
  if (view !== "home") {
    window.clearTimeout(authTimer);
    authTimer = undefined;
  }
  content.replaceChildren(view === "home" ? homeView() : settingsView());
}

function setTheme(id: ThemeId): void {
  current = id;
  applyTheme(id);
  for (const b of document.querySelectorAll<HTMLButtonElement>(".theme-swatch")) {
    b.setAttribute("aria-checked", String(b.dataset.id === id));
  }
}

async function chooseTheme(id: ThemeId): Promise<void> {
  const previous = current;
  setTheme(id);
  try {
    await invoke("set_theme", { theme: id });
    status.textContent = "";
  } catch {
    setTheme(previous);
    status.textContent = "Could not save theme";
  }
}

const root = document.getElementById("app");
if (root) {
  root.className = "shell";
  root.append(
    el("header", { cls: "topbar" }, el("span", { cls: "brand" }, "ASOP"), status),
    el("nav", { cls: "rail" }, railItem("home", "Home"), railItem("settings", "Settings")),
    content,
  );
  show("home");
}

invoke<string>("get_theme")
  .then((id) => {
    if (isTheme(id)) setTheme(id);
  })
  .catch(() => {
    status.textContent = "Settings unavailable";
  });
