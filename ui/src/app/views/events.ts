// Events: what is coming up on the selected server, your sign-up, roles and
// waitlists. You act only for yourself here; creating and running events
// stays on the ASOP website.
import { el, relative, when } from "../dom";
import * as ipc from "../ipc";
import { actionButton, badge, defineView, list, meta, notice, type Ctx, type Tone } from "../kit";

const PHASE: Record<ipc.EventItem["phase"], [string, Tone]> = {
  live: ["Live", "ok"],
  soon: ["Soon", "warn"],
  upcoming: ["Upcoming", "plain"],
  ended: ["Ended", "plain"],
  cancelled: ["Cancelled", "danger"],
  unknown: ["", "plain"],
};

function mineBadge(m: ipc.EventMine): HTMLElement | null {
  if (m.status === "yes") return badge(m.roleName ? `Going · ${m.roleName}` : "Going", "ok");
  if (m.status === "maybe") return badge("Maybe", "warn");
  return null;
}

function roleLine(e: ipc.EventItem, r: ipc.EventRole, ctx: Ctx): HTMLElement {
  const full = r.taken >= r.count;
  const mineHere = e.mine.role === r.key;
  const waitingHere = e.mine.waitlistRole === r.key;
  const k = (what: string) => `${e.id}:${what}:${r.key}`;
  let act: Node | null = null;
  if (e.canChange && !mineHere) {
    if (!full) act = actionButton(ctx, k("rsvp"), "Take this role", () => ipc.eventRsvp(e.guildId, e.id, r.key, false));
    else if (!waitingHere) act = actionButton(ctx, k("wait"), "Join waitlist", () => ipc.waitlistJoin(e.guildId, e.id, r.key));
    else act = actionButton(ctx, k("unwait"), "Leave waitlist", () => ipc.waitlistLeave(e.guildId, e.id));
  }
  return el(
    "div",
    { cls: "role" },
    el("span", { cls: "role-name" }, r.name),
    el("span", { cls: "role-fill", attrs: { "aria-label": `${r.taken} of ${r.count} taken` } }, `${r.taken}/${r.count}`),
    r.waiting ? el("span", { cls: "meta" }, `${r.waiting} waiting`) : null,
    mineHere ? badge("You", "ok") : null,
    waitingHere ? badge(e.mine.waitlistPlace ? `Waitlist #${e.mine.waitlistPlace}` : "Waitlist", "info") : null,
    act,
    ctx.result(k("rsvp")) ?? ctx.result(k("wait")) ?? ctx.result(k("unwait")),
  );
}

function eventRow(e: ipc.EventItem, now: string, ctx: Ctx): HTMLElement {
  const [phase, tone] = PHASE[e.phase] ?? PHASE.unknown;
  const k = (what: string) => `${e.id}:${what}`;
  const actions: Node[] = [];
  if (e.canChange) {
    if (e.mine.status !== "yes") actions.push(actionButton(ctx, k("yes"), "Sign up", () => ipc.eventRsvp(e.guildId, e.id, null, false), true));
    if (e.mine.status !== "maybe") actions.push(actionButton(ctx, k("maybe"), "Maybe", () => ipc.eventRsvp(e.guildId, e.id, null, true)));
    if (e.mine.status === "yes" || e.mine.status === "maybe")
      actions.push(actionButton(ctx, k("no"), "Withdraw", () => ipc.eventUnrsvp(e.guildId, e.id)));
  }
  const result = ctx.result(k("yes")) ?? ctx.result(k("maybe")) ?? ctx.result(k("no"));
  return el(
    "article",
    { cls: "event", attrs: { "aria-label": e.name } },
    el(
      "div",
      { cls: "event-when" },
      el("strong", {}, when(e.startTime)),
      el("span", { cls: "meta" }, relative(e.startTime, now)),
    ),
    el(
      "div",
      { cls: "event-body" },
      el(
        "div",
        { cls: "row-head" },
        el("h3", { cls: "row-title" }, e.name),
        phase ? badge(phase, tone) : null,
        e.ally ? badge(`Shared by ${e.hostTag}`, "info") : null,
        mineBadge(e.mine),
      ),
      meta(
        e.musterPoint ? `Muster: ${e.musterPoint}` : null,
        e.vcNames.length ? `Voice: ${e.vcNames.join(", ")}` : null,
        `${e.yes} going${e.slots ? ` of ${e.slots}` : ""}`,
        e.maybe ? `${e.maybe} maybe` : null,
      ),
      e.briefingSummary ? el("p", { cls: "brief" }, e.briefingSummary) : null,
      e.roles.length ? el("div", { cls: "roles" }, ...e.roles.map((r) => roleLine(e, r, ctx))) : null,
      actions.length ? el("div", { cls: "actions" }, ...actions) : null,
      !e.canChange && e.phase !== "ended" ? el("p", { cls: "meta" }, "Sign-ups for this one are closed or managed on the website.") : null,
      result,
    ),
  );
}

function render(v: ipc.EventsView, ctx: Ctx): Node {
  const open = v.events.filter((e) => e.phase !== "ended" && e.phase !== "cancelled");
  const past = v.events.filter((e) => e.phase === "ended" || e.phase === "cancelled");
  return el(
    "div",
    { cls: "stack" },
    v.serversUnavailable ? notice("Discord could not list every server; some events may be missing.", "warn") : null,
    list(
      open.map((e) => eventRow(e, v.serverNow, ctx)),
      "Nothing scheduled on this server yet. Events your hosts create on the ASOP website show up here.",
    ),
    past.length ? el("h2", { cls: "section-title" }, "Ended or cancelled") : null,
    past.length ? list(past.map((e) => eventRow(e, v.serverNow, ctx)), "") : null,
  );
}

export const eventsView = defineView<ipc.EventsView>({ id: "events", title: "Events", icon: "events", load: ipc.eventsList, render });
