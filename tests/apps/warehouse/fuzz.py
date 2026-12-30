"""Random reports over a small star schema: long pipelines, nested joins, views on views, windows, facets. Each is sent
 - to MongoDB and to KalkiDB, and
 - to KalkiDB again as a chain of views cut at random places, or in a snapshot, or with stages that go to disk.
Every document keeps a unique _id through all stages and every sort ends with it, so there is one right answer.
usage: fuzz.py [--seed 1] [--seconds 50] [--rows 6000] [--long 14] [--only N]"""
import argparse, random, sys, time, json
from collections import Counter
from bson import Int64
from compare import *
ap = argparse.ArgumentParser()
for n, t, v in (("seed", int, 1), ("seconds", float, 50), ("rows", int, 1500), ("long", int, 14), ("only", int, 0)): ap.add_argument("--" + n, type=t, default=v)
ap.add_argument("--flat", action="store_true", help="no joins, so that it can have many rows"); ap.add_argument("--keep", action="store_true", help="the data of this seed is there"); o = ap.parse_args(); r = random.Random(o.seed); UTC = dt.timezone.utc; T0 = dt.datetime(2026, 2, 25, tzinfo=UTC)
M, K = (database(s, f"whfuzz{o.seed}") for s in PORTS)

# Numbers of different types are never equal: ints are 0 mod 4, longs 1 mod 4, decimals end in .25, doubles in .5 (exact in binary)
def num():
    x = r.random(); n = r.randrange(-40, 160)
    return n * 4 if x < .5 else n + .5 if x < .8 else Int64(n * 4 + 1) if x < .9 else Decimal128(f"{n}.25")
def odd(): return r.choice([None, "x", "10", [4, 8.5], [], {"p": 4}, True, dt.datetime(2026, 3, 1, tzinfo=UTC), ""])
def fact(i):
    d = {"_id": i, "k": r.randrange(30), "s": r.choice("abcde"), "q": r.randrange(100), "v": num() if r.random() < .93 else odd(), "w": round(r.gauss(50, 20) * 4) / 4, "t": T0 + dt.timedelta(minutes=r.randrange(60 * 24 * 40)),
         "dim": {"id": r.randrange(45), "g": r.choice(["A", "B", "b", None])}, "u": r.randrange(o.rows // 8)}
    if r.random() < .06: del d["v"]
    if r.random() < .04: del d["s"]
    if r.random() < .05: del d["dim"]["g"]
    if r.random() < .5: d["items"] = [{"k": r.randrange(30), "n": r.randrange(9), **({"tag": [r.choice("xyz") for _ in range(r.randrange(3))]} if r.random() < .4 else {})} for _ in range(r.randrange(4))]
    if r.random() < .4: d["tags"] = r.sample(["x", "y", "z", "xy", "é"], r.randrange(4))
    return d
rows = [fact(i) for i in range(o.rows)]
dims = [{"_id": i, "k": i % 30, "name": f"n{i % 17}", "g": r.choice(["A", "B", None]), "from": T0 + dt.timedelta(days=r.randrange(20)), "to": T0 + dt.timedelta(days=r.randrange(15, 60)), "parent": (i - 1) // 2 if i else None, "w": r.randrange(9) * 4, "list": [r.randrange(30) for _ in range(r.randrange(3))]} for i in range(60)]
for d in (M, K) if not o.keep else ():
    d.client.drop_database(d.name); d.f.insert_many(rows); d.d.insert_many(dims)
    d.f.create_index([("s", 1), ("t", -1)]); d.f.create_index([("k", 1), ("q", 1)]); d.f.create_index("dim.id"); d.f.create_index("items.k"); d.d.create_index("k")
    d.create_collection("vd", viewOn="d", pipeline=[{"$match": {"g": {"$ne": None}}}, {"$set": {"days": {"$dateDiff": {"startDate": "$from", "endDate": "$to", "unit": "day"}}}}])
    d.create_collection("vf", viewOn="f", pipeline=[{"$lookup": {"from": "vd", "localField": "dim.id", "foreignField": "_id", "as": "dd"}}, {"$set": {"dd": {"$first": "$dd"}}}])
    d.create_collection("vg", viewOn="vf", pipeline=[{"$group": {"_id": {"k": "$k", "g": "$dd.name"}, "q": {"$sum": "$q"}, "n": {"$sum": 1}, "u": {"$min": "$u"}, "t": {"$max": "$t"}}}, {"$set": {"k": {"$ifNull": ["$_id.k", None]}, "w": {"$multiply": ["$n", 4]}, "s": {"$substrCP": [{"$ifNull": ["$_id.g", "zz"]}, 0, 1]}}}])

INT = ["q", "k", "u", "w", "n0", "n1", "n2"]           # numbers, or missing
ANY = INT + ["v", "s", "dim.g", "dim.id", "items", "items.k", "items.n", "tags", "dd.name", "dd.days", "t", "e0", "e1", "e2", "dim", "dd", "j0", "j0.w", "j1", "items.tag", "_id"]
def nx(d=2):
    """A number (or null) that is exact in every type."""
    if d == 0: return r.choice(["$" + r.choice(INT), "$" + r.choice(INT), r.randrange(1, 9), "$dd.w", {"$size": {"$ifNull": ["$tags", []]}}])
    n = lambda: nx(d - 1)
    return r.choice([n, lambda: {"$add": [n(), n()]}, lambda: {"$subtract": [n(), n()]}, lambda: {"$multiply": [n(), r.choice([2, 3, -1, .5])]}, lambda: {"$cond": [bx(d - 1), n(), n()]}, lambda: {"$ifNull": [n(), n(), 0]}, lambda: {"$mod": [n(), r.randrange(2, 9)]}, lambda: {"$max": [n(), n()]}, lambda: {"$min": [n(), n(), "$q"]},
        lambda: {"$floor": {"$divide": [n(), r.choice([2, 4, 7])]}}, lambda: {"$abs": n()}, lambda: {"$sum": ["$items.n", n()]}, lambda: {"$let": {"vars": {"a": n(), "b": n()}, "in": {"$add": ["$$a", "$$b", {"$let": {"vars": {"a": "$$b"}, "in": "$$a"}}]}}},
        lambda: {"$switch": {"branches": [{"case": bx(d - 1), "then": n()}, {"case": bx(d - 1), "then": n()}], "default": n()}}, lambda: {"$reduce": {"input": {"$ifNull": ["$items", []]}, "initialValue": n(), "in": {"$add": ["$$value", "$$this.n"]}}}, lambda: {"$dayOfYear": "$t"}, lambda: {"$dateDiff": {"startDate": T0, "endDate": "$t", "unit": r.choice(["day", "week", "month", "hour"])}}, lambda: {"$indexOfArray": [{"$ifNull": ["$tags", []]}, "y"]}])()
def bx(d=1):
    if d == 0: return {r.choice(["$gt", "$lte", "$eq", "$ne"]): [nx(0), nx(0)]}
    return r.choice([lambda: bx(0), lambda: {"$and": [bx(d - 1), bx(d - 1)]}, lambda: {"$or": [bx(d - 1), bx(0)]}, lambda: {"$not": bx(d - 1)}, lambda: {"$in": [r.choice(["$s", "$dim.g", "$k"]), ["a", "B", 3, None, 7]]}, lambda: {"$gt": ["$" + r.choice(ANY), "$" + r.choice(ANY)]}, lambda: {"$eq": [{"$type": "$" + r.choice(ANY)}, r.choice(["int", "missing", "array", "string", "null"])]}, lambda: {"$isArray": "$" + r.choice(ANY)}])()
def ax(d=1):
    """Anything."""
    return r.choice([lambda: "$" + r.choice(ANY), lambda: nx(d), lambda: bx(d), lambda: {"a": "$" + r.choice(ANY), "b": {"c": nx(0)}}, lambda: [nx(0), "$" + r.choice(ANY)], lambda: {"$ifNull": ["$" + r.choice(ANY), "none"]}, lambda: {"$map": {"input": {"$ifNull": ["$items", []]}, "as": "i", "in": {"k": "$$i.k", "z": {"$add": ["$$i.n", nx(0)]}}}},
        lambda: {"$filter": {"input": {"$ifNull": ["$items", []]}, "as": "i", "cond": {"$gt": ["$$i.n", nx(0)]}}}, lambda: {"$dateTrunc": {"date": "$t", "unit": r.choice(["day", "week", "month"]), "timezone": r.choice(["UTC", "Europe/Berlin"])}}, lambda: {"$type": "$" + r.choice(ANY)}, lambda: {"$concat": [{"$ifNull": [{"$toString": "$k"}, "?"]}, "-", {"$ifNull": ["$s", "?"]}]},
        lambda: {"$mergeObjects": [{"z": 1}, {"$cond": [{"$eq": [{"$type": "$dim"}, "object"]}, "$dim", {}]}]}, lambda: {"$getField": {"field": "g", "input": {"$cond": [{"$eq": [{"$type": "$dim"}, "object"]}, "$dim", {}]}}}, lambda: {"$arrayElemAt": [[nx(0), "$s", "$v"], r.randrange(3)]}, lambda: "$$ROOT.s", lambda: {"$sortArray": {"input": {"$ifNull": [{"$cond": [{"$isArray": "$tags"}, "$tags", []]}, []]}, "sortBy": -1}}])()
def q1():
    f = r.choice(ANY); n = lambda: r.choice([r.randrange(60), r.randrange(60) * 4, 7.5, "a", None, "A"])
    if f == "t": return {"t": {r.choice(["$gte", "$lt"]): T0 + dt.timedelta(hours=r.randrange(960))}}
    return {f: r.choice([lambda: {r.choice(["$gt", "$gte", "$lt", "$lte"]): r.randrange(100)}, lambda: {"$ne": n()}, lambda: {"$in": [n(), n(), n()]}, lambda: {"$nin": [n(), n()]}, lambda: {"$exists": r.random() < .7}, lambda: {"$not": {"$gt": r.randrange(100)}}, lambda: {"$type": r.choice(["number", "string", "array", "object"])}, lambda: {"$elemMatch": {"$gt": 1}} if r.random() < .2 else {"$gte": r.randrange(-9, 20)}, lambda: {"$size": 2}])()}
def query():
    x = r.random()
    if x < .2: return {"$expr": bx(2)}
    if x < .4: return {r.choice(["$or", "$and", "$nor"]): [q1(), r.choice([q1, lambda: {"$expr": bx(1)}, lambda: {"$and": [q1(), q1()]}])()]}
    return {**q1(), **(q1() if x < .7 else {})}
SORT = lambda: {**{f: r.choice([1, -1]) for f in r.sample(["q", "w", "s", "t", "u", "v", "dim.g", "n0", "e0", "k"], r.randrange(0, 3))}, "_id": r.choice([1, -1])}
def window():
    by = r.choice([{"_id": 1}, {"t": 1, "_id": 1}, {"q": -1, "_id": 1}, {"t": 1}, {"w": 1}, {"u": 1}])
    out = {}
    for i in r.sample(range(3), r.randrange(1, 3)):
        w = {"documents": sorted([r.randrange(-9, 9), r.randrange(-9, 9)])} if r.random() < .4 else {"documents": ["unbounded", "current"]} if r.random() < .5 else None
        f = r.choice([{"$sum": nx(1)}, {"$avg": "$q"}, {"$min": nx(0)}, {"$max": nx(0)}, {"$count": {}}])
        if by == {"t": 1}: w = {"range": sorted([r.randrange(-50, 50), r.randrange(-50, 50)]), "unit": r.choice(["hour", "day"])}
        elif by in ({"w": 1}, {"u": 1}):
            w = {"range": sorted([r.randrange(-50, 50), r.randrange(-50, 50)])}
            if r.random() < .3: f, w = {r.choice(["$rank", "$denseRank"]): {}}, None
        elif r.random() < .4: f, w = r.choice([{"$documentNumber": {}} if len(by) == 1 else {"$count": {}}, {"$shift": {"output": nx(0), "by": r.randrange(-3, 4), "default": r.choice([None, 5])}}, {"$locf": "$n0"}]), None
        out[f"n{i}"] = {**f, **({"window": w} if w else {})}
    if r.random() < .15: out["setw"] = {"$addToSet": "$k", "window": {"documents": [-5, 0]}} if len(by) == 2 or "_id" in by else {"$addToSet": "$k"}
    guard = [{"$match": {next(iter(by)): {"$type": "date" if "t" in by else "number"}}}] if len(by) == 1 and "_id" not in by else []
    return guard + [{"$setWindowFields": {**({"partitionBy": r.choice(["$s", "$k", "$dim.g", {"$mod": [{"$ifNull": ["$q", 0]}, 5]}, {"a": "$s", "b": "$dd.name"}])} if r.random() < .75 else {}), "sortBy": by, "output": out}}]
def group():
    kid = r.choice(["$k", "$s", "$u", {"k": "$k", "s": "$s"}, {"g": "$dim.g"}, {"$dateTrunc": {"date": "$t", "unit": r.choice(["day", "week"])}}, {"$mod": [{"$ifNull": ["$q", 0]}, 7]}, None, "$dd.name", {"x": {"y": "$s", "z": "$k"}}])
    acc = lambda: r.choice([{"$sum": nx(1)}, {"$sum": 1}, {"$avg": "$q"}, {"$min": nx(1)}, {"$max": nx(1)}, {"$sum": {"$cond": [bx(1), 1, 0]}}, {"$count": {}}])
    more = r.choice([{}, {"sete": {"$addToSet": "$k"}}, {"t": {"$max": "$t"}}, {"e0": {"$top": {"sortBy": {"q": 1, "_id": 1}, "output": ["$s", "$_id"]}}}, {"items": {"$bottomN": {"n": 2, "sortBy": {"w": 1, "_id": 1}, "output": {"k": "$k", "n": "$q"}}}}, {"tags": {"$firstN": {"input": "$s", "n": 3}}, "e1": {"$last": "$v"}}, {"items": {"$push": {"k": "$k", "n": "$q"}}}, {"e2": {"$minN": {"input": "$q", "n": 3}}}, {"dim": {"$first": "$dim"}}])
    need = any(x in repr(more) for x in ("$firstN", "$last'", "$push", "$first'"))
    s = ([{"$sort": SORT()}] if need else []) + [{"$group": {"_id": kid, "n0": acc(), "q": {"$sum": "$q"}, "u": {"$min": "$u"}, **more}}]
    if isinstance(kid, dict) and ("s" in kid or "x" in kid): s.append({"$set": {"s": "$_id.s" if "s" in kid else "$_id.x.y", "k": r.choice(["$_id.k", "$_id.x.z"])}})
    elif r.random() < .6: s.append({"$set": {r.choice(["k", "s", "w"]): "$_id"}})
    return s
depth = 0
def lookup():
    global depth
    frm = r.choice(["d", "vd", "f", "vg", "d"]); to = r.choice(["j0", "j1", "items", "dd"]); x = r.random()
    depth += 1
    inner = body(r.randrange(1, 4)) if depth < 3 and r.random() < .6 else [{"$match": q1()}]
    depth -= 1
    tail = [{"$sort": SORT()}, {"$limit": r.randrange(1, 4)}, {"$project": {"w": 1, "k": 1, "n": "$q", "g": 1}}]
    if x < .45: l = {"localField": r.choice(["k", "dim.id", "items.k", "u", "tags", "_id"]), "foreignField": r.choice(["k", "_id", "list", "w"]), "pipeline": inner + tail}
    elif x < .75: l = {"localField": "k", "foreignField": "k", "let": {"a": "$q", "s": r.choice(["$s", "$t", "$dim"])}, "pipeline": [{"$match": {"$expr": {r.choice(["$gt", "$lte"]): [r.choice(["$w", "$_id", "$q"]), "$$a"]}}}] + inner + tail[:2] + [{"$project": {"w": 1, "k": 1, "n": {"$ifNull": ["$$a", 0]}, "s": "$$s"}}]}
    else: l = {"let": {"a": r.choice(["$k", nx(0)]), "t": "$t"}, "pipeline": [{"$match": {"$expr": {"$and": [{"$eq": ["$k", "$$a"]}, r.choice([{"$lte": ["$from", "$$t"]}, {"$ne": ["$g", "$$t"]}, bx(0)])]}}}] + inner + tail}
    return [{"$lookup": {"from": frm, **l, "as": to}}] + r.choice([[], [], [{"$set": {to: {"$first": "$" + to}}}] if to != "items" else [], [{"$match": {to + ".w": {"$gte": 4}}}]])
def unwind():
    f = r.choice(["items", "items", "tags", "j0"])
    return [{"$unwind": {"path": "$" + f, "includeArrayIndex": "ix", "preserveNullAndEmptyArrays": r.random() < .5}}, {"$set": {"_id": {"i": "$_id", "x": "$ix"}}}] + ([{"$match": {f + ".k": r.randrange(30)}}] if r.random() < .2 else [])
def union():
    global depth; depth += 1
    p = body(r.randrange(1, 4)) if depth < 3 else [{"$match": q1()}]
    depth -= 1
    return [{"$unionWith": {"coll": r.choice(["d", "vd", "vg"]), "pipeline": p + [{"$sort": SORT()}, {"$limit": 200}]}}, {"$set": {"_id": {"i": "$_id", "f": {"$type": "$q"}, "z": {"$ifNull": ["$list", "$w"]}, "h": "$name", "c": "$from"}}}] 
def facet():
    global depth; depth += 1
    ps = {n: body(r.randrange(1, 4)) + [{"$sort": SORT()}, {"$limit": r.randrange(1, 40)}] for n in r.sample(["a", "b", "c"], r.randrange(1, 4))}
    depth -= 1
    n = r.choice(sorted(ps))
    return [{"$facet": ps}] + ([{"$unwind": {"path": "$" + n, "includeArrayIndex": "ix"}}, {"$replaceWith": {"$mergeObjects": ["$" + n, {"_id": "$ix"}]}}] if r.random() < .7 else [{"$project": {"_id": "one", "items": "$" + n, "q": {"$size": "$" + n}, "k": {"$literal": 3}}}])
def stage():
    s = lambda: f"{r.choice(['e', 'n'])}{r.randrange(3)}"
    def setting():
        f = s(); return {f: nx(2) if f[0] == "n" else ax(1)}
    c = [(4, lambda: [{"$match": query()}]), (4, lambda: [{r.choice(["$set", "$addFields"]): {**setting(), **(setting() if r.random() < .4 else {})}}]), (1, lambda: [{"$set": {r.choice(["dim.g", "dim.new", "items.k", "items.z", "q", "k"]): nx(1)}}]), (1, lambda: [{"$unset": r.choice(["v", ["tags", "items.n"], "dim.g", "e0", "dd"])}]),
        (1, lambda: [{"$project": {**{f: 1 for f in r.sample(["k", "s", "q", "t", "u", "w", "v", "items", "dim", "tags", "n0", "e0", "dd"], 8)}, **setting()} if r.random() < .6 else {f: 0 for f in r.sample(["k", "s", "v", "items.k", "dim.id", "n0", "e1"], 2)}}]), (1, lambda: [{"$project": {"k": 1, "q": "$w", "w": "$q", "s": r.choice(["$s", "$dim.g"]), "t": 1, "u": 1, "dim": {"g": "$s", "id": 1}, "items": "$items"}}]),
        (2, lambda: [{"$sort": SORT()}] + ([{"$skip": r.randrange(9)}] if r.random() < .3 else []) + ([{"$limit": r.choice([5, 50, 400, 3000])}] if r.random() < .6 else [])), (2, window), (1.5, group), (2, lookup), (1, unwind), (1, lambda: [{"$replaceWith": {"$mergeObjects": [{"n1": nx(0)}, "$$ROOT"]}}]), (.5, lambda: [{"$redact": {"$cond": [{"$gt": [{"$ifNull": ["$q", 50]}, 20]}, "$$DESCEND", "$$PRUNE"]}}])]
    if o.flat: c = [x for x in c if x[1] is not lookup]
    if depth == 0: c += [(.8, union), (.6, facet), (.4, lambda: [{"$graphLookup": {"from": r.choice(["d", "vd"]), "startWith": r.choice(["$dim.id", "$k", "$items.k"]), "connectFromField": "parent", "connectToField": "_id", "maxDepth": r.randrange(4), "as": "setj"}}, {"$set": {"n1": {"$sum": "$setj.w"}}}, {"$unset": "setj"}])]
    if o.flat: c = [x for x in c if x[1] is not union and "graphLookup" not in str(x[1].__code__.co_consts)]
    return r.choices([x[1] for x in c], [x[0] for x in c])[0]()
def body(n):
    out = []
    for _ in range(n): out += stage()
    return out
def tame(x):
    """Lists of sets are sorted; -0.0 and 0 are one."""
    return bags(x)
def loose(a, b, path=""):
    """As same(), but 4 and 4.0 are one: which of equal numbers a group keeps is left open."""
    N = (int, float, Decimal128)
    f = lambda x: float(x.to_decimal()) if isinstance(x, Decimal128) else float(x)
    if isinstance(a, N) and isinstance(b, N) and not isinstance(a, bool) and not isinstance(b, bool): return None if math.isclose(f(a), f(b), rel_tol=1e-9, abs_tol=1e-7) or f(a) != f(a) and f(b) != f(b) else f"{path}: {a} | {b}"
    if type(a) is type(b) and isinstance(a, dict) and set(a) == set(b): return next((x for k in a if (x := loose(a[k], b[k], f"{path}.{k}"))), None)
    if type(a) is type(b) and isinstance(a, list) and len(a) == len(b): return next((x for i in range(len(a)) if (x := loose(a[i], b[i], f"{path}[{i}]"))), None)
    return same(a, b, path)
nkey = lambda x: repr({k: x.get(k) for k in ("_id",)}) if not isinstance(x.get("_id"), (int, float)) else f"{float(x['_id']):020.4f}"
def main():
    n, bad, kinds, types, errs, end = 0, 0, Counter(), 0, Counter(), time.time() + o.seconds
    slow, both = [], Counter()
    while time.time() < end:
        n += 1; p = body(r.randrange(2, o.long)); c = "f" if o.flat else r.choice(["f", "f", "vf", "vg"]); ordered = r.random() < .6
        if any(x in repr(p) for x in ("$lookup", "$graphLookup", "$unionWith")) or c == "vf": p.insert(0, {"$match": {r.choice(["_id", "u"]) if c != "vg" else "u": {"$lt": r.choice([20, 60, 150])}}})
        if ordered: p.append({"$sort": SORT()})
        p.append({"$limit": 100000}); mode = r.choice(["views", "views", "snapshot", "disk"]); cuts = sorted(r.sample(range(len(p) + 1), min(len(p) + 1, r.randrange(1, 5))))
        if o.only and n != o.only:
            if n > o.only: break
            continue
        f = lambda d: list(d[c].aggregate(p, allowDiskUse=True, maxTimeMS=1500 if not o.flat else 6000))
        def again(d):
            if mode == "views":
                at, names = c, []
                for i, (x, y) in enumerate(zip([0] + cuts, cuts + [len(p)])):
                    if i < len(cuts): d.drop_collection(f"x{i}"); d.create_collection(f"x{i}", viewOn=at, pipeline=p[x:y]); at = f"x{i}"
                    else: return list(d[at].aggregate(p[x:y], maxTimeMS=1500 if not o.flat else 6000))
            if mode == "disk":
                d.client.admin.command({"setParameter": 1, "internalDocumentSourceGroupMaxMemoryBytes": 20000, "internalQueryMaxBlockingSortMemoryUsageBytes": 20000})
                try: return f(d)
                finally: d.client.admin.command({"setParameter": 1, "internalDocumentSourceGroupMaxMemoryBytes": 104857600, "internalQueryMaxBlockingSortMemoryUsageBytes": 104857600})
            with d.client.start_session(snapshot=True) as s: return list(d[c].aggregate(p, session=s, maxTimeMS=1500 if not o.flat else 6000))
        (a, ta), (b, tb), (e, _) = run(f, M), run(f, K), run(again, K)
        if ta > .05 or tb > .05: slow.append((tb / ta, n, round(ta, 3), round(tb, 3)))
        for who, x, y in (("mongo|kalki", a, b), (f"kalki|{mode}", b, e)):
            if isinstance(x, dict) or isinstance(y, dict):
                cx, cy = (z.get("error") if isinstance(z, dict) else "ok" for z in (x, y))
                if cx == cy and who[0] == "m": both[cx, x["msg"][:70]] += 1
                if cx != cy:
                    errs[who, cx, cy] += 1
                    if errs[who, cx, cy] <= 2 or o.only: print(f"ERR seed {o.seed} #{n} {who} {cx} {cy}: {(x if cx != 'ok' else y).get('msg')}\n    {c} {p}"[:1500], flush=True)
                continue
            x, y = tame(x), tame(y)
            if not ordered: x, y = sorted(x, key=nkey), sorted(y, key=nkey)
            if z := loose(x, y):
                bad += 1; kinds[who] += 1
                if kinds[who] <= 6 or o.only: print(f"DIFF seed {o.seed} #{n} {who} {mode}: {z[:300]}\n    {c} {p}"[:2500], flush=True)
            elif same(x, y): types += 1
        if o.only: print(json.dumps([c, p, cuts, mode], default=str)); return [c, p, cuts, mode, a, b, e]
    print(f"seed {o.seed}: {n} reports, {bad} differ {dict(kinds)}, {types} by number type only, errors {dict(errs)}, refused by both {both.most_common(6)}; slower: {sorted(slow, reverse=True)[:6]}")
if __name__ == "__main__": main()
