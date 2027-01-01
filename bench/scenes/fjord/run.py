#!/usr/bin/env python3
"""Benchmarks the two Fjord programs on macOS, without opening a window.

  run.py <keel program> <blood program> [rounds] [frames]     writes results.json next to itself

Both are held at a pipe before and after the timed frames, while this script reads their counters
from the system: GPU time from the graphics driver, CPU time and memory from the kernel. The order
of the programs rotates every round.
"""
import ctypes, json, os, re, statistics, subprocess, sys, tempfile, time

HERE = os.path.dirname(os.path.abspath(__file__))
KEEL, BLOOD = os.path.abspath(sys.argv[1]), os.path.abspath(sys.argv[2])
ROUNDS = int(sys.argv[3]) if len(sys.argv) > 3 else 5
FRAMES = int(sys.argv[4]) if len(sys.argv) > 4 else 96
SIZES = [(1920, 804), (3840, 1608)]
# Blood's documentation asks for Metal's safe maths (0). Fast maths (2) is what Keel's engine gets by default.
PROGRAMS = {"keel": ([KEEL], []), "blood": ([BLOOD], ["0"]), "blood, fast maths": ([BLOOD], ["2"])}

script = tempfile.NamedTemporaryFile("w", suffix=".json", delete=False)
script.write("[]")
script.close()
ENV = dict(os.environ, KEEL_UI_SCRIPT=script.name)
libc = ctypes.CDLL(None)


class Timebase(ctypes.Structure):
    _fields_ = [("numer", ctypes.c_uint32), ("denom", ctypes.c_uint32)]


base = Timebase()
libc.mach_timebase_info(ctypes.byref(base))


def kernel(pid):
    """CPU seconds, memory footprint and its peak in MiB (rusage_info_v4)."""
    buf = (ctypes.c_uint64 * 64)()
    if libc.proc_pid_rusage(pid, 4, ctypes.byref(buf)):
        raise SystemExit("proc_pid_rusage failed")
    v = buf[2:]
    return (v[0] + v[1]) * base.numer / base.denom / 1e9, v[7] / 2**20, v[28] / 2**20


def gpu(pid):
    """GPU seconds the driver has charged to a process."""
    text = subprocess.run(["ioreg", "-r", "-c", "AGXDeviceUserClient", "-d1", "-w0"], capture_output=True, text=True).stdout
    total = 0
    for client in text.split("+-o "):
        if f'"pid {pid},' in client:
            total += sum(int(n) for n in re.findall(r'"accumulatedGPUTime"=(\d+)', client))
    return total / 1e9


def bench(command, tail, size, batch):
    p = subprocess.Popen(command + ["bench", str(size[0]), str(size[1]), str(FRAMES), str(batch)] + tail,
                         cwd=HERE, env=ENV, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
    first = int(p.stdout.readline().split()[1]) / 1e6
    time.sleep(0.1)
    cpu0, gpu0 = kernel(p.pid)[0], gpu(p.pid)
    p.stdin.write("\n"); p.stdin.flush()
    total = int(p.stdout.readline().split()[1]) / 1e6
    frames = sorted(int(n) / 1e6 for n in p.stdout.readline().split()[1:])
    time.sleep(0.1)
    cpu1, now, peak = kernel(p.pid)
    gpu1 = gpu(p.pid)
    p.stdin.write("\n"); p.stdin.close()
    if p.wait(20):
        raise SystemExit(f"{command} failed")
    return dict(wall_ms=total / FRAMES, frame_median_ms=statistics.median(frames), frame_p95_ms=frames[int(FRAMES * 0.95)],
                gpu_ms=(gpu1 - gpu0) * 1000 / FRAMES, cpu_ms=(cpu1 - cpu0) * 1000 / FRAMES,
                memory_mib=now, peak_mib=peak, setup_ms=first)


def launch(command, tail):
    t = time.monotonic()
    subprocess.run(command + ["film", "1920", "804", "7", "1", "1"] + tail, cwd=HERE, env=ENV, stdout=subprocess.PIPE, check=True)
    return (time.monotonic() - t) * 1000


rows = {}
names = list(PROGRAMS)
for r in range(ROUNDS):
    order = names[r % 3:] + names[:r % 3]
    for name in order:
        command, tail = PROGRAMS[name]
        rows.setdefault(f"{name} | launch", []).append(dict(launch_ms=launch(command, tail)))
    for size in SIZES:
        for batch in ([1, 4] if size == SIZES[0] else [1]):
            for name in order:
                command, tail = PROGRAMS[name]
                rows.setdefault(f"{name} | {size[0]}x{size[1]} | wait every {batch}", []).append(bench(command, tail, size, batch))
os.unlink(script.name)
out = {k: {m: [round(f(x[m] for x in v), 3) for f in (statistics.median, min, max)] for m in v[0]} for k, v in rows.items()}
json.dump(dict(rounds=ROUNDS, frames=FRAMES, columns="median, lowest, highest of the rounds", results=out),
          open(os.path.join(HERE, "results.json"), "w"), indent=1)
for k in sorted(out, key=lambda k: k.split(" | ")[1:]):
    print(k, {m: v[0] for m, v in out[k].items()})
