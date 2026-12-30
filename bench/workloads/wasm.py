"""Verify WASI commands and measure their size and speed. Needs WASI_SDK_PATH and Node.

Sizes come from `--size` builds and times from default ones. Times exclude Node startup and
module loading."""
import gzip
import json
import os
from pathlib import Path
import statistics
import subprocess
import sys
import tempfile

from native import cases, here, keel

results = {}
with tempfile.TemporaryDirectory() as tmp:
    clock, stdin, exe = Path(tmp) / "ms", Path(tmp) / "input", Path(tmp) / "program.wasm"

    def run(name, expected):
        with stdin.open("rb") as data:
            out = subprocess.run(["node", "--no-warnings", here / "wasi.cjs", exe], stdin=data,
                                 stdout=subprocess.PIPE, check=True, timeout=60,
                                 env=dict(os.environ, WASI_TIME=str(clock))).stdout
        if out != expected:
            raise SystemExit(f"{name}: output mismatch")
        return float(clock.read_text())

    for name, data, expected in cases():
        if name == "parallel":  # threads are native only
            continue
        stdin.write_bytes(data)
        build = [keel, "wasm", here / name / "main.kl", "-o", exe]
        subprocess.run(build + ["--size"], check=True)
        run(name, expected)
        raw = exe.read_bytes()
        subprocess.run(build, check=True)
        ms = statistics.median(run(name, expected) for _ in range(9))
        results[name] = {"bytes": len(raw), "gzip": len(gzip.compress(raw, 9, mtime=0)), "ms": ms}
        print(name, " ".join(f"{k}={v:.6g}" for k, v in results[name].items()), flush=True)
if len(sys.argv) > 1:
    Path(sys.argv[1]).write_text(json.dumps(results, indent=2) + "\n")
