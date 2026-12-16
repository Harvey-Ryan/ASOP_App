// Jobs: the Crew Board. Take an open job, leave one you crew. Posting jobs
// stays on the ASOP website.
import { el, relative } from "../dom";
import * as ipc from "../ipc";
import { badge, confirmButton, defineView, list, meta, notice, section, type Ctx } from "../kit";

const KIND: Record<string, string> = {
  HAULING: "Hauling",
  ESCORT: "Escort",
  MINING: "Mining",
  SALVAGE: "Salvage",
  CRAFTING: "Crafting",
  BOUNTY: "Bounty",
  MEDICAL: "Medical",
  OTHER: "Other",
};

function jobRow(j: ipc.JobItem, now: string, ctx: Ctx, mode: "open" | "posted" | "crewing"): HTMLElement {
  const full = j.taken >= j.slots;
  const k = (w: string) => `${j.id}:${w}`;
  let act: Node | null = null;
  if (mode === "open" && j.canTake && !full)
    act = confirmButton(ctx, k("take"), "Take", `Take "${j.title}"?`, () => ipc.jobTake(j.guildId, j.id));
  if (mode === "crewing" && j.status === "OPEN")
    act = confirmButton(ctx, k("leave"), "Leave", `Leave "${j.title}"?`, () => ipc.jobLeave(j.guildId, j.id), false);
  return el(
    "div",
    { cls: "row-main" },
    el(
      "div",
      { cls: "row-head" },
      badge(KIND[j.kind] ?? "Job", "info"),
      el("h3", { cls: "row-title" }, j.title),
      el("span", { cls: "fill", attrs: { "aria-label": `${j.taken} of ${j.slots} crew` } }, full ? "Full" : `${j.taken}/${j.slots}`),
    ),
    meta(j.reward ? `Reward: ${j.reward}` : null, j.location, j.whenText, `by ${j.poster}`, `ends ${relative(j.expiresAt, now)}`),
    mode !== "open" && j.crew.length ? meta(`Crew: ${j.crew.join(", ")}`) : null,
    act ? el("div", { cls: "actions" }, act) : null,
    ctx.result(k("take")) ?? ctx.result(k("leave")),
  );
}

function render(v: ipc.JobsView, ctx: Ctx): Node {
  return el(
    "div",
    { cls: "stack" },
    v.serversUnavailable ? notice("Discord could not list every server; some jobs may be missing.", "warn") : null,
    section("Open jobs", v.open.length, list(v.open.map((j) => jobRow(j, v.serverNow, ctx, "open")), "No open jobs on the board right now.")),
    section("You crew", v.crewing.length, list(v.crewing.map((j) => jobRow(j, v.serverNow, ctx, "crewing")), "You are not on any crew.")),
    section("You posted", v.posted.length, list(v.posted.map((j) => jobRow(j, v.serverNow, ctx, "posted")), "You have not posted any jobs. Post them on the ASOP website.")),
  );
}

export const jobsView = defineView<ipc.JobsView>({ id: "jobs", title: "Jobs", icon: "jobs", load: ipc.jobsList, render });
