// Main window shell: top bar, left rail, content area, live theme picker.
// No framework, no innerHTML: the DOM is built with createElement only.
import { invoke } from "@tauri-apps/api/core";
import "./theme/themes.css";
import "./theme/shell.css";
import { THEMES, DEFAULT_THEME, applyTheme, type ThemeId } from "./theme/themes";

type View = "home" | "settings";

function el<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  props: Partial<HTMLElementTagNameMap[K]> & { cls?: string } = {},
  ...children: (Node | string)[]
): HTMLElementTagNameMap[K] {
  const { cls, ...rest } = props;
  const node = Object.assign(document.createElement(tag), rest);
  if (cls) node.className = cls;
  node.append(...children);
  return node;
}

function isTheme(id: string): id is ThemeId {
  return THEMES.some((t) => t.id === id);
}

let current: ThemeId = DEFAULT_THEME;
applyTheme(current);

const status = el("span", { cls: "status", role: "status" } as Partial<HTMLSpanElement>);
const content = el("main", { cls: "content", id: "content" });
const railButtons = new Map<View, HTMLButtonElement>();

function railItem(view: View, label: string): HTMLButtonElement {
  const b = el("button", { cls: "rail-item", type: "button" }, label);
  b.addEventListener("click", () => show(view));
  railButtons.set(view, b);
  return b;
}

function homeView(): HTMLElement {
  return el(
    "section",
    { cls: "panel" },
    el("h1", {}, "ASOP Player"),
    el("p", { cls: "muted" }, "Phase 0 shell. The app lives in the tray; closing this window frees it completely."),
  );
}

function settingsView(): HTMLElement {
  const grid = el("div", { cls: "theme-grid", role: "radiogroup" } as Partial<HTMLDivElement>);
  grid.setAttribute("aria-label", "Theme");
  for (const t of THEMES) {
    const b = el(
      "button",
      { cls: "theme-swatch", type: "button" },
      el("span", { cls: "swatch-bar" }),
      el("span", { cls: "swatch-label" }, t.label),
    );
    // The swatch previews its own theme: theme selectors match any element.
    b.dataset.theme = t.id;
    b.dataset.look = t.look;
    b.dataset.id = t.id;
    b.setAttribute("role", "radio");
    b.setAttribute("aria-checked", String(t.id === current));
    b.addEventListener("click", () => void chooseTheme(t.id));
    grid.append(b);
  }
  return el(
    "section",
    { cls: "panel" },
    el("h1", {}, "Settings"),
    el("h2", {}, "Theme"),
    grid,
  );
}

function show(view: View): void {
  for (const [v, b] of railButtons) {
    if (v === view) b.setAttribute("aria-current", "page");
    else b.removeAttribute("aria-current");
  }
  content.replaceChildren(view === "home" ? homeView() : settingsView());
}

function setTheme(id: ThemeId): void {
  current = id;
  applyTheme(id);
  for (const b of document.querySelectorAll<HTMLButtonElement>(".theme-swatch")) {
    b.setAttribute("aria-checked", String(b.dataset.id === id));
  }
}

async function chooseTheme(id: ThemeId): Promise<void> {
  const previous = current;
  setTheme(id);
  try {
    await invoke("set_theme", { theme: id });
    status.textContent = "";
  } catch {
    setTheme(previous);
    status.textContent = "Could not save theme";
  }
}

const root = document.getElementById("app");
if (root) {
  root.className = "shell";
  root.append(
    el("header", { cls: "topbar" }, el("span", { cls: "brand" }, "ASOP"), status),
    el("nav", { cls: "rail" }, railItem("home", "Home"), railItem("settings", "Settings")),
    content,
  );
  show("home");
}

invoke<string>("get_theme")
  .then((id) => {
    if (isTheme(id)) setTheme(id);
  })
  .catch(() => {
    status.textContent = "Settings unavailable";
  });
