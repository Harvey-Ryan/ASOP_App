// Picking the mining reader's area. The app has opened the drawer and grown
// the overlay window over its whole monitor; this page shows a see-through
// layer, the player drags a box around the scan number, and the box goes to
// Rust in CSS pixels (`overlay_mining` pickDone), which scales it by the
// monitor's DPI and saves it. Escape or Cancel ends it without saving.
// No innerHTML: text goes in as text nodes.
import { invoke } from "@tauri-apps/api/core";

const root = document.getElementById("picker") as HTMLElement;
let start: { x: number; y: number } | null = null;
const box = document.createElement("div");
box.className = "pick-box";
const note = document.createElement("p");
note.className = "pick-note";

function setBox(x0: number, y0: number, x1: number, y1: number): void {
  box.style.left = `${Math.min(x0, x1)}px`;
  box.style.top = `${Math.min(y0, y1)}px`;
  box.style.width = `${Math.abs(x1 - x0)}px`;
  box.style.height = `${Math.abs(y1 - y0)}px`;
}

function finish(area: { x: number; y: number; w: number; h: number } | null): void {
  start = null;
  box.hidden = true;
  const action = area ? "pickDone" : "pickCancel";
  invoke("overlay_mining", { action, area }).catch((e: unknown) => {
    const m = e && typeof e === "object" && "message" in e ? String((e as { message: unknown }).message) : "The area could not be saved.";
    note.textContent = m;
  });
}

/** Build the picker once (hidden until the app says picking starts). */
export function initPicker(): void {
  const layer = document.createElement("div");
  layer.className = "pick-layer";
  const panel = document.createElement("div");
  panel.className = "pick-panel";
  const title = document.createElement("p");
  title.className = "pick-title";
  title.textContent = "Drag a box around the scan number";
  note.textContent = "Make it a little bigger than the number. Escape cancels.";
  const cancel = document.createElement("button");
  cancel.type = "button";
  cancel.className = "dbtn dbtn-quiet";
  cancel.textContent = "Cancel";
  cancel.addEventListener("click", () => finish(null));
  panel.append(title, note, cancel);
  box.hidden = true;
  root.replaceChildren(layer, box, panel);
  layer.addEventListener("pointerdown", (e) => {
    start = { x: e.clientX, y: e.clientY };
    setBox(e.clientX, e.clientY, e.clientX, e.clientY);
    box.hidden = false;
    layer.setPointerCapture(e.pointerId);
  });
  layer.addEventListener("pointermove", (e) => {
    if (start) setBox(start.x, start.y, e.clientX, e.clientY);
  });
  layer.addEventListener("pointerup", (e) => {
    if (!start) return;
    const s = start;
    const w = Math.abs(e.clientX - s.x);
    const h = Math.abs(e.clientY - s.y);
    if (w < 8 || h < 6) {
      start = null;
      box.hidden = true;
      note.textContent = "That box is too small. Drag around the scan number.";
      return;
    }
    finish({ x: Math.min(s.x, e.clientX), y: Math.min(s.y, e.clientY), w, h });
  });
  window.addEventListener("keydown", (e) => {
    if (e.key === "Escape" && !root.hidden) finish(null);
  });
}

/** Show or hide the picker (the app says when). */
export function setPicking(open: boolean): void {
  root.hidden = !open;
  document.body.classList.toggle("picking", open);
  if (!open) {
    start = null;
    box.hidden = true;
  }
}
