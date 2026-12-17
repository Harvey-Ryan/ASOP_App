"""UI guardrail: colours come only from ui/src/theme/themes.css, and no text
is smaller than 13 px.

Checks:
1. Source (every ui/*.html page, ui/src/**/*.css|ts|html, except themes.css): no hex
   colour, no rgb()/rgba()/hsl()/hsla()/hwb()/lab()/lch()/oklch()/color(),
   no named colour as a CSS value. Colours must be var(--...).
2. Source CSS: every font-size is at least 13px (px values; em/rem/% refused
   so the check stays exact).
3. Built bundle (ui/dist/assets/*.css|js, if present): every hex colour in it
   is one defined in themes.css, or transparent (so nothing slipped in
   through a build step).

Usage: python -I scripts/guardrails/check_ui.py [--dist]
Exit 1 on any miss. No third-party imports.
"""
import re, sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
UI = ROOT / "ui"
THEMES = UI / "src/theme/themes.css"

HEX = re.compile(r"(?<![\w&])#([0-9a-fA-F]{8}|[0-9a-fA-F]{6}|[0-9a-fA-F]{3,4})(?![\w-])")
FUNC = re.compile(r"\b(rgba?|hsla?|hwb|lab|lch|oklab|oklch|color)\s*\(", re.I)
NAMED = re.compile(
    r":\s*[^;{}]*\b(white|black|red|green|blue|yellow|orange|purple|pink|gray|grey|silver|gold|navy|teal|"
    r"maroon|olive|lime|aqua|cyan|magenta|fuchsia|brown|beige|ivory|coral|crimson|indigo|violet)\b",
    re.I,
)
FONT = re.compile(r"font-size\s*:\s*([^;}{]+)", re.I)


def norm(h):
    h = h.lower()
    if len(h) in (3, 4):
        h = "".join(c * 2 for c in h)
    return h[:6] if len(h) == 8 and h.endswith("ff") else h


def strip_comments(text, ts):
    text = re.sub(r"/\*.*?\*/", "", text, flags=re.S)
    if ts:
        text = re.sub(r"(?m)(^|[^:\"'`])//.*$", r"\1", text)
    return text


def main():
    errors = []
    sources = sorted(UI.glob("*.html")) + sorted(p for p in (UI / "src").rglob("*") if p.suffix in (".css", ".ts", ".html"))
    for p in sources:
        if p == THEMES or not p.is_file():
            continue
        rel = p.relative_to(ROOT).as_posix()
        text = strip_comments(p.read_text(encoding="utf-8"), p.suffix == ".ts")
        for n, line in enumerate(text.splitlines(), 1):
            if p.suffix == ".ts":
                # In TypeScript only string literals can carry a colour.
                for s in re.findall(r"([\"'`])(.*?)\1", line):
                    lit = s[1]
                    if HEX.search(lit):
                        errors.append(f"{rel}:{n}: hex colour in a string: {lit!r}")
                    if FUNC.search(lit):
                        errors.append(f"{rel}:{n}: colour function in a string: {lit!r}")
                continue
            if HEX.search(line):
                errors.append(f"{rel}:{n}: hex colour: {line.strip()}")
            if FUNC.search(line):
                errors.append(f"{rel}:{n}: colour function: {line.strip()}")
            if p.suffix == ".css" and NAMED.search(line) and "var(--" not in line.split(":", 1)[-1].split("(")[0]:
                errors.append(f"{rel}:{n}: named colour: {line.strip()}")
            for v in FONT.findall(line) if p.suffix == ".css" else []:
                m = re.fullmatch(r"\s*(\d+(?:\.\d+)?)px\s*(!important)?\s*", v)
                if not m:
                    if v.strip() not in ("inherit",):
                        errors.append(f"{rel}:{n}: font-size must be px (>= 13): {v.strip()}")
                elif float(m.group(1)) < 13:
                    errors.append(f"{rel}:{n}: font-size under 13px: {v.strip()}")
    checked = len(sources) - 1

    if "--dist" in sys.argv:
        allowed = {norm(h) for h in HEX.findall(THEMES.read_text(encoding="utf-8"))}
        allowed.add("00000000")  # `transparent`, as the minifier writes it (#0000)
        assets = sorted((UI / "dist/assets").glob("*")) if (UI / "dist/assets").is_dir() else []
        if not assets:
            errors.append("ui/dist/assets is empty: build the UI first")
        for p in assets:
            if p.suffix not in (".css", ".js"):
                continue
            text = p.read_text(encoding="utf-8", errors="ignore")
            for h in HEX.findall(text):
                if norm(h) not in allowed:
                    errors.append(f"{p.relative_to(ROOT).as_posix()}: colour #{h} is not a themes.css colour")
            if p.suffix == ".css":
                for m in FUNC.finditer(text):
                    errors.append(f"{p.relative_to(ROOT).as_posix()}: colour function {m.group(0)} in the bundle")
            print(f"bundle {p.name}: {p.stat().st_size} bytes")

    for e in errors:
        print("UI GUARDRAIL:", e)
    print(f"{checked} source files checked: {'FAIL' if errors else 'ok'}")
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main())
