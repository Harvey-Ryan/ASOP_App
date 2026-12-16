// Settings: per-area alert switches, Show as Offline, theme.
import { el } from "../dom";
import * as ipc from "../ipc";
import { defineView, notice, section, type Ctx } from "../kit";
import { THEMES } from "../../theme/themes";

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
  );
}

export const settingsView = defineView<SettingsData>({ id: "settings", title: "Settings", icon: "settings", needsSignIn: false, load, render });
