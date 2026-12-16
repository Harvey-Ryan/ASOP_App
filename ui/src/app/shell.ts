// Main window shell: top bar (server switcher, your name there, theme
// picker), left rail, and the view area with its loading / empty / error /
// stale states.
//
// Data flow: a view fetches when it opens; the app pushes "fetch again"
// (ASOP alert-stream notices) and "sign-in changed" over one channel. No
// timers, no polling. Fetched data is kept in memory only, and dies with this
// window (the app destroys the window and its web view on close).
import { button, el, icon, when } from "./dom";
import * as ipc from "./ipc";
import { resultLine, type Ctx, type Result, type ViewDef, type ViewId } from "./kit";
import { homeView } from "./views/home";
import { eventsView } from "./views/events";
import { jobsView } from "./views/jobs";
import { marketView } from "./views/market";
import { lootView } from "./views/loot";
import { noticesView } from "./views/notices";
import { settingsView } from "./views/settings";
import { sosView } from "./views/sos";
import { partyView } from "./views/party";
import { THEMES, DEFAULT_THEME, applyTheme, type ThemeId } from "../theme/themes";

const VIEWS: ViewDef[] = [homeView, eventsView, jobsView, marketView, lootView, noticesView, sosView, partyView, settingsView];

interface Cached {
  data: unknown;
  at: Date;
}

export function startApp(root: HTMLElement): void {
  let theme: ThemeId = DEFAULT_THEME;
  let current: ViewDef = VIEWS[0];
  let signedIn = false;
  let guilds: ipc.GuildList = { selected: null, guilds: [] };
  let loadSeq = 0;
  const cache = new Map<ViewId, Cached>();
  const results = new Map<string, Result>();
  const busy = new Set<string>();
  let focusKey: string | null = null;

  applyTheme(theme);

  // ── Top bar ───────────────────────────────────────────────────────────────
  const live = el("span", { cls: "live", attrs: { role: "status", "aria-live": "polite" } });
  const serverSelect = el("select", { cls: "select", id: "server" });
  const serverLabel = el("label", { cls: "sr-only", htmlFor: "server" }, "ASOP server");
  const profile = el("span", { cls: "profile" });
  const serverBox = el("div", { cls: "server" }, serverLabel, serverSelect, profile);
  serverSelect.addEventListener("change", () => void switchServer(serverSelect.value));

  const themeSelect = el("select", { cls: "select", id: "theme" });
  for (const t of THEMES) themeSelect.append(el("option", { value: t.id }, t.label));
  themeSelect.addEventListener("change", () => chooseTheme(themeSelect.value));
  const themeBox = el("div", { cls: "theme-pick" }, el("label", { cls: "sr-only", htmlFor: "theme" }, "Theme"), themeSelect);

  const topbar = el(
    "header",
    { cls: "topbar" },
    el("span", { cls: "brand" }, icon("logo", 20), el("span", {}, "ASOP")),
    serverBox,
    el("span", { cls: "spacer" }),
    live,
    themeBox,
  );

  // ── Rail ──────────────────────────────────────────────────────────────────
  const rail = el("nav", { cls: "rail", attrs: { "aria-label": "Sections" } });
  const railButtons = new Map<ViewId, HTMLButtonElement>();
  for (const v of VIEWS) {
    const b = button(el("span", { cls: "rail-label" }, v.title), () => show(v.id), "rail-item", { "aria-label": v.title, title: v.title });
    b.prepend(icon(v.icon, 18));
    railButtons.set(v.id, b);
    rail.append(b);
  }
  rail.addEventListener("keydown", (e) => {
    if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return;
    const list = [...railButtons.values()];
    const i = list.indexOf(document.activeElement as HTMLButtonElement);
    if (i < 0) return;
    e.preventDefault();
    list[(i + (e.key === "ArrowDown" ? 1 : list.length - 1)) % list.length].focus();
  });

  const content = el("main", { cls: "content", id: "content", tabIndex: -1 });
  root.className = "shell";
  root.replaceChildren(topbar, rail, content);

  // ── Views ─────────────────────────────────────────────────────────────────
  const ctx: Ctx = {
    run(key, action) {
      if (busy.has(key)) return;
      busy.add(key);
      results.delete(key);
      focusKey = key;
      render();
      action()
        .then((d) => results.set(key, { ok: true, text: d.message }))
        .catch((e) => results.set(key, { ok: false, text: ipc.asError(e).message }))
        .finally(() => {
          busy.delete(key);
          live.textContent = results.get(key)?.text ?? "";
          void load(current, true);
        });
    },
    result(key) {
      const r = results.get(key);
      return r ? resultLine(r) : null;
    },
    busy: (key) => busy.has(key),
    go: (v) => show(v),
    reload: () => void load(current, true),
    authChanged: () => void refreshAuth(),
    chooseTheme: (id) => chooseTheme(id),
    theme: () => theme,
  };

  function header(v: ViewDef, state: Cached | undefined, refreshing: boolean, staleError: ipc.UiError | null): HTMLElement {
    const sel = guilds.guilds.find((g) => g.id === guilds.selected);
    const refresh = button(icon("refresh", 16), () => ctx.reload(), "btn btn-icon", { "aria-label": `Refresh ${v.title}`, "data-key": "refresh" });
    if (refreshing) refresh.setAttribute("aria-busy", "true");
    const fresh = staleError
      ? el("span", { cls: "fresh stale" }, icon("warn", 14), `Not updated: ${staleError.message} Showing ${when(state?.at.toISOString())}.`)
      : refreshing
        ? el("span", { cls: "fresh" }, "Updating…")
        : state
          ? el("span", { cls: "fresh" }, `Updated ${state.at.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })}`)
          : null;
    return el(
      "div",
      { cls: "view-head" },
      el("h1", {}, v.title),
      v.needsSignIn && sel ? el("span", { cls: "chip" }, sel.tag ?? sel.name) : null,
      el("span", { cls: "spacer" }),
      v.id !== "settings" ? fresh : null,
      v.id !== "settings" ? refresh : null,
    );
  }

  let lastError: ipc.UiError | null = null;
  let refreshing = false;

  function render(): void {
    const v = current;
    const state = cache.get(v.id);
    const parts: Node[] = [header(v, state, refreshing, state ? lastError : null)];
    if (v.needsSignIn && !signedIn && !state) {
      parts.push(signInPrompt());
    } else if (state) {
      parts.push(v.render(state.data, ctx));
    } else if (lastError) {
      if (lastError.code === "signedOut") parts.push(signInPrompt());
      else
        parts.push(
          el(
            "div",
            { cls: "state state-error", attrs: { role: "alert" } },
            icon("warn", 22),
            el("p", {}, lastError.message),
            button("Try again", () => ctx.reload(), "btn"),
          ),
        );
    } else {
      parts.push(
        el(
          "div",
          { cls: "state state-loading", attrs: { "aria-busy": "true" } },
          el("div", { cls: "skeleton" }),
          el("div", { cls: "skeleton" }),
          el("div", { cls: "skeleton short" }),
          el("span", { cls: "sr-only" }, "Loading"),
        ),
      );
    }
    // Re-rendering replaces the nodes: keep keyboard focus on the same
    // control (by its data-key), else on the view area.
    const active = document.activeElement;
    const hadFocus = content.contains(active);
    const keep = focusKey ?? (hadFocus && active instanceof HTMLElement ? active.dataset.key : undefined);
    const scroll = content.scrollTop;
    content.replaceChildren(el("div", { cls: `view view-${v.id}` }, ...parts));
    content.scrollTop = scroll;
    const target = keep ? content.querySelector<HTMLButtonElement>(`[data-key="${CSS.escape(keep)}"]`) : null;
    if (target && !target.disabled) {
      target.focus();
      if (keep === focusKey) focusKey = null;
    } else if (hadFocus) content.focus();
  }

  function signInPrompt(): HTMLElement {
    return el(
      "div",
      { cls: "state state-signin" },
      el("p", {}, "Sign in to ASOP to see this."),
      button("Go to Home to sign in", () => show("home"), "btn btn-primary"),
    );
  }

  async function load(v: ViewDef, force = false): Promise<void> {
    const seq = ++loadSeq;
    if (v.needsSignIn && !signedIn) {
      lastError = null;
      refreshing = false;
      render();
      return;
    }
    refreshing = true;
    if (!force) lastError = null;
    render();
    try {
      const data = await v.load();
      if (seq !== loadSeq || v !== current) return;
      cache.set(v.id, { data, at: new Date() });
      lastError = null;
    } catch (e) {
      if (seq !== loadSeq || v !== current) return;
      lastError = ipc.asError(e);
      if (lastError.code === "signedOut") {
        cache.clear();
        signedIn = false;
      }
    }
    refreshing = false;
    render();
  }

  function show(id: ViewId): void {
    const v = VIEWS.find((x) => x.id === id) ?? VIEWS[0];
    if (v !== current) {
      results.clear();
      lastError = null;
    }
    current = v;
    for (const [vid, b] of railButtons) {
      if (vid === id) b.setAttribute("aria-current", "page");
      else b.removeAttribute("aria-current");
    }
    void load(v);
  }

  // ── Servers ───────────────────────────────────────────────────────────────
  function renderServers(): void {
    serverSelect.replaceChildren(
      ...guilds.guilds.map((g) => el("option", { value: g.id, selected: g.id === guilds.selected }, g.tag ? `${g.name} [${g.tag}]` : g.name)),
    );
    const sel = guilds.guilds.find((g) => g.id === guilds.selected);
    serverBox.hidden = !signedIn || guilds.guilds.length === 0;
    serverSelect.disabled = guilds.guilds.length < 2;
    profile.replaceChildren(sel && sel.profileName ? el("span", {}, "as ", el("strong", {}, sel.profileName)) : "");
  }

  async function loadServers(): Promise<void> {
    if (!signedIn) {
      guilds = { selected: null, guilds: [] };
      renderServers();
      return;
    }
    try {
      guilds = await ipc.listGuilds();
    } catch (e) {
      const err = ipc.asError(e);
      if (err.code === "signedOut") signedIn = false;
      else live.textContent = `Servers: ${err.message}`;
    }
    renderServers();
  }

  async function switchServer(id: string): Promise<void> {
    const before = guilds.selected;
    try {
      await ipc.selectGuild(id);
      guilds.selected = id;
      cache.clear();
      results.clear();
      renderServers();
      void load(current, true);
    } catch (e) {
      guilds.selected = before;
      renderServers();
      live.textContent = ipc.asError(e).message;
    }
  }

  // ── Sign-in state ─────────────────────────────────────────────────────────
  async function refreshAuth(): Promise<void> {
    let now = false;
    try {
      now = (await ipc.authStatus()).state === "signedIn";
    } catch {
      now = false;
    }
    const changed = now !== signedIn;
    signedIn = now;
    if (changed) {
      cache.clear();
      results.clear();
      await loadServers();
    }
    // Home shows the sign-in state itself, so it reloads on every change.
    if (changed || current.id === "home") void load(current, true);
  }

  // ── Theme ─────────────────────────────────────────────────────────────────
  function setTheme(id: ThemeId): void {
    theme = id;
    applyTheme(id);
    themeSelect.value = id;
    for (const b of document.querySelectorAll<HTMLElement>(".theme-swatch")) {
      b.setAttribute("aria-checked", String(b.dataset.id === id));
    }
  }

  function chooseTheme(id: string): void {
    const t = THEMES.find((x) => x.id === id);
    if (!t) return;
    const previous = theme;
    setTheme(t.id);
    ipc.setThemeIpc(t.id).then(
      () => (live.textContent = ""),
      () => {
        setTheme(previous);
        live.textContent = "Could not save the theme.";
      },
    );
  }

  // ── Updates pushed by the app ─────────────────────────────────────────────
  ipc.subscribe((p) => {
    if (p.type === "auth") {
      void refreshAuth();
      return;
    }
    if (p.type === "open") {
      // A notification was clicked while this window was open.
      if (VIEWS.some((v) => v.id === p.view)) show(p.view as ViewId);
      return;
    }
    const hit = p.areas.includes("all") || p.areas.includes(current.id);
    for (const a of p.areas) if (a !== current.id) cache.delete(a as ViewId);
    if (p.areas.includes("all")) {
      for (const k of [...cache.keys()]) if (k !== current.id) cache.delete(k);
    }
    if (hit) void load(current, true);
  });

  // ── Start ─────────────────────────────────────────────────────────────────
  const first = (location.hash.slice(1) as ViewId) || "home";
  ipc.getTheme().then(
    (id) => {
      if (THEMES.some((t) => t.id === id)) setTheme(id as ThemeId);
    },
    () => (live.textContent = "Settings unavailable"),
  );
  setTheme(theme);
  renderServers();
  void (async () => {
    try {
      signedIn = (await ipc.authStatus()).state === "signedIn";
    } catch {
      signedIn = false;
    }
    await loadServers();
    show(VIEWS.some((v) => v.id === first) ? first : "home");
  })();
}
