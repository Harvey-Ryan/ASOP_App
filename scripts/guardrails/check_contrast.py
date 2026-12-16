"""Every theme in ui/src/theme/themes.css must meet WCAG AA:
text 4.5:1 on bg/surface/surface-raised; muted text 4.5:1 on bg, surface and
surface-raised; on-accent 4.5:1 on accent; accent 4.5:1 on bg and surface
(it is used as link and code text); accent 3:1 on bg (UI component
contrast); border-strong 3:1 on surface (control borders). The fixed state
colours (:root): on-state 4.5:1 on each (badges).
Exit 1 on any miss. No third-party imports."""
import re, sys
from pathlib import Path

CSS = (Path(__file__).resolve().parents[2] / "ui/src/theme/themes.css").read_text(encoding="utf-8")
BLOCK = re.compile(r'\[data-theme="([a-z]+)"\]\s*\{([^}]*)\}')
VAR = re.compile(r"--([a-z-]+):\s*(#[0-9a-fA-F]{6})")


def lum(h):
    c = [int(h[i:i + 2], 16) / 255 for i in (1, 3, 5)]
    c = [x / 12.92 if x <= 0.03928 else ((x + 0.055) / 1.055) ** 2.4 for x in c]
    return 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]


def ratio(a, b):
    la, lb = sorted((lum(a), lum(b)), reverse=True)
    return (la + 0.05) / (lb + 0.05)


PAIRS = [("text", "bg", 4.5), ("text", "surface", 4.5), ("text", "surface-raised", 4.5),
         ("text-muted", "bg", 4.5), ("text-muted", "surface", 4.5), ("text-muted", "surface-raised", 4.5),
         ("on-accent", "accent", 4.5), ("accent", "bg", 3.0), ("accent", "bg", 4.5), ("accent", "surface", 4.5),
         ("border-strong", "surface", 3.0)]
ROOT = re.search(r":root\s*\{([^}]*)\}", CSS)
STATE = dict(VAR.findall(ROOT.group(1))) if ROOT else {}
STATE_PAIRS = [("on-state", s, 4.5) for s in ("state-ok", "state-warn", "state-danger", "state-info")]

fails, themes = [], BLOCK.findall(CSS)
for name, body in themes:
    v = dict(VAR.findall(body))
    for fg, bg, need in PAIRS:
        r = ratio(v[fg], v[bg])
        flag = "ok " if r >= need else "FAIL"
        print(f"{flag} {name:7} {fg:>11} on {bg:<14} {r:5.2f} (need {need})")
        if r < need:
            fails.append(name)
for fg, bg, need in STATE_PAIRS:
    if fg not in STATE or bg not in STATE:
        print(f"FAIL :root     --{fg} / --{bg} missing")
        fails.append(":root")
        continue
    r = ratio(STATE[fg], STATE[bg])
    print(f"{'ok ' if r >= need else 'FAIL'} :root   {fg:>11} on {bg:<14} {r:5.2f} (need {need})")
    if r < need:
        fails.append(":root")
print(f"{len(themes)} themes checked, {len(set(fails))} failing")
sys.exit(1 if fails or not themes else 0)
