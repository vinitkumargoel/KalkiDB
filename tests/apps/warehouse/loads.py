"""Random loads: $merge and $out with every option, into tables with unique indexes, validators, collations, caps and views, also when
something fails half way. Compares the answer and all that is stored, with the indexes and options. usage: loads.py [--seed 1] [--seconds 40]"""
import argparse, random, sys, time
from collections import Counter
from bson import Int64
from compare import *
ap = argparse.ArgumentParser(); ap.add_argument("--seed", type=int, default=1); ap.add_argument("--seconds", type=float, default=40); ap.add_argument("--only", type=int, default=0); o = ap.parse_args()
D = [database(s, f"whload{o.seed}") for s in PORTS]; T = {"type": "type"}
def small(r): return r.choice([0, 1, 2, 3, 1.0, Int64(2), "a", "A", "b", None, [1], [1, 2], {"x": 1}, 2.5, Decimal128("3"), True])
def doc(r, i):
    d = {"_id": r.choice([i, i, i, f"s{i}"]), "a": r.randrange(6), "b": small(r), "k": {"x": r.randrange(4), "y": small(r)}, "n": r.randrange(100), "l": [r.randrange(4) for _ in range(r.randrange(4))]}
    for f in r.sample("abknl", r.randrange(2)): del d[f]
    return d
def options(r):
    x = r.random()
    if x < .5: return {}
    if x < .62: return {"validator": {"n": {"$lt": r.choice([60, 95])}}, **({"validationAction": "warn"} if r.random() < .3 else {"validationLevel": "moderate"} if r.random() < .4 else {})}
    if x < .74: return {"collation": {"locale": "en", "strength": 2}}
    if x < .8: return {"capped": True, "size": 100000, "max": 12}
    if x < .86: return {"viewOn": "src", "pipeline": [{"$match": {"n": {"$gt": 50}}}]}
    if x < .92: return {"timeseries": {"timeField": "t"}}
    return {"changeStreamPreAndPostImages": {"enabled": True}}
def indexes(r):
    pick = [([("a", 1)], {}), ([("a", 1)], {"unique": True}), ([("k.x", 1), ("a", 1)], {"unique": True}), ([("a", 1), ("b", 1)], {"unique": True}), ([("b", 1)], {"unique": True, "sparse": True}), ([("n", 1)], {"unique": True, "partialFilterExpression": {"n": {"$gt": 50}}}), ([("b", 1)], {"unique": True, "collation": {"locale": "en", "strength": 2}}), ([("n", 1)], {"unique": True}), ([("l", 1)], {}), ([("a", -1)], {"unique": True, "name": "down"}), ([("a", 1), ("n", 1)], {"unique": True})]
    return r.sample(pick, r.randrange(4))
def source(r):
    s = [{"$sort": {"_id": 1}}]
    if r.random() < .6: s += [{"$match": {"n": {r.choice(["$gt", "$lt"]): r.randrange(100)}}}]
    x = r.random()
    if x < .3: s += [{"$group": {"_id": r.choice(["$a", {"x": "$k.x"}, "$n"]), "a": {"$first": "$a"}, "n": {"$sum": "$n"}, "b": {"$first": "$b"}, "k": {"$first": "$k"}}}, {"$sort": {"_id": 1}}]
    elif x < .4: s += [{"$unset": "_id"}]
    elif x < .5: s += [{"$project": {"a": 1, "n": {"$add": ["$n", 1]}, "k": 1}}]
    elif x < .55: s += [{"$set": {"n": {"$divide": [100, {"$subtract": ["$a", 5]}]}}}]             # fails for some
    elif x < .6: s += [{"$set": {"t": {"$toDate": {"$multiply": ["$n", 1000]}}}}]
    elif x < .65: s += [{"$unwind": "$l"}, {"$set": {"_id": {"$add": [{"$multiply": ["$n", 10]}, "$l"]}}}, {"$sort": {"_id": 1, "a": 1, "b": 1}}]
    if r.random() < .15: s += [{"$limit": r.randrange(1, 9)}]
    return s
def load(r, name):
    to = r.choice([name] * 6 + [{"db": f"whload{o.seed}b", "coll": name}])
    if r.random() < .25: return {"$out": r.choice([to, to, to, {"db": D[0].name, "coll": name, "timeseries": {"timeField": "t"}}])}
    m = {"into": to}
    if r.random() < .75: m["on"] = r.choice(["_id", "a", ["a"], ["a", "k.x"], ["k.x", "a"], ["a", "b"], "b", "n", ["a", "n"], ["_id"], "l"])
    if r.random() < .8:
        m["whenMatched"] = r.choice(["replace", "keepExisting", "merge", "fail", "merge", "replace", lambda: [{"$set": {"n": {"$add": ["$n", "$$new.n"]}, "seen": {"$add": [{"$ifNull": ["$seen", 0]}, 1]}}}], lambda: [{"$replaceWith": {"$mergeObjects": ["$$ROOT", "$$new", {"old": "$n"}]}}], lambda: [{"$project": {"a": 1, "z": "$$new.k", "b": 1, "k": 1}}], lambda: [{"$unset": r.choice(["a", "b", "n", "k.x"])}], lambda: [{"$set": {"_id": "$$new._id"}}], lambda: [{"$set": {"q": "$$v", "w": "$$new.a"}}], lambda: [{"$replaceWith": "$$new"}], lambda: [{"$set": {"n": {"$divide": [1, "$$new.a"]}}}], lambda: [{"$set": {"a": {"$add": ["$a", 1]}}}]])
        if callable(m["whenMatched"]): m["whenMatched"] = m["whenMatched"]()
        if "$$v" in repr(m) or r.random() < .1: m["let"] = {"v": r.choice(["$n", 5, {"$add": ["$n", "$a"]}])} | ({"new": "$$ROOT"} if "$$new" in repr(m) else {})
    if r.random() < .6: m["whenNotMatched"] = r.choice(["insert", "insert", "discard", "fail"])
    return {"$merge": m}
# what a server names by itself
def told(x):
    x = dict(x) if isinstance(x, dict) else x
    return {"code": x["error"], "msg": x["msg"]} if isinstance(x, dict) and "error" in x else x
def state(d, name):
    out = []
    for db in (d, d.client.get_database(f"whload{o.seed}b", codec_options=OPT)):
        info = {c["name"]: c.get("options") for c in db.list_collections()}
        out.append({"names": sorted(n for n in info if not n.startswith("system.")), "docs": sorted((x for x in db[name].find()), key=key) if name in info else None, "options": info.get(name), "indexes": sorted((dict(i) for i in db[name].list_indexes()), key=key) if name in info and "viewOn" not in (info[name] or {}) else None})
    return out
def tidy(x):
    """An _id that a server made is one of its own."""
    if isinstance(x, dict): return {k: "made" if type(v).__name__ == "ObjectId" else tidy(v) for k, v in x.items()}
    return [tidy(v) for v in x] if isinstance(x, list) else x
OTHER = {(x, y) for x in (51183, 1074330, 166, 7268700) for y in (51199, 241, 17152, 16608, 2)}   # a load with two mistakes: which is told
n = bad = 0; codes, kinds = Counter(), Counter(); end = time.time() + o.seconds
while time.time() < end:
    n += 1; r = random.Random(f"{o.seed}-{n}")
    if o.only: n = o.only; r = random.Random(f"{o.seed}-{n}")
    name = f"t{n}" if not o.only else "only"; src = [doc(r, i) for i in range(30)]; old = [doc(r, r.randrange(40)) for _ in range(r.randrange(16))]; op, ix = options(r), indexes(r); there = r.random() < .85
    steps = [source(r) + [load(r, name)] for _ in range(r.choice([1, 1, 2, 3]))]; got = []
    for d in D:
        for x in ("src", name): d.drop_collection(x)
        d.client.drop_database(f"whload{o.seed}b"); d.src.insert_many(src); log = []
        if there:
            log.append(told(run(lambda d: [d.create_collection(name, **op)] and None, d)[0]))
            if "viewOn" not in op and "timeseries" not in op:
                for x in old: run(lambda d: d[name].insert_one(x) and None, d)
                for k, v in ix: log.append(told(run(lambda d: d[name].create_index(k, **v), d)[0]))
        for p in steps: log.append(told(run(lambda d: list(d.src.aggregate(p)), d)[0])); log.append(tidy(state(d, name)))
        got.append(log); d.drop_collection(name)
    for i, (a, b) in enumerate(zip(*got)):
        if isinstance(a, dict) and isinstance(b, dict) and "code" in a and "code" in b:
            codes[a["code"]] += 1
            if a["code"] == b["code"]:
                if a["msg"] != b["msg"]:
                    kinds["words"] += 1; w = (a["code"], a["msg"][:60])
                    if not kinds[w]: print("WORDS", a["code"], a["msg"][:260], "|", b["msg"][:260])
                    kinds[w] += 1
                continue
        if isinstance(a, list) and i and isinstance(got[0][i - 1], dict) and "$merge" in repr(steps): break    # what a $merge that failed has written until then is left open
        if isinstance(a, dict) and isinstance(b, dict) and (a.get("code"), b.get("code")) in OTHER: kinds["another of two mistakes"] += 1; continue
        z = same(a, b)
        if z:
            bad += 1; what = f"{a.get('code') if isinstance(a, dict) else 'x'}|{b.get('code') if isinstance(b, dict) else 'x'}|{z[:25]}"; kinds[what] += 1
            if kinds[what] <= 2 or o.only: print(f"DIFF seed {o.seed} #{n} step {i}: {z[:400]}\n    options {op if there else None} indexes {ix}\n    {steps}\n    {a if isinstance(a, dict) else ''} | {b if isinstance(b, dict) else ''}"[:1800], flush=True)
            break
    if o.only: print(steps, op, ix, old, src, sep="\n"); print(*got, sep="\n"); break
print(f"seed {o.seed}: {n} loads, {bad} differ {dict(kinds)}, refusals {dict(codes.most_common(20))}")
if o.only:
    for i, (a, b) in enumerate(zip(*got)):
        if isinstance(a, list) and a[0]["docs"] != b[0]["docs"]:
            A, B = ({key(x) for x in z[0]["docs"] or []} for z in (a, b)); print("step", i, "| only mongo", A - B, "| only kalki", B - A); break
        print("step", i, str(a)[:100], "|", str(b)[:100])
