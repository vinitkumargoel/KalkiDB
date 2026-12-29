#!/usr/bin/env python3
"""Tables of what run.py printed: medians over the rounds, how far they spread, and each against the first program."""
import collections, json, statistics, sys

v, sums = collections.defaultdict(lambda: collections.defaultdict(list)), collections.defaultdict(set)
for l in open(sys.argv[1]):
    d = json.loads(l)
    r, put = d["row"], lambda k, x: v[k][d["name"]].append(float(x))
    if r[0] == "rate":
        big = int(r[2]) > 2e7
        put(f"{r[1]} {'MB/s' if big else 'M/s'}", int(r[2]) / int(r[3]) * 1e3)
        if not r[1].startswith("append"):  # that is memory
            sums["rate " + r[1]].add(r[4])
    elif r[0] == "spread":
        for k, x in zip(["p50", "p99", "p99.9", "max"], r[2:]):
            put(f"{r[1]} {k} ns", x)
    elif r[0] == "mem":
        put(f"{r[1]} index by its own count MB", int(r[2]) / 1e6)
        put(f"{r[1]} index resident MB", int(r[3]) / 1e3)
    elif r[0] == "check":
        sums["check " + r[1]].add(r[2])
    elif r[0] == "extra":
        put(f"{r[1]} MB/s", int(r[2]) / int(r[3]) * 1e3)
    elif r[0] == "idle":
        put("idle MB", r[1]["rss"] / 1e3)
    elif r[0] == "cgroup_peak":
        put("container peak MB", r[1] / 1e3)
    else:
        put(f"{r[0]} /s", r[1])
        if r[0] == "bulk":
            put("loaded MB", r[2]["rss"] / 1e3)
        else:
            for k, x in zip(["p50", "p99", "p99.9", "max"], r[2:]):
                put(f"{r[0]} {k} us", int(x) / 1e3)
            put(f"{r[0]} server CPU us each", r[-1]["cpu"] / (float(r[1]) * float(sys.argv[2] if len(sys.argv) > 2 else 4)) * 1e6)
names = list(dict.fromkeys(n for k in v.values() for n in k))
print("| | " + " | ".join(names) + " |\n|---" * 1 + "|---:" * len(names) + "|")
for k, by in v.items():
    first = statistics.median(by[names[0]]) if names[0] in by else None
    cells = []
    for n in names:
        if n not in by:
            cells.append("")
            continue
        m = statistics.median(by[n])
        c = f"{m:.4g} (±{(max(by[n]) - min(by[n])) / 2 / m * 100 if m else 0:.0f}%)"
        cells.append(c + (f" {m / first:.2f}x" if first and n != names[0] else ""))
    print(f"| {k} | " + " | ".join(cells) + " |")
print("\nanswers differ:", [k for k, s in sums.items() if len(s) > 1] or "nowhere")
