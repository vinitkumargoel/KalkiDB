"""report.py <folder>: the medians of all rounds as Markdown tables."""
import collections, glob, json, re, statistics as st, sys
d = sys.argv[1]; res = {}; mem = {}
for s in ("mongodb", "kalkidb"):
    res[s] = collections.OrderedDict(); mem[s] = collections.defaultdict(lambda: collections.defaultdict(list))
    for f in sorted(glob.glob(f"{d}/{s}-*.json")):
        for x in json.load(open(f)): res[s].setdefault(x["Name"], []).append(x)
    for f in glob.glob(f"{d}/{s}-*.mem"):
        for l in open(f):
            n, *kv = l.split()
            for x in kv: k, v = x.split(":"); mem[s][n][k].append(int(v) / 1024)
med = lambda xs, k: st.median(x[k] for x in xs)
num = lambda x: f"{x:,.0f}" if x >= 100 else f"{x:.1f}" if x >= 10 else f"{x:.2f}"
def spread(xs): v = [x["PerSec"] for x in xs]; return f"{(max(v) - min(v)) / st.median(v) * 100:.0f}%" if st.median(v) else ""
print("| Operation | Clients | MongoDB /s | KalkiDB /s | KalkiDB is | MongoDB median, 99% (ms) | KalkiDB median, 99% (ms) | Spread of rounds, M / K |\n| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |")
for n, a in res["mongodb"].items():
    b = res["kalkidb"][n]; pa, pb = med(a, "PerSec"), med(b, "PerSec")
    f = pb / pa if pa else med(a, "P50") / med(b, "P50")
    lat = lambda x: f"{num(med(x, 'P50'))}, {num(med(x, 'P99'))}" if med(x, "P50") else ""
    print(f"| {n} | {a[0]['Clients']} | {num(pa) if pa else ''} | {num(pb) if pb else ''} | {f'{f:.1f}x as fast' if f >= 1 else f'**{1 / f:.1f}x slower**'} | {lat(a)} | {lat(b)} | {spread(a)} / {spread(b)} |")
print("\n| Memory and disk, MB | MongoDB | KalkiDB |\n| --- | ---: | ---: |")
for n in ("idle", "loaded", "end"):
    for k, t in (("RssAnon", "own memory"), ("RssFile", "file pages mapped, which the system can take back"), ("disk", "disk")):
        print(f"| {n}: {t} | {num(st.median(mem['mongodb'][n][k]))} | {num(st.median(mem['kalkidb'][n][k]))} |")
print("\nerrors:", {s: {n: [(x["Errors"], x["Example"]) for x in xs] for n, xs in r.items() if any(x["Errors"] for x in xs)} for s, r in res.items()})
