// Settings: per-area alert switches, Show as Offline, theme, reset to
// defaults and remove from this PC.
import { button, el } from "../dom";
import * as ipc from "../ipc";
import { defineView, notice, section, type Ctx } from "../kit";
import { DEFAULT_THEME, THEMES } from "../../theme/themes";

interface SettingsData {
  alerts: ipc.Alerts | null;
  presence: ipc.PresenceStatus | null;
}

async function load(): Promise<SettingsData> {
  const [alerts, presence] = await Promise.all([ipc.getAlerts().catch(() => null), ipc.presenceSettings().catch(() => null)]);
  return { alerts, presence };
}

/** An on/off switch (role="switch"): Space or Enter toggles it. */
function toggle(id: string, label: string, help: string | null, on: boolean, change: (on: boolean) => Promise<boolean>): HTMLElement {
  const sw = el("button", { type: "button", cls: "switch", id, attrs: { role: "switch", "aria-checked": String(on) } }, el("span", { cls: "knob" }));
  const lab = el("label", { cls: "switch-label", htmlFor: id }, label);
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
      el("div", {}, el("p", {}, "Reset to defaults"), el("p", { cls: "meta" }, "Theme, alert switches, selected server, game folder and Show me as offline go back to their defaults. You stay signed in.")),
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
          toggle(`alert-${a.id}`, a.label, null, d.alerts![a.id], (on) => ipc.setAlert(a.id, on).then((all) => all[a.id])),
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
      el("p", { cls: "meta" }, "Each area stays on while you are signed in; these switches only say whether it alerts you."),
      alerts,
      notice(
        "SOS calls from org mates alert you even with every other area off; turn that switch off to stop them. Allied calls take effect once ASOP supports allies.",
        "info",
      ),
    ),
    section("Presence", null, presence),
    section("Theme", null, grid),
    section("Reset and remove", null, resetAndRemove(ctx)),
  );
}

export const settingsView = defineView<SettingsData>({ id: "settings", title: "Settings", icon: "settings", needsSignIn: false, load, render });
