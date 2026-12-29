"""Medians of all rounds. usage: report.py <results.jsonl> <compared.json>... ; writes indexes-sorts.json and indexes-sorts.md here"""
import json, sys, statistics as S
from gen import INDEXES, CUMULATIVE, LEVELS, N, SMALL, OPS
R = [json.loads(l) for l in open(sys.argv[1])]; V = {}; SV = ["mongodb", "kalkidb"]
last = {}                                       # a part that was started again counts once
for r in R: last[(r["round"], r["server"], r["phase"], r["w"])] = r
for (rnd, s, ph, w), r in last.items(): V.setdefault((ph, w), {}).setdefault(s, []).append(r)
def st(l, nd=2): l = [x for x in l if x is not None]; return {"median": round(S.median(l), nd), "min": round(min(l), nd), "max": round(max(l), nd), "rounds": len(l)} if l else None
def get(ph, w, f, nd=2): return {s: st([f(r) for r in V.get((ph, w), {}).get(s, [])], nd) for s in SV}
def ratio(x, small=False):
    a, b = x["mongodb"], x["kalkidb"]
    if not a or not b or not a["median"] or not b["median"]: return None
    q = a["median"] / b["median"] if small else b["median"] / a["median"]
    lo, hi = (a, b) if not small else (b, a)
    x["kalkidb_better"] = round(q, 3); x["rounds_overlap"] = not (lo["max"] < hi["min"] or hi["max"] < lo["min"]); return x
TITLE = {"id": "_id (always there)", "single": "Single field", "compound": "Compound, two fields", "compound3": "Compound, three fields", "string": "Single field, few values (city)", "array": "Array of strings", "array_compound": "Compound, inside an array of objects", "unique": "Unique", "sparse": "Sparse", "partial": "Partial", "hashed": "Hashed", "wildcard": "Wildcard", "text": "Text", "geo_sphere": "2dsphere", "geo_flat": "2d", "ttl": "Expiring (TTL)", "collation": "With a collation (any case)"}
J = {"queries": [], "build": [], "size": [], "writes_one_index": [], "writes_adding_indexes": []}
for i, (keys, opt, qs) in INDEXES.items():
    for q, t in qs.items():
        n = t[3] if len(t) > 3 else 64; row = {"index": i, "index_title": TITLE[i], "query": q, "what": t[0]}
        for c in (1, n):
            w = f"q.{i}.{q}.c{c}"
            row[f"connections_{c}"] = {"per_second": ratio(get("queries", w, lambda r: r["ops_s"], 1)), "p50_ms": ratio(get("queries", w, lambda r: r["p50_us"] / 1000, 3), True), "p99_ms": ratio(get("queries", w, lambda r: r["p99_us"] / 1000, 3), True)}
        J["queries"].append(row)
    if keys:
        J["build"].append({"index": i, "index_title": TITLE[i], "keys": str(keys), "options": str(opt), "seconds": ratio(get("queries", f"build.{i}", lambda r: r["secs"], 3), True)})
        base = {(r["round"], s): r for (rnd, s, ph, w), r in last.items() if ph == "sizes" and w == "size.None"}
        f = lambda k: (lambda r: (r[k] - base[(r["round"], r["server"])][k]) / 1e6)
        mem = get("sizes", f"size.{i}", lambda r: r["cache"] / 1e6 if r["server"] == "mongodb" else f("own")(r))
        disk = get("sizes", f"size.{i}", lambda r: r["size"] / 1e6 if r["server"] == "mongodb" else f("idx")(r))
        J["size"].append({"index": i, "index_title": TITLE[i], "memory_mb": ratio(mem, True), "disk_mb": disk if i.startswith("geo") else ratio(disk, True)})
    e = {"index": i, "index_title": "None but _id" if i == "id" else TITLE[i]}
    for w in ("ins", "upd", "del"):
        x = ratio(get("writes_types", f"{w}.{i}", lambda r: r["ops_s"], 0)); b = get("writes_types", f"{w}.id", lambda r: r["ops_s"], 0)
        x["slowdown_percent"] = {s: round(100 * (1 - x[s]["median"] / b[s]["median"])) for s in SV}; e[w] = x
    J["writes_one_index"].append(e)
for l in LEVELS:
    e = {"indexes": l, "names": CUMULATIVE[:l]}
    for w in ("ins", "upd", "inc"): e[w] = ratio(get("writes", f"{w}.{l}", lambda r: r["ops_s"], 0))
    J["writes_adding_indexes"].append(e)
c = {}
for f in sys.argv[2:]:
    for k, x in json.load(open(f)).items():
        for m, v in x.items(): c[m] = c.get(m, 0) + v
J["answers"] = c; J["request_errors"] = sum(r.get("errs", 0) for r in last.values())
J["stolen_cpu_seconds"] = {s: round(sum(r.get("stolen", 0) for r in last.values() if r["server"] == s), 2) for s in SV}
J["loaded"] = {"documents_per_second": ratio(get("queries", "load", lambda r: r["ops_s"] * 1000, 0)), "own_memory_mb": ratio(get("queries", "load", lambda r: r["own"] / 1e6, 1), True), "disk_mb": ratio(get("sizes", "size.None", lambda r: r["disk"] / 1e6, 0), True)}
json.dump(J, open("part.json", "w"), indent=1)
def n(x): return "-" if x is None else f"{x:,.0f}" if abs(x) >= 100 else f"{x:.1f}" if abs(x) >= 10 else f"{x:.2f}"
def cell(s, k=1): return f"{n(s['median'])} ({n(s['min'])} to {n(s['max'])})"
def rt(x): q = x["kalkidb_better"]; return ("**" if q < 1 else "") + (f"{q:.0f}x" if q >= 10 else f"{q:.1f}x" if q >= 1.05 or q < .1 else f"{q:.2f}x") + (" **" if q < 1 else "").strip() + (" ~" if x["rounds_overlap"] else "")
M = []
def tab(h, rows): M.append("| " + " | ".join(h) + " |\n|" + " --- |" * len(h)); M.extend("| " + " | ".join(r) + " |" for r in rows); M.append("")
for c in (1, 64):
    M.append(f"## Queries, {c} connection{'s' * (c > 1)}, answers per second\n"); tab(["Index", "Query", "MongoDB", "KalkiDB", "KalkiDB is"], [[r["index_title"], r["what"], cell(x["mongodb"]), cell(x["kalkidb"]), rt(x)] for r in J["queries"] if f"connections_{c}" in r for x in [r[f"connections_{c}"]["per_second"]]])
M.append("## Building the index on 1 million documents, seconds\n"); tab(["Index", "MongoDB", "KalkiDB", "KalkiDB is"], [[r["index_title"], cell(r["seconds"]["mongodb"]), cell(r["seconds"]["kalkidb"]), rt(r["seconds"])] for r in J["build"]])
M.append("## Size of the index, MB\n"); tab(["Index", "Memory, MongoDB", "Memory, KalkiDB", "KalkiDB is", "Disk, MongoDB", "Disk, KalkiDB", "KalkiDB is"], [[r["index_title"], n(r["memory_mb"]["mongodb"]["median"]), n(r["memory_mb"]["kalkidb"]["median"]), rt(r["memory_mb"]), n(r["disk_mb"]["mongodb"]["median"]), "not saved" if r["index"].startswith("geo") else n(r["disk_mb"]["kalkidb"]["median"]), "-" if r["index"].startswith("geo") else rt(r["disk_mb"])] for r in J["size"]])
for w, t in (("ins", "Inserts"), ("upd", "Updates of every indexed field"), ("del", "Deletes")):
    M.append(f"## {t} with one index, per second, 64 connections\n"); tab(["Index", "MongoDB", "slower than without", "KalkiDB", "slower than without", "KalkiDB is"], [[r["index_title"], cell(r[w]["mongodb"]), f"{r[w]['slowdown_percent']['mongodb']}%", cell(r[w]["kalkidb"]), f"{r[w]['slowdown_percent']['kalkidb']}%", rt(r[w])] for r in J["writes_one_index"]])
M.append("## Writes as indexes are added, 1 million documents, per second, 64 connections\n"); tab(["Indexes", "Insert, MongoDB", "Insert, KalkiDB", "", "Update indexed fields, MongoDB", "KalkiDB", "", "Update another field, MongoDB", "KalkiDB", ""], [[str(r["indexes"])] + sum([[cell(r[w]["mongodb"]), cell(r[w]["kalkidb"]), rt(r[w])] for w in ("ins", "upd", "inc")], []) for r in J["writes_adding_indexes"]])
open("part.md", "w").write("\n".join(M))
