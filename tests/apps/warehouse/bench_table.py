"""The table of bench.py's results. For each server the median of the three runs' operations per second; the times are of all runs together."""
import json, statistics as st, sys
rows = [json.loads(l) for l in open(sys.argv[1])]; pct = lambda v, p: sorted(v)[min(len(v) - 1, int(len(v) * p))]
ms = lambda x: f"{x * 1000:,.0f}" if x >= .1 else f"{x * 1000:.1f}" if x >= .001 else f"{x * 1000:.2f}"; n = lambda x: f"{x:,.0f}" if x >= 100 else f"{x:.1f}" if x >= 10 else f"{x:.2f}"
seen = list(dict.fromkeys((r["kind"], r["name"], r["clients"]) for r in rows if r["kind"] != "size"))
print("| Operation | Clients | MongoDB, per second | KalkiDB, per second | MongoDB, median / p99 ms | KalkiDB, median / p99 ms | KalkiDB is | Lowest and highest |\n| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |")
for k in seen:
    v = {s: [r for r in rows if r["server"] == s and (r["kind"], r.get("name"), r.get("clients")) == k] for s in ("mongo", "kalki")}; ops = {s: [r["ops"] for r in v[s]] for s in v}; ts = {s: [t for r in v[s] for t in r["times"]] for s in v}
    x = st.median(ops["kalki"]) / st.median(ops["mongo"]); lo, hi = min(ops["kalki"]) / max(ops["mongo"]), max(ops["kalki"]) / min(ops["mongo"]); f = lambda x: f"{x:.1f}" if x >= 1.95 else f"{x:.2f}"
    say = f"**{f(x)}× faster**" if x >= 1.05 else f"**{f(1 / x)}× slower**" if x < .95 else "the same"
    if x < .95: lo, hi = 1 / hi, 1 / lo
    f = lambda x: f"{x:,.0f}" if x >= 99.5 else f"{x:.1f}" if x >= 1.95 else f"{x:.2f}"
    say = say if x >= .95 else f"**{f(1 / x)}× slower**"
    print(f"| {k[1]} | {k[2]} | {n(st.median(ops['mongo']))} | {n(st.median(ops['kalki']))} | {ms(pct(ts['mongo'], .5))} / {ms(pct(ts['mongo'], .99))} | {ms(pct(ts['kalki'], .5))} / {ms(pct(ts['kalki'], .99))} | {say} | {f(lo)} to {f(hi)} |")
print()
for what, k in (("Own memory after the run", "own_after"), ("Own memory, highest", "own_peak"), ("Disk, whole data folder", "disk")): print(what, *(f"{s}: {st.median(r[k] for r in rows if r['kind'] == 'size' and r['server'] == s) / 1e6:,.0f} MB" for s in ("mongo", "kalki")))
for s in ("mongo", "kalki"): print(s, next(r["dbStats"] for r in rows if r["kind"] == "size" and r["server"] == s))
