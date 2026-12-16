// Party: fly together. Make a party or join one by its code (ABC-DEF), see
// who is in it, and, as its leader, run it. While you are in a party the app
// tells ASOP every few seconds whether you are at the game (online or away);
// it stops the moment you leave, sign out or quit. No vitals are sent.
import { button, el } from "../dom";
import * as ipc from "../ipc";
import { actionButton, badge, confirmButton, defineView, list, meta, notice, section, type Ctx, type Tone } from "../kit";

let forceNext = false;
let code = "";

function load(): Promise<ipc.PartyPanel> {
  const force = forceNext;
  forceNext = false;
  return ipc.partyStatus(force);
}

const STATE: Record<ipc.MemberItem["state"], [string, Tone]> = {
  online: ["Online", "ok"],
  away: ["Away", "warn"],
  gone: ["Gone", "plain"],
  unknown: ["Unknown", "plain"],
};

function unavailable(v: ipc.PartyPanel, ctx: Ctx): Node {
  const off = v.available === "off";
  return el(
    "div",
    { cls: "stack" },
    notice(
      off
        ? "Parties are not switched on for this ASOP yet. Ask an ASOP admin, or check again later."
        : "Your sign-in predates parties. Sign out and sign in again on Home.",
      "warn",
    ),
    off
      ? el(
          "div",
          { cls: "actions" },
          button("Check again", () => {
            forceNext = true;
            ctx.reload();
          }, "btn", { "data-key": "party-check" }),
        )
      : button("Go to Home", () => ctx.go("home"), "btn"),
  );
}

function asksBox(asks: ipc.AskItem[], ctx: Ctx): HTMLElement | null {
  if (!asks.length) return null;
  const rows = asks.map((a) => {
    const k = (w: string) => `${a.id}:${w}`;
    return el(
      "div",
      { cls: "row-main" },
      el(
        "div",
        { cls: "row-head" },
        badge(a.kind === "invite" ? "Invite" : "Wants to join", "info"),
        el("h3", { cls: "row-title" }, a.kind === "invite" ? `${a.fromName} invites you to their party` : `${a.fromName} asks to join`),
      ),
      el(
        "div",
        { cls: "actions" },
        actionButton(ctx, k("yes"), a.kind === "invite" ? "Join" : "Let in", () => ipc.partyAnswer(a.id, true), true),
        actionButton(ctx, k("no"), "No thanks", () => ipc.partyAnswer(a.id, false)),
      ),
      ctx.result(k("yes")) ?? ctx.result(k("no")),
    );
  });
  return section("Waiting for you", asks.length, list(rows, ""));
}

function startBox(ctx: Ctx): HTMLElement {
  const input = el("input", {
    cls: "input",
    id: "party-code",
    type: "text",
    value: code,
    maxLength: 7,
    attrs: { autocomplete: "off", spellcheck: "false", placeholder: "ABC-DEF" },
  });
  input.addEventListener("input", () => (code = input.value));
  const join = button(
    "Join",
    () => {
      const c = code;
      ctx.run("party-join", () => ipc.partyJoin(c));
    },
    "btn btn-primary",
    { "data-key": "party-join" },
  );
  if (ctx.busy("party-join")) join.disabled = true;
  input.addEventListener("keydown", (e) => {
    if (e.key === "Enter") join.click();
  });
  return el(
    "div",
    { cls: "stack" },
    section(
      "Join a party",
      null,
      el(
        "div",
        { cls: "card" },
        el("div", { cls: "field" }, el("label", { htmlFor: "party-code" }, "Party code"), input),
        el("div", { cls: "actions" }, join),
        ctx.result("party-join"),
      ),
    ),
    section(
      "Make a party",
      null,
      el(
        "div",
        { cls: "card" },
        el("p", { cls: "meta" }, "Anyone with an open party's code can join. A private party asks you first."),
        el(
          "div",
          { cls: "actions" },
          actionButton(ctx, "party-open", "Make an open party", () => ipc.partyCreate(false), true),
          actionButton(ctx, "party-private", "Make a private party", () => ipc.partyCreate(true)),
        ),
        ctx.result("party-open") ?? ctx.result("party-private"),
      ),
    ),
  );
}

function squadPicker(m: ipc.MemberItem, ctx: Ctx): HTMLElement {
  const id = `squad-${m.member}`;
  const sel = el("select", { cls: "select", id });
  sel.append(el("option", { value: "", selected: m.squad === "" }, "No squad"));
  for (const s of ipc.SQUADS) sel.append(el("option", { value: s, selected: m.squad === s }, `Squad ${s}`));
  sel.addEventListener("change", () => ctx.run(`${m.member}:squad`, () => ipc.partyMember(m.member, "squad", sel.value)));
  if (ctx.busy(`${m.member}:squad`)) sel.disabled = true;
  return el("span", { cls: "field" }, el("label", { htmlFor: id, cls: "sr-only" }, `Squad for ${m.name}`), sel);
}

function memberRow(m: ipc.MemberItem, p: ipc.PartyBox, ctx: Ctx): HTMLElement {
  const [stateText, tone] = STATE[m.state] ?? STATE.unknown;
  const k = (w: string) => `${m.member}:${w}`;
  let acts: HTMLElement | null = null;
  if (p.youLead && !m.you) {
    acts = el(
      "div",
      { cls: "actions" },
      squadPicker(m, ctx),
      m.squad
        ? m.squadLead
          ? actionButton(ctx, k("sl"), "Not squad lead", () => ipc.partyMember(m.member, "notSquadLead"))
          : actionButton(ctx, k("sl"), "Make squad lead", () => ipc.partyMember(m.member, "squadLead"))
        : null,
      confirmButton(ctx, k("lead"), "Make leader", `Hand the lead to ${m.name}?`, () => ipc.partyMember(m.member, "lead"), false),
      confirmButton(ctx, k("out"), "Take out", `Take ${m.name} out of the party?`, () => ipc.partyTakeOut(m.member), false),
    );
  } else if (p.youLead && m.you) {
    acts = el("div", { cls: "actions" }, squadPicker(m, ctx));
  }
  return el(
    "div",
    { cls: "row-main" },
    el(
      "div",
      { cls: "row-head" },
      badge(stateText, tone),
      el("h3", { cls: "row-title" }, m.you ? `${m.name} (you)` : m.name),
      m.leader ? badge("Leader", "info") : null,
      m.squad ? badge(m.squadLead ? `Squad ${m.squad} lead` : `Squad ${m.squad}`, "plain") : null,
      m.help ? badge("SOS open", "danger") : null,
    ),
    m.state === "gone" && m.goneMinutes !== null ? meta(`Gone for ${m.goneMinutes} min`) : null,
    acts,
    ctx.result(k("squad")) ?? ctx.result(k("sl")) ?? ctx.result(k("lead")) ?? ctx.result(k("out")),
  );
}

function partyBox(v: ipc.PartyPanel, p: ipc.PartyBox, ctx: Ctx): HTMLElement {
  const head = el(
    "div",
    { cls: "card" },
    el(
      "div",
      { cls: "row-head" },
      el("span", { cls: "party-code", attrs: { "aria-label": `Party code ${p.code.split("").join(" ")}` } }, p.code),
      badge(p.private ? "Private" : "Open", p.private ? "warn" : "ok"),
      badge(v.beating ? "Sharing online/away" : "Not sharing", v.beating ? "ok" : "plain"),
    ),
    el(
      "p",
      { cls: "meta" },
      p.private ? "Joining asks the leader first. Share the code with your crew." : "Anyone with this code can join. Share it with your crew.",
    ),
    el(
      "div",
      { cls: "actions" },
      p.youLead
        ? actionButton(ctx, "party-privacy", p.private ? "Make open" : "Make private", () => ipc.partySetPrivate(!p.private))
        : null,
      confirmButton(ctx, "party-leave", "Leave party", "Leave the party?", ipc.partyLeave, false),
      p.youLead ? confirmButton(ctx, "party-end", "End party", "End the party for everyone?", ipc.partyEnd, false) : null,
    ),
    ctx.result("party-privacy") ?? ctx.result("party-leave") ?? ctx.result("party-end"),
  );
  return el(
    "div",
    { cls: "stack" },
    head,
    section(`Members (${p.members.length} of ${p.max})`, null, list(p.members.map((m) => memberRow(m, p, ctx)), "Nobody here yet.")),
  );
}

function render(v: ipc.PartyPanel, ctx: Ctx): Node {
  if (v.available !== "on") return unavailable(v, ctx);
  return el("div", { cls: "stack" }, asksBox(v.asks, ctx), v.party ? partyBox(v, v.party, ctx) : startBox(ctx));
}

export const partyView = defineView<ipc.PartyPanel>({ id: "party", title: "Party", icon: "party", load, render });
