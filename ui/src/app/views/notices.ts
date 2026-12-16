// Notices: your org's notice and hangout on the selected server, and your
// roles there.
import { el, when } from "../dom";
import * as ipc from "../ipc";
import { badge, defineView, list, meta, notice, section } from "../kit";

interface NoticesData {
  notices: ipc.NoticesView;
  roles: ipc.RolesView | ipc.UiError;
}

async function load(): Promise<NoticesData> {
  const [notices, roles] = await Promise.all([ipc.noticesList(), ipc.rolesList().catch((e: unknown) => ipc.asError(e))]);
  return { notices, roles };
}

function render(d: NoticesData): Node {
  const n = d.notices;
  const roles = d.roles;
  return el(
    "div",
    { cls: "stack" },
    n.serversUnavailable ? notice("Discord could not list every server; some notices may be missing.", "warn") : null,
    section(
      "Org notice",
      null,
      list(
        n.notices.map((x) =>
          el(
            "div",
            { cls: "row-main" },
            el("div", { cls: "row-head" }, el("h3", { cls: "row-title" }, x.name), badge(x.tag, "info")),
            x.notice ? el("p", { cls: "brief" }, x.notice) : el("p", { cls: "empty" }, "No notice right now."),
            meta(x.hangout ? `Hangout: ${x.hangout}` : null, x.noticeUntil ? `Shown until ${when(x.noticeUntil)}` : null),
          ),
        ),
        "Your org has not posted a notice.",
      ),
    ),
    section(
      "Your roles",
      "roles" in roles ? roles.roles.length : null,
      "roles" in roles
        ? roles.roles.length
          ? el("div", { cls: "tags" }, ...roles.roles.map((r) => badge(r)))
          : el("p", { cls: "empty" }, "No roles here yet.")
        : el("p", { cls: "empty" }, roles.message),
    ),
  );
}

export const noticesView = defineView<NoticesData>({ id: "notices", title: "Notices", icon: "notices", load, render });
