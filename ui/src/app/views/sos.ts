// SOS: ask org mates for help, and answer their calls.
//
// Sending takes two steps: "Send SOS" asks the app for a one-time confirm
// token and shows what the call will carry; only "Confirm SOS" sends it (the
// app refuses a send without that token). Place, star system and game server
// come from the Game.log when known; the place and ship can be edited. Calls
// close by themselves 30 minutes after they open.
import { button, el } from "../dom";
import * as ipc from "../ipc";
import { actionButton, badge, confirmButton, defineView, list, meta, notice, section, type Ctx } from "../kit";

// Form state survives re-renders (kept in this window only).
const form = { kind: "" as ipc.HelpKind, place: "", ship: "", share: false, placeTouched: false };
let draft: ipc.SosDraft | null = null;
let draftError: string | null = null;
let forceNext = false;

function load(): Promise<ipc.HelpPanel> {
  const force = forceNext;
  forceNext = false;
  return ipc.sosStatus(force);
}

function left(c: ipc.CallItem): string {
  if (!c.open) return c.closedWhy === "cancelled" ? "Cancelled" : "Closed";
  if (c.secondsLeft === null) return "Open";
  const min = Math.max(1, Math.ceil(c.secondsLeft / 60));
  return `Closes in ${min} min`;
}

function where(c: ipc.CallItem): string | null {
  return [c.system, c.place].filter((x) => x).join(" · ") || null;
}

function unavailable(v: ipc.HelpPanel, ctx: Ctx): Node {
  const text =
    v.available === "off"
      ? "SOS calls are not switched on for this ASOP yet. Ask an ASOP admin, or check again later."
      : "Your sign-in predates SOS calls. Sign out and sign in again on Home.";
  return el(
    "div",
    { cls: "stack" },
    notice(text, "warn"),
    v.available === "off"
      ? el(
          "div",
          { cls: "actions" },
          button("Check again", () => {
            forceNext = true;
            ctx.reload();
          }, "btn", { "data-key": "sos-check" }),
        )
      : button("Go to Home", () => ctx.go("home"), "btn"),
  );
}

function kindPicker(): HTMLElement {
  const sel = el("select", { cls: "select", id: "sos-kind" });
  for (const k of ipc.HELP_KINDS) sel.append(el("option", { value: k.id, selected: k.id === form.kind }, k.label));
  sel.addEventListener("change", () => (form.kind = sel.value as ipc.HelpKind));
  return el("div", { cls: "field" }, el("label", { htmlFor: "sos-kind" }, "What do you need?"), sel);
}

function textField(id: string, label: string, value: string, set: (v: string) => void, hint: string): HTMLElement {
  const input = el("input", { cls: "input", id, type: "text", value, maxLength: 60, attrs: { autocomplete: "off", spellcheck: "false" } });
  input.addEventListener("input", () => set(input.value));
  return el("div", { cls: "field" }, el("label", { htmlFor: id }, label), input, el("p", { cls: "meta" }, hint));
}

function sendBox(v: ipc.HelpPanel, ctx: Ctx): HTMLElement {
  const key = "sos-send";
  if (draft) {
    const d = draft;
    const share = el("input", { type: "checkbox", id: "sos-share", checked: form.share, disabled: !d.handleKnown });
    share.addEventListener("change", () => (form.share = share.checked));
    const confirm = button(
      "Confirm SOS",
      () => {
        const token = d.token;
        draft = null;
        ctx.run(key, () => ipc.sosSend(token, form.kind, form.place, form.ship, form.share));
      },
      "btn btn-danger",
      { "data-key": key },
    );
    const cancel = button("Cancel", () => {
      draft = null;
      ctx.reload();
    });
    queueMicrotask(() => confirm.focus());
    return el(
      "div",
      { cls: "card card-alert", attrs: { role: "alertdialog", "aria-label": "Confirm SOS" } },
      el("h3", { cls: "row-title" }, d.openCall ? "Update your open SOS?" : "Send an SOS to your org mates?"),
      meta(
        `Kind: ${ipc.HELP_KINDS.find((k) => k.id === form.kind)?.label ?? "Help"}`,
        d.system ? `System: ${d.system}` : "System: not known",
        form.place ? `Place: ${form.place}` : "Place: not given",
        form.ship ? `Ship: ${form.ship}` : null,
        d.shard ? `Server: ${d.shard}` : "Server: not known",
      ),
      el(
        "label",
        { cls: "check", htmlFor: "sos-share" },
        share,
        d.handleKnown ? " Share my in-game name (so helpers can find you)" : " In-game name not known yet (start the game)",
      ),
      el("p", { cls: "meta" }, "Org mates in your ASOP servers see it for 30 minutes, or until you cancel it."),
      el("div", { cls: "actions" }, confirm, cancel),
    );
  }
  const send = button(
    v.mine ? "Send again (update)" : "Send SOS",
    () => {
      draftError = null;
      ipc.sosPrepare(!!v.mine).then(
        (d) => {
          draft = d;
          if (!form.placeTouched && d.place) form.place = d.place;
          ctx.reload();
        },
        (e: unknown) => {
          draftError = ipc.asError(e).message;
          ctx.reload();
        },
      );
    },
    "btn btn-danger",
    { "data-key": key },
  );
  if (ctx.busy(key)) send.disabled = true;
  return el(
    "div",
    { cls: "card" },
    el("div", { cls: "form-grid" }, kindPicker(), textField("sos-place", "Place", form.place, (x) => {
      form.place = x;
      form.placeTouched = true;
    }, "Filled from the game when it knows; edit it if you like."), textField("sos-ship", "Ship", form.ship, (x) => (form.ship = x), "Optional.")),
    el("div", { cls: "actions" }, send),
    draftError ? el("p", { cls: "result result-bad" }, draftError) : null,
    ctx.result(key),
  );
}

function mineBox(c: ipc.CallItem, ctx: Ctx): HTMLElement {
  return el(
    "div",
    { cls: "card card-alert" },
    el("div", { cls: "row-head" }, badge(c.kindLabel, "danger"), el("h3", { cls: "row-title" }, "Your SOS is open"), badge(left(c), "warn")),
    meta(where(c), c.ship || null, c.shard ? `Server ${c.shard}` : null),
    el("p", { cls: "meta" }, c.onIt.length ? `On the way: ${c.onIt.join(", ")}` : "Nobody has answered yet."),
    el(
      "div",
      { cls: "actions" },
      actionButton(ctx, "sos-update", "Update place from the game", () => ipc.sosUpdate(c.kind, form.place, form.ship)),
      confirmButton(ctx, "sos-cancel", "Cancel SOS", "Cancel your SOS?", ipc.sosCancel, false),
    ),
    ctx.result("sos-update") ?? ctx.result("sos-cancel"),
  );
}

function callRow(c: ipc.CallItem, ctx: Ctx): HTMLElement {
  const key = `${c.id}:onit`;
  let act: Node | null = null;
  if (c.open && !c.imOnIt) act = actionButton(ctx, key, "On my way", () => ipc.sosOnMyWay(c.id), true);
  return el(
    "div",
    { cls: "row-main" },
    el(
      "div",
      { cls: "row-head" },
      badge(c.kindLabel, c.open ? "danger" : "plain"),
      el("h3", { cls: "row-title" }, c.name),
      badge(left(c), c.open ? "warn" : "plain"),
      c.imOnIt ? badge("You are on the way", "ok") : null,
    ),
    meta(where(c), c.ship || null, c.shard ? `Server ${c.shard}` : null, c.handle ? `In game: ${c.handle}` : null, c.guildTags.join(", ") || null),
    c.onIt.length ? meta(`On the way: ${c.onIt.join(", ")}`) : null,
    act ? el("div", { cls: "actions" }, act) : null,
    ctx.result(key),
  );
}

function render(v: ipc.HelpPanel, ctx: Ctx): Node {
  if (v.available !== "on") return unavailable(v, ctx);
  const open = v.calls.filter((c) => c.open);
  const closed = v.calls.filter((c) => !c.open);
  return el(
    "div",
    { cls: "stack" },
    v.serversUnavailable ? notice("Discord could not list every server; some calls may be missing.", "warn") : null,
    v.mine ? mineBox(v.mine, ctx) : null,
    section(v.mine ? "Send again" : "Ask for help", null, sendBox(v, ctx)),
    section("Calls from org mates", open.length, list(open.map((c) => callRow(c, ctx)), "No open calls. Quiet skies.")),
    closed.length ? section("Recently closed", closed.length, list(closed.map((c) => callRow(c, ctx)), "")) : null,
  );
}

export const sosView = defineView<ipc.HelpPanel>({ id: "sos", title: "SOS", icon: "sos", load, render });
