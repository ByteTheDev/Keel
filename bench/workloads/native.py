"""macOS/Linux native benchmarks. KEEL_BEFORE takes the absolute path of a compiler to compare with."""
import argparse
import base64
import json
import os
from pathlib import Path
import statistics
import subprocess
import sys
import tempfile
import time

here = Path(__file__).resolve().parent
root = here.parents[1]
keel = root / "compiler/target/release/keel"


def tools():
    before = os.environ.get("KEEL_BEFORE")
    return {"Keel": keel} | ({"Before": before} if before else {})


def cases():
    yield "sparse", b"", b"1024\n"
    yield "sieve", b"", b"348513 838596693108\n"
    yield "split", b"abc," * 1200000 + b"xyz", b"1200001 abc xyz\n"
    yield "collatz", b"", b"230631 442\n"
    yield "matrix", b"", b"143320528 756822\n"
    yield "parallel", b"", b"4998974987425\n"
    yield "sort", b"", b"0 125000 250006\n"
    yield "map", b"", b"50021 18757488003\n"
    yield "lines", b"one two three\n" * 300000, b"300000\n"
    yield "parse", b"12345\n-345\n" * 150000, b"1800000000\n"
    raw = bytes(range(256)) * 8192
    yield "base64", raw, base64.b64encode(raw)
    raw = b"red green red yellow\n" * 150000
    yield "replace", raw, raw.replace(b"red", b"blue")


def sample(command, cwd, data, expected=None):
    with data.open("rb") as stdin, tempfile.TemporaryFile() as stdout:
        start = time.perf_counter_ns()
        with subprocess.Popen(command, cwd=cwd, stdin=stdin, stdout=stdout) as proc:
            _, status, usage = os.wait4(proc.pid, 0)
            elapsed = (time.perf_counter_ns() - start) / 1e6
            proc.returncode = os.waitstatus_to_exitcode(status)
        stdout.seek(0)
        if proc.returncode or (expected is not None and stdout.read() != expected):
            raise SystemExit(f"{cwd.name}: wrong status or output from {command}")
        return elapsed, usage.ru_maxrss / (1048576 if sys.platform == "darwin" else 1024)


def measure(folder, work, data, expected, repeats):
    path = work / "input"
    path.write_bytes(data)
    metrics = {}
    for key, tool in tools().items():
        exe = work / key
        check = [tool, "check", "main.kl"]
        build = [tool, "build", "main.kl", "-o", exe]
        sample(check, folder, path)
        sample(build, folder, path)
        sample([exe], folder, path, expected)
        stats = {"bytes": exe.stat().st_size}
        for label, command in [("check", check), ("build", build)]:
            samples = [sample(command, folder, path) for _ in range(3)]
            stats[label + "_ms"], stats[label + "_mib"] = map(statistics.median, zip(*samples))
        sample([exe], folder, path, expected)
        metrics[key] = stats
    results = {key: [] for key in tools()}
    keys = list(tools())
    for _ in range(repeats):
        for key in keys:
            results[key].append(sample([work / key], folder, path, expected))
        keys.append(keys.pop(0))
    for key, runs in results.items():
        ms, mb = map(statistics.median, zip(*runs))
        metrics[key].update(ms=ms, mib=mb)
        print(folder.name, key, " ".join(f"{k}={v:.3f}" for k, v in metrics[key].items()), flush=True)
    return metrics


def edit_builds(work):
    """Change an observable literal and verify every fresh binary."""
    folder = work / "edit"
    folder.mkdir()
    data = work / "empty"
    data.touch()
    rows = {key: [] for key in tools()}
    start = time.time_ns()
    for step in range(8):
        value = start + step
        (folder / "main.kl").write_text(f'print("{value}")\n')
        for key, tool in list(tools().items())[::1 if step % 2 else -1]:
            exe = folder / key
            elapsed = sample([tool, "build", "main.kl", "-o", exe], folder, data)
            sample([exe], folder, data, f"{value}\n".encode())
            if step:  # the first build warms the toolchain
                rows[key].append(elapsed)
    for key, samples in rows.items():
        ms, mib = map(statistics.median, zip(*samples))
        print(f"edit {key} build_ms={ms:.3f} build_mib={mib:.3f}")
        rows[key] = {"build_ms": ms, "build_mib": mib}
    return rows


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--runs", type=int, default=21)
    parser.add_argument("--json", type=Path)
    parser.add_argument("names", nargs="*")
    args = parser.parse_args()
    if args.runs < 1:
        parser.error("runs must be positive")
    results = {}
    with tempfile.TemporaryDirectory() as tmp:
        for name, data, expected in cases():
            if not args.names or name in args.names:
                results[name] = measure(here / name, Path(tmp), data, expected, args.runs)
        if not args.names or "edit" in args.names:
            results["edit"] = edit_builds(Path(tmp))
    if set(args.names) - results.keys():
        parser.error("unknown workload")
    if args.json:
        args.json.write_text(json.dumps(results, indent=2) + "\n")
