// Market: your trade requests, incoming and outgoing. Answering and chatting
// stay on the ASOP website.
import { el, relative } from "../dom";
import * as ipc from "../ipc";
import { badge, defineView, list, meta, notice, section, type Tone } from "../kit";

const STATUS: Record<string, [string, Tone]> = {
  PENDING: ["Waiting", "warn"],
  ACCEPTED: ["Accepted", "ok"],
  DECLINED: ["Declined", "danger"],
  CANCELLED: ["Cancelled", "plain"],
};

function tradeRow(t: ipc.TradeItem, now: string, incoming: boolean): HTMLElement {
  const [label, tone] = STATUS[t.status] ?? ["", "plain"];
  return el(
    "div",
    { cls: "row-main" },
    el(
      "div",
      { cls: "row-head" },
      el("h3", { cls: "row-title" }, `${t.quantityRequested} × ${t.itemName}`),
      label ? badge(label, tone) : null,
      t.unread ? badge(`${t.unread} unread`, "info") : null,
    ),
    meta(incoming ? `from ${t.other}` : `to ${t.other}`, `updated ${relative(t.updatedAt, now)}`),
  );
}

function render(v: ipc.TradesView): Node {
  return el(
    "div",
    { cls: "stack" },
    v.serversUnavailable ? notice("Discord could not list every server; some trades may be missing.", "warn") : null,
    v.pendingIncoming || v.unreadTotal
      ? notice(`${v.pendingIncoming} request(s) waiting for your answer, ${v.unreadTotal} unread message(s). Answer them on the ASOP website.`, "info")
      : null,
    section("Requests to you", v.incoming.length, list(v.incoming.map((t) => tradeRow(t, v.serverNow, true)), "Nobody has asked you for a trade.")),
    section("Your requests", v.outgoing.length, list(v.outgoing.map((t) => tradeRow(t, v.serverNow, false)), "You have no open trade requests.")),
  );
}

export const marketView = defineView<ipc.TradesView>({ id: "market", title: "Market", icon: "market", load: ipc.tradesList, render });
