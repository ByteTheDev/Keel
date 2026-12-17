#!/usr/bin/env python3
"""Runs each bug-class case in Keel, Rust (rustc -O) and Go, and records where the bug was
stopped: at compile time, at run time, or not at all. Writes results.md next to this file.

Each program prints `BUG` when the bad behavior went through unnoticed and `ok` when the
program still behaved correctly."""
import os, re, subprocess, sys, tempfile

EXE = ".exe" if os.name == "nt" else ""
HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
KEEL = os.path.join(ROOT, "compiler", "target", "release", "keel" + EXE)
OUT = os.path.join(tempfile.gettempdir(), "keel-safety")


def build(lang, src, exe):
    if lang == "keel":
        cmd = [KEEL, "build", src, "-o", exe]
    elif lang == "rust":
        cmd = ["rustc", "-O", "--edition", "2021", "-o", exe, src]
    else:
        cmd = ["go", "build", "-o", exe, src]
    r = subprocess.run(cmd, capture_output=True, text=True, env=dict(os.environ, GO111MODULE="off"))
    return r.returncode == 0, r.stdout + r.stderr


def first_error(lang, log):
    if lang == "keel":
        m = re.search(r"^(E\d+) \S+ (.*?)(?: \| fix:.*)?$", log, re.M)
        return f"{m.group(1)}: {m.group(2)}" if m else log.strip().splitlines()[0]
    if lang == "rust":
        m = re.search(r"^error(\[E\d+\])?: (.*)$", log, re.M)
        return f"{(m.group(1) or '').strip('[]')}: {m.group(2)}" if m else log.strip().splitlines()[0]
    lines = [l for l in log.strip().splitlines() if not l.startswith("#")]
    return re.sub(r"^\S+\.go:\d+:\d+: ", "", lines[0]) if lines else log


def classify(lang, d):
    src = os.path.join(d, {"keel": "main.kl", "rust": "main.rs", "go": "main.go"}[lang])
    exe = os.path.join(OUT, os.path.basename(d) + "-" + lang + EXE)
    ok, log = build(lang, src, exe)
    if not ok:
        return "compile error", first_error(lang, log)
    warn = ""
    if lang == "rust" and "warning" in log:
        m = re.search(r"^warning: (.*)$", log, re.M)
        warn = f" (compiler warning: {m.group(1)})" if m else " (compiler warning)"
    try:
        r = subprocess.run([exe], capture_output=True, text=True, timeout=10)
    except subprocess.TimeoutExpired:
        return "hang", "killed after 10 s" + warn
    out = r.stdout.strip()
    err = r.stderr.strip().splitlines()
    if r.returncode != 0:
        msg = next((l for l in err if "panic" in l or "fatal" in l or "error" in l), err[0] if err else "")
        msg = msg.replace(ROOT + os.sep, "").replace("\\", "/")
        return "runtime error", msg[:140] + warn
    if "BUG" in out:
        return "not detected", ("program ran on" + warn)
    return "correct", out + warn


def main():
    os.makedirs(OUT, exist_ok=True)
    rows = []
    for name in sorted(os.listdir(HERE)):
        d = os.path.join(HERE, name)
        if not os.path.isdir(d):
            continue
        desc = open(os.path.join(d, "README.md"), encoding="utf-8").read().strip().replace("\n", " ")
        res = {l: classify(l, d) for l in ("keel", "rust", "go")}
        rows.append((name, desc, res))
        print(name, {l: r[0] for l, r in res.items()})
    icon = {"compile error": "🟢 compile", "runtime error": "🟡 runtime", "correct": "🟢 n/a (correct)",
            "not detected": "🔴 missed", "hang": "🔴 hang"}
    L = ["| Case | Keel | Rust (`-O`) | Go |", "|---|---|---|---|"]
    for name, desc, res in rows:
        L.append(f"| {name[3:]} | " + " | ".join(icon[res[l][0]] for l in ("keel", "rust", "go")) + " |")
    L += ["", "Details (first diagnostic or run-time message):", ""]
    for name, desc, res in rows:
        L.append(f"* **{name[3:]}**: {desc}")
        for l in ("keel", "rust", "go"):
            L.append(f"  * {l}: {res[l][0]}: `{res[l][1]}`")
    with open(os.path.join(HERE, "results.md"), "w", encoding="utf-8", newline="\n") as fh:
        fh.write("\n".join(L) + "\n")


if __name__ == "__main__":
    main()
