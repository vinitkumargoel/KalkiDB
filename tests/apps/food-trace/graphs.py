"""graphs.py [seed] [seconds]: random graphs of lots, with cycles, odd links and odd questions, on both servers.
Documents that $graphLookup finds have no order, so each answer is sorted before it is compared."""
import os, random, sys, time
from bson import Decimal128 as Dec, Int64, ObjectId, Regex, SON, MaxKey, MinKey
from both import *
from shrink import smaller

IDS = ["a", "A", "b", "B", "ä", "é", "e", "10", "9", 1, 2, 3, 1.0, Int64(2), Dec("3.0"), 2.5, None, True, {"s": 1}, {"s": 1.0}, {"s": "a"}, {"s": "A"}, [1, 2], [], "", ObjectId("0" * 24)]
ODD = sys.argv[3].split(",") if len(sys.argv) > 3 else []         # depth fields that write over what the links are in, or over _id
ODDLINKS = bool(os.environ.get("ODDLINKS"))    # null and lists as links: MongoDB gives the first document of the input others than the next (see README)
if not ODDLINKS: IDS = [x for x in IDS if x is not None and not isinstance(x, list)]
def link(r):
    p = r.random()
    if p < .62: return r.choice(IDS[:16])
    if p < .72: return r.choice(IDS)
    if p < .95: return [r.choice(IDS) for _ in range(r.randint(0 if ODDLINKS else 1, 4))]
    return [[r.choice(IDS)], r.choice(IDS)] if ODDLINKS else r.choice(IDS)
def docs(r, n, edges):
    out = []
    for i in range(n):
        d = [("_id", i)]
        if r.random() < .93: d.append(("k", link(r) if r.random() < .3 else r.choice(IDS[:16])))
        if r.random() < .9: d.append(("to", link(r)))
        if r.random() < .8: d.append(("from", [{**({"lot": link(r)} if r.random() < (.9 if ODDLINKS else 1) else {}), "q": r.randrange(5)} for _ in range(r.randint(0, 3))] if r.random() < .9 else link(r)))
        d += [("o", {"k": link(r), "to": link(r)}), ("g", r.randrange(4)), ("s", r.choice(["open", "Open", "held"]))]
        head, rest = d[0], d[1:]; r.shuffle(rest); out.append(dict([head] + rest))
    return out
def expr(r): return r.choice(["$k", "$to", "$from.lot", "$o.to", "$nothing", "$$ROOT.k", {"$literal": r.choice(IDS)}, {"$concatArrays": [["a"], [{"$ifNull": ["$k", "b"]}]]}, *([["$k", "$to"]] if ODDLINKS else []), {"$ifNull": ["$to", "$k"]}, {"$cond": [{"$eq": ["$g", 1]}, "$$REMOVE", "$k"]}, "$_id"])
def only(r): return r.choice([{}, {"g": {"$lt": 3}}, {"s": "open"}, {"s": {"$in": ["open", "held"]}}, {"k": {"$ne": "a"}}, {"from.q": 2}, {"$or": [{"g": 1}, {"s": "held"}]}, {"$expr": {"$gt": ["$g", 0]}}, {"to": {"$exists": True}}, {"k": {"$gte": "b"}}, {"from": {"$elemMatch": {"q": {"$gt": 1}}}}, {"$expr": {"$eq": ["$s", "OPEN"]}}])
def graph(r, colls):
    a = r.choice(["w", "w", "w", "o.w", "k", "from"])
    g = {"from": r.choice(colls), "startWith": expr(r), "connectFromField": r.choice(["to", "from.lot", "k", "o.to", "o", "from", "_id", "nothing", "to.0"]), "connectToField": r.choice(["k", "k", "k", "_id", "o.k", "from.lot", "to", "nothing", "o"]), "as": a}
    if r.random() < .6: g["depthField"] = r.choice(["d", "d", "o.d", "z.d"] + ODD)
    if r.random() < .5: g["maxDepth"] = r.choice([0, 1, 2, Int64(3), 2.0, 9])
    if r.random() < .5: g["restrictSearchWithMatch"] = only(r)
    return {"$graphLookup": g}, a
def after(r, a, d):
    """Stages behind it that a planner may pull into it."""
    e = lambda f: {"$sortArray": {"input": f"${a}", "sortBy": {"_id": 1}}}
    return r.choice([
        [{"$set": {"res": {"$cond": [{"$isArray": f"${a}"}, e(a), f"${a}"]}}}, {"$unset": a}], [{"$set": {"res": {"$cond": [{"$isArray": f"${a}"}, e(a), f"${a}"]}}}, {"$unset": a}],
        [{"$unwind": f"${a}"}, {"$sort": {"_id": 1, f"{a}._id": 1}}], [{"$unwind": {"path": f"${a}", "preserveNullAndEmptyArrays": True, "includeArrayIndex": "ix"}}, {"$unset": "ix"}, {"$sort": {"_id": 1, f"{a}._id": 1}}],
        [{"$unwind": f"${a}"}, {"$match": {r.choice([f"{a}.g", f"{a}.d", f"{a}.s", "g", f"{a}.k"]): r.choice([1, 0, "open", {"$gt": 0}, None, {"$ne": 1}])}}, {"$sort": {"_id": 1, f"{a}._id": 1}}],
        [{"$match": {f"{a}.d": {"$gte": 1}}}, {"$project": {"n": {"$cond": [{"$isArray": f"${a}"}, {"$size": f"${a}"}, "none"]}}}, {"$sort": {"_id": 1}}],
        [{"$unwind": f"${a}"}, {"$group": {"_id": f"${a}._id", "n": {"$sum": 1}, "d": {"$min": f"${a}.d"}, "who": {"$min": "$_id"}}}, {"$sort": {"_id": 1}}],
        [{"$project": {"n": {"$cond": [{"$isArray": f"${a}"}, {"$size": f"${a}"}, "none"]}, "sum": {"$sum": f"${a}.g"}, "deep": {"$max": f"${a}.d"}}}, {"$sort": {"_id": 1}}],
        [{"$sort": {"g": 1, "_id": 1}}, {"$limit": r.randint(1, 9)}, {"$set": {"res": {"$cond": [{"$isArray": f"${a}"}, e(a), f"${a}"]}}}, {"$unset": a}],
        [{"$match": {"g": r.randrange(4)}}, {"$count": "n"}]])
def question(r, colls):
    g, a = graph(r, colls); p = [{"$sort": {"_id": 1}}] if r.random() < .5 else []
    if r.random() < .3: p.append({"$match": only(r)})
    if r.random() < .15:                                # inside of other stages
        g["$graphLookup"].pop("depthField", None); inner = [g, *after(r, a, None)]
        k = r.randrange(3)
        if k == 0: p += [{"$facet": {"x": inner, "y": [{"$count": "n"}]}}]
        elif k == 1: p += [{"$lookup": {"from": r.choice(colls), "let": {"g": "$g", "k": "$k"}, "pipeline": [{"$match": {"$expr": {"$eq": ["$g", "$$g"]}}}, g | {"$graphLookup": g["$graphLookup"] | {"restrictSearchWithMatch": {"$expr": {"$ne": ["$k", "$$k"]}}, "startWith": r.choice(["$$k", "$k"])}}, {"$project": {"n": {"$cond": [{"$isArray": f"${a}"}, {"$size": f"${a}"}, "none"]}}}, {"$sort": {"_id": 1}}], "as": "l"}}]
        else: p += [{"$unionWith": {"coll": r.choice(colls), "pipeline": [g, *after(r, a, None)]}}, {"$sort": {"_id": 1, "g": 1, "k": 1}}]
    else: p += [g, *after(r, a, None)]
    c = {"aggregate": r.choice(colls), "pipeline": p, "cursor": {"batchSize": r.choice([2, 101])}}
    if "'v'" not in str(c) and r.random() < .3: c["collation"] = {"locale": r.choice(["en", "de", "sv"]), "strength": r.choice([1, 2, 3])} | ({"numericOrdering": True} if r.random() < .2 else {})
    return c
def main(seed, secs):
    b = Both(f"graph{seed}", f"/tmp/ft-graph-{seed}.jsonl"); end = time.time() + secs; r = random.Random(seed); round = 0; small = []
    while time.time() < end:
        round += 1; b.each(lambda d: d.client.drop_database(d.name)); colls = ["p", "q", "v", "ci"]
        b("create", {"create": "p"}); b("create", {"create": "q"}); b("create", {"create": "ci", "collation": {"locale": "en", "strength": 2}})
        for c in ("p", "q", "ci"):
            b("insert", {"insert": c, "documents": docs(r, r.choice([5, 20, 60]), 2)})
            for k in r.sample(["k", "_id.x", "from.lot", "o.k", "to", "o"], r.randint(0, 2)): b("index", {"createIndexes": c, "indexes": [{"key": {k: 1}, "name": k, **r.choice([{}, {}, {"sparse": True}, {"collation": {"locale": "en", "strength": 2}}, {"partialFilterExpression": {"g": {"$lt": 3}}}])}]})
        b("view", {"create": "v", "viewOn": "p", "pipeline": r.choice([[{"$match": {"g": {"$ne": 2}}}], [{"$set": {"to": "$from.lot"}}], [{"$project": {"from": 0}}]])})
        for _ in range(60):
            n = len(b.diffs); c = question(r, colls); b("graph", c, order=None)
            if len(b.diffs) > n and len(small) < 12:
                now = {k["name"]: {"docs": list(b.a.c[b.db][k["name"]].find(sort=[("_id", 1)])) if k["type"] == "collection" else [], "indexes": [{"key": dict(x["key"]), **{y: z for y, z in x.items() if y not in ("v", "key", "ns")}} for x in b.a.c[b.db][k["name"]].list_indexes() if x["name"] != "_id_"] if k["type"] == "collection" else [], "create": {y: z for y, z in k["options"].items() if y != "collation" or k["type"] == "collection"}} for k in sorted(b.a.c[b.db].list_collections(), key=lambda k: k["type"]) if not k["name"].startswith("system.")}
                s = smaller(now, c, order=None)
                if s: small.append(s); print("SMALL", *(show({n: {k: v for k, v in x.items() if v}}) for n, x in s[0].items() if x["docs"] or n in str(s[1])), show(s[1]), *s[2], sep="\n   ", flush=True)
            if r.random() < .1: b("change", {"update": "p", "updates": [{"q": {"g": r.randrange(4)}, "u": {"$set": {r.choice(["k", "to"]): link(r)}}, "multi": True}]})
    print("rounds", round); return b.report()
if __name__ == "__main__": sys.exit(1 if main(int(sys.argv[1]) if len(sys.argv) > 1 else 1, float(sys.argv[2]) if len(sys.argv) > 2 else 40) else 0)
