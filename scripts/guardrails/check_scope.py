"""PR guardrail: one section per PR, at most N files, no forbidden files.

Usage: python -I scripts/guardrails/check_scope.py --base origin/main
       python -I scripts/guardrails/check_scope.py --which <path>
Exit 1 on any breach. No third-party imports.
"""
import argparse, json, re, subprocess, sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCOPE = json.loads((ROOT / ".github/scope.json").read_text(encoding="utf-8"))
FORBIDDEN = re.compile(r"(\.p4k|\.dcb|\.ini|\.cgf|\.skin|\.glb|\.fbx|\.env)$|(^|/)global\.ini$", re.I)
SECRETS = re.compile(r"(asopd_[A-Za-z0-9]{16,}|ghp_[A-Za-z0-9]{20,}|-----BEGIN [A-Z ]*PRIVATE KEY-----|C:\\\\Users\\\\[^\\\\\s]+)")


def section_of(path: str) -> str:
    for s in SCOPE["sections"]:
        if any(path == p or path.startswith(p) for p in s["prefixes"]):
            return s["name"]
    return "ui" if path.startswith("ui/") else "unassigned"


def changed(base: str) -> list:
    out = subprocess.run(["git", "diff", "--name-only", f"{base}...HEAD"], cwd=ROOT,
                         capture_output=True, text=True, check=True).stdout
    return [l for l in out.splitlines() if l]


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--base")
    ap.add_argument("--which")
    a = ap.parse_args()
    if a.which:
        print(section_of(a.which))
        return 0
    files = changed(a.base)
    errors = []
    secs = sorted({section_of(f) for f in files})
    if len(secs) > 1:
        errors.append(f"PR touches more than one section: {secs}")
    if "unassigned" in secs:
        errors.append("files outside every section: " + ", ".join(f for f in files if section_of(f) == "unassigned"))
    if len(files) > SCOPE["max_files_per_pr"]:
        errors.append(f"{len(files)} files changed; limit is {SCOPE['max_files_per_pr']}")
    for f in files:
        if FORBIDDEN.search(f):
            errors.append(f"forbidden file type: {f}")
        p = ROOT / f
        if p.is_file() and p.stat().st_size < 2_000_000:
            try:
                if SECRETS.search(p.read_text(encoding="utf-8", errors="ignore")):
                    errors.append(f"possible secret or personal path in {f}")
            except OSError:
                pass
    for e in errors:
        print("GUARDRAIL:", e)
    print(f"{len(files)} files, sections {secs}: {'FAIL' if errors else 'ok'}")
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main())
