// Every top-level page in ui/ is its own entry: index.html (the main
// window) and, when present, overlay.html (the in-game overlay, a separate
// minimal bundle; see docs/ARCHITECTURE.md). Pages share nothing but the
// theme tokens they import.
import { readdirSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { defineConfig } from "vite";

const root = fileURLToPath(new URL(".", import.meta.url));
const pages = Object.fromEntries(
  readdirSync(root)
    .filter((f) => f.endsWith(".html"))
    .map((f) => [f.slice(0, -".html".length), root + f]),
);

export default defineConfig({
  build: {
    rolldownOptions: { input: pages },
  },
});
