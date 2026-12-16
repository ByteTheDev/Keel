#!/usr/bin/env python3
"""Keel vs Rust vs Go benchmark runner.

For every bench/tasks/NN_name/ directory:
  * builds main.kl (keel build), main.rs (rustc -O) and main.go (go build);
  * runs each with input.txt on stdin (and args.txt as arguments, if present);
  * compares stdout and the exit status with expected.txt / expected_status.txt;
  * counts the tokens of each solution (cl100k and o200k) with tools/tok;
  * if perf.txt / perf_args.txt exists, times each binary on it (best of 3).
Writes bench/results.json and bench/results.md.

Usage: python3 bench/run.py [--bless] [--no-perf] [task-filter]
"""
import json, os, subprocess, sys, time, shutil

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BENCH = os.path.join(ROOT, "bench")
TASKS = os.path.join(BENCH, "tasks")
KEEL = os.path.join(ROOT, "compiler", "target", "release", "keel")
OUT = os.environ.get("KEEL_BENCH_OUT", "/tmp/keel-bench")
LANGS = [("keel", "main.kl"), ("rust", "main.rs"), ("go", "main.go")]


def sh(cmd, **kw):
    return subprocess.run(cmd, capture_output=True, **kw)


def build(lang, src, exe):
    if lang == "keel":
        r = sh([KEEL, "build", src, "-o", exe])
    elif lang == "rust":
        r = sh(["rustc", "-O", "--edition", "2021", "-o", exe, src])
    else:
        r = sh(["go", "build", "-o", exe, src], env=dict(os.environ, GO111MODULE="off"))
    return r.returncode == 0, (r.stdout + r.stderr).decode(errors="replace")


def read(path, default=None):
    if not os.path.exists(path):
        return default
    with open(path, "rb") as f:
        return f.read()


def run(exe, stdin, args, cwd):
    t = time.perf_counter()
    r = subprocess.run([exe] + args, input=stdin, capture_output=True, cwd=cwd, timeout=120)
    return r.returncode, r.stdout, time.perf_counter() - t


def tokens(files):
    r = sh(["node", os.path.join(ROOT, "tools", "tok", "tok.mjs"), "files"] + files)
    out = {}
    for line in r.stdout.decode().splitlines():
        parts = line.split("\t")
        if len(parts) == 3 and parts[1].isdigit():
            out[parts[0]] = (int(parts[1]), int(parts[2]))
    return out


def main():
    bless = "--bless" in sys.argv
    perf = "--no-perf" not in sys.argv
    filt = [a for a in sys.argv[1:] if not a.startswith("--")]
    os.makedirs(OUT, exist_ok=True)
    results = []
    for name in sorted(os.listdir(TASKS)):
        d = os.path.join(TASKS, name)
        if not os.path.isdir(d) or (filt and not any(f in name for f in filt)):
            continue
        stdin = read(os.path.join(d, "input.txt"), b"")
        args = (read(os.path.join(d, "args.txt"), b"").decode().split())
        expected = read(os.path.join(d, "expected.txt"))
        exp_status = int(read(os.path.join(d, "expected_status.txt"), b"0"))
        toks = tokens([os.path.join(d, f) for _, f in LANGS])
        row = {"task": name, "langs": {}}
        outs = {}
        for lang, f in LANGS:
            src = os.path.join(d, f)
            exe = os.path.join(OUT, f"{name}-{lang}")
            ok, log = build(lang, src, exe)
            ent = {"built": ok, "tokens": toks.get(src, (0, 0)),
                   "lines": sum(1 for l in open(src) if l.strip())}
            if not ok:
                ent["log"] = log[-2000:]
            else:
                st, out, _ = run(exe, stdin, args, d)
                outs[lang] = (st, out)
                if expected is not None:
                    ent["correct"] = (out == expected and st == exp_status)
                ent["status"] = st
            row["langs"][lang] = ent
        if expected is None or bless:
            keys = list(outs)
            if len(keys) == 3 and all(outs[k] == outs[keys[0]] for k in keys):
                st, out = outs[keys[0]]
                with open(os.path.join(d, "expected.txt"), "wb") as fh:
                    fh.write(out)
                if st:
                    with open(os.path.join(d, "expected_status.txt"), "w") as fh:
                        fh.write(str(st))
                for k in keys:
                    row["langs"][k]["correct"] = True
                print(f"{name}: blessed")
            else:
                print(f"{name}: implementations disagree:")
                for k, (st, out) in outs.items():
                    print(f"  {k} (status {st}): {out[:300]!r}")
        pin = read(os.path.join(d, "perf.txt"))
        pargs = read(os.path.join(d, "perf_args.txt"))
        if perf and (pin is not None or pargs is not None):
            pin = pin or b""
            pargs = pargs.decode().split() if pargs else args
            pouts = {}
            for lang, _ in LANGS:
                exe = os.path.join(OUT, f"{name}-{lang}")
                if not row["langs"][lang]["built"]:
                    continue
                best = None
                for _ in range(3):
                    st, out, t = run(exe, pin, pargs, d)
                    best = t if best is None else min(best, t)
                pouts[lang] = out
                row["langs"][lang]["perf_s"] = round(best, 4)
            vals = list(pouts.values())
            row["perf_agree"] = all(v == vals[0] for v in vals)
        for lang, _ in LANGS:
            exe = os.path.join(OUT, f"{name}-{lang}")
            if os.path.exists(exe):
                row["langs"][lang]["binary_kb"] = os.path.getsize(exe) // 1024
        status = " ".join(f"{l}:{'ok' if e.get('correct') else 'FAIL'}" for l, e in row["langs"].items())
        if "perf_agree" in row:
            status += "  perf " + " ".join(f"{l}={e.get('perf_s', 0):.3f}s" for l, e in row["langs"].items())
            status += "" if row["perf_agree"] else "  (perf outputs differ!)"
        print(f"{name}: {status}")
        for l, e in row["langs"].items():
            if not e["built"]:
                print(f"  {l} build failed:\n{e['log']}")
        results.append(row)
    if filt:
        return
    with open(os.path.join(BENCH, "results.json"), "w") as fh:
        json.dump(results, fh, indent=1)
    write_md(results)


def write_md(results):
    L = ["| # | Task | Keel tok | Rust tok | Go tok | Keel/Rust | Keel/Go | Correct (K/R/G) |",
         "|---|------|---:|---:|---:|---:|---:|:---:|"]
    tot = {l: [0, 0] for l, _ in LANGS}
    for i, r in enumerate(results, 1):
        t = {l: r["langs"][l]["tokens"] for l, _ in LANGS}
        for l in tot:
            tot[l][0] += t[l][0]
            tot[l][1] += t[l][1]
        c = "/".join("✓" if r["langs"][l].get("correct") else "✗" for l, _ in LANGS)
        L.append(f"| {i} | {r['task'][3:]} | {t['keel'][1]} | {t['rust'][1]} | {t['go'][1]} | "
                 f"{t['keel'][1] / t['rust'][1]:.2f} | {t['keel'][1] / t['go'][1]:.2f} | {c} |")
    k, ru, g = tot["keel"][1], tot["rust"][1], tot["go"][1]
    L.append(f"| | **Total (o200k)** | **{k}** | **{ru}** | **{g}** | **{k / ru:.2f}** | **{k / g:.2f}** | |")
    k, ru, g = tot["keel"][0], tot["rust"][0], tot["go"][0]
    L.append(f"| | Total (cl100k) | {k} | {ru} | {g} | {k / ru:.2f} | {k / g:.2f} | |")
    L += ["", "| Task | Keel s | Rust s | Go s | Keel KB | Rust KB | Go KB |", "|---|---:|---:|---:|---:|---:|---:|"]
    for r in results:
        if "perf_agree" not in r:
            continue
        p = [r["langs"][l].get("perf_s", 0) for l, _ in LANGS]
        b = [r["langs"][l].get("binary_kb", 0) for l, _ in LANGS]
        flag = "" if r["perf_agree"] else " (outputs differ!)"
        L.append(f"| {r['task'][3:]}{flag} | {p[0]:.3f} | {p[1]:.3f} | {p[2]:.3f} | {b[0]} | {b[1]} | {b[2]} |")
    with open(os.path.join(BENCH, "results.md"), "w") as fh:
        fh.write("\n".join(L) + "\n")


if __name__ == "__main__":
    main()
