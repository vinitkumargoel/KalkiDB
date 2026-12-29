import json, sys, statistics as S, collections
R = collections.defaultdict(list)
for l in open(sys.argv[1]):
    x = json.loads(l)
    for k in ("ops_s", "ops_s_settled", "secs", "settle", "p50_us", "p99_us", "disk_mb", "own", "cache", "errs"):
        if k in x: R[x["disk"], x["phase"], x["work"], k, x["db"]].append(x[k])
seen = dict.fromkeys(k[:4] for k in R)
for d, p, w, k in seen:
    if k in ("secs",) and (d, p, w, "ops_s", "kalkidb") in R or k in ("settle", "errs", "p50_us", "cache"): continue
    f = lambda n: R.get((d, p, w, k, n), []); a, b = f("kalkidb"), f("mongodb")
    if not a or not b: print(d, p, w, k, a, b); continue
    m, n = S.median(a), S.median(b); up = k.startswith("ops"); r = (m / n if up else n / m) if m and n else 0
    print(f"{d:9} {p:6} {w:12} {k:13} K {m:>10} [{min(a)}..{max(a)}]  M {n:>10} [{min(b)}..{max(b)}]  {r:.2f}x")
print("errors", sum(sum(v) for k, v in R.items() if k[3] == "errs"))
