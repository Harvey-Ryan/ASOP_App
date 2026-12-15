// Theme list for the settings picker and tests. Colours live only in themes.css.
export const THEMES = [
  { id: "toad", label: "Toad Uplink", look: "toad", light: false },
  { id: "asop", label: "ASOP", look: "asop", light: false },
  { id: "drake", label: "Drake", look: "toad", light: false },
  { id: "origin", label: "Origin", look: "toad", light: true },
  { id: "rsi", label: "RSI", look: "toad", light: false },
  { id: "aegis", label: "Aegis", look: "toad", light: false },
  { id: "anvil", label: "Anvil", look: "toad", light: false },
  { id: "misc", label: "MISC", look: "toad", light: false },
] as const;

export type ThemeId = (typeof THEMES)[number]["id"];
export const DEFAULT_THEME: ThemeId = "toad";

/** Light themes are never drawn over the game; the overlay falls back to this. */
export const OVERLAY_FALLBACK: ThemeId = "toad";

export function applyTheme(id: ThemeId, root: HTMLElement = document.documentElement): void {
  const t = THEMES.find((x) => x.id === id) ?? THEMES[0];
  root.dataset.theme = t.id;
  root.dataset.look = t.look;
}
