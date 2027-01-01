#!/usr/bin/env python3
"""Compares two builds of the same program in a real window.

  run.py <old program> <new program> [rounds] [modes]

HERTZ is the rate of the display, 120 unless set; LONG the milliseconds of the long run, 3000 unless set.

Each is `objects.kl`, built by the compiler and release engine of its version. The two take turns.
CPU is the difference between a long and a short run, so starting up does not count.
"""
import json, os, statistics, subprocess, sys, threading, time


def run(program, mode, ms):
    start = time.monotonic()
    p = subprocess.Popen([program, mode, str(ms)], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    guard = threading.Timer(ms / 1000 + 15, p.kill)
    guard.start()
    out, err = p.stdout.read(), p.stderr.read()
    _, status, use = os.wait4(p.pid, 0)
    guard.cancel()
    p.returncode = status
    if status or err.strip():
        raise SystemExit(f"{program} {mode}: status {status}\n{err}")
    frames = [float(x) * 1000 for x in out.split()][5:]
    return dict(wall=(time.monotonic() - start) * 1000, cpu=(use.ru_utime + use.ru_stime) * 1000,
                rss=use.ru_maxrss / (1 << (20 if sys.platform == "darwin" else 10)), frames=frames)


def steady(program, mode, ms):
    """A run that was drawn at full rate. The system slows a window that is covered."""
    for _ in range(8):
        m = run(program, mode, ms)
        if mode == "still" or len(m["frames"]) > ms / 1000 * HERTZ * 0.85:
            return m
        global skipped
        skipped += 1
    raise SystemExit(f"{mode}: the window is not drawn at {HERTZ} Hz; leave it uncovered")


HERTZ = int(os.environ.get("HERTZ", 120))
LONG = int(os.environ.get("LONG", 3000))
skipped = 0


def main():
    programs = dict(old=sys.argv[1], new=sys.argv[2])
    rounds = int(sys.argv[3]) if len(sys.argv) > 3 else 3
    modes = sys.argv[4].split(",") if len(sys.argv) > 4 else ["still", "separate", "copies", "update"]
    rows = {}
    for p in programs.values():
        run(p, "start", 1000)
    for r in range(rounds * 3):
        for v, p in programs.items():
            m = run(p, "start", 5000)
            rows.setdefault(("start", v), []).append(dict(wall=m["wall"], cpu=m["cpu"], rss=m["rss"]))
    for r in range(rounds):
        for mode in modes:
            for v, p in programs.items():
                short, long = steady(p, mode, 1000), steady(p, mode, LONG)
                row = dict(cpu_percent=(long["cpu"] - short["cpu"]) / (long["wall"] - short["wall"]) * 100, rss=long["rss"])
                f = sorted(long["frames"])
                if f:
                    row |= dict(frame=statistics.median(f), frame95=f[int(len(f) * 0.95)], frames=len(f),
                                cpu_per_frame=(long["cpu"] - short["cpu"]) / (len(f) - len(short["frames"])))
                rows.setdefault((mode, v), []).append(row)
    for (mode, v), runs in rows.items():
        print(mode, v, json.dumps({k: [round(statistics.median(x[k] for x in runs), 2), round(min(x[k] for x in runs), 2), round(max(x[k] for x in runs), 2)] for k in runs[0]}))
    print("median, lowest, highest;", skipped, "runs at a reduced rate were repeated")


main()
