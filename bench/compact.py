"""Check compact source size and behavior without editing any original task."""
import shutil
import subprocess
import tempfile
from pathlib import Path

import run

bench = Path(__file__).resolve().parent
tasks = sorted((bench / "tasks").glob("*/main.kl"))
assert len(tasks) == 30


def measure(paths):
    counts = run.tokens([str(p) for p in paths])
    if len(counts) != len(paths):
        raise SystemExit("Token counts unavailable. Run npm ci in tools/tok.")
    return sum(o200k for _, o200k in counts.values())


with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    files = [root / (p.parent.name + ".kl") for p in tasks]
    for src, dst in zip(tasks, files):
        shutil.copyfile(src, dst)
    fmt = [run.KEEL, "fmt", "--compact", str(root)]
    subprocess.run(fmt, check=True)
    original = measure(tasks)
    layout = measure(files)
    for variant in (bench / "compact").glob("*.kl"):
        shutil.copyfile(variant, root / variant.name)
    subprocess.run(fmt, check=True)
    subprocess.run(fmt + ["--check"], check=True)
    final = measure(files)
    print(f"o200k: original {original}, compact layout {layout}, with library variants {final}")
    for task, src in zip(tasks, files):
        d = task.parent
        exe = str(root / (src.stem + run.EXE))
        subprocess.run([run.KEEL, "build", src, "-o", exe], check=True)
        args = run.read(d / "args.txt", b"").decode().split()
        status, stdout, _ = run.run(exe, run.read(d / "input.txt", b""), args, d)
        if status != int(run.read(d / "expected_status.txt", b"0")) or stdout != run.read(d / "expected.txt"):
            raise SystemExit(f"{d.name}: unexpected exit status or output")
    print(f"{len(files)} passed, {100 * (1 - final / original):.2f}% fewer tokens")
    if final * 5 > original * 4:
        raise SystemExit("20% token target missed")
