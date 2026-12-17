// Tiny DOM helpers. No innerHTML anywhere: text always goes in as text nodes,
// so nothing from ASOP can become markup.

type Props<K extends keyof HTMLElementTagNameMap> = Partial<Omit<HTMLElementTagNameMap[K], "style">> & {
  cls?: string;
  attrs?: Record<string, string>;
};

export function el<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  props: Props<K> = {},
  ...children: (Node | string | null | false | undefined)[]
): HTMLElementTagNameMap[K] {
  const { cls, attrs, ...rest } = props;
  const node = Object.assign(document.createElement(tag), rest);
  if (cls) node.className = cls;
  if (attrs) for (const [k, v] of Object.entries(attrs)) node.setAttribute(k, v);
  for (const c of children) if (c !== null && c !== false && c !== undefined) node.append(c);
  return node;
}

export function button(label: string | Node, onClick: () => void, cls = "btn", attrs?: Record<string, string>): HTMLButtonElement {
  const b = el("button", { type: "button", cls, attrs }, label);
  b.addEventListener("click", onClick);
  return b;
}

// ── Icons: 24x24 stroke paths, drawn in currentColor ──────────────────────────

const ICONS = {
  home: "M3 11 12 4l9 7M5 10v10h5v-6h4v6h5V10",
  events: "M4 6h16v14H4zM4 10h16M8 3v5M16 3v5",
  jobs: "M4 8h16v11H4zM9 8V5h6v3M4 13h16",
  market: "M7 7h13l-2 8H8zM7 7 6 4H3M9 20a1 1 0 1 0 0-.1M17 20a1 1 0 1 0 0-.1",
  loot: "M3 9l9-5 9 5-9 5zM3 9v7l9 5 9-5V9M12 14v7",
  notices: "M4 10v4h3l6 4V6L7 10zM17 9a4 4 0 0 1 0 6",
  sos: "M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18zM12 7v10M7 12h10",
  party: "M9 11a3 3 0 1 0 0-6 3 3 0 0 0 0 6zM3 20a6 6 0 0 1 12 0M16 11a3 3 0 1 0 0-6M18 20a6 6 0 0 0-3-5.2",
  settings: "M12 9a3 3 0 1 0 0 6 3 3 0 0 0 0-6zM12 2v3M12 19v3M4.9 4.9 7 7M17 17l2.1 2.1M2 12h3M19 12h3M4.9 19.1 7 17M17 7l2.1-2.1",
  logo: "M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18zM12 8a4 4 0 1 0 0 8 4 4 0 0 0 0-8z",
  ok: "M5 12l5 5 9-10",
  warn: "M12 4 2 20h20zM12 10v4M12 17v.5",
  refresh: "M20 12a8 8 0 1 1-2.3-5.7M20 4v5h-5",
  info: "M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18zM12 11v6M12 7.5v.5",
} as const;

export type IconName = keyof typeof ICONS;

export function icon(name: IconName, size = 18): SVGSVGElement {
  const ns = "http://www.w3.org/2000/svg";
  const svg = document.createElementNS(ns, "svg");
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("width", String(size));
  svg.setAttribute("height", String(size));
  svg.setAttribute("aria-hidden", "true");
  svg.setAttribute("focusable", "false");
  svg.setAttribute("class", "icon");
  const path = document.createElementNS(ns, "path");
  path.setAttribute("d", ICONS[name]);
  svg.append(path);
  return svg;
}

// ── Time ──────────────────────────────────────────────────────────────────────

const dateFmt = new Intl.DateTimeFormat(undefined, { weekday: "short", day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" });

export function when(iso: string | null | undefined): string {
  if (!iso) return "";
  const d = new Date(iso);
  return Number.isNaN(d.getTime()) ? "" : dateFmt.format(d);
}

/** "in 10 min", "2 h ago", relative to ASOP's clock when known. */
export function relative(iso: string | null | undefined, nowIso?: string): string {
  if (!iso) return "";
  const t = new Date(iso).getTime();
  const now = nowIso ? new Date(nowIso).getTime() : Date.now();
  if (Number.isNaN(t) || Number.isNaN(now)) return "";
  const min = Math.round((t - now) / 60000);
  const abs = Math.abs(min);
  const text = abs < 1 ? "now" : abs < 60 ? `${abs} min` : abs < 48 * 60 ? `${Math.round(abs / 60)} h` : `${Math.round(abs / 1440)} d`;
  if (text === "now") return "now";
  return min > 0 ? `in ${text}` : `${text} ago`;
}
