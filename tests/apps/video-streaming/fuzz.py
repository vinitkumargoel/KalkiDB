"""fuzz.py [seed] [seconds] [parts]: random questions about the platform's data, each to both servers. Parts: vectors, fusion, rights, reports, updates."""
import datetime as dt, random, struct, sys, time
from bson import Binary, Int64, Decimal128
from bson.son import SON
from pair import Pair
from streaming import *

seed, seconds = int(sys.argv[1]) if len(sys.argv) > 1 else 1, float(sys.argv[2]) if len(sys.argv) > 2 else 30
parts = sys.argv[3].split(",") if len(sys.argv) > 3 else ["vectors", "fusion", "rights", "reports", "updates"]
r = random.Random(seed)
w = World(seed, videos=250, users=60, creators=12, views=2500)
p = Pair("vs_fuzz", out=f"/tmp/vs_fuzz_{seed}.jsonl")
NOW = w.now


def bits(b): return Binary(b"\x10\x00" + b, 9)
def int8(v): return Binary(b"\x03\x00" + struct.pack(f"<{len(v)}b", *v), 9)


odd = [[1, 2], [Int64(1), 2.5], [D("0.1"), 2], [], [0, 0], [0.0, -0.0], [float("nan"), 1], [float("inf"), 1], None, 5, "x", [None, 1], ["a", 1], [[1, 2]], [1, 2, 3], packed([1, 2]), packed([]), packed([0, 0]), int8([1, 2]), int8([-128, 127]),
       bits(b"\x01\x02"), Binary(b"\x10\x03\xf8", 9), Binary(b"\x27", 9), Binary(b"", 9), Binary(b"\x27\x00\x01", 9), Binary(b"ab", 0), [1e308, 1e308], [1e-200, 1e-200], [True, 1], packed([3e38, 3e38])]
VIDEO = [{**v} for v in w.videos]
for i, v in enumerate(VIDEO):
    v["odd"] = odd[i % len(odd)]
    v["i8"] = int8([max(-128, min(127, int(x * 200))) for x in v["vec"]])
    v["ints"] = [int(x * 1000) if j % 3 else Int64(int(x * 1000)) for j, x in enumerate(v["vec"])]
    if i % 9 == 0: v["dec"] = [D(x) for x in v["vec"]]
    if i % 11 == 0: v["rights"] = r.choice([None, {}, v["rights"][0], [], [[v["rights"][0]]], v["rights"] + [None, 5]])
if seed % 2:
    for n in ("videos", "views"): p.do("index", make_indexes(n))
for i in range(0, len(VIDEO), 100): p.do("load", {"insert": "videos", "documents": VIDEO[i:i + 100]})
for i in range(0, 2500, 500): p.do("load", {"insert": "views", "documents": w.views[i:i + 500]})
if not seed % 2:
    for n in ("videos", "views"): p.do("index", make_indexes(n, r.sample([x[0] for x in INDEXES[n] if x[0] != "text"], 3) + ["text"] * (n == "videos")))
p.do("view", {"create": "scored", "viewOn": "videos", "pipeline": [{"$set": {"near": {"$similarityCosine": [w.centres[0], "$vec"]}}}]})
SIMS = ["$similarityCosine", "$similarityDotProduct", "$similarityEuclidean"]


def lit(v): return {"$literal": v}


def sim(q=None):
    q = q if q is not None else r.choice([r.choice(w.videos)["vec"], packed(r.choice(w.videos)["vec"]), "$vec", "$ints"])
    f = r.choice(["$vec", "$vec", "$packed", "$ints", "$i8", {"$ifNull": ["$packed", "$ints"]}, {"$ifNull": ["$dec", "$vec"]}])
    a = [q, f]; r.shuffle(a)
    x = r.random()
    return {r.choice(SIMS): a if x < .5 else SON([("vectors", a)] + ([("score", r.random() < .6)] if x < .9 else []))}


def vectors():
    x = r.random()
    if x < .45:
        a, b = r.choice(odd), r.choice(odd)
        p.do("odd vectors", {"aggregate": 1, "pipeline": [{"$documents": [{"a": lit(a), "b": lit(b)}]}, {"$project": {"s": {r.choice(SIMS): r.choice([["$a", "$b"], {"vectors": ["$a", "$b"], "score": r.choice([True, False, None, 1])}, [lit(a), lit(b)], ["$a"], {"vectors": "$a"}, ["$a", "$none"]])}}}], "cursor": {}})
    elif x < .6:
        p.do("odd in a collection", {"aggregate": "videos", "pipeline": [{"$match": {"odd": {"$type": r.choice(["array", "binData", "null"])}}}, {"$sort": {"_id": 1}}, {"$limit": r.randint(1, 30)}, {"$project": {"s": {r.choice(SIMS): [r.choice(odd), "$odd"]}}}], "cursor": {}})
    elif x < .8:
        p.do("nearest", {"aggregate": r.choice(["videos", "scored"]), "pipeline": [{"$match": r.choice([{}, {"cat": r.choice(CATS)}, {"tags": r.choice(WORDS)}])}, {"$set": {"s": {"$round": [sim(), 10]}}}, {"$sort": SON([("s", r.choice([1, -1])), ("_id", 1)])}, {"$limit": 12}, {"$project": {"s": 1}}], "cursor": {}})
    elif x < .9:
        p.do("nearest by $expr", {"find": "videos", "filter": {"$expr": {"$gt": [sim(), r.random()]}}, "sort": {"_id": 1}, "projection": {"_id": 1}})
    else:
        p.do("each its nearest", {"aggregate": "videos", "pipeline": [{"$match": {"_id": {"$in": [v["_id"] for v in r.sample(w.videos, 4)]}}}, {"$lookup": {"from": "videos", "let": {"q": r.choice(["$vec", "$packed"]), "me": "$_id"}, "as": "n", "pipeline": [{"$match": {"$expr": {"$ne": ["$_id", "$$me"]}}}, {"$set": {"s": {"$round": [{r.choice(SIMS): ["$$q", r.choice(["$vec", "$packed"])]}, 10]}}}, {"$sort": SON([("s", -1), ("_id", 1)])}, {"$limit": 3}, {"$project": {"s": 1}}]}}, {"$sort": {"_id": 1}}, {"$project": {"n": 1}}], "cursor": {}})


def scored():
    s = SON([("score", r.choice([sim(), sim(), {"$divide": [1, {"$add": [1, "$dur"]}]}, "$stats.likes", {"$meta": "textScore"}, "$title", {"$literal": -5}]))])
    if r.random() < .8: s["normalization"] = r.choice(["none", "sigmoid", "minMaxScaler"])
    if r.random() < .4: s["weight"] = r.choice([.5, 0, 1, D(".5")])
    if r.random() < .3: s["scoreDetails"] = True
    return {"$score": s}


def ranked():
    m = r.choice([[{"$match": {"$text": {"$search": " ".join(r.sample(WORDS, 2))}}}], [{"$match": {"cat": r.choice(CATS)}}], [{"$match": {"dur": {"$gt": 600}}}], []])
    return m, bool(m) and "$text" in m[0]["$match"]


def fusion():
    x = r.random()
    k = [{"$sort": SON([("x", -1), ("_id", 1)])}, {"$limit": 15}, {"$project": {"x": 1, "d": 1}}]
    keep = {"$set": {"x": {"$round": [{"$meta": r.choice(["score", "score", "textScore"])}, 9]}}}
    if x < .3:
        m, text = ranked()
        p.do("$score", {"aggregate": "videos" if text else r.choice(["videos", "scored"]), "pipeline": m + [scored(), {"$set": {"x": {"$round": [{"$meta": "score"}, 9]}, "d": {"$meta": "scoreDetails"}} if r.random() < .05 else {"x": {"$round": [{"$meta": "score"}, 9]}}}, *k], "cursor": {}}, digits=9)
    elif x < .7:
        ps = SON()
        for i in range(r.randint(1, 3)):
            m, text = ranked()
            ps[f"p{i}"] = m + ([scored()] if not text or r.random() < .3 else [])
        f = SON([("input", SON([("pipelines", ps), ("normalization", r.choice(["none", "sigmoid", "minMaxScaler"]))]))])
        y = r.random()
        if y < .3: f["combination"] = {"weights": {n: r.choice([1, 2, .5, 0]) for n in ps}}
        elif y < .5: f["combination"] = {"method": "avg"}
        elif y < .75: f["combination"] = {"method": "expression", "expression": r.choice([{"$sum": [{"$ifNull": [f"$${n}", 0]} for n in ps]}, {"$max": [f"$${n}" for n in ps]}, {"$multiply": [{"$ifNull": [f"$${n}", 1]} for n in ps]}])}
        p.do("$scoreFusion", {"aggregate": "videos", "pipeline": [{"$scoreFusion": f}, keep, *k], "cursor": {}}, digits=9)
    else:
        ps = SON()
        for i in range(r.randint(1, 3)):
            m, text = ranked()
            ps[f"p{i}"] = m + [{"$sort": SON(([("s", {"$meta": "textScore"})] if text else [(r.choice(["dur", "published", "stats.likes"]), -1)]) + [("_id", 1)])}] + ([{"$limit": r.randint(3, 60)}] if r.random() < .6 else [])
        f = SON([("input", {"pipelines": ps})])
        if r.random() < .5: f["combination"] = {"weights": {n: r.choice([1, 2, .5, 0]) for n in ps}}
        tail = r.choice([[], [{"$match": {"cat": r.choice(CATS)}}], [{"$lookup": {"from": "views", "localField": "_id", "foreignField": "v", "as": "n", "pipeline": [{"$count": "n"}]}}]])
        p.do("$rankFusion", {"aggregate": "videos", "pipeline": [{"$rankFusion": f}, *tail, keep, *k], "cursor": {}}, digits=9)


def when(): return T0 + dt.timedelta(days=r.randint(-60, 130), hours=r.choice([0, 0, 6]))


def one_right(inside=""):
    f = lambda n: inside + n
    return r.choice([lambda: {f("regions"): r.choice([r.choice(REGIONS), "*", {"$in": r.sample(REGIONS + ["*"], 2)}, {"$ne": "DE"}, {"$nin": ["*", "US"]}, {"$all": r.sample(REGIONS, 2)}, {"$size": 1}, ["*"], {"$elemMatch": {"$gte": "F", "$lt": "J"}}])},
                     lambda: {f("from"): {r.choice(["$lte", "$gt", "$gte", "$lt"]): when()}}, lambda: {f("to"): r.choice([None, {"$ne": None}, {"$gt": when()}, {"$lte": when()}, {"$not": {"$gt": when()}}, {"$in": [None, when()]}, {"$exists": False}, {"$type": "date"}])},
                     lambda: {f("except"): r.choice([None, r.choice(REGIONS), {"$ne": r.choice(REGIONS)}, {"$exists": True}])}, lambda: {f("plans"): r.choice(PLANS)}, lambda: {f("price"): r.choice([D("3.99"), 5, {"$gt": 3}, {"$lt": D("4")}, {"$type": "decimal"}])}, lambda: {f("kind"): {"$in": ["rent", "ads"]}},
                     lambda: {"$or": [one_right(inside), one_right(inside)]}, lambda: {"$nor": [one_right(inside)]}, lambda: {"$and": [one_right(inside), one_right(inside)]}])()


def right_filter():
    x = r.random()
    if x < .4: return {"rights": {"$elemMatch": {k: v for q in [one_right() for _ in range(r.randint(1, 3))] for k, v in q.items()}}}
    if x < .5: return {"rights": {"$not": {"$elemMatch": one_right()}}}
    if x < .6: return {"rights": r.choice([[], None, {"$size": 2}, {"$exists": True}, {"$type": "array"}, {"$all": [{"$elemMatch": one_right()}, {"$elemMatch": one_right()}]}])}
    if x < .7: return {"rights.0.regions": r.choice(REGIONS)}
    return {k: v for q in [one_right("rights.") for _ in range(r.randint(1, 3))] for k, v in q.items()}


def rights():
    f = right_filter()
    if r.random() < .4: f = {"$and": [f, r.choice([{"cat": r.choice(CATS)}, {"state": "ready"}, {"tags": r.choice(WORDS)}, right_filter(), {"creator": {"$in": ["c1", "c2"]}}])]}
    x = r.random()
    if x < .5: p.do("rights: find", {"find": "videos", "filter": f, "sort": r.choice([SON([("_id", 1)]), SON([("published", -1), ("_id", 1)]), SON([("rights.from", 1), ("_id", 1)]), SON([("rights.regions", -1), ("_id", 1)])]), "projection": r.choice([{"_id": 1}, {"rights": {"$elemMatch": one_right()}}, {"rights.regions": 1}, {"rights": {"$slice": -1}}])})
    elif x < .7: p.do("rights: count", {"count": "videos", "query": f})
    elif x < .8: p.do("rights: distinct", {"distinct": "videos", "key": r.choice(["rights.regions", "rights.from", "rights.price", "rights.to", "rights.plans", "rights"]), "query": f}, sort=True)
    else: p.do("rights: group", {"aggregate": "videos", "pipeline": [{"$match": f}, {"$unwind": {"path": "$rights", "preserveNullAndEmptyArrays": r.random() < .5}}, {"$match": right_filter() if r.random() < .5 else {}}, {"$group": {"_id": r.choice(["$rights.regions", "$rights.kind", {"$size": {"$ifNull": [{"$cond": [{"$isArray": "$rights.plans"}, "$rights.plans", []]}, []]}}]), "n": {"$sum": 1}, "v": {"$min": "$_id"}}}, {"$sort": {"_id": 1}}], "cursor": {}})


def expr(d=0):
    x = r.random()
    if d > 2 or x < .3: return r.choice(["$seconds", "$dev", "$region", {"$size": "$segs"}, {"$size": "$buf"}, "$ad", "$liked", {"$first": "$segs"}, {"$hour": {"date": "$start", "timezone": ZONES[r.choice(REGIONS)]}}, "$buf.ms", {"$dayOfWeek": "$start"}, 7, D("1.5"), "$start"])
    return r.choice([lambda: {"$cond": [{"$gt": [expr(d + 1), expr(d + 1)]}, expr(d + 1), expr(d + 1)]}, lambda: {"$ifNull": [expr(d + 1), expr(d + 1)]}, lambda: {"$max": ["$buf.ms", expr(d + 1)]}, lambda: {"$sum": ["$buf.ms", "$seconds", expr(d + 1)]}, lambda: {"$add": ["$seconds", {"$ifNull": ["$ad", r.randint(0, 9)]}]},
                     lambda: {"$switch": {"branches": [{"case": {"$eq": ["$dev", x]}, "then": expr(d + 1)} for x in r.sample(DEVICES, 2)], "default": None}}, lambda: {"$dateTrunc": {"date": "$start", "unit": r.choice(["hour", "day", "week", "month"]), "binSize": r.choice([1, 2, 3]), "timezone": ZONES[r.choice(REGIONS)]}},
                     lambda: {"$reduce": {"input": "$segs", "initialValue": 0, "in": {"$add": ["$$value", {"$subtract": [{"$last": "$$this"}, {"$first": "$$this"}]}]}}}, lambda: {"$filter": {"input": "$buf", "cond": {"$gt": ["$$this.ms", 500]}, "limit": 2}}, lambda: {"$concat": ["$dev", "/", "$region"]}, lambda: {"$mod": ["$seconds", 13]}, lambda: {"$arrayElemAt": ["$segs", r.choice([0, -1, 3])]}])()


def reports_():
    m = {}
    if r.random() < .8: m["start"] = {"$gte": when(), "$lt": when() + dt.timedelta(days=60)}
    if r.random() < .4: m["u"] = r.choice([f"u{r.randint(0, 59)}", {"$in": [f"u{i}" for i in range(5)]}])
    if r.random() < .3: m["buf.ms"] = {"$gt": r.randint(0, 5000)}
    if r.random() < .3: m["$expr"] = {r.choice(["$gt", "$lte", "$ne"]): [expr(), expr()]}
    s = [{"$match": m}]
    acc = lambda: {r.choice(["$sum", "$avg", "$min", "$max", "$first", "$last", "$stdDevPop", "$push"]): expr(1)}
    for _ in range(r.randint(1, 3)):
        s.append(r.choice([
            lambda: {"$set": {r.choice(["a", "b", "dev"]): expr()}},
            lambda: {"$setWindowFields": {"partitionBy": r.choice(["$u", "$dev", {"$dateTrunc": {"date": "$start", "unit": "week"}}]), "sortBy": {"start": r.choice([1, -1])}, "output": {"w": {r.choice(["$sum", "$avg", "$max", "$push", "$count"]): "$seconds"} | {"window": r.choice([{"documents": [-2, 1]}, {"documents": ["unbounded", 0]}, {"range": [-3, 0], "unit": "day"}, {"range": ["unbounded", 1], "unit": "hour"}])}, "z": r.choice([{"$shift": {"output": "$v", "by": r.choice([-1, 2]), "default": "none"}}, {"$rank": {}}, {"$expMovingAvg": {"input": "$seconds", "N": 3}}, {"$locf": "$ad"}, {"$linearFill": "$ad"}])}}},
            lambda: {"$lookup": {"from": "videos", "localField": "v", "foreignField": "_id", "as": "vv", "pipeline": [{"$project": {"cat": 1, "x": r.choice(["$dur", "$series.id", {"$size": "$tags"}])}}]}},
            lambda: {"$match": {r.choice(["a", "seconds", "w", "dev"]): r.choice([{"$gt": 100}, {"$ne": None}, {"$exists": True}, {"$type": ["number", "string"]}])}}])())
    for x in s:  # $count takes nothing
        w_ = x.get("$setWindowFields", {}).get("output", {}).get("w")
        if w_ and "$count" in w_: w_["$count"] = {}
    e = r.random()
    if e < .5: s += [{"$sort": SON([("start", 1), ("_id", 1)])}, {"$group": {"_id": r.choice([expr(1), "$region", {"d": "$dev", "e": expr(2)}, None]), "n": {"$sum": 1}, "x": acc(), "y": acc()}}]
    elif e < .8: s += [{"$sort": SON([(r.choice(["a", "seconds", "w", "vv.cat", "buf.ms"]), r.choice([1, -1])), ("_id", 1)])}, {"$skip": r.choice([1, 7])}, {"$limit": r.randint(1, 40)}]
    else: s += [{"$sort": {"_id": 1}}, {"$limit": 200}, {"$facet": {"a": [{"$group": {"_id": "$dev", "x": acc()}}, {"$sort": {"_id": 1}}], "b": [{"$unwind": {"path": "$segs", "includeArrayIndex": "i"}}, {"$group": {"_id": "$i", "x": acc()}}, {"$sort": {"_id": 1}}]}}]
    p.do("report", {"aggregate": "views", "pipeline": s, "cursor": {}}, sort=e < .5, digits=9)


def updates():
    q = r.choice([{"_id": r.choice(w.videos)["_id"]}, {"_id": r.choice(w.videos)["_id"]}, {"creator": f"c{r.randint(0, 11)}"}])
    af = [{f"w.{k}" if not k.startswith("$") else k: v for k, v in [("kind", r.choice(["rent", "ads", {"$ne": "rent"}])), ("to", r.choice([None, {"$gt": when()}]))][:r.randint(1, 2)]}]
    u, more = r.choice([
        lambda: ({"$set": {f"rights.$[w].{r.choice(['to', 'note.x', 'regions.0', 'kind'])}": r.choice([when(), "ads", None])}}, {"arrayFilters": af}), lambda: ({"$push": {"rights": {"$each": w.rights(), "$sort": r.choice([{"from": 1}, {"kind": -1, "from": 1}]), "$slice": r.choice([3, -3, 0, 5])}}}, {}),
        lambda: ({"$pull": {"rights": one_right()}}, {}), lambda: ({"$pull": {"rights.$[].regions": {"$in": r.sample(REGIONS, 3)}}}, {}), lambda: ({"$addToSet": {"rights.$[w].plans": {"$each": r.sample(PLANS, 2)}}}, {"arrayFilters": af}),
        lambda: ({"$unset": {"rights.$[w].to": 1, "rights.0.price": 1}}, {"arrayFilters": af}), lambda: ({"$min": {"rights.$[].from": when()}, "$inc": {"stats.views": 1}}, {}), lambda: ({"$mul": {"rights.$[w].price": r.choice([D("1.10"), 2, 1.5])}}, {"arrayFilters": af}),
        lambda: ({"$rename": {"stats.likes": "likes", "series.id": "sid"}}, {}), lambda: ({"$set": {"packed": packed(unit(r)), "vec": unit(r)}}, {}), lambda: ([{"$set": {"rights": {"$filter": {"input": {"$cond": [{"$isArray": "$rights"}, "$rights", []]}, "cond": {"$ne": ["$$this.kind", r.choice(["ads", "rent"])]}}}}}, {"$unset": r.choice(["subs.de", ["tags", "x"]])}], {}),
        lambda: ({"$set": {"rights.$.seen": True}}, {"q": {**q, "rights": {"$elemMatch": one_right()}}})])()
    qq = more.pop("q", q)
    a = None
    if r.random() < .5: a = p.do("update", {"update": "videos", "updates": [{"q": qq, "u": u, "multi": "_id" not in q, **more}]})
    else: p.do("findAndModify", {"findAndModify": "videos", "query": qq, "sort": {"_id": 1}, "update": u, "new": r.random() < .7, "fields": {"rights": 1, "stats": 1}, **more})
    if a and a.get("writeErrors"):  # how far it got before the error depends on the plan
        for d in p.m.db.videos.find(q): p.k.db.videos.replace_one({"_id": d["_id"]}, d)
        return
    n = len(p.kinds)
    p.do("stored after an update", {"find": "videos", "filter": q, "sort": {"_id": 1}})
    if len(p.kinds) > n and "--stop" in sys.argv: print(qq, u, more); p.report(); sys.exit()


fs = {"vectors": vectors, "fusion": fusion, "rights": rights, "reports": reports_, "updates": updates}
end = time.time() + seconds
while time.time() < end: fs[r.choice(parts)]()
p.stored()
p.report()
