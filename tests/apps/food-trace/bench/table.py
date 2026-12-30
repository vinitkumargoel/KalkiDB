"""table.py <results.jsonl>: the benchmark as Markdown. Each number is the median of all repeats; the last column shows how far they spread."""
import collections, json, statistics as st, sys
runs, sizes = collections.defaultdict(list), collections.defaultdict(lambda: collections.defaultdict(list))
for l in open(sys.argv[1]):
    d = json.loads(l)
    if "op" in d: runs[(d["op"], d["db"])].append(d)
    else: sizes[d["size"].split(",")[0]][d["db"]].append(d)
f = lambda x: f"{x:,.0f}" if x >= 100 else f"{x:.1f}" if x >= 1 else f"{x:.2f}"
m = lambda op, db, k: st.median(d[k] for d in runs[(op, db)])
def times(a, b): return f"{b / a:.1f} times as fast" if b >= a * 1.05 else f"{a / b:.1f} times as slow" if a >= b * 1.05 else "the same"
print("| Operation | Clients | MongoDB ops/s | KalkiDB ops/s | MongoDB p50 ms | KalkiDB p50 ms | MongoDB p99 ms | KalkiDB p99 ms | KalkiDB is | Spread of ops/s |\n| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- | --- |")
for op in dict.fromkeys(o for o, _ in runs):
    a, b = m(op, "mongo", "ops"), m(op, "kalki", "ops"); fill = op.startswith("fill"); s = [(min(x), max(x)) for x in ([d["ops"] for d in runs[(op, w)]] for w in ("mongo", "kalki"))]
    cells = ["", "", "", ""] if fill else [f(m(op, w, p)) for p in ("p50", "p99") for w in ("mongo", "kalki")]
    print(f"| {op} | {runs[(op, 'mongo')][0]['clients']} | {f(a)} | {f(b)} | " + " | ".join(cells) + f" | {times(a, b)} | {f(s[0][0])}–{f(s[0][1])}, {f(s[1][0])}–{f(s[1][1])} |")
print("\n| Size | MongoDB | KalkiDB |\n| --- | ---: | ---: |")
for k, name in (("own_mb", "own memory, MB"), ("rss_mb", "memory with file cache mapped, MB"), ("disk_mb", "data folder, MB")):
    for when, x in sizes.items(): print(f"| {when}: {name} | " + " | ".join(f(st.median(d[k] for d in x[w])) if x[w] else "" for w in ("mongo", "kalki")) + " |")
print("\n", {o: len(r) for (o, w), r in runs.items() if w == "kalki"}.values(), "runs")
