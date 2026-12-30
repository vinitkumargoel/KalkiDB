"""Random reports over sensor data, each sent to both servers. usage: fuzz.py [--seed 1] [--seconds 40]"""
import argparse, random, sys
from compare import *
from bson import Decimal128, Int64
ap = argparse.ArgumentParser(); ap.add_argument("--seed", type=int, default=1); ap.add_argument("--seconds", type=float, default=40); ap.add_argument("--only", type=int, default=-1); o = ap.parse_args()
from bson.codec_options import DatetimeConversion
opt = CodecOptions(tz_aware=True, datetime_conversion=DatetimeConversion.DATETIME_AUTO)
M, K = [pymongo.MongoClient("127.0.0.1", p, directConnection=True).get_database(f"fuzz{o.seed}", codec_options=opt) for p in (27117, 27118)]
r = random.Random(o.seed)
Z = ["Europe/Berlin", "America/New_York", "Asia/Kolkata", "Australia/Lord_Howe", "UTC", "+05:45", "America/St_Johns", "-03"]
B = dt.datetime(2026, 3, 27, tzinfo=UTC)
def val():
    x = r.random()
    if x < .55: return round(r.gauss(20, 9), 2)
    if x < .7: return r.randrange(-5, 40)
    if x < .75: return Int64(r.randrange(-5, 40))
    if x < .8: return Decimal128(str(round(r.gauss(20, 9), 2)))
    return r.choice([None, "bad", float("nan"), float("inf"), float("-inf"), True, [1, 2.5], {"a": 1}, -0.0, 2**31 - 1, Int64(2**62), dt.datetime(2026, 1, 1, tzinfo=UTC), ""])
docs = []; NS = r.sample(range(1400), 700); NS = [x / 2 if x % 3 else x // 2 * 1.0 + 1000 * (x % 2) for x in NS]; NS = [x + i / 1e4 for i, x in enumerate(NS)]
for i in range(700):
    t = B + dt.timedelta(milliseconds=r.randrange(4 * 86400000)) if r.random() < .5 else B + dt.timedelta(minutes=10 * r.randrange(600))
    t = t.replace(microsecond=0) + dt.timedelta(milliseconds=i)      # no two are the same, so that every order is certain
    d = {"_id": i, "n": NS[i], "t": t, "m": r.choice([{"d": r.randrange(5), "s": "a"}, {"d": r.randrange(5), "s": "b"}, r.randrange(3)]), "x": round(r.gauss(50, 20), 3), "k": r.randrange(40), "v": val(), "u": r.choice(["p", "q", "Q", "é", None])}
    if r.random() < .1: del d["v"]
    if r.random() < .1: del d["x"]
    if r.random() < .3: d["a"] = [val() for _ in range(r.randrange(5))]
    if r.random() < .3: d["o"] = {"p": {"q": r.randrange(5)}, "l": [{"z": r.randrange(4), "w": val()} for _ in range(r.randrange(4))]}
    docs.append(d)
for d in (M, K):
    d.client.drop_database(d.name); d.create_collection("ts", timeseries={"timeField": "t", "metaField": "m", "granularity": r.choice(["minutes"])})
    d.ts.insert_many(docs); d.p.insert_many(docs); d.ts.create_index([("m", 1), ("t", -1)]); d.p.create_index([("m.d", 1), ("t", 1)]); d.p.create_index([("k", 1), ("x", -1)]); d.p.create_index("a", sparse=True); d.p.create_index([("o.l.z", 1), ("t", -1)])
U = ["millisecond", "second", "minute", "hour", "day", "week", "month", "quarter", "year"]
num = lambda: r.choice(["$x", "$k", "$v", "$x", {"$multiply": ["$x", 2]}, {"$add": ["$k", "$x"]}, "$o.p.q"])
clean = {"$match": {"x": {"$type": "number"}}}
def date(): return r.choice(["$t", "$t", {"$dateAdd": {"startDate": "$t", "unit": r.choice(U), "amount": r.randrange(-30, 30), "timezone": r.choice(Z)}}, {"$dateTrunc": {"date": "$t", "unit": r.choice(U), "binSize": r.randrange(1, 9), "timezone": r.choice(Z), **({"startOfWeek": "x"} if 0 else {})}},
    {"$dateSubtract": {"startDate": "$t", "unit": r.choice(U), "amount": r.randrange(40), "timezone": r.choice(Z)}}])
def expr(n=2):
    if n == 0: return r.choice(["$v", "$x", "$k", "$a", "$o", "$t", "$u", "$m", "$m.d", "$nope", 1, 2.5, None, "$o.l.z", "$o.l.w", Decimal128("1.10"), Int64(3)])
    e = lambda: expr(n - 1)
    return r.choice([
        lambda: {r.choice(["$add", "$multiply", "$concatArrays", "$setUnion", "$max", "$min", "$sum", "$avg", "$ifNull", "$and", "$or", "$concat", "$mergeObjects", "$setIntersection"]): [e(), e()]},
        lambda: {r.choice(["$subtract", "$divide", "$mod", "$pow", "$cmp", "$eq", "$gt", "$lte", "$log", "$atan2", "$setDifference", "$setIsSubset", "$arrayElemAt", "$in", "$trunc", "$round"]): [e(), e()]},
        lambda: {r.choice(["$abs", "$ceil", "$floor", "$sqrt", "$ln", "$exp", "$isNumber", "$type", "$toString", "$toDouble", "$toInt", "$toLong", "$toDecimal", "$toBool", "$toDate", "$not", "$size", "$reverseArray", "$first", "$last", "$isArray", "$bsonSize", "$strLenBytes", "$toUpper", "$objectToArray", "$bitNot", "$stdDevPop", "$sigmoid", "$sin", "$degreesToRadians", "$allElementsTrue", "$anyElementTrue"]): [e()]},
        lambda: {"$cond": [e(), e(), e()]}, lambda: {"$convert": {"input": e(), "to": r.choice(["int", "long", "double", "decimal", "string", "bool", "date"]), "onError": "ERR", "onNull": "NULL"}},
        lambda: {"$map": {"input": {"$cond": [{"$isArray": ["$a"]}, "$a", []]}, "as": "i", "in": {"$cond": [{"$isNumber": "$$i"}, {"$add": ["$$i", 1]}, {"$type": "$$i"}]}}}, lambda: {"$filter": {"input": "$a", "as": "i", "cond": {"$gt": ["$$i", e()]}, "limit": r.randrange(1, 4)}},
        lambda: {"$sortArray": {"input": "$a", "sortBy": r.choice([1, -1])}}, lambda: {r.choice(["$maxN", "$minN", "$firstN", "$lastN"]): {"input": "$a", "n": r.randrange(1, 4)}},
        lambda: {r.choice(["$percentile"]): {"input": ["$x", "$k", e()], "p": [r.random(), .5], "method": "approximate"}}, lambda: {"$median": {"input": "$a", "method": "approximate"}},
        lambda: {"$dateDiff": {"startDate": date(), "endDate": date(), "unit": r.choice(U), "timezone": r.choice(Z), "startOfWeek": r.choice(["monday", "sunday", "fri"])}}, lambda: {"$dateToString": {"date": date(), "format": r.choice(["%Y-%m-%d %H:%M:%S.%L %z", "%G-W%V-%u %j", "%B %b %d %w %U %Z", "%%%H"]), "timezone": r.choice(Z)}},
        lambda: {"$dateToParts": {"date": date(), "timezone": r.choice(Z), "iso8601": r.random() < .5}}, lambda: {r.choice(["$hour", "$dayOfWeek", "$isoWeek", "$dayOfYear", "$week", "$month", "$isoWeekYear", "$millisecond"]): {"date": date(), "timezone": r.choice(Z)}}, date,
        lambda: {"$dateFromParts": {"year": 2026, "month": r.randrange(-3, 16), "day": r.randrange(-40, 70), "hour": "$k", "timezone": r.choice(Z)}},
        lambda: {"$reduce": {"input": "$a", "initialValue": 0, "in": {"$cond": [{"$isNumber": "$$this"}, {"$add": ["$$value", "$$this"]}, "$$value"]}}}, lambda: {"$let": {"vars": {"q": e()}, "in": {"$ifNull": ["$$q", "none"]}}},
        lambda: {"$switch": {"branches": [{"case": e(), "then": 1}, {"case": {"$gt": [e(), 3]}, "then": e()}], "default": "d"}}, lambda: {"$setField": {"field": "z", "input": "$o", "value": e()}}, lambda: {"$slice": ["$a", r.randrange(-3, 3), r.randrange(1, 4)]}])()
def window():
    x = r.random(); a = r.choice(["unbounded", "current", r.randrange(-9, 5)]); b = r.choice(["unbounded", "current", r.randrange(-5, 9)])
    if x < .4: return {"documents": [a, b]}, "any"
    if x < .7: return {"range": [r.choice(["unbounded", -r.randrange(200), "current"]), r.choice(["current", r.randrange(200), "unbounded"])], "unit": r.choice(["minute", "hour", "day", "second", "week", "month"])}, "date"
    if x < .85: return {"range": [r.choice(["unbounded", -r.randrange(90), -2.5, "current"]), r.choice(["current", r.randrange(90), "unbounded"])]}, "num"
    return None, "any"
def swf():
    w, need = window(); by = {"t": 1} if need == "date" else {"n": 1} if need == "num" else r.choice([{"t": 1, "_id": 1}, {"k": -1, "_id": 1}, {"m": 1, "t": -1, "_id": 1}, {"t": 1}])
    out = {}
    for i in range(r.randrange(1, 4)):
        op = r.choice(["$sum", "$avg", "$min", "$max", "$count", "$stdDevPop", "$stdDevSamp", "$first", "$last", "$push", "$addToSet", "$minN", "$maxN", "$firstN", "$top", "$bottomN", "$percentile", "$median", "$covarianceSamp", "$derivative", "$integral", "$expMovingAvg", "$shift", "$rank", "$denseRank", "$documentNumber", "$linearFill", "$locf", "$minMaxScaler", "$concatArrays", "$setUnion"])
        f = {op: num()}; ww = w
        if op == "$count": f = {op: {}}
        if op in ("$minN", "$maxN", "$firstN"): f = {op: {"input": num(), "n": r.randrange(1, 4)}}
        if op == "$top": f = {op: {"sortBy": {"x": 1, "_id": 1}, "output": "$_id"}}
        if op == "$bottomN": f = {op: {"sortBy": {"x": 1, "_id": 1}, "output": ["$_id", "$v"], "n": 2}}
        if op == "$percentile": f = {op: {"input": num(), "p": [.1, .9], "method": "approximate"}}
        if op == "$median": f = {op: {"input": num(), "method": "approximate"}}
        if op == "$covarianceSamp": f = {op: [num(), num()]}
        if op in ("$derivative", "$integral"): f = {op: {"input": num(), **({"unit": r.choice(["second", "minute", "hour"])} if "t" in by and len(by) == 1 else {})}}
        if op == "$minMaxScaler": f = {op: {"input": num(), "min": 0, "max": 10}}
        if op == "$expMovingAvg": f, ww = {op: {"input": num(), **r.choice([{"N": r.randrange(1, 9)}, {"alpha": .3}])}}, None
        if op == "$shift": f, ww = {op: {"output": num(), "by": r.randrange(-4, 5), "default": r.choice([None, 0])}}, None
        if op in ("$rank", "$denseRank", "$documentNumber"): f, ww = {op: {}}, None
        if op in ("$linearFill", "$locf"): ww = None
        if op in ("$concatArrays", "$setUnion"): f = {op: {"$cond": [{"$isArray": "$a"}, "$a", []]}}
        out[f"o{i}"] = {**f, **({"window": ww} if ww else {})}
    return {"$setWindowFields": {**({"partitionBy": r.choice(["$m", "$m.d", "$u", {"$dateTrunc": {"date": "$t", "unit": "day"}}])} if r.random() < .7 else {}), "sortBy": by, "output": out}}
def group():
    acc = lambda: r.choice([{"$sum": num()}, {"$avg": num()}, {"$min": expr(1)}, {"$max": expr(1)}, {"$stdDevSamp": num()}, {"$addToSet": "$k"}, {"$push": "$x"}, {"$first": "$v"}, {"$last": expr(1)}, {"$count": {}}, {"$mergeObjects": "$o"}, {"$top": {"sortBy": {"x": -1, "_id": 1}, "output": ["$_id", "$v"]}}, {"$bottomN": {"sortBy": {"t": 1, "_id": 1}, "output": "$x", "n": 3}}, {"$minN": {"input": "$v", "n": 3}},
        {"$percentile": {"input": num(), "p": [.05, .5, .95], "method": "approximate"}}, {"$median": {"input": num(), "method": "approximate"}}, {"$maxN": {"input": num(), "n": 2}}])
    return {"$group": {"_id": r.choice([None, "$m", "$m.d", "$u", "$v", {"d": "$m.d", "u": "$u"}, {"$dateTrunc": {"date": "$t", "unit": r.choice(["hour", "day", "week", "month"]), "binSize": r.randrange(1, 5), "timezone": r.choice(Z)}}, {"$type": "$v"}, "$a", "$nope", expr(1)]), **{f"g{i}": acc() for i in range(r.randrange(1, 4))}}}
def match():
    c = lambda: r.choice([{"k": {r.choice(["$gt", "$lt", "$gte", "$ne"]): r.randrange(40)}}, {"v": {r.choice(["$gt", "$lte", "$eq", "$ne", "$in", "$nin"]): None}}, {"m.d": r.randrange(6)}, {"m": r.randrange(3)}, {"m.s": {"$in": ["a", None]}}, {"t": {"$gte": B + r.randrange(90) * HOUR}}, {"t": {"$lt": B + r.randrange(90) * HOUR, "$gt": B + r.randrange(30) * HOUR}}, {"a": {"$size": 2}}, {"a": {"$elemMatch": {"$gt": 10, "$lt": 20}}}, {"o.l.z": r.randrange(4)}, {"o.l": {"$elemMatch": {"z": 1, "w": {"$gt": 3}}}},
        {"v": {"$type": r.choice(["number", "string", "null", "array", "bool", "date"])}}, {"$expr": {r.choice(["$gt", "$lte", "$eq"]): [expr(1), expr(0)]}}, {"u": {"$regex": "^q", "$options": "i"}}, {"x": {"$mod": [7, 1]}}, {"v": {"$not": {"$gt": 5}}}, {"o.p.q": {"$exists": r.random() < .5}}, {"a": {"$all": [1, 2.5]}}, {"v": {"$gt": r.randrange(30)}}])
    def fix(x):
        for k, v in x.items():
            if k == "v" and isinstance(v, dict):
                for a in v:
                    if v[a] is None: v[a] = [val(), val()] if a in ("$in", "$nin") else r.choice([None, 20, float("nan"), 12.5, "bad", True])
        return x
    q = [fix(c()) for _ in range(r.randrange(1, 4))]
    return {"$match": r.choice([lambda: {"$and": q}, lambda: {"$or": q}, lambda: q[0], lambda: {"$nor": q}])()}
def pipe():
    k = r.randrange(9); s = [match()] if r.random() < .5 else []
    if k <= 1: return s + [swf(), {"$sort": {"_id": 1}}]
    if k == 2:
        g = group()
        while any(w in repr(g) for w in ("$first", "$last'", "$mergeObj", "$push", "$a'", "'$v'}}", "$percentile", "$median", "$min", "$max")) or "'$v'" in repr(g["$group"]["_id"]) or isinstance(g["$group"]["_id"], dict) and "$dateTrunc" not in g["$group"]["_id"] and "d" not in g["$group"]["_id"]: g = group()
        return s + [g]
    if k == 3: return s + [{"$sort": {"_id": 1}}, group()]
    if k == 4: return s + [{"$sort": {"_id": 1}}, {"$project": {"e": expr(2), "f": expr(1)}}]
    if k == 5:
        u = r.choice(["minute", "hour", "day", "week"]); part = r.choice([["m"], ["u"], ["u", "m"], []]); f = r.choice(["t", "t", "k"])
        b = r.choice(["full", "partition", [B, B + 30 * HOUR]] if f == "t" else ["full", "partition", [3, 30]]); b = "full" if b == "partition" and not part else b
        return [{"$match": {"_id": {"$lt": 120}}}, {"$set": {"t": {"$dateTrunc": {"date": "$t", "unit": u if u != "week" else "day"}}}}] + [{"$densify": {"field": f, **({"partitionByFields": part} if part else {}), "range": {"step": r.randrange(5, 40) if u == "minute" else r.randrange(1, 4), **({"unit": u} if f == "t" else {}), "bounds": b}}},
                {"$fill": {"partitionByFields": part, "sortBy": {f: 1}, "output": {"x": {"method": r.choice(["locf"])}, "u2": {"value": 1}}}} if r.random() < .5 else {"$set": {"z": 1}}, {"$unset": "x"}]
    if k == 6: return s + [{"$bucketAuto": {"groupBy": r.choice(["$x", "$t", "$k", "$v"]), "buckets": r.randrange(1, 9), "output": {"n": {"$sum": 1}, "s": {"$sum": "$k"}}, **({"granularity": r.choice(["R5", "1-2-5", "POWERSOF2", "E12"])} if 0 else {})}}]
    if k == 7: return s + [{"$sort": {"_id": 1}}, {"$lookup": {"from": r.choice(["p", "ts"]), "localField": r.choice(["k", "m", "a", "v", "u", "o.l.z"]), "foreignField": r.choice(["k", "m", "a", "v", "m.d", "o.l.z", "_id"]), "as": "j", **({"pipeline": [match(), {"$sort": {"_id": 1}}, {"$limit": 5}, {"$project": {"_id": 1}}]} if r.random() < .6 else {"pipeline": [{"$count": "n"}]})}}, {"$project": {"j": 1}}, {"$limit": 60}]
    return s + [{"$sort": r.choice([{"v": 1, "_id": 1}, {"m": -1, "t": 1, "_id": 1}, {"a": 1, "_id": 1}, {"t": -1, "_id": 1}, {"o.l.z": -1, "_id": 1}, {"u": 1, "x": -1, "_id": 1}])}, {"$skip": r.randrange(1, 9)}, {"$limit": r.randrange(1, 99)}, {"$project": {"v": 1, "t": 1}}]
def bag(x):
    if isinstance(x, dict): return {k: sorted(v, key=repr) if isinstance(v, list) and k[0] in "go" else v for k, v in x.items()}
    return x
codes = {}
n, bad, seen, fails, end = 0, 0, {}, 0, time.time() + o.seconds
while time.time() < end:
    c, p = r.choice(["ts", "p"]), pipe(); n += 1
    unordered = not any("$sort" in s or "$bucketAuto" in s for s in p[-4:]) or "$group" in p[-1]
    if o.only >= 0 and n != o.only: continue
    f = lambda d: list(d[c].aggregate(p))
    (a, _), (b, _) = run(f, M), run(f, K)
    if isinstance(a, dict) and isinstance(b, dict):
        fails += 1; other = a.get("error") != b.get("error"); codes[a.get("error"), b.get("error")] = codes.get((a.get("error"), b.get("error")), 0) + other
        if other and codes[a.get("error"), b.get("error")] == 1: print("CODE", {k: str(v)[:150] for k, v in a.items()}, "|", {k: str(v)[:150] for k, v in b.items()}, str(p)[:300])
        continue
    if isinstance(a, list) and unordered and isinstance(b, list): a, b = [sorted((bag(x) for x in z), key=lambda d: repr(sorted(((k, repr(v)[:9]) for k, v in d.items() if k[0] != "g"), key=str))+repr(d)) for z in (a, b)]
    if '$setUnion' in repr(p) or '$addToSet' in repr(p):
        if isinstance(a, list) and isinstance(b, list): a, b = [bag(x) for x in a], [bag(x) for x in b]
    if x := same(a, b):
        bad += 1; key = ",".join(sorted({k for s in p for k in s})) + "|" + (x.split(":")[1][:12])
        seen[key] = seen.get(key, 0) + 1
        if seen[key] <= 3 or o.only >= 0: print(f"DIFF seed {o.seed} #{n} {c}: {x[:300]}\n     {p}"[:1100], flush=True)
print(f"seed {o.seed}: {n} reports, {fails} refused by both, {bad} differ")
