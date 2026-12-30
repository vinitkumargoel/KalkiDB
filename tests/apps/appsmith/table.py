"""usage: table.py <results of bench.sh or appbench.py>   The median of the rounds for each operation, as a table in Markdown."""
import collections, json, statistics as s, sys
rows, mem, bad = collections.defaultdict(lambda: collections.defaultdict(list)), collections.defaultdict(list), set()
for l in open(sys.argv[1]):
    d = json.loads(l)
    who = "KalkiDB" if "kalki" in d["db"] else "MongoDB"
    if d["op"] == "memory":
        mem[who].append((d["own_mb"], d["disk_mb"]))
        continue
    if d["error"]:
        bad.add((who, d["op"], d["error"]))
    rows[d["people"], d["op"]][who].append((d["per_second"], d["p50"], d["p99"]))
for people in sorted({k[0] for k in rows}, reverse=True):
    print(f"\n{people} at once\n\n| Operation | MongoDB per second | KalkiDB per second | KalkiDB is | MongoDB median / 99th, ms | KalkiDB median / 99th, ms | Rounds, KalkiDB to MongoDB |\n| --- | ---: | ---: | ---: | ---: | ---: | ---: |")
    for (p, op), v in rows.items():
        if p == people:
            m, k = ([s.median(x[i] for x in v[w]) for i in range(3)] for w in ("MongoDB", "KalkiDB"))
            f = k[0] / m[0]
            each = [b[0] / a[0] for a, b in zip(v["MongoDB"], v["KalkiDB"])]
            n = lambda x: f"{x:,.0f}" if x >= 100 else f"{x:.1f}" if x >= 1 else f"{x:.2f}"  # noqa: E731
            print(f"| {op} | {n(m[0])} | {n(k[0])} | {f'{f:.1f} times as fast' if f >= 1.05 else f'{1 / f:.1f} times slower' if f < 0.95 else 'the same'} | {n(m[1])} / {n(m[2])} | {n(k[1])} / {n(k[2])} | {min(each):.1f} to {max(each):.1f} |")
print("\nmemory of its own and disk, MB:", {w: [s.median(x[i] for x in v) for i in (0, 1)] for w, v in mem.items()}, *bad, sep="\n")
