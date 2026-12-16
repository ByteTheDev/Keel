#!/usr/bin/env python3
"""Regenerates the large perf.txt inputs of bench/tasks (they are not checked in).
Deterministic: the same bytes on every run. Called by run.py when a perf.txt is missing."""
import os, random, re

TASKS = os.path.join(os.path.dirname(os.path.abspath(__file__)), "tasks")


def write(task, data):
    mode = "wb" if isinstance(data, bytes) else "w"
    with open(os.path.join(TASKS, task, "perf.txt"), mode) as f:
        f.write(data)


def wc():
    s = "a" * 3000000
    lines = [s[i:i + 77] for i in range(0, len(s), 77)]
    return "\n".join(re.sub("a{7}", lambda m: m.group(0) + " ", l) for l in lines)


def dijkstra():
    r = random.Random(170)
    n, m = 200000, 1000000
    out = [f"{n} {m}"]
    for _ in range(m):
        out.append(f"{r.randrange(n)} {r.randrange(n)} {r.randint(0, 1000)}")
    return "\n".join(out) + "\n"


def rot13():
    r = random.Random(19)
    words = ["Keel", "compiles", "to", "native", "code", "with", "no", "GC", "and", "no", "null.",
             "Every", "effect", "is", "declared:", "+io", "+fs", "+net.", "Values", "are", "copied", "on", "write."]
    lines = []
    size = 0
    while size < 2000000:
        l = " ".join(r.choice(words) for _ in range(r.randint(3, 14)))
        lines.append(l)
        size += len(l) + 1
    return "\n".join(lines) + "\n"


def random_bytes(seed, n):
    r = random.Random(seed)
    return bytes(r.randrange(256) for _ in range(n))


def worker_pool():
    r = random.Random(25)
    w = ['alpha', 'beta', 'gamma', 'delta', 'eps', 'zeta', 'eta', 'theta']
    gen = lambda n: '\n'.join(' '.join(r.choice(w) for _ in range(r.randint(1, 6))) for _ in range(n))
    gen(500)  # input.txt was drawn first from the same stream
    return '3000\n' + gen(20000) + '\n'


def shared_counter():
    r = random.Random(26)
    w = ['red', 'green', 'blue', 'cyan', 'magenta', 'yellow', 'black', 'white', 'grey', 'pink']
    gen = lambda n: '\n'.join(' '.join(r.choice(w) for _ in range(r.randint(0, 8))) for _ in range(n))
    gen(400)  # input.txt
    return gen(300000) + '\n'


def levenshtein():
    r = random.Random(30)
    word = lambda n: "".join(r.choice("acgt") for _ in range(n))
    for _ in range(40):  # input.txt
        word(r.randint(0, 30)), word(r.randint(0, 30))
    return "\n".join(word(3000) + " " + word(3000) for _ in range(12)) + "\n"


GENERATORS = {
    "03_wc": wc,
    "17_dijkstra": dijkstra,
    "19_rot13": rot13,
    "21_base64": lambda: random_bytes(22, 30_000_000),
    "22_hexdump": lambda: random_bytes(23, 4_000_000),
    "25_worker_pool": worker_pool,
    "26_shared_counter": shared_counter,
    "30_levenshtein": levenshtein,
}


def ensure(force=False):
    for task, gen in GENERATORS.items():
        if force or not os.path.exists(os.path.join(TASKS, task, "perf.txt")):
            write(task, gen())


if __name__ == "__main__":
    ensure(force=True)
