// Home: ASOP sign-in (with Discord, through ASOP's website), and a glance at
// the selected server (the org notice, your next events, who is in game now,
// loot waiting for your pick).
import { button, el, relative, when } from "../dom";
import * as ipc from "../ipc";
import { badge, defineView, list, meta, section, type Ctx } from "../kit";

interface HomeData {
  auth: ipc.AuthStatus;
  players: ipc.PlayersView | ipc.UiError | null;
  notices: ipc.NoticesView | ipc.UiError | null;
  events: ipc.EventsView | ipc.UiError | null;
  loot: ipc.LootView | ipc.UiError | null;
}

const REASONS: Record<string, string> = {
  denied: "Sign-in was refused on the ASOP website.",
  expired: "The sign-in code expired. Start again.",
  failed: "Sign-in failed. Try again.",
  signedOutByServer: "ASOP signed this app out.",
  storeFailed: "Could not save the sign-in to Windows Credential Manager.",
};

const settle = <T>(p: Promise<T>): Promise<T | ipc.UiError> => p.catch((e: unknown) => ipc.asError(e));
const isErr = (x: unknown): x is ipc.UiError => !!x && typeof x === "object" && "code" in x && "message" in x;

async function load(): Promise<HomeData> {
  let auth: ipc.AuthStatus;
  try {
    auth = await ipc.authStatus();
  } catch {
    auth = { state: "signedOut", reason: null };
  }
  if (auth.state !== "signedIn") return { auth, players: null, notices: null, events: null, loot: null };
  const [players, notices, events, loot] = await Promise.all([
    settle(ipc.playersList()),
    settle(ipc.noticesList()),
    settle(ipc.eventsList()),
    settle(ipc.lootList()),
  ]);
  return { auth, players, notices, events, loot };
}

function account(a: ipc.AuthStatus, ctx: Ctx): HTMLElement {
  const act = (f: () => Promise<unknown>) => () => {
    f().then(
      () => ctx.authChanged(),
      (e: unknown) => {
        ctx.authChanged();
        const msg = typeof e === "string" ? e : "Could not reach ASOP.";
        out.replaceChildren(el("p", { cls: "result result-bad" }, msg));
      },
    );
  };
  const out = el("div", {});
  const card = el("div", { cls: "card" });
  if (a.state === "signedIn") {
    card.append(
      el("p", {}, a.username ? `Signed in to ASOP as ${a.username}.` : "Signed in to ASOP."),
      button("Sign out", act(ipc.signOut), "btn"),
    );
  } else if (a.state === "signingIn") {
    const link = el("input", { cls: "input", readOnly: true, value: a.verifyUrl, size: 44 });
    link.setAttribute("aria-label", "Sign-in page address");
    link.addEventListener("focus", () => link.select());
    card.append(
      el("p", {}, "ASOP opened in your browser. Log in with Discord there if it asks, then press Sign it in."),
      el("p", { cls: "code-line" }, "Check the page shows ", el("strong", { cls: "code" }, a.userCode)),
      el("p", { cls: "meta" }, "This page updates by itself once you confirm."),
      el(
        "div",
        { cls: "actions" },
        button("Open the page again", act(ipc.signInStart), "btn"),
        button("Cancel", act(ipc.signOut), "btn"),
      ),
      el("p", { cls: "meta" }, "No browser opened? Copy this address into one:"),
      link,
    );
  } else {
    card.append(
      ...(a.reason ? [el("p", { cls: "result result-bad" }, REASONS[a.reason] ?? "Signed out.")] : []),
      el("p", {}, "Sign in with your Discord account to see your servers' events, jobs, market and loot."),
      button("Sign in with Discord", act(ipc.signInStart), "btn btn-primary"),
      el("p", { cls: "meta" }, "Opens ASOP in your browser. The app never sees your Discord password."),
    );
  }
  card.append(out);
  return section("ASOP account", null, card);
}

function part<T>(x: T | ipc.UiError | null, ok: (v: T) => Node): Node | null {
  if (x === null) return null;
  if (isErr(x)) return el("p", { cls: "empty" }, x.message);
  return ok(x);
}

function render(d: HomeData, ctx: Ctx): Node {
  const out: Node[] = [];
  if (d.auth.state === "signedIn") {
    const noticeBlock = part(d.notices, (n) => {
      const withText = n.notices.filter((x) => x.notice || x.hangout);
      return list(
        withText.map((x) =>
          el(
            "div",
            {},
            x.notice ? el("p", { cls: "row-title" }, x.notice) : null,
            meta(x.hangout ? `Hangout: ${x.hangout}` : null, x.noticeUntil ? `until ${when(x.noticeUntil)}` : null),
          ),
        ),
        "No notice from your org right now.",
      );
    });
    const nextEvents = part(d.events, (ev) => {
      const mine = ev.events.filter((e) => e.mine.status === "yes" || e.mine.status === "maybe").slice(0, 3);
      return list(
        mine.map((e) =>
          el(
            "div",
            { cls: "row-main" },
            el("p", { cls: "row-title" }, e.name),
            meta(when(e.startTime), relative(e.startTime, ev.serverNow), e.mine.roleName),
            badge(e.mine.status === "yes" ? "Going" : "Maybe", e.mine.status === "yes" ? "ok" : "warn"),
          ),
        ),
        "You are not signed up for anything coming up.",
      );
    });
    // Loot is only a nudge here: an error shows on the Loot view itself.
    const turns = d.loot && !isErr(d.loot) ? d.loot.drafts.filter((x) => x.myTurn) : [];
    const lootTurn = turns.length
      ? el(
          "div",
          { cls: "card card-accent" },
          el("p", {}, `It is your turn to pick loot in ${turns.length === 1 ? "one session" : `${turns.length} sessions`}.`),
          button("Open Loot", () => ctx.go("loot"), "btn btn-primary"),
        )
      : null;
    const online = part(d.players, (p) =>
      el(
        "div",
        {},
        list(
          p.players.map((x) =>
            el(
              "div",
              { cls: "row-main" },
              el("p", { cls: "row-title" }, x.name),
              meta(x.rsiHandle, x.since ? `in game ${relative(x.since, p.serverNow).replace(/ ago$/, "")}` : null),
            ),
          ),
          "Nobody here is in game right now.",
        ),
        p.more ? el("p", { cls: "meta" }, `And ${p.more} more.`) : null,
        p.serversUnavailable ? el("p", { cls: "meta" }, "Discord did not answer for every server, so this list may be short.") : null,
        p.meSharing ? null : el("p", { cls: "meta" }, "You are hidden: Show me as offline is on in Settings."),
      ),
    );
    const onlineCount = d.players && !isErr(d.players) ? d.players.players.length + d.players.more : null;
    if (lootTurn) out.push(lootTurn);
    out.push(
      section("Org notice", null, noticeBlock),
      el(
        "div",
        { cls: "split" },
        section("Your next events", null, nextEvents, button("All events", () => ctx.go("events"), "btn btn-link")),
        section("Online now", onlineCount, online),
      ),
    );
  }
  out.push(account(d.auth, ctx));
  return el("div", { cls: "stack" }, ...out);
}

export const homeView = defineView<HomeData>({ id: "home", title: "Home", icon: "home", needsSignIn: false, load, render });
