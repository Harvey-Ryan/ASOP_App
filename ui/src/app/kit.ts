// Shared pieces of the views: view definition, sections, badges, the
// two-step confirm button and result lines.
import { button, el, icon, type IconName } from "./dom";
import type { Done } from "./ipc";

export type ViewId = "home" | "events" | "jobs" | "market" | "loot" | "notices" | "sos" | "party" | "settings";

export interface Result {
  ok: boolean;
  text: string;
}

/** What a view may ask of the shell. */
export interface Ctx {
  /** Run a write; its result line shows under `key`, then the view reloads. */
  run(key: string, action: () => Promise<Done>): void;
  /** The result line for `key`, if any. */
  result(key: string): HTMLElement | null;
  /** True while the write for `key` runs. */
  busy(key: string): boolean;
  /** Open another view. */
  go(view: ViewId): void;
  /** Reload this view. */
  reload(): void;
  /** Tell the shell the sign-in state changed. */
  authChanged(): void;
  /** Change the theme (Settings). */
  chooseTheme(id: string): void;
  /** Current theme id. */
  theme(): string;
}

export interface ViewDef {
  id: ViewId;
  title: string;
  icon: IconName;
  /** Views that need ASOP data show the sign-in prompt when signed out. */
  needsSignIn: boolean;
  load(): Promise<unknown>;
  render(data: unknown, ctx: Ctx): Node;
}

/** Type-safe view definition (data type checked inside the view). */
export function defineView<T>(d: {
  id: ViewId;
  title: string;
  icon: IconName;
  needsSignIn?: boolean;
  load(): Promise<T>;
  render(data: T, ctx: Ctx): Node;
}): ViewDef {
  return {
    id: d.id,
    title: d.title,
    icon: d.icon,
    needsSignIn: d.needsSignIn ?? true,
    load: d.load,
    render: (data, ctx) => d.render(data as T, ctx),
  };
}

export function section(title: string, count: number | null, ...body: (Node | null | false)[]): HTMLElement {
  const h = el("h2", { cls: "section-title" }, title, count !== null ? el("span", { cls: "count" }, String(count)) : null);
  return el("section", { cls: "section" }, h, ...body);
}

/** A list (ul) of rows, or the empty line. */
export function list(rows: Node[], emptyText: string): HTMLElement {
  if (!rows.length) return el("p", { cls: "empty" }, emptyText);
  return el("ul", { cls: "rows", attrs: { role: "list" } }, ...rows.map((r) => el("li", { cls: "row" }, r)));
}

export type Tone = "ok" | "warn" | "danger" | "info" | "plain";

export function badge(text: string, tone: Tone = "plain"): HTMLElement {
  return el("span", { cls: `badge badge-${tone}` }, text);
}

export function meta(...parts: (string | null | undefined | false)[]): HTMLElement {
  return el("p", { cls: "meta" }, parts.filter((p): p is string => !!p).join(" · "));
}

/** A button that runs `action` through the shell (result line + reload). */
export function actionButton(ctx: Ctx, key: string, label: string, action: () => Promise<Done>, primary = false): HTMLButtonElement {
  const b = button(label, () => ctx.run(key, action), primary ? "btn btn-primary" : "btn", { "data-key": key });
  if (ctx.busy(key)) {
    b.disabled = true;
    b.setAttribute("aria-busy", "true");
  }
  return b;
}

/**
 * Two-step button for writes that change what others see (take, leave,
 * pick): the first press asks, Confirm sends, Cancel puts it back.
 */
export function confirmButton(ctx: Ctx, key: string, label: string, question: string, action: () => Promise<Done>, primary = true): HTMLElement {
  const box = el("span", { cls: "confirm" });
  const start = (): void => {
    const first = button(label, ask, primary ? "btn btn-primary" : "btn", { "data-key": key });
    if (ctx.busy(key)) {
      first.disabled = true;
      first.setAttribute("aria-busy", "true");
    }
    box.replaceChildren(first);
  };
  const ask = (): void => {
    const yes = button("Confirm", () => ctx.run(key, action), "btn btn-primary", { "data-key": key });
    const no = button("Cancel", () => {
      start();
      (box.firstElementChild as HTMLElement | null)?.focus();
    });
    box.replaceChildren(el("span", { cls: "confirm-q" }, question), yes, no);
    yes.focus();
  };
  start();
  return box;
}

export function resultLine(r: Result): HTMLElement {
  return el(
    "p",
    { cls: `result ${r.ok ? "result-ok" : "result-bad"}` },
    icon(r.ok ? "ok" : "warn", 16),
    r.text,
  );
}

export function notice(text: string, tone: Tone = "info"): HTMLElement {
  return el("p", { cls: `notice notice-${tone}`, attrs: { role: "note" } }, text);
}
