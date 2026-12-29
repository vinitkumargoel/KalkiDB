import json, sys, glob
base = sys.argv[1]; res = {}
for ph in ("queries", "writes", "writes_types"):
    try: a, b = (json.load(open(f"{base}.{s}.{ph}.json")) for s in ("kalkidb", "mongodb"))
    except FileNotFoundError: continue
    assert a.keys() == b.keys()
    for k in a:
        c = dict(requests=0, identical=0, same_set=0, same_keys=0, different=0, rows=0)
        for x, y in zip(a[k]["answers"], b[k]["answers"], strict=True):
            c["requests"] += 1; c["rows"] += len(y["ids"])
            if x["ids"] == y["ids"] and x["docs"] == y["docs"]: c["identical"] += 1
            elif sorted(x["ids"]) == sorted(y["ids"]) and x["docs"] == y["docs"]: c["same_set"] += 1   # no order was asked, or a tie
            elif x["keys"] is not None and x["keys"] == y["keys"]: c["same_keys"] += 1                 # other documents, tied for the last place
            else:
                c["different"] += 1
                if c["different"] == 1: print("DIFF", k, len(x["ids"]), len(y["ids"]), x["ids"][:4], y["ids"][:4], (x["keys"] or [])[:3], (y["keys"] or [])[:3])
        res[k] = c
json.dump(res, open(base + ".compared.json", "w"), indent=1)
t = {m: sum(c[m] for c in res.values()) for m in ("requests", "identical", "same_set", "same_keys", "different", "rows")}; print(len(res), t)
for k, c in res.items():
    if c["same_set"] or c["same_keys"] or c["different"] or not c["rows"]: print(k, c)
