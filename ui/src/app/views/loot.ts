// Loot: open picking sessions (pick when it is your turn), your wins, and the
// last session's results.
import { el, when } from "../dom";
import * as ipc from "../ipc";
import { badge, confirmButton, defineView, list, meta, notice, section, type Ctx } from "../kit";

function draftBlock(d: ipc.DraftView, ctx: Ctx): HTMLElement {
  const items = d.itemsLeft.map((i) => {
    const k = `${d.sessionId}:${i.itemId}`;
    return el(
      "div",
      { cls: "row-main row-inline" },
      el("span", { cls: "row-title" }, `${i.quantity} × ${i.name}`),
      i.qualityLevel !== null ? el("span", { cls: "meta" }, `Quality ${i.qualityLevel}`) : null,
      d.myTurn ? confirmButton(ctx, k, "Pick", `Pick ${i.name}?`, () => ipc.lootPick(d.guildId, d.sessionId, i.itemId)) : null,
      ctx.result(k),
    );
  });
  const more = d.itemsLeftCount - d.itemsLeft.length;
  return el(
    "article",
    { cls: `card${d.myTurn ? " card-accent" : ""}`, attrs: { "aria-label": d.eventName ?? "Loot session" } },
    el(
      "div",
      { cls: "row-head" },
      el("h3", { cls: "row-title" }, d.eventName ?? "Loot session"),
      d.myTurn ? badge("Your turn", "ok") : badge(d.picksBeforeMe ? `${d.picksBeforeMe} picks before you` : "Waiting", "warn"),
    ),
    meta(`Round ${d.round} of ${d.totalRounds}`, `${d.itemsLeftCount} items left`),
    list(items, "No items left."),
    more > 0 ? el("p", { cls: "meta" }, `${more} more on the ASOP website.`) : null,
  );
}

function render(v: ipc.LootView, ctx: Ctx): Node {
  const op = v.lastOp;
  return el(
    "div",
    { cls: "stack" },
    v.serversUnavailable ? notice("Discord could not list every server; some loot may be missing.", "warn") : null,
    section("Picking now", v.drafts.length, v.drafts.length ? el("div", { cls: "stack" }, ...v.drafts.map((d) => draftBlock(d, ctx))) : el("p", { cls: "empty" }, "No loot session is open.")),
    section(
      "Your wins",
      v.wins.length,
      list(
        v.wins.map((w) =>
          el(
            "div",
            { cls: "row-main row-inline" },
            el("span", { cls: "row-title" }, `${w.quantity} × ${w.itemName}`),
            el("span", { cls: "meta" }, [w.eventName, when(w.assignedAt)].filter(Boolean).join(" · ")),
            w.delivered === true ? badge("Handed over", "ok") : w.delivered === false ? badge("Not handed over yet", "warn") : null,
          ),
        ),
        "You have not won anything yet.",
      ),
    ),
    op
      ? section(
          `Last session${op.eventName ? `: ${op.eventName}` : ""}`,
          null,
          meta(op.status === "COMPLETED" ? `Finished ${when(op.completedAt)}` : "Still open"),
          list(
            op.rows.map((r) =>
              el(
                "div",
                { cls: "row-main row-inline" },
                el("span", { cls: "row-title" }, `${r.quantity} × ${r.itemName}`),
                el("span", { cls: "meta" }, r.mine ? "You" : (r.winner ?? "Not picked")),
              ),
            ),
            "Nothing was handed out.",
          ),
          op.more > 0 ? el("p", { cls: "meta" }, `${op.more} more on the ASOP website.`) : null,
        )
      : null,
    v.undelivered.length
      ? section(
          "Still to hand over",
          v.undelivered.length,
          list(
            v.undelivered.map((u) =>
              el("div", { cls: "row-main row-inline" }, el("span", { cls: "row-title" }, `${u.quantity} × ${u.itemName}`), el("span", { cls: "meta" }, `to ${u.winner}`)),
            ),
            "",
          ),
        )
      : null,
  );
}

export const lootView = defineView<ipc.LootView>({ id: "loot", title: "Loot", icon: "loot", load: ipc.lootList, render });
