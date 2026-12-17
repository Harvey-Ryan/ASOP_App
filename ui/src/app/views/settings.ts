// Settings: per-area alert switches, Show as Offline, the in-game overlay
// and its hotkeys, the mining reader, theme, reset to defaults and remove from this PC.
import { button, el, icon } from "../dom";
import * as ipc from "../ipc";
import { defineView, notice, section, type Ctx } from "../kit";
import { DEFAULT_THEME, THEMES } from "../../theme/themes";

interface SettingsData {
  alerts: ipc.Alerts | null;
  presence: ipc.PresenceStatus | null;
  overlay: ipc.OverlayView | null;
  hotkeys: ipc.HotkeysView | null;
  mining: ipc.MiningView | null;
}

async function load(): Promise<SettingsData> {
  const [alerts, presence, overlay, hotkeys, mining] = await Promise.all([
    ipc.getAlerts().catch(() => null),
    ipc.presenceSettings().catch(() => null),
    ipc.getOverlay().catch(() => null),
    ipc.getHotkeys().catch(() => null),
    ipc.getMining().catch(() => null),
  ]);
  return { alerts, presence, overlay, hotkeys, mining };
}

/** A circled "i" after a setting's name. Hovering or focusing it shows what the
 * setting does; a click (or Enter) keeps it open until clicked again, Escape
 * or a click elsewhere. The text is also the switch's description for screen
 * readers. */
function infoTip(id: string, label: string, text: string): { btn: HTMLButtonElement; tip: HTMLElement } {
  const tipId = `${id}-info`;
  const tip = el("span", { cls: "info-tip", id: tipId, attrs: { role: "tooltip" } }, text);
  const btn = el("button", { type: "button", cls: "info-btn", attrs: { "aria-label": `What ${label} does`, "aria-expanded": "false", "aria-controls": tipId } }, icon("info", 16));
  const close = (): void => {
    btn.setAttribute("aria-expanded", "false");
    document.removeEventListener("click", outside, true);
    document.removeEventListener("keydown", onKey, true);
  };
  const outside = (e: Event): void => {
    if (!btn.contains(e.target as Node)) close();
  };
  const onKey = (e: KeyboardEvent): void => {
    if (e.key === "Escape") close();
  };
  // Escape also hides a tip shown by hover or focus (it stays hidden until
  // the pointer or focus leaves and comes back).
  btn.addEventListener("keydown", (e) => {
    if (e.key === "Escape") {
      btn.dataset.hide = "1";
      close();
    }
  });
  const show = (): void => void delete btn.dataset.hide;
  btn.addEventListener("blur", show);
  btn.addEventListener("mouseleave", show);
  btn.addEventListener("click", () => {
    show();
    if (btn.getAttribute("aria-expanded") === "true") return close();
    btn.setAttribute("aria-expanded", "true");
    document.addEventListener("click", outside, true);
    document.addEventListener("keydown", onKey, true);
  });
  return { btn, tip };
}

/** An on/off switch (role="switch"): Space or Enter toggles it. With `info`,
 * a circled "i" after the name explains it (see infoTip). */
function toggle(id: string, label: string, help: string | null, on: boolean, change: (on: boolean) => Promise<boolean>, info?: string): HTMLElement {
  const sw = el("button", { type: "button", cls: "switch", id, attrs: { role: "switch", "aria-checked": String(on) } }, el("span", { cls: "knob" }));
  const name = el("label", { cls: "switch-label", htmlFor: id }, label);
  let lab: HTMLElement = name;
  if (info) {
    const t = infoTip(id, label, info);
    sw.setAttribute("aria-describedby", t.tip.id);
    lab = el("span", { cls: "label-line" }, name, t.btn, t.tip);
  }
  const out = el("span", { cls: "switch-result", attrs: { "aria-live": "polite" } });
  sw.addEventListener("click", () => {
    const next = sw.getAttribute("aria-checked") !== "true";
    sw.disabled = true;
    change(next).then(
      (now) => {
        sw.setAttribute("aria-checked", String(now));
        out.textContent = now ? "On" : "Off";
        out.className = "switch-result";
      },
      (e: unknown) => {
        out.textContent = ipc.asError(e).message;
        out.className = "switch-result result-bad";
      },
    ).finally(() => (sw.disabled = false));
  });
  return el("div", { cls: "setting" }, el("div", {}, lab, help ? el("p", { cls: "meta" }, help) : null), out, sw);
}

/** A labelled drop-down whose choice is saved at once. */
function choice<T>(id: string, label: string, options: { label: string; value: T }[], current: number, save: (v: T) => Promise<void>): HTMLElement {
  const sel = el("select", { cls: "select", id });
  options.forEach((o, i) => sel.append(el("option", { value: String(i), selected: i === current }, o.label)));
  const out = el("span", { cls: "switch-result", attrs: { "aria-live": "polite" } });
  sel.addEventListener("change", () => {
    const o = options[Number(sel.value)];
    if (!o) return;
    sel.disabled = true;
    save(o.value).then(
      () => {
        out.textContent = "Saved";
        out.className = "switch-result";
      },
      (e: unknown) => {
        out.textContent = ipc.asError(e).message;
        out.className = "switch-result result-bad";
      },
    ).finally(() => (sel.disabled = false));
  });
  return el("div", { cls: "setting" }, el("div", {}, el("label", { cls: "switch-label", htmlFor: id }, label)), out, sel);
}

const SIZES = [
  { label: "Small", value: { width: 420, height: 140 } },
  { label: "Medium", value: { width: 560, height: 180 } },
  { label: "Large", value: { width: 720, height: 240 } },
];
const PLACES = [
  { label: "Top centre", value: { x: null as number | null, y: 24 } },
  { label: "Top left", value: { x: 24 as number | null, y: 24 } },
  { label: "Top right", value: { x: 16384 as number | null, y: 24 } },
];
const OPACITIES = [100, 90, 75, 60, 45, 30].map((v) => ({ label: `${v} %`, value: v }));

/** The overlay's switch and layout; each change is saved (and applied) at once. */
function overlaySettings(view: ipc.OverlayView): HTMLElement {
  let cur = view.overlay;
  const save = async (patch: Partial<ipc.OverlaySettings>): Promise<ipc.OverlaySettings> => {
    cur = (await ipc.setOverlay({ ...cur, ...patch })).overlay;
    return cur;
  };
  const monitors = [
    { label: "Primary monitor", value: null as number | null },
    ...view.monitors.map((m) => ({ label: `Monitor ${m.index + 1} (${m.width} x ${m.height})${m.primary ? ", primary" : ""}`, value: m.index as number | null })),
  ];
  const pick = <T,>(opts: { value: T }[], same: (v: T) => boolean): number => Math.max(0, opts.findIndex((o) => same(o.value)));
  return el(
    "div",
    { cls: "card settings-list" },
    toggle("overlay-on", "Show the overlay in game", "Alerts also appear in a see-through strip over the game, by the switches above. It takes the mouse and keyboard only while you open its drawer with the drawer key.", cur.enabled, (on) =>
      save({ enabled: on }).then((o) => o.enabled),
    ),
    choice("overlay-monitor", "Monitor", monitors, pick(monitors, (v) => v === cur.monitor), (v) => save({ monitor: v }).then(() => undefined)),
    choice("overlay-place", "Position", PLACES, pick(PLACES, (v) => v.x === cur.x || (v.x !== null && cur.x !== null && v.x > 24 && cur.x > 24)), (v) => save(v).then(() => undefined)),
    choice("overlay-size", "Size", SIZES, pick(SIZES, (v) => v.width === cur.width && v.height === cur.height), (v) => save(v).then(() => undefined)),
    choice("overlay-opacity", "Opacity", OPACITIES, pick(OPACITIES, (v) => v === cur.opacity), (v) => save({ opacity: v }).then(() => undefined)),
  );
}

/** The key from a keydown, as the app writes it (`O`, `5`, `F9`), or null. */
function keyName(e: KeyboardEvent): string | null {
  // The character on the player's layout first (what Windows' key codes
  // follow for letters), else the physical key (Shift+5 gives "%").
  if (/^[a-z0-9]$/i.test(e.key)) return e.key.toUpperCase();
  const code = /^(?:Key([A-Z])|Digit([0-9])|(F[0-9]{1,2}))$/.exec(e.code);
  return code ? (code[1] ?? code[2] ?? code[3] ?? null) : null;
}

const STATE_TEXT: Record<ipc.HotkeyItem["state"], string> = {
  off: "Works while the game runs with the overlay on",
  on: "Active now",
  inUse: "In use by another app",
  clash: "Used by the game",
};

/** One hotkey: its keys, whether it works, and Change (captures the next combination). */
function hotkeyRow(item: ipc.HotkeyItem, rerender: (v: ipc.HotkeysView) => void): HTMLElement {
  const keys = el("kbd", { cls: "hotkey-keys" }, item.binding);
  const out = el("span", { cls: item.problem ? "switch-result result-bad" : "switch-result", attrs: { "aria-live": "polite" } }, item.problem ?? STATE_TEXT[item.state]);
  const change = el("button", { type: "button", cls: "btn" }, "Change");
  let capturing = false;
  const stop = (text: string, bad: boolean): void => {
    capturing = false;
    window.removeEventListener("keydown", onKey, true);
    change.textContent = "Change";
    out.textContent = text;
    out.className = bad ? "switch-result result-bad" : "switch-result";
  };
  const onKey = (e: KeyboardEvent): void => {
    e.preventDefault();
    e.stopPropagation();
    if (e.key === "Escape") return stop("Not changed.", false);
    if (["Control", "Shift", "Alt", "Meta", "AltGraph", "OS"].includes(e.key)) return; // wait for the key itself
    const k = keyName(e);
    if (!k) return stop("Use a letter, a digit or F1-F24 with Ctrl, Alt, Shift or Win.", true);
    const combo = [e.ctrlKey ? "Ctrl" : "", e.altKey ? "Alt" : "", e.shiftKey ? "Shift" : "", e.metaKey ? "Win" : "", k].filter(Boolean).join("+");
    window.removeEventListener("keydown", onKey, true);
    change.disabled = true;
    out.textContent = `Saving ${combo}...`;
    ipc.setHotkey(item.id, combo).then(
      (v) => rerender(v),
      (err: unknown) => {
        change.disabled = false;
        stop(ipc.asError(err).message, true);
      },
    );
  };
  change.addEventListener("click", () => {
    if (capturing) return stop("Not changed.", false);
    capturing = true;
    change.textContent = "Cancel";
    out.className = "switch-result";
    out.textContent = "Press the new combination (Escape cancels).";
    window.addEventListener("keydown", onKey, true);
  });
  return el("div", { cls: "setting" }, el("div", {}, el("p", { cls: "switch-label" }, item.label), keys), out, change);
}

/** The Hotkeys block: each binding, its state, Change; the clash note. */
function hotkeysSettings(view: ipc.HotkeysView): HTMLElement {
  const box = el("div", { cls: "card settings-list" });
  const render = (v: ipc.HotkeysView): void => {
    box.replaceChildren(...v.items.map((i) => hotkeyRow(i, render)), el("p", { cls: "meta" }, v.note));
  };
  render(view);
  return box;
}

/** The mining reader: switch, area (pick on the overlay, forget), its key, the last reading. */
function miningSettings(view: ipc.MiningView, ctx: Ctx): HTMLElement {
  const area = view.region ? `Monitor ${view.region.monitor + 1}: ${view.region.w} × ${view.region.h} px at ${view.region.x}, ${view.region.y}` : "No area picked yet.";
  const state = view.running ? "Reading now." : view.enabled ? "On: it reads while the game runs and an area is picked." : "Off.";
  const pick = button("Pick the area", () => ctx.run("mining-pick", () => ipc.pickMiningArea()), "btn", { "data-key": "mining-pick" });
  const forget = view.region
    ? button("Forget the area", () => ctx.run("mining-forget", async () => {
        await ipc.setMining(view.enabled, true);
        return { message: "The area is forgotten." };
      }), "btn", { "data-key": "mining-forget" })
    : null;
  const last = view.last
    ? el("div", {}, el("p", { cls: "switch-label" }, `Last reading: ${view.last.text}`), el("p", { cls: "meta" }, view.last.summary))
    : el("p", { cls: "meta" }, "No reading yet this session.");
  return el(
    "div",
    { cls: "card settings-list" },
    toggle(
      "mining-on",
      "Read the mining scan number",
      "Reads the signature number from the area you pick, with Windows' own text reader, only while this is on and the game runs. Nothing leaves your PC.",
      view.enabled,
      (on) => ipc.setMining(on).then((v) => v.enabled),
    ),
    el("div", { cls: "setting setting-wrap" }, el("div", {}, el("p", {}, "Area"), el("p", { cls: "meta" }, area)), el("span", { cls: "confirm" }, pick, forget)),
    ctx.result("mining-pick"),
    ctx.result("mining-forget"),
    el("div", { cls: "setting" }, el("div", {}, el("p", {}, "Hotkey"), el("p", { cls: "meta" }, `${view.hotkey} switches it on or off in game (change it under Hotkeys).`))),
    el("div", { cls: "setting" }, el("div", {}, el("p", {}, "Status"), el("p", { cls: "meta" }, view.problem ?? state)), last),
  );
}

/**
 * Two-step button for a reset or removal: the first press asks, the second
 * (danger style) does it, Cancel puts it back.
 */
function dangerConfirm(ctx: Ctx, key: string, label: string, question: string, yesLabel: string, action: () => Promise<ipc.Done>): HTMLElement {
  const box = el("span", { cls: "confirm" });
  const start = (): void => {
    const first = button(label, ask, "btn", { "data-key": key });
    if (ctx.busy(key)) {
      first.disabled = true;
      first.setAttribute("aria-busy", "true");
    }
    box.replaceChildren(first);
  };
  const ask = (): void => {
    const yes = button(yesLabel, () => ctx.run(key, action), "btn btn-danger", { "data-key": key });
    const no = button("Cancel", () => {
      start();
      (box.firstElementChild as HTMLElement | null)?.focus();
    });
    box.replaceChildren(el("span", { cls: "confirm-q" }, question), yes, no);
    no.focus();
  };
  start();
  return box;
}

function resetAndRemove(ctx: Ctx): HTMLElement {
  const reset = dangerConfirm(
    ctx,
    "reset",
    "Reset to defaults",
    "Put every setting back as it was on first start?",
    "Reset",
    async () => {
      const done = await ipc.resetSettings();
      ctx.chooseTheme(DEFAULT_THEME);
      return done;
    },
  );
  const remove = dangerConfirm(
    ctx,
    "remove",
    "Remove from this PC",
    "Sign out and delete all ASOP Player data from this PC, then close the app?",
    "Remove and close",
    () => ipc.removeAppData(),
  );
  return el(
    "div",
    { cls: "card settings-list" },
    el(
      "div",
      { cls: "setting setting-wrap" },
      el("div", {}, el("p", {}, "Reset to defaults"), el("p", { cls: "meta" }, "Theme, alert switches, overlay, selected server, game folder and Show me as offline go back to their defaults. You stay signed in.")),
      reset,
    ),
    ctx.result("reset"),
    el(
      "div",
      { cls: "setting setting-wrap" },
      el(
        "div",
        {},
        el("p", {}, "Remove from this PC"),
        el("p", { cls: "meta" }, "Signs you out of ASOP and deletes your settings, saved sign-in, window data and notification entries, then closes the app. Delete asop-player.exe afterwards to finish uninstalling."),
      ),
      remove,
    ),
    ctx.result("remove"),
  );
}

function render(d: SettingsData, ctx: Ctx): Node {
  const alerts = d.alerts
    ? el(
        "div",
        { cls: "card settings-list" },
        ...ipc.AREAS.map((a) =>
          toggle(`alert-${a.id}`, a.label, null, d.alerts![a.id], (on) => ipc.setAlert(a.id, on).then((all) => all[a.id]), a.info),
        ),
      )
    : el("p", { cls: "empty" }, "Alert settings are unavailable.");
  const presence = d.presence
    ? el(
        "div",
        { cls: "card settings-list" },
        toggle(
          "offline",
          "Show me as offline",
          "ASOP never shows you as in game while this is on.",
          d.presence.showAsOffline,
          (on) => ipc.setShowAsOffline(on).then((p) => p.showAsOffline),
        ),
      )
    : el("p", { cls: "empty" }, "Presence settings are unavailable.");

  const grid = el("div", { cls: "theme-grid", attrs: { role: "radiogroup", "aria-label": "Theme" } });
  for (const t of THEMES) {
    const b = el(
      "button",
      { cls: "theme-swatch", type: "button", attrs: { role: "radio", "aria-checked": String(t.id === ctx.theme()) } },
      el("span", { cls: "swatch-bar" }),
      el("span", { cls: "swatch-label" }, t.label),
    );
    // The swatch previews its own theme: theme selectors match any element.
    b.dataset.theme = t.id;
    b.dataset.look = t.look;
    b.dataset.id = t.id;
    b.addEventListener("click", () => ctx.chooseTheme(t.id));
    grid.append(b);
  }
  return el(
    "div",
    { cls: "stack" },
    section(
      "Alerts",
      null,
      el("p", { cls: "meta" }, "Each area stays on while you are signed in; these switches only say whether it alerts you. Alerts show as Windows notifications, and on the in-game overlay when it is on. Hover or click the i for what each one does."),
      alerts,
      notice(
        "SOS calls from org mates alert you even with every other area off; turn that switch off to stop them. Allied calls take effect once ASOP supports allies.",
        "info",
      ),
    ),
    section("Presence", null, presence),
    section("In-game overlay", null, d.overlay ? overlaySettings(d.overlay) : el("p", { cls: "empty" }, "Overlay settings are unavailable.")),
    section(
      "Hotkeys",
      null,
      d.hotkeys ? hotkeysSettings(d.hotkeys) : el("p", { cls: "empty" }, "Hotkey settings are unavailable."),
      notice("The drawer key opens the overlay's drawer (Escape closes it). The SOS key sends an SOS only when pressed twice within 3 seconds. The mining key switches the mining reader on or off.", "info"),
    ),
    section(
      "Mining reader",
      null,
      d.mining ? miningSettings(d.mining, ctx) : el("p", { cls: "empty" }, "Mining reader settings are unavailable."),
      notice("Pick the area while the game runs: the overlay covers your screen and you drag a box around the scan number. Works with the game in borderless windowed mode.", "info"),
    ),
    section("Theme", null, grid),
    section("Reset and remove", null, resetAndRemove(ctx)),
  );
}

export const settingsView = defineView<SettingsData>({ id: "settings", title: "Settings", icon: "settings", needsSignIn: false, load, render });
