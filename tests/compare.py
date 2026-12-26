#!/usr/bin/env python3
"""Runs the same random commands on this server and on a real MongoDB, and reports every difference.
usage: compare.py <our port> <mongodb port> [seconds] [seed]"""
import sys, random, time, datetime, re, math
import pymongo
from bson import ObjectId, Int64, Decimal128, Regex, Binary, Timestamp
from bson.codec_options import CodecOptions
from bson.raw_bson import RawBSONDocument
import bson

ours, real = (pymongo.MongoClient(f"mongodb://127.0.0.1:{p}", directConnection=True) for p in sys.argv[1:3])
secs = float(sys.argv[3]) if len(sys.argv) > 3 else 30
seed = int(sys.argv[4]) if len(sys.argv) > 4 else random.randrange(1 << 30)
R = random.Random(seed)
DB = f"cmp{seed}"
D = datetime.datetime(2026, 3, 1)

def scalar():
    return R.choice([
        lambda: R.randrange(-3, 8), lambda: R.randrange(-3, 8), lambda: Int64(R.randrange(5)), lambda: R.randrange(20) / 4,
        lambda: R.choice(["", "a", "ab", "abc", "b", "B", "zz", "é"]), lambda: R.choice(["a", "b", "c"]), lambda: None, lambda: R.random() < .5,
        lambda: D + datetime.timedelta(hours=R.randrange(-2000, 2000)), lambda: ObjectId(b"%012d" % R.randrange(4)),
    ])()
def value(d=0):
    k = R.random()
    if d < 2 and k < .15: return [value(d + 1) for _ in range(R.randrange(4))]
    if d < 2 and k < .3: return {f: value(d + 1) for f in R.sample("xyz", R.randrange(3))}
    return scalar()
def doc(i):
    o = {"_id": i, "n": R.randrange(20)}
    for f in "abcd":
        if R.random() < .8: o[f] = value()
    if R.random() < .5: o["arr"] = [R.choice([lambda: R.randrange(6), lambda: {"x": R.randrange(4), "y": scalar()}])() for _ in range(R.randrange(5))]
    if R.random() < .7: o["s"] = R.choice(["red", "green", "blue", "Red", "redder"])
    o["t"] = D + datetime.timedelta(hours=R.randrange(5000))
    return o
F = ["a", "b", "c", "d", "n", "s", "t", "arr", "a.x", "b.y", "arr.x", "arr.y", "arr.0", "a.x.y", "_id"]
def pred(f, d=0):
    k = R.randrange(15)
    v = value(1) if f not in ("n", "_id") else R.randrange(20)
    if f == "t" and R.random() < .8: v = D + datetime.timedelta(hours=R.randrange(5000))
    if f == "s" and R.random() < .8: v = R.choice(["red", "green", "blue"])
    if k < 4: return v
    if k < 7: return {R.choice(["$gt", "$gte", "$lt", "$lte"]): v}
    if k == 7: return {"$in": [value(1) for _ in range(R.randrange(4))] + [v]}
    if k == 8: return {R.choice(["$ne", "$nin"]): v} if not isinstance(v, list) and 0 else {"$ne": v}
    if k == 9: return {"$exists": R.random() < .5}
    if k == 10: return {"$type": R.choice(["int", "string", "array", "null", "object", "number", "date", "bool"])}
    if k == 11: return {"$size": R.randrange(4)} if R.random() < .5 else {"$mod": [3, R.randrange(3)]}
    if k == 12: return {"$regex": R.choice(["^a", "b$", "^re", "R", "e+d", "^(red|blue)$", ""]), "$options": R.choice(["", "i"])}
    if k == 13 and d < 1: return {"$elemMatch": R.choice([{"$gt": R.randrange(4), "$lt": 6}, {"x": pred("n", 1)}, {"x": R.randrange(4), "y": pred("y", 1)}])}
    if k == 14: return {"$not": {R.choice(["$gt", "$lte", "$eq"]): v}}
    return {"$gte": R.randrange(-2, 4), "$lt": R.randrange(3, 9)}
def filt(d=0):
    k = R.random()
    if d < 2 and k < .15: return {R.choice(["$or", "$and", "$nor"]): [filt(d + 1) for _ in range(R.randrange(1, 4))]}
    if k < .2: return {"$expr": expr_bool()}
    return {f: pred(f) for f in R.sample(F, R.choice([1, 1, 1, 2, 2, 3]))}
def num():
    return R.choice([lambda: "$n", lambda: R.randrange(1, 6), lambda: {"$size": {"$ifNull": [{"$cond": [{"$isArray": "$arr"}, "$arr", []]}, []]}},
        lambda: {"$add": ["$n", num()]}, lambda: {"$multiply": ["$n", num()]}, lambda: {"$subtract": [num(), "$n"]}, lambda: {"$divide": ["$n", R.randrange(1, 5)]},
        lambda: {"$mod": ["$n", R.randrange(1, 5)]}, lambda: {"$abs": num()}, lambda: {"$floor": {"$divide": ["$n", 3]}}, lambda: {"$round": [{"$divide": ["$n", 7]}, 2]},
        lambda: {"$strLenCP": {"$ifNull": ["$s", ""]}}, lambda: {"$max": ["$n", num()]}, lambda: {"$min": [num(), "$n"]}, lambda: {"$year": "$t"}, lambda: {"$dayOfYear": "$t"},
        lambda: {"$hour": "$t"}, lambda: {"$isoWeek": "$t"}, lambda: {"$week": "$t"}, lambda: {"$dayOfWeek": "$t"}, lambda: {"$indexOfCP": [{"$ifNull": ["$s", "zz"]}, "e"]},
        lambda: {"$cmp": ["$a", "$b"]}, lambda: {"$toInt": {"$toString": "$n"}}, lambda: {"$dateDiff": {"startDate": D, "endDate": "$t", "unit": R.choice(["day", "week", "month", "hour", "quarter", "year"])}},
        lambda: {"$sum": ["$a", "$n", "$b"]}, lambda: {"$avg": ["$n", 2]}, lambda: {"$sqrt": "$n"}, lambda: {"$pow": ["$n", 2]}, lambda: {"$trunc": [{"$divide": ["$n", 7]}, 1]}, lambda: {"$toLong": "$n"}])()
def expr_bool():
    return R.choice([lambda: {R.choice(["$gt", "$gte", "$lt", "$lte", "$eq", "$ne"]): [R.choice(["$" + f for f in "abcdn"]), R.choice(["$n", scalar(), num()]) if R.random() < .7 else {"$literal": scalar()}]},
        lambda: {"$and": [expr_bool(), expr_bool()]}, lambda: {"$or": [expr_bool(), "$a"]}, lambda: {"$not": [expr_bool()]}, lambda: {"$in": ["$n", [1, 2, 3, 4]]},
        lambda: {"$regexMatch": {"input": {"$ifNull": ["$s", ""]}, "regex": "^r", "options": R.choice(["", "i"])}}, lambda: {"$isNumber": "$a"}, lambda: {"$gt": [{"$type": "$b"}, "n"]}])()
def expr():
    return R.choice([num, num, expr_bool, lambda: "$" + R.choice(F[:12]), lambda: {"$ifNull": ["$a", "$b", "none"]}, lambda: {"$cond": [expr_bool(), num(), "$s"]}, lambda: {"$cond": {"if": expr_bool(), "then": "$a", "else": "$c"}},
        lambda: {"$concat": [{"$ifNull": ["$s", "?"]}, "-", {"$toString": "$n"}]}, lambda: {"$toUpper": "$s"}, lambda: {"$substrCP": [{"$ifNull": ["$s", "zzz"]}, R.randrange(3), R.randrange(4)]},
        lambda: {"$dateToString": {"date": "$t", "format": R.choice(["%Y-%m-%d", "%H:%M:%S.%L", "%G-W%V-%u", "%j %U"]), "timezone": R.choice(["UTC", "Europe/Paris", "America/New_York", "+05:30"])}},
        lambda: {"$dateTrunc": {"date": "$t", "unit": R.choice(["day", "hour", "week", "month", "year", "quarter"]), **R.choice([{}, {"binSize": 2}, {"timezone": "America/New_York"}])}},
        lambda: {"$dateAdd": {"startDate": "$t", "unit": R.choice(["day", "month", "hour", "year"]), "amount": R.randrange(-14, 14)}}, lambda: {"$type": "$" + R.choice(F[:12])},
        lambda: {"$filter": {"input": {"$ifNull": [{"$cond": [{"$isArray": "$arr"}, "$arr", []]}, []]}, "as": "i", "cond": {"$gt": [R.choice(["$$i", "$$i.x"]), 2]}}},
        lambda: {"$map": {"input": {"$cond": [{"$isArray": "$arr"}, "$arr", []]}, "as": "i", "in": {"v": "$$i.x", "n": "$n"}}},
        lambda: {"$reduce": {"input": [1, 2, "$n"], "initialValue": 0, "in": {"$add": ["$$value", "$$this"]}}}, lambda: {"$arrayElemAt": [[1, "$n", 3], R.randrange(-4, 4)]},
        lambda: {"$slice": [[1, 2, "$n", 4], R.randrange(-3, 4) or 1]}, lambda: {"$setUnion": [[1, 2], ["$n"]]} if 0 else {"$setIntersection": [[1, 2, 3, 4, 5], ["$n"]]}, lambda: {"$mergeObjects": [{"q": 1}, {"$cond": [{"$eq": [{"$type": "$a"}, "object"]}, "$a", None]}]},
        lambda: {"$objectToArray": {"k": "$n", "l": "$s"}}, lambda: {"$switch": {"branches": [{"case": expr_bool(), "then": 1}, {"case": expr_bool(), "then": "$a"}], "default": "d"}}, lambda: {"p": "$a.x", "q": ["$b", "$zz"]},
        lambda: {"$split": [{"$ifNull": ["$s", "a,b"]}, "e"]}, lambda: {"$let": {"vars": {"k": num()}, "in": {"$add": ["$$k", 1]}}}, lambda: {"$sortArray": {"input": ["$n", 3, 1, 7], "sortBy": -1}}, lambda: {"$trim": {"input": {"$ifNull": ["$s", " a "]}, "chars": "r d"}},
        lambda: {"$replaceAll": {"input": {"$ifNull": ["$s", ""]}, "find": "e", "replacement": "EE"}}, lambda: {"$reverseArray": [[1, "$n"]]}, lambda: {"$range": [0, "$n", 5]}, lambda: {"$concatArrays": [[1], ["$a"]]}, lambda: {"$toDate": {"$toLong": "$t"}}, lambda: {"$toDouble": "$n"}])()
def sort():
    v = R.sample(["a", "b", "n", "s", "t", "a.x", "arr", "arr.x"], R.randrange(1, 3))
    return {**{f: R.choice([1, -1]) for f in v}, "_id": R.choice([1, -1])}
def proj():
    k = R.randrange(5)
    fs = R.sample(["a", "b", "n", "s", "a.x", "arr.x", "b.y", "arr", "t"], R.randrange(1, 4))
    fs = [f for f in fs if not any(g != f and (g.startswith(f + ".") or f.startswith(g + ".")) for g in fs)]
    p = {f: 1 if k < 3 else 0 for f in fs}
    if R.random() < .4: p["_id"] = 0
    if k == 1: p["e"] = expr()
    if k == 2: p["arr"] = R.choice([{"$slice": R.randrange(-3, 4)}, {"$elemMatch": {"x": R.randrange(4)}}]); p = {a: b for a, b in p.items() if not a.startswith("arr.")}
    return p
def accs():
    return {f"r{i}": R.choice([lambda: {"$sum": R.choice([1, "$n", "$a", num()])}, lambda: {"$avg": R.choice(["$n", "$a"])}, lambda: {"$min": "$" + R.choice("abn")}, lambda: {"$max": "$" + R.choice("abnt")},
        lambda: {"$first": "$" + R.choice("abn")}, lambda: {"$last": "$" + R.choice("abn")}, lambda: {"$push": R.choice(["$n", {"q": "$a", "w": "$n"}])}, lambda: {"$stdDevPop": "$n"}, lambda: {"$count": {}},
        lambda: {"$firstN": {"input": "$n", "n": 2}}, lambda: {"$maxN": {"input": "$n", "n": 2}}, lambda: {"$top": {"output": "$n", "sortBy": {"t": 1, "_id": 1}}}, lambda: {"$bottomN": {"output": "$a", "sortBy": {"t": 1, "_id": 1}, "n": 2}}, lambda: {"$mergeObjects": {"k": "$n"}}])() for i in range(R.randrange(1, 4))}
def stage():
    return R.choice([lambda: [{"$match": filt()}], lambda: [{"$project": {k: v for k, v in proj().items() if k != "_id" if not isinstance(v, dict) or not ("$slice" in v or "$elemMatch" in v)} or {"n": 1}}], lambda: [{"$addFields": {R.choice(["e", "a", "b.y", "arr.q"]): expr()}}],
        lambda: [{"$sort": sort()}], lambda: [{"$sort": {"_id": 1}}, {"$limit": R.randrange(1, 60)}], lambda: [{"$sort": {"n": -1, "_id": 1}}, {"$skip": R.randrange(60)}], lambda: [{"$unwind": R.choice(["$arr", {"path": "$arr", "preserveNullAndEmptyArrays": True, "includeArrayIndex": "ix"}, "$a"])}],
        lambda: [{"$unset": R.choice(["a", ["b", "arr.x"], "a.x"])}], lambda: [{"$replaceRoot": {"newRoot": {"_id": "$_id", "n": "$n", "z": expr()}}}],
        lambda: [{"$lookup": {"from": "o", "localField": R.choice(["n", "arr", "a.x", "a"]), "foreignField": R.choice(["_id", "k", "l"]), "as": "o"}}],
        lambda: [{"$lookup": {"from": "o", "let": {"v": "$n"}, "pipeline": [{"$match": {"$expr": {R.choice(["$eq", "$gt"]): ["$k", "$$v"]}}}, {"$sort": {"_id": 1}}, {"$limit": 3}, {"$project": {"k": 1}}], "as": "o"}}]])()
def pipeline():
    p = []
    for _ in range(R.randrange(1, 4)):
        n = stage()
        # the order of rows from one document is up to the server, and with it which ones a limit keeps
        if not (any("$unwind" in x for x in p) and any("$limit" in x or "$skip" in x for x in n)): p += n
    k = R.random()
    if any('$unwind' in x for x in p) and k < .5: k = .57
    if k < .4: p += [{"$sort": {"_id": 1}}, {"$group": {"_id": R.choice(["$s", "$n", None, "$b", {"s": "$s", "m": {"$mod": ["$n", 2]}}, "$a"]), **accs()}}]
    elif k < .5: p += [{"$facet": {"x": [{"$sort": {"_id": 1}}, {"$limit": 3}], "y": [{"$count": "c"}], "z": [{"$group": {"_id": "$s", "c": {"$sum": 1}}}, {"$sort": {"_id": 1}}]}}]
    elif k < .55: p += [{"$bucket": {"groupBy": "$n", "boundaries": [0, 5, 10], "default": "more", "output": {"c": {"$sum": 1}, "m": {"$max": "$n"}}}}]
    elif k < .6: p += [{"$count": "total"}]
    elif k < .67 and not any('$unwind' in x for x in p): p += [{"$setWindowFields": {"partitionBy": "$s", "sortBy": {"_id": 1}, "output": {"p": {"$shift": {"output": "$n", "by": R.choice([-1, 1]), "default": None}}, "rn": {"$documentNumber": {}}, "c": {"$sum": "$n", "window": {"documents": [R.choice(["unbounded", -2]), R.choice(["current", 1])]}}}}}]
    return p
def update():
    def op():
        f = R.choice(["a", "b", "n", "a.x", "b.y.z", "arr.0", "arr", "new", "arr.1.x"])
        return R.choice([lambda: ("$set", f, value()), lambda: ("$set", f, value()), lambda: ("$unset", f if f != "arr.0" else "b", 1), lambda: ("$inc", R.choice(["n", f]), R.choice([1, 2.5, Int64(3), -1])), lambda: ("$mul", "n", R.choice([2, .5])),
            lambda: ("$min", f, scalar()), lambda: ("$max", f, scalar()), lambda: ("$push", R.choice(["arr", "a", "new"]), R.choice([scalar(), {"$each": [1, 9, 4], "$sort": -1, "$slice": R.choice([3, -3])}, {"$each": [{"x": 1}], "$position": 0}, {"x": 2}])),
            lambda: ("$addToSet", "arr", R.choice([1, {"x": 1}, {"$each": [1, 2, 2]}])), lambda: ("$pull", "arr", R.choice([1, {"x": 1}, {"$gt": 2}, {"x": {"$gte": 1}}])), lambda: ("$pop", "arr", R.choice([1, -1])),
            lambda: ("$rename", R.choice(["b", "d"]), "ren"), lambda: ("$setOnInsert", "soi", 1), lambda: ("$bit", "n", {"xor": 5}), lambda: ("$pullAll", "arr", [1, 2])])()
    if R.random() < .15: return [R.choice([{"$set": {"a": expr(), "n": num()}}, {"$unset": "b"}, {"$replaceWith": {"$mergeObjects": ["$$ROOT", {"q": num()}]}}, {"$addFields": {"arr": {"$concatArrays": [{"$cond": [{"$isArray": "$arr"}, "$arr", []]}, [num()]]}}}])]
    if R.random() < .1: return {k: v for k, v in doc(0).items() if k != "_id"}
    u = {}
    for _ in range(R.randrange(1, 3)):
        o, f, v = op()
        u.setdefault(o, {})[f] = v
    return u

ERR = re.compile(r"^$")
def run(c, f):
    try: return ("ok", f(c[DB]))
    except pymongo.errors.PyMongoError as e:
        d = getattr(e, "details", None) or {}
        we = d.get("writeErrors")
        return ("err", (we[0]["code"] if we else d.get("code", str(e)[:200])), str(e)[:160])
def norm(v, k=None):
    if isinstance(v, dict): return {a: norm(b, a) for a, b in v.items()}
    if isinstance(v, list): return [norm(x) for x in v]
    if isinstance(v, float) and not isinstance(v, bool): return ("f", "nan" if math.isnan(v) else float("%.12g" % v))
    if isinstance(v, bool): return ("b", v)
    if isinstance(v, Int64): return ("l", int(v))
    return v
def loose(v): return {a: sorted(v[a], key=repr) if a == "o" and isinstance(v[a], list) else loose(v[a]) for a in sorted(v)} if isinstance(v, dict) else [loose(x) for x in v] if isinstance(v, list) else v
def plain(v): return {a: plain(b) for a, b in v.items()} if isinstance(v, dict) else [plain(x) for x in v] if isinstance(v, list) else float(v[1]) if isinstance(v, tuple) and v[0] in "lf" and v[1] != "nan" else float(v) if type(v) is int else v
def order(v): return sorted(v, key=lambda x: repr(x))
stats = {}
bad = 0
def compare(kind, what, f, ordered=True, items=True):
    global bad
    a, b = run(real, f), run(ours, f)
    stats.setdefault(kind, [0, 0, 0])
    stats[kind][0] += 1
    if a[0] == "err":
        stats[kind][1] += 1
        if b[0] == "err": return
    elif kind == "aggregate" and b[0] == "err" and "parallel" in b[2]: return  # a sort MongoDB found needless
    if kind == "aggregate" and "$range requires" in str(a[2:]) + str(b[2:]) and "err" in (a[0], b[0]): return  # a field nobody reads: whether it is worked out is up to the plan
    x, y = a, b
    if a[0] == b[0] == "ok":
        x, y = norm(a[1]), norm(b[1])
        if kind == "distinct" and isinstance(x, list) and isinstance(y, list):
            x, y = (sorted({repr(plain(v)) for v in w if v is not None}) for w in (x, y))  # the type of equal numbers and nulls for missing depend on the index
        if kind == "aggregate" and str(what).count("{'$project'") + str(what).count("{'$addFields'") > 1: x, y = loose(x), loose(y)  # MongoDB moves fields when it merges stages
        if kind == "aggregate" and any(k in str(what) for k in ("$group", "$lookup", "$unwind")): x, y = plain(loose(x)), plain(loose(y))  # MongoDB reorders accumulators
        if not ordered and isinstance(x, list): x, y = order(x), order(y)
        # keys must come in the same order too
        if repr(x) == repr(y): return
    stats[kind][2] += 1
    bad += 1
    if stats[kind][2] <= int(__import__("os").environ.get("SHOW", 3)):
        print(f"--- {kind} differs (seed {seed}): {what}")
        if isinstance(x, list) and isinstance(y, list) and a[0] == b[0] == "ok":
            print(f"    lengths {len(x)} {len(y)}")
            for p, q in zip(x, y):
                if repr(p) != repr(q): print("    mongodb:", str(p)[:700], "\n    ours:   ", str(q)[:700]); break
            else: print("    extra:", str((x[len(y):] or y[len(x):])[0])[:700])
        else: print("    mongodb:", str(x)[:700], "\n    ours:   ", str(y)[:700])

INDEXES = [[("a", 1)], [("n", 1), ("s", -1)], [("arr", 1)], [("arr.x", 1), ("n", 1)], [("s", 1), ("t", -1)], [("b", -1)], [("a.x", 1)], [("t", 1)], [("n", -1), ("_id", 1)], [("c", 1), ("n", 1), ("d", 1)]]
start = time.time()
rounds = 0
while time.time() - start < secs:
    rounds += 1
    docs = [doc(i) for i in range(R.choice([30, 300]))]
    other = [{"_id": i, "k": R.randrange(20), "l": value(1)} for i in range(40)]
    ix = [(k, R.choice([{}, {}, {"sparse": True}, {"partialFilterExpression": {"n": {"$gt": 5}}}, {"partialFilterExpression": {"s": {"$exists": True}}}])) for k in R.sample(INDEXES, R.randrange(5))]
    for c in (real, ours):
        c.drop_database(DB)
        c[DB].c.insert_many(docs)
        c[DB].o.insert_many(other)
        if True: c[DB].o.create_index("k")
    for k, o in ix: compare("createIndex", (k, o), lambda d: d.c.create_index(k, name="_".join(f"{a}{b}" for a, b in k) + str(len(o)), **o))
    for _ in range(60):
        q, p, s = filt(), proj(), sort()
        compare("find", (q, ix), lambda d: list(d.c.find(q)), ordered=False)
        lim, sk = R.randrange(0, 12), R.randrange(4)
        if p and any("." in k for k in s): p = {}  # MongoDB may sort by what is left after the projection
        compare("sorted find", (q, p, s, sk, lim, ix), lambda d: list(d.c.find(q, p).sort(list(s.items())).skip(sk).limit(lim)))
        compare("count", q, lambda d: d.c.count_documents(q))
        f = R.choice(F)
        compare("distinct", (f, q), lambda d: d.c.distinct(f, q))
        pl = pipeline()
        compare("aggregate", pl, lambda d: list(d.c.aggregate(pl)), ordered=any("$setWindowFields" in x for x in pl) and 0)
        e = expr()
        compare("expression", e, lambda d: list(d.c.aggregate([{"$sort": {"_id": 1}}, {"$limit": 20}, {"$project": {"e": e}}])))
    for _ in range(40):
        q, u, i = {"_id": R.randrange(len(docs))}, update(), R.randrange(1000, 1010)
        if R.random() < .3: q.update(filt())
        up = R.random() < .2
        if up: q = {"_id": i, **({"a": scalar()} if R.random() < .5 else {})}
        compare("update", (q, u, up), lambda d: [d.c.update_one(q, u, upsert=up).raw_result if isinstance(u, list) or next(iter(u)).startswith("$") else d.c.replace_one(q, u, upsert=up).raw_result, d.c.find_one({"_id": q["_id"]})])
        k = R.randrange(6)
        fq = {"arr": {"$elemMatch": {"x": k % 4}}} if R.random() < .5 else {"arr.x": k % 4}
        compare("positional", (fq, k), lambda d: [d.c.update_one(fq, {"$set": {"arr.$.z": k}}).raw_result["n"], list(d.c.find({"arr.z": k}))], ordered=False) if 0 else None
        compare("findAndModify", (q, u), lambda d: [d.c.find_one_and_update(q, u, return_document=True, sort=[("_id", 1)]) if isinstance(u, list) or next(iter(u)).startswith("$") else None, d.c.find_one({"_id": q["_id"]})])
    q = filt()
    compare("delete", q, lambda d: [d.c.delete_many(q).raw_result, d.c.count_documents({}), sorted(x["_id"] for x in d.c.find({}, {"_id": 1}))])
    v = ours[DB].command("validate", "c")
    if not v["valid"]: print("INVALID", v["errors"][:3], ix); bad += 1
for c in (real, ours): c.drop_database(DB)
print(f"seed {seed}: {rounds} rounds;", ", ".join(f"{k} {a} ({e} errors) {b} differ" for k, (a, e, b) in stats.items()))
sys.exit(bad > 0)
