"""Edit one function in a generated multi-module project and time check and build.

Every edit changes the program's output, which is verified."""
import argparse
import json
import os
from pathlib import Path
import statistics
import tempfile

from native import keel, sample


def module(m, count, k=1):
    return "\n".join(
        f"fn f{m}_{i}(x int) int {{\n  s := x % 1000 + {k if i == 0 else i + m}\n  for j in 0..3 {{\n"
        f"    if s % 2 == 0 {{ s += j * {i} }} else {{ s = s * 3 % 1009 }}\n  }}\n"
        f"  s{f' + f{m}_{i + 1}(s)' if i + 1 < count else ''}\n}}\n" for i in range(count))


def write(root, modules, count):
    (root / "src").mkdir(parents=True)
    for m in range(modules):
        (root / f"src/m{m}.kl").write_text(module(m, count))
    calls = "".join(f"  t += m{m}.f{m}_0({m})\n" for m in range(modules))
    (root / "src/main.kl").write_text(f"fn main() {{\n  t := 0\n{calls}  print(t)\n}}\n")


def expect(modules, count, k):
    total = 0
    for m in range(modules):
        x = m
        for i in range(count):
            s = x % 1000 + ((k if m == 0 else 1) if i == 0 else i + m)
            for j in range(3):
                s = s + j * i if s % 2 == 0 else s * 3 % 1009
            total += s
            x = s
    return f"{total}\n".encode()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--modules", type=int, default=50)
    parser.add_argument("--functions", type=int, default=40)
    parser.add_argument("--edits", type=int, default=7)
    parser.add_argument("--json", type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        os.environ["KEEL_CACHE"] = str(tmp / "cache")
        empty, project, exe = tmp / "empty", tmp / "project", tmp / "program"
        empty.touch()
        write(project, args.modules, args.functions)

        def build(k):
            took = sample([keel, "build", ".", "-o", exe], project, empty)
            sample([exe], tmp, empty, expect(args.modules, args.functions, k))
            return took

        rows = {"first_build_ms": [build(1)], "check_ms": [], "build_ms": []}
        for step in range(args.edits + 1):
            (project / "src/m0.kl").write_text(module(0, args.functions, 2 + step))
            check, edit = sample([keel, "check"], project, empty), build(2 + step)
            if step:  # the first edit is a warmup
                rows["check_ms"].append(check)
                rows["build_ms"].append(edit)
    out = {}
    for name, samples in rows.items():
        out[name], out[name.replace("_ms", "_mib")] = map(statistics.median, zip(*samples))
    print(" ".join(f"{k}={v:.1f}" for k, v in out.items()))
    if args.json:
        args.json.write_text(json.dumps(out, indent=2) + "\n")
