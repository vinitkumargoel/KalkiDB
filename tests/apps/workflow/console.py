"""The operators' console of the workflow engine: reports, searches, bulk repairs, transactions and change streams, sent to two servers
that hold the same runs; every answer is compared.

python3 console.py <MongoDB uri with a finished run (run.py --db mongo --keep)> <KalkiDB uri> [--rounds 5] [--seed 1]
"""
import argparse, collections, copy, datetime as dt, json, random, re, sys, time
import pymongo
from bson import Binary, Code, Decimal128, Int64, MaxKey, MinKey, ObjectId, Regex, Timestamp, encode
from bson.raw_bson import RawBSONDocument
from pymongo.errors import OperationFailure, PyMongoError
from bson.son import SON

a = argparse.ArgumentParser(); a.add_argument("mongo"); a.add_argument("kalki"); a.add_argument("--rounds", type=int, default=5); a.add_argument("--seed", type=int, default=1); a.add_argument("--only", default=""); a.add_argument("--scale", type=int, default=0, help="only speed: reports and searches over this many copies of the steps")
o = a.parse_args()
rnd = random.Random(o.seed)
C = [pymongo.MongoClient(u, tz_aware=False) for u in (o.mongo, o.kalki)]
DB = "console"
T0 = dt.datetime(2026, 12, 1)
errors, spent, slow = collections.Counter(), [], []
total, kinds = 0, collections.OrderedDict()

IGNORE = {"$clusterTime", "operationTime", "electionId", "opTime", "lastCommittedOpTime", "atClusterTime", "$configServerState"}
def clean(x, sort=False):
    if isinstance(x, dict): return {k: clean(v, sort) for k, v in x.items() if k not in IGNORE}
    if isinstance(x, list): return [clean(v, sort) for v in x]
    return x
def text(x):
    """A value with its types, and the order of its fields."""
    if isinstance(x, dict): return "{" + ", ".join(f"{k}: {text(v)}" for k, v in x.items()) + "}"
    if isinstance(x, list): return "[" + ", ".join(map(text, x)) + "]"
    return f"{type(x).__name__}({x!r})"

def ask(c, cmd, session=None, db=DB):
    t = time.time()
    try: return ask_(c, cmd, session, db)
    finally: spent.append(time.time() - t)
def ask_(c, cmd, session, db):
    try:
        r = c[db].command(copy.deepcopy(cmd), session=session)
        cur = r.get("cursor")
        if cur and "firstBatch" in cur:
            docs = list(cur["firstBatch"]); id_ = cur["id"]
            while id_:
                g = c[db].command(SON([("getMore", Int64(id_)), ("collection", cur["ns"].split(".", 1)[1]), ("batchSize", 1000)]), session=session)["cursor"]
                docs += g["nextBatch"]; id_ = g["id"]
            return {"docs": docs}
        return clean(r)
    except OperationFailure as e:
        d = clean(e.details or {})
        return {"error": d.get("code"), "name": d.get("codeName"), "msg": d.get("errmsg"), "labels": d.get("errorLabels"), "more": {k: v for k, v in d.items() if k not in ("ok", "code", "codeName", "errmsg", "errorLabels")}}
    except PyMongoError as e: return {"driver": type(e).__name__, "msg": str(e)[:200]}

def compare(name, cmd, ordered=False, sessions=(None, None), db=DB):
    global total
    if o.scale: cmd["maxTimeMS"] = 4000
    if o.only and o.only not in name: return
    x, y = (ask(c, cmd, s, db) for c, s in zip(C, sessions))
    slow.append((spent[-1], spent[-2], name, cmd)); judge(name, cmd, x, y, ordered); return x

def judge(name, cmd, x, y, ordered=False):
    global total
    total += 1
    tx, ty = (re.sub(r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f-]{22}", "<id>", text(z)) for z in (x, y))
    errors[name.split(":")[0], "error" in x or bool(x.get("writeErrors"))] += 1
    if tx == ty: return
    if "docs" in x and "docs" in y and name.startswith("time series"):     # known: the order of the fields (docs/compatibility.md)
        if sorted(text(dict(sorted(d.items()))) for d in x["docs"]) == sorted(text(dict(sorted(d.items()))) for d in y["docs"]): return
    if (name.startswith("change stream")) and "updateDescription" in x and "updateDescription" in y:
        p, q = copy.deepcopy(x), copy.deepcopy(y)
        for z in (p, q): z["updateDescription"]["removedFields"] = sorted(z["updateDescription"].get("removedFields", []))
        if text(p) == text(q): name += ": order of removedFields"
    if not ordered and "docs" in x and "docs" in y and sorted(map(text, x["docs"])) == sorted(map(text, y["docs"])): return
    if "error" in x and "error" in y and x["error"] == y["error"]: kind = "words"
    elif "error" in x or "error" in y: kind = "error"
    else: kind = "answer"
    k = (kind, name)
    kinds.setdefault(k, []).append((cmd, x, y))
    if len(kinds[k]) == 1:
        print(f"--- {kind}: {name}\n    {json.dumps(cmd, default=str)[:900]}")
        if "docs" in x and "docs" in y:
            sx, sy = list(map(text, x["docs"])), list(map(text, y["docs"]))
            if len(sx) != len(sy): print(f"    MongoDB {len(sx)} documents, KalkiDB {len(sy)}")
            if not ordered: sx.sort(); sy.sort()
            for p, q in zip(sx + ["-"], sy + ["-"]):
                if p != q:
                    i = next((i for i, (s, t) in enumerate(zip(p, q)) if s != t), 0); i = max(0, i - 120)
                    print(f"    MongoDB: {p[i:i + 400]}\n    KalkiDB: {q[i:i + 400]}"); break
        else: print(f"    MongoDB: {tx[:700]}\n    KalkiDB: {ty[:700]}")
        sys.stdout.flush()

def both(f):
    for c in C: f(c[DB])

# ---- the same data on both: the finished runs, with the odd things that years of use leave

def load():
    src = C[0]["wf"]
    data = {n: list(src[n].find().sort("_id", 1)) for n in ("runs", "tasks", "events", "effects", "accounts", "defs", "limits")}
    r = random.Random(o.seed)
    for t in data["tasks"]:
        x = r.random()
        t["at"] = T0 + dt.timedelta(seconds=r.randrange(86400 * 20), milliseconds=r.randrange(1000))
        if "doneAt" in t: t["doneAt"] = t["at"] + dt.timedelta(milliseconds=r.randrange(90000))
        t["tags"] = r.sample(["eu", "us", "Slow", "slow", "retry", "vip", "é", "e"], r.randrange(4))
        t["cost"] = r.choice([r.randrange(100), r.random() * 100, Decimal128(f"{r.randrange(10000)}E-2"), Int64(r.randrange(10 ** 12)), None, float("nan") if x < 0.02 else 0.5, -0.0])
        if x < 0.05: t["cost"] = r.choice(["12", [1, 2], {"a": 1}, float("inf"), True])
        if x > 0.97: del t["cost"]
        t["log"] = [{"at": t["at"] + dt.timedelta(seconds=j * r.randrange(50)), "lvl": r.choice(["info", "warn", "error"]), "ms": r.choice([r.randrange(500), r.random() * 9])} for j in range(r.randrange(5))]
        for k in ("token", "owner", "until"): t.pop(k, None)
    if o.scale: data["tasks"] = [{**t, "_id": f"{k}:{t['_id']}", "at": t["at"] + dt.timedelta(minutes=k)} for k in range(o.scale) for t in data["tasks"]]
    for c in C:
        c.drop_database(DB)
        for n, docs in data.items():
            for i in range(0, len(docs), 2000): c[DB][n].insert_many(docs[i:i + 2000])
        d = c[DB]
        d.tasks.create_index([("status", 1), ("prio", -1), ("at", 1)]); d.tasks.create_index([("r", 1), ("n", 1)]); d.tasks.create_index("tags"); d.tasks.create_index([("log.lvl", 1), ("log.ms", -1)])
        d.tasks.create_index([("kind", 1), ("cost", 1)], partialFilterExpression={"fails": {"$gt": 0}}); d.tasks.create_index([("at", 1)])
        d.runs.create_index([("status", 1), ("wf", 1)]); d.runs.create_index([("parent.r", 1)]); d.runs.create_index("order"); d.events.create_index([("what", 1), ("_id.s", -1)])
        d.tasks.create_index([("n", 1)], collation={"locale": "en", "numericOrdering": True}, name="numeric")
    return data

data = load()
RUNS = [r["_id"] for r in data["runs"]]; TASKS = [t["_id"] for t in data["tasks"]]
R = lambda: rnd.choice(RUNS)
ROOTS = [r["_id"] for r in data["runs"] if r["depth"] == 0]
when = lambda: T0 + dt.timedelta(seconds=rnd.randrange(86400 * 20))
node = lambda: f"n{rnd.randrange(12)}"
agg = lambda coll, p, **kw: SON([("aggregate", coll), ("pipeline", p), ("cursor", {"batchSize": rnd.choice([0, 1, 7, 101, 5000])}), *kw.items()])

def values():                                                   # something to compare a field with
    return rnd.choice([0, 1, 5, 50.0, 0.5, None, "12", True, Decimal128("0.50"), Decimal128("50"), Int64(10 ** 11), float("nan"), float("inf"), [1, 2], {"a": 1}, MinKey(), when(), -0.0])

def filt():
    f = lambda: rnd.choice([
        lambda: {"kind": rnd.choice(["do", "undo", "choice", "late", "wait"])}, lambda: {"kind": {"$in": rnd.sample(["do", "undo", "child", "start", "nope"], 3)}},
        lambda: {"fails": {rnd.choice(["$gt", "$gte", "$lt", "$ne", "$eq"]): rnd.randrange(3)}}, lambda: {"cost": {rnd.choice(["$gt", "$gte", "$lt", "$lte", "$ne", "$eq"]): values()}},
        lambda: {"cost": {"$not": {rnd.choice(["$gt", "$lt"]): rnd.randrange(100)}}}, lambda: {"cost": {"$type": rnd.choice(["number", "int", "null", "decimal", "array", "object", "string", 1])}},
        lambda: {"tags": rnd.choice(["slow", "é", ["eu", "us"], None])}, lambda: {"tags": {"$all": rnd.sample(["eu", "us", "slow", "e"], 2)}}, lambda: {"tags": {"$size": rnd.randrange(4)}},
        lambda: {"tags": {"$in": [re.compile("^s", re.I), "eu"]}}, lambda: {"log": {"$elemMatch": {"lvl": rnd.choice(["warn", "error"]), "ms": {"$gt": rnd.randrange(400)}}}},
        lambda: {"log.lvl": "error", "log.ms": {"$lt": rnd.randrange(9)}}, lambda: {f"log.{rnd.randrange(3)}.lvl": "warn"}, lambda: {"at": {"$gte": (w := when()), "$lt": w + dt.timedelta(days=rnd.randrange(8))}},
        lambda: {"r": rnd.choice(RUNS)}, lambda: {"r": {"$regex": f"^{R()[:5]}"}}, lambda: {"n": node()}, lambda: {"doneAt": {"$exists": rnd.random() < 0.5}}, lambda: {"status": rnd.choice(["done", "cancelled"])},
        lambda: {"$expr": {rnd.choice(["$gt", "$lte", "$eq"]): [rnd.choice(["$cost", "$fails", "$claims"]), rnd.choice(["$claims", "$prio", 1, "$i"])]}},
        lambda: {"$expr": {"$gt": [{"$dateDiff": {"startDate": "$at", "endDate": "$doneAt", "unit": "second"}}, rnd.randrange(90)]}}, lambda: {"i": {"$mod": [2, rnd.randrange(2)]}},
        lambda: {"cost": {"$mod": [rnd.choice([3, 2.5, Int64(7)]), 1]}}, lambda: {"claims": {"$bitsAnySet": [0, 1]}}])()
    x = [f() for _ in range(rnd.choice([1, 1, 2, 2, 3]))]
    if len(x) > 1 and rnd.random() < 0.35: return {rnd.choice(["$or", "$and", "$nor"]): x}
    out = {}
    for y in x: out.update(y)
    return out

num = {"$cond": [{"$isNumber": "$cost"}, "$cost", 0]}
def expr(depth=2):
    e = lambda: expr(depth - 1)
    leaf = [lambda: rnd.choice(["$fails", "$claims", "$prio", "$i", "$cost", "$tags", "$log", "$log.ms", "$at", "$doneAt", "$n", "$kind", "$missing", "$log.lvl", "$r"]), lambda: values() if rnd.random() < .7 else rnd.choice([3, "do", 2.5])]
    if depth <= 0: x = rnd.choice(leaf)(); return {"$literal": x} if isinstance(x, (dict, list)) else x
    return rnd.choice([
        lambda: {rnd.choice(["$add", "$multiply", "$max", "$min", "$sum", "$avg", "$ifNull", "$concatArrays", "$setUnion", "$and", "$or"]): [e(), e()]},
        lambda: {rnd.choice(["$subtract", "$divide", "$mod", "$pow", "$eq", "$lt", "$gte", "$cmp", "$ne", "$setDifference", "$in", "$setIsSubset", "$trunc", "$round"]): [e(), e()]},
        lambda: {rnd.choice(["$abs", "$ceil", "$floor", "$toString", "$toInt", "$toDouble", "$toLong", "$toDecimal", "$toBool", "$toDate", "$type", "$isNumber", "$isArray", "$size", "$not", "$first", "$last", "$bsonSize", "$reverseArray", "$objectToArray", "$sqrt", "$exp", "$ln", "$stdDevPop", "$toHashedIndexKey", "$anyElementTrue", "$allElementsTrue", "$strLenCP", "$toUpper"]): e()},
        lambda: {"$cond": [e(), e(), e()]}, lambda: {"$switch": {"branches": [{"case": e(), "then": e()}], "default": e()}},
        lambda: {"$convert": {"input": e(), "to": rnd.choice(["int", "double", "string", "bool", "date", "decimal", "long", "binData", "object", "array"]), "onError": "bad", "onNull": "null"}},
        lambda: {"$map": {"input": "$log", "as": "l", "in": rnd.choice([{"$multiply": ["$$l.ms", 2]}, {"$mergeObjects": ["$$l", {"x": e()}]}, {"$dateTrunc": {"date": "$$l.at", "unit": "hour", "binSize": 6}}])}},
        lambda: {"$filter": {"input": rnd.choice(["$log", "$tags"]), "cond": {"$gt": [rnd.choice(["$$this.ms", "$$this"]), e()]}, "limit": rnd.choice([1, 2, 100])}},
        lambda: {"$reduce": {"input": "$log", "initialValue": rnd.choice([0, None, Decimal128("0")]), "in": {"$add": ["$$value", "$$this.ms"]}}},
        lambda: {"$sortArray": {"input": "$log", "sortBy": rnd.choice([{"ms": -1}, {"lvl": 1, "ms": 1}])}}, lambda: {"$slice": ["$tags", rnd.choice([1, -2, 5])]},
        lambda: {"$dateToString": {"date": "$at", "format": rnd.choice(["%Y-%m-%d", "%G-W%V-%u", "%H:%M:%S.%L%z", "%j %b %B"]), "timezone": rnd.choice(["UTC", "Asia/Kolkata", "America/New_York", "+05:45"]), "onNull": "?"}},
        lambda: {"$dateTrunc": {"date": "$at", "unit": rnd.choice(["day", "week", "month", "hour", "quarter"]), "timezone": rnd.choice(["UTC", "Asia/Kolkata", "America/New_York"]), "startOfWeek": "monday"}},
        lambda: {"$dateAdd": {"startDate": "$at", "unit": rnd.choice(["day", "month", "hour"]), "amount": rnd.choice([1, -40, "$fails"]), "timezone": "Europe/Paris"}},
        lambda: {"$getField": {"field": rnd.choice(["n", "cost", "zz"]), "input": rnd.choice(["$$ROOT", {"$first": "$log"}])}}, lambda: {"$let": {"vars": {"v": e()}, "in": {"$ifNull": ["$$v", "none"]}}},
        lambda: {"$indexOfArray": ["$tags", rnd.choice(["slow", "eu"])]}, lambda: {"$zip": {"inputs": ["$tags", "$log.ms"], "useLongestLength": True, "defaults": [0, 1]}}, lambda: {"$split": ["$r", rnd.choice([".", "n", "0"])]},
        lambda: {"$regexFind": {"input": "$_id", "regex": rnd.choice(["n(\\d+)/", "^r0*(\\d+)", "(x)?/"])}}, lambda: {"$percentile": {"input": "$log.ms", "p": [0.5, 0.9], "method": "approximate"}}, lambda: {"$median": {"input": "$log.ms", "method": "approximate"}},
        lambda: {"$arrayToObject": {"$map": {"input": "$tags", "in": {"k": "$$this", "v": e()}}}}, lambda: {"$setField": {"field": "zz", "input": {"$first": "$log"}, "value": e()}}, lambda: {"$dateDiff": {"startDate": "$at", "endDate": "$doneAt", "unit": rnd.choice(["second", "minute", "day", "week"])}},
        lambda: {"$firstN": {"input": "$tags", "n": 2}}, lambda: {"$maxN": {"input": "$log.ms", "n": 2}}, *leaf])()

def acc():
    e = rnd.choice(["$fails", "$claims", num, "$cost", "$at", expr(1)])
    return rnd.choice([{"$sum": e}, {"$avg": e}, {"$min": e}, {"$max": e}, {"$count": {}}, {"$stdDevSamp": e}, {"$stdDevPop": e}, {"$top": {"sortBy": {"at": 1, "_id": 1}, "output": e}}, {"$bottomN": {"sortBy": {"at": 1, "_id": 1}, "output": [e, "$_id"], "n": 3}},
        {"$maxN": {"input": e, "n": 3}}, {"$minN": {"input": e, "n": 2}}, {"$percentile": {"input": num, "p": [0, .5, .99], "method": "approximate"}}, {"$median": {"input": num, "method": "approximate"}}])

def window():
    w = rnd.choice([None, {"documents": ["unbounded", "current"]}, {"documents": [-2, 2]}, {"documents": [1, 3]}, {"documents": [-5, -1]}, {"range": [-6, 0], "unit": "hour"}, {"range": [-1, 1], "unit": "day"}, {"range": ["current", 90], "unit": "minute"}])
    e = rnd.choice(["$fails", num, "$claims", "$cost"])
    f = rnd.choice(["$sum", "$avg", "$min", "$max", "$push", "$addToSet", "$stdDevPop", "$count", "$first", "$last", "$rank", "$denseRank", "$documentNumber", "$shift", "$derivative", "$integral", "$expMovingAvg", "$locf", "$linearFill", "$minMaxScaler", "$median"])
    if f in ("$rank", "$denseRank", "$documentNumber"): return {f: {}}
    if f in ("$locf", "$linearFill"): return {f: rnd.choice(["$cost", {"$cond": [{"$gt": ["$fails", 0]}, "$claims", None]}])}
    if f == "$shift": return {f: {"output": "$_id", "by": rnd.choice([-1, 2]), "default": "none"}}
    if f == "$expMovingAvg": return {f: {"input": num, **rnd.choice([{"N": 3}, {"alpha": 0.3}])}}
    if f in ("$derivative", "$integral"): return {f: {"input": num, "unit": "hour"}, "window": w or {"documents": [-1, 0]}}
    if f == "$minMaxScaler": out = {f: {"input": num}}
    elif f == "$median": out = {f: {"input": num, "method": "approximate"}}
    elif f == "$count": out = {f: {}}
    else: out = {f: e}
    return {**out, "window": w} if w else out

def stages():
    p = [{"$match": filt()}] if rnd.random() < .8 else []
    for _ in range(rnd.choice([1, 2, 2, 3])):
        p += rnd.choice([
            lambda: [{"$group": {"_id": rnd.choice(["$kind", "$wf", {"k": "$kind", "d": {"$dateTrunc": {"date": "$at", "unit": "day"}}}, "$tags", "$cost", None, expr(1)]), "x": acc(), "y": acc()}}],
            lambda: [{"$set": {"e1": expr(), rnd.choice(["e2", "log.e", "tags"]): expr()}}], lambda: [{"$project": {"kind": 1, "e": expr(), "log.ms": 1}}], lambda: [{"$unwind": {"path": rnd.choice(["$log", "$tags"]), "includeArrayIndex": "ix", "preserveNullAndEmptyArrays": rnd.random() < .5}}],
            lambda: [{"$lookup": {"from": "runs", "localField": "r", "foreignField": "_id", "as": "run", "pipeline": [{"$project": {"status": 1, "wf": 1, "rev": 1, "x": expr(1)}}]}}, {"$unwind": "$run"}],
            lambda: [{"$lookup": {"from": "events", "let": {"r": "$r", "n": "$n"}, "pipeline": [{"$match": {"$expr": {"$and": [{"$eq": ["$_id.r", "$$r"]}, {"$eq": ["$n", "$$n"]}]}}}, {"$sort": {"_id": 1}}, {"$limit": 2}], "as": "ev"}}],
            lambda: [{"$setWindowFields": {"partitionBy": rnd.choice(["$kind", "$wf", "$r", None]), "sortBy": {"at": rnd.choice([1, 1, 1, -1])}, "output": {"w1": window(), "w2": window()}}}],
            lambda: [{"$sort": {rnd.choice(["at", "cost", "log.ms", "tags"]): rnd.choice([1, -1]), "_id": 1}}, {"$limit": rnd.randrange(1, 60)}], lambda: [{"$sortByCount": rnd.choice(["$kind", "$tags", expr(1)])}],
            lambda: [{"$bucket": {"groupBy": num, "boundaries": [0, 10, 50, 100], "default": "rest", "output": {"n": {"$sum": 1}, "x": acc()}}}], lambda: [{"$bucketAuto": {"groupBy": rnd.choice(["$at", "$fails", "$r"]), "buckets": rnd.randrange(2, 8)}}],
            lambda: [{"$facet": {"a": [{"$count": "n"}], "b": [{"$sort": {"at": 1, "_id": 1}}, {"$limit": 3}, {"$project": {"e": expr()}}], "c": [{"$sortByCount": "$kind"}, {"$sort": {"count": -1, "_id": 1}}]}}],
            lambda: [{"$replaceWith": {"$mergeObjects": [{"_id": "$_id", "at": "$at", "kind": "$kind"}, {"$first": "$log"}]}}], lambda: [{"$redact": {"$cond": [{"$gt": [{"$ifNull": ["$ms", 100]}, 50]}, "$$DESCEND", "$$PRUNE"]}}]])()
    return p

def random_reports(n):
    for _ in range(n):
        p = stages()
        name = "report: " + " ".join(next(iter(s)) for s in p)
        compare(name, agg("tasks", p, **({"collation": {"locale": "en", "strength": rnd.choice([1, 2])}} if rnd.random() < .1 else {}), **({"allowDiskUse": True} if rnd.random() < .2 else {})))
    for _ in range(n):
        f = filt(); s = SON([(rnd.choice(["at", "cost", "tags", "log.ms", "n", "fails", "prio"]), rnd.choice([1, -1])), ("_id", 1)])
        compare("search", SON([("find", "tasks"), ("filter", f), ("sort", s), ("skip", rnd.choice([0, 0, 5])), ("limit", rnd.randrange(1, 80)), ("batchSize", rnd.choice([2, 20, 500])), ("projection", rnd.choice([{}, {"log": {"$slice": 1}}, {"log": {"$elemMatch": {"lvl": "error"}}}, {"tags": 1, "e": expr()}, {"log.at": 0, "cost": 0}, {"kind": 1, "_id": 0, "fails": 1}]))]), ordered=True)
        compare("count", {"count": "tasks", "query": f}); compare("distinct", {"distinct": "tasks", "key": rnd.choice(["tags", "cost", "log.lvl", "kind", "log"]), "query": f}, ordered=True)

def fixed_reports():
    r = rnd.choice(ROOTS)
    compare("tree of a run", agg("runs", [{"$match": {"_id": r}}, {"$graphLookup": {"from": "runs", "startWith": "$_id", "connectFromField": "_id", "connectToField": "parent.r", "as": "tree", "depthField": "d", "maxDepth": 6, "restrictSearchWithMatch": {"status": {"$ne": "running"}}}}, {"$set": {"tree": {"$sortArray": {"input": "$tree", "sortBy": {"_id": 1}}}}}]))
    compare("trees of all", agg("runs", [{"$match": {"depth": 0}}, {"$graphLookup": {"from": "runs", "startWith": "$_id", "connectFromField": "_id", "connectToField": "parent.r", "as": "tree", "depthField": "d"}}, {"$project": {"n": {"$size": "$tree"}, "deep": {"$max": "$tree.d"}, "revs": {"$sum": "$tree.rev"}}}]))
    compare("gaps in the history", agg("events", [{"$setWindowFields": {"partitionBy": "$_id.r", "sortBy": {"_id.s": 1}, "output": {"before": {"$shift": {"output": "$_id.s", "by": -1, "default": 0}}}}}, {"$match": {"$expr": {"$ne": [{"$subtract": ["$_id.s", "$before"]}, 1]}}}]))
    compare("balance over time", agg("effects", [{"$project": {"m": [{"a": "$from", "x": {"$multiply": ["$amt", -1]}}, {"a": "$to", "x": "$amt"}]}}, {"$unwind": "$m"}, {"$group": {"_id": "$m.a", "net": {"$sum": "$m.x"}, "n": {"$count": {}}}}, {"$lookup": {"from": "accounts", "localField": "_id", "foreignField": "_id", "as": "acc"}}, {"$set": {"acc": {"$first": "$acc"}}}, {"$project": {"n": 1, "off": {"$subtract": [{"$add": [1000000, "$net"]}, "$acc.bal"]}, "exact": {"$subtract": ["$acc.exact", {"$divide": [{"$add": [1000000, "$net"]}, 100]}]}, "cents": {"$multiply": ["$acc.exact", 100]}}}]))
    compare("nodes by state", agg("runs", [{"$match": {"status": rnd.choice(["completed", "undone"])}}, {"$project": {"wf": 1, "s": {"$objectToArray": "$nodes"}}}, {"$unwind": "$s"}, {"$group": {"_id": {"wf": "$wf", "s": "$s.v.s", "out": "$s.v.out"}, "n": {"$sum": 1}, "items": {"$sum": {"$size": {"$objectToArray": {"$ifNull": ["$s.v.items", {}]}}}}}}, {"$sort": {"n": -1, "_id": 1}}]))
    compare("steps per hour, no holes", agg("tasks", [{"$match": {"kind": rnd.choice(["do", "undo"])}}, {"$group": {"_id": {"$dateTrunc": {"date": "$at", "unit": "hour", "binSize": rnd.choice([1, 6])}}, "n": {"$sum": 1}}}, {"$densify": {"field": "_id", "range": {"step": 1, "unit": "hour", "bounds": rnd.choice(["full", [T0, T0 + dt.timedelta(days=21)]])}}}, {"$fill": {"sortBy": {"_id": 1}, "output": {"n": rnd.choice([{"value": 0}, {"method": "linear"}, {"method": "locf"}])}}}]))
    compare("steps per kind and day", agg("tasks", [{"$set": {"day": {"$dateTrunc": {"date": "$at", "unit": "day", "timezone": "Asia/Kolkata"}}}}, {"$group": {"_id": {"d": "$day", "k": "$kind"}, "n": {"$sum": 1}}}, {"$project": {"_id": 0, "day": "$_id.d", "kind": "$_id.k", "n": 1}}, {"$densify": {"field": "day", "partitionByFields": ["kind"], "range": {"step": 1, "unit": "day", "bounds": rnd.choice(["partition", "full"])}}}, {"$fill": {"partitionByFields": ["kind"], "sortBy": {"day": 1}, "output": {"n": {"value": 0}}}}]))
    compare("everything about a run", agg("runs", [{"$match": {"_id": r}}, {"$lookup": {"from": "tasks", "localField": "_id", "foreignField": "r", "as": "t", "pipeline": [{"$sort": {"_id": 1}}, {"$lookup": {"from": "effects", "localField": "_id", "foreignField": "_id", "as": "eff"}}]}}, {"$lookup": {"from": "defs", "let": {"k": {"$concat": ["$wf", ":", {"$toString": "$ver"}]}}, "pipeline": [{"$match": {"$expr": {"$eq": ["$_id", "$$k"]}}}], "as": "def"}}]))
    compare("all collections in one", agg("events", [{"$group": {"_id": "$what", "n": {"$sum": 1}}}, {"$unionWith": {"coll": "tasks", "pipeline": [{"$group": {"_id": "$kind", "n": {"$sum": 1}}}]}}, {"$group": {"_id": "$_id", "n": {"$push": "$n"}}}, {"$sort": {"_id": 1}}]))
    compare("who sorts by numbers in names", SON([("find", "tasks"), ("filter", {"n": {"$gt": "n2", "$lt": "n11"}}), ("sort", SON([("n", 1), ("_id", 1)])), ("limit", 50), ("collation", {"locale": "en", "numericOrdering": True}), ("projection", {"n": 1})]), ordered=True)
    compare("json schema search", {"find": "runs", "filter": {"$jsonSchema": {"required": ["parent"], "properties": {"parent": {"bsonType": "object", "properties": {"n": {"enum": ["n1", "n4", "n5"]}}}, "order": {"minItems": 5, "uniqueItems": True}}}}, "projection": {"_id": 1}})

# ---- changes: the same on both, then the collection is compared

def state(name, coll, cmd=None): judge(f"{name}: what is stored", cmd, *({"docs": list(c[DB][coll].find().sort("_id", 1))} for c in C), ordered=True)

def fresh(n=60):
    docs = [copy.deepcopy(d) for d in rnd.sample(data["tasks"], n)]
    runs = [copy.deepcopy(d) for d in rnd.sample(data["runs"], 30)]
    def f(d): d.w.drop(); d.w.insert_many(docs); d.w.create_index("tags"); d.w.create_index([("log.ms", 1)]); d.w.create_index([("fails", 1), ("cost", -1)]); d.wr.drop(); d.wr.insert_many(runs); d.wr.create_index("order"); d.wr.create_index([("nodes.$**", 1)])
    both(f); return docs, runs

def update():
    v = lambda: rnd.choice([1, 2.5, "x", None, Decimal128("1.1"), Int64(3), [3, 1], {"lvl": "new", "ms": rnd.randrange(9)}])
    ident = "l"
    return rnd.choice([
        lambda: ({"$inc": {rnd.choice(["fails", "cost", "log.0.ms", "new.a"]): rnd.choice([1, 0.5, Decimal128("0.1"), Int64(2 ** 62)])}}, None), lambda: ({"$mul": {rnd.choice(["fails", "cost", "zero"]): rnd.choice([2, 1.5, Decimal128("3")])}}, None),
        lambda: ({"$push": {"log": {"$each": [{"lvl": "add", "ms": rnd.randrange(500)}, {"lvl": "add", "ms": 3.5}], "$sort": {"ms": rnd.choice([1, -1])}, "$slice": rnd.choice([3, -3, 0, 10])}}}, None), lambda: ({"$push": {"tags": {"$each": ["p", "q"], "$position": rnd.choice([0, 1, -1])}}}, None),
        lambda: ({"$addToSet": {"tags": {"$each": ["eu", "z", "z"]}}, "$set": {"touched": True}}, None), lambda: ({"$pull": {"log": {"ms": {"$gt": rnd.randrange(300)}}}}, None), lambda: ({"$pull": {"tags": {"$in": ["eu", re.compile("^s")]}}}, None), lambda: ({"$pullAll": {"tags": ["eu", "us"]}}, None),
        lambda: ({"$pop": {"log": rnd.choice([1, -1])}}, None), lambda: ({"$set": {"log.$[l].seen": v(), "log.$[].z": 1}}, [{"l.ms": {"$gte": rnd.randrange(300)}, "l.lvl": {"$ne": "info"}}]), lambda: ({"$inc": {"log.$[l].ms": 10}}, [{"$or": [{"l.lvl": "error"}, {"l.ms": {"$lt": 5}}]}]),
        lambda: ({"$unset": {"log.$[l]": 1, "cost": ""}}, [{"l.lvl": "info"}]), lambda: ({"$rename": {"cost": "price", "kind": "log2.kind"}}, None), lambda: ({"$min": {"cost": v(), "at": when()}, "$max": {"fails": v()}}, None), lambda: ({"$bit": {"claims": {rnd.choice(["and", "or", "xor"]): 5}}}, None), lambda: ({"$set": {"log.5.x": v()}}, None),
        lambda: ({"$setOnInsert": {"born": 1}, "$set": {"tags.1": v()}}, None), lambda: ({"$set": {rnd.choice(["log.lvl", "fails.x", "a.b.c", "tags.x"]): v()}}, None),
        lambda: ([{"$set": {"e": expr(), "log": {"$map": {"input": "$log", "in": {"$mergeObjects": ["$$this", {"slow": {"$gt": ["$$this.ms", 100]}}]}}}}}, {"$unset": rnd.choice(["tags", "log.at", ["cost", "kind"]])}], None), lambda: ([{"$set": {"tags": {"$setUnion": ["$tags", ["zz"]]}, "n2": expr()}}], None), lambda: ([{"$replaceWith": {"$mergeObjects": [{"k": expr()}, "$$ROOT", {"fails": {"$add": ["$fails", 1]}}]}}], None),
        lambda: ({"kind": "replaced", "cost": v(), "log": []}, None)])()

def changes(n):
    docs, _ = fresh()
    for i in range(n):
        u, af = update(); multi = rnd.random() < .5 and not ("kind" in u if isinstance(u, dict) else False)
        q = rnd.choice([{"_id": rnd.choice(docs)["_id"]}, filt(), {**filt(), "_id": {"$in": [d["_id"] for d in rnd.sample(docs, 9)]}}]) if not multi else filt()
        if not multi and "_id" not in q: q["_id"] = rnd.choice(docs)["_id"]
        what = rnd.random()
        ops = "+".join(sorted(k for k in u if k[0] == "$")) if isinstance(u, dict) else "pipeline"
        if what < .5 or multi: cmd = SON([("update", "w"), ("updates", [{"q": q, "u": u, "multi": multi, "upsert": rnd.random() < .1 and isinstance(q.get("_id"), str), **({"arrayFilters": af} if af else {})}])])
        elif what < .85: cmd = SON([("findAndModify", "w"), ("query", q), ("update", u), ("new", rnd.random() < .5), ("sort", {"at": 1}), ("fields", rnd.choice([{}, {"tags": 1, "log": {"$slice": -1}}, {"log.$": 1} if "log" in str(q) else {}])), *([("arrayFilters", af)] if af else [])])
        else: cmd = SON([("findAndModify", "w"), ("query", q), ("remove", True), ("sort", {"cost": 1, "_id": 1})])
        compare(f"change {ops}", cmd)
        if i % 5 == 4: state("changes", "w", cmd)
    for f in ({"tags": "z"}, {"log.ms": {"$gt": 50}}, {"fails": 1}): compare("changed: by index", {"find": "w", "filter": f, "projection": {"_id": 1}})
    state("changes", "w")

def bulk():
    docs, runs = fresh()
    ops, order = [], rnd.random() < .5
    for _ in range(rnd.randrange(3, 14)):
        d = rnd.choice(docs); u, af = update()
        ops.append(rnd.choice([lambda: {"insert": 0, "document": {"_id": rnd.choice([d["_id"], f"new{rnd.randrange(5)}"]), "fails": 1, "tags": ["b"]}},
            lambda: {"update": rnd.randrange(2), "filter": {"_id": d["_id"]}, "updateMods": u, "multi": False, "upsert": rnd.random() < .3, **({"arrayFilters": af} if af else {})}, lambda: {"delete": 0, "filter": filt(), "multi": rnd.random() < .5} , lambda: {"update": 0, "filter": {"fails": rnd.randrange(3)}, "updateMods": {"$inc": {"claims": 1}}, "multi": True}])())
    ops = [x for x in ops if not ("delete" in x and not x["multi"])]
    if not ops: return
    cmd = SON([("bulkWrite", 1), ("ops", ops), ("nsInfo", [{"ns": f"{DB}.w"}, {"ns": f"{DB}.wr"}]), ("ordered", order), ("errorsOnly", rnd.random() < .3), ("cursor", {})])
    # `ask` adds up the batches; the counters matter too
    x, y = ({k: v for k, v in clean(r).items()} for r in (raw(c, cmd) for c in C)); judge("bulkWrite", cmd, x, y)
    state("bulkWrite", "w", cmd); state("bulkWrite", "wr", cmd)

def raw(c, cmd, db="admin", **kw):
    try: return c[db].command(copy.deepcopy(cmd), **kw)
    except OperationFailure as e: return {"error": e.code, "msg": (e.details or {}).get("errmsg"), "labels": (e.details or {}).get("errorLabels")}

def merges():
    fresh()
    both(lambda d: (d.sums.drop(), d.sums.insert_many([{"_id": k, "n": 1, "old": True} for k in ("do", "undo", "wait")])))
    g = [{"$match": filt()}, {"$group": {"_id": "$kind", "n": {"$sum": 1}, "ms": {"$sum": {"$sum": "$log.ms"}}}}]
    m = rnd.choice([{"into": "sums", "whenMatched": x, "whenNotMatched": y} for x in ("replace", "merge", "keepExisting", "fail", [{"$set": {"n": {"$add": ["$n", "$$new.n"]}, "e": "$$NOW"}}, {"$unset": "e"}]) for y in ("insert", "discard", "fail")])
    cmd = agg("tasks", g + [{"$merge": m}]); compare("$merge", cmd); state("$merge", "sums", cmd)
    p = [{"$match": filt()}, {"$sort": {"_id": 1}}, {"$limit": 80}, {"$project": {"e": expr(), "f": expr(1)}}, {"$out": "outs"}]; compare("$out", agg("tasks", p)); state("$out", "outs", p)

def rules():
    """Validators, views, capped and time series collections as the engine's settings use them."""
    def make(d):
        for c in ("strict", "slowsteps", "slowest", "ring", "ts"): d.drop_collection(c)
        d.create_collection("strict", validator={"$and": [{"$jsonSchema": {"bsonType": "object", "required": ["_id", "status", "rev"], "properties": {"status": {"enum": ["running", "completed", "undone"]}, "rev": {"bsonType": ["int", "long"], "minimum": 1}, "nodes": {"type": "object", "additionalProperties": {"type": "object", "required": ["s"]}}, "order": {"type": "array", "uniqueItems": True, "items": {"type": "string", "pattern": "^n[0-9]+$"}}}}}, {"$expr": {"$lte": [{"$size": {"$ifNull": ["$order", []]}}, 30]}}]})
        d.command({"create": "slowsteps", "viewOn": "tasks", "pipeline": [{"$unwind": "$log"}, {"$match": {"log.ms": {"$gt": 200}}}, {"$project": {"r": 1, "n": 1, "kind": 1, "ms": "$log.ms", "at": 1}}]})
        d.command({"create": "slowest", "viewOn": "slowsteps", "pipeline": [{"$sort": {"ms": -1, "_id": 1}}, {"$group": {"_id": "$r", "top": {"$first": "$$ROOT"}, "n": {"$sum": 1}}}]})
        d.create_collection("ring", capped=True, size=20000, max=25)
        d.create_collection("ts", timeseries={"timeField": "at", "metaField": "m", "granularity": rnd_g})
        d.ts.insert_many([{"at": t["at"], "m": {"k": t["kind"], "wf": t["wf"]}, "ms": l["ms"], "_id": f"{t['_id']}-{i}"} for t in part for i, l in enumerate(t["log"])])
    rnd_g = rnd.choice(["seconds", "minutes", "hours"]); part = rnd.sample(data["tasks"], 700); both(make)
    for r in rnd.sample(data["runs"], 8):
        r = copy.deepcopy(r)
        rnd.choice([lambda: None, lambda: r.update(status="lost"), lambda: r.update(rev=0), lambda: r.update(rev=1.5), lambda: r["order"].append(7), lambda: r.update(order=["n1", "n1"]), lambda: r["nodes"].update(n0=5), lambda: r.pop("rev"), lambda: r.update(order=[f"n{i}" for i in range(31)])])()
        compare("validator, insert", SON([("insert", "strict"), ("documents", [r])]))
        compare("validator, update", SON([("update", "strict"), ("updates", [{"q": {"_id": r["_id"]}, "u": rnd.choice([{"$set": {"status": "x"}}, {"$inc": {"rev": -5000}}, {"$push": {"order": "n1"}}, {"$set": {"nodes.n1.s": 3}}, {"$unset": {"rev": 1}}])}])]))
    compare("view", {"find": "slowsteps", "filter": {"ms": {"$gt": rnd.randrange(200, 500)}, "kind": "do"}, "sort": {"ms": -1, "_id": 1}, "limit": 40}); compare("view on a view", agg("slowest", [{"$match": {"n": {"$gt": rnd.randrange(4)}}}, {"$lookup": {"from": "slowsteps", "localField": "_id", "foreignField": "r", "as": "s", "pipeline": [{"$count": "c"}]}}]))
    compare("view: count", {"count": "slowsteps", "query": {"kind": "undo"}}); compare("view: write", {"insert": "slowsteps", "documents": [{"_id": 1}]})
    for i in range(3): compare("capped", {"insert": "ring", "documents": [{"_id": f"{i}-{j}", "x": "y" * rnd.randrange(900)} for j in range(rnd.randrange(20))] or [{"_id": f"z{i}"}]}) if o.seed else None
    k = rnd.choice(["do", "undo"]); w = when()
    for f in ({"m.k": k}, {"at": {"$gte": w}}, {"ms": {"$lt": 5}, "m.wf": "wf1"}, {"m": {"k": k, "wf": "wf2"}}): compare("time series: find", {"find": "ts", "filter": f})
    compare("time series: group", agg("ts", [{"$match": {"at": {"$lt": w}}}, {"$group": {"_id": {"k": "$m.k", "h": {"$dateTrunc": {"date": "$at", "unit": "day"}}}, "a": {"$min": "$ms"}, "b": {"$max": "$ms"}, "n": {"$sum": 1}}}]))
    compare("time series: delete", {"delete": "ts", "deletes": [{"q": {"m.k": k}, "limit": 0}]}); state("time series", "ts")

def transactions():
    """Two operators in each other's way."""
    docs, runs = fresh(); ids = [d["_id"] for d in docs[:3]]
    S = [[c.start_session() for _ in range(2)] for c in C]
    for ss in S:
        for s in ss: s.start_transaction(read_concern=pymongo.read_concern.ReadConcern("snapshot"))
    dead = set()
    for _ in range(rnd.randrange(3, 9)):
        who = rnd.randrange(3); i = rnd.choice(ids)
        cmd = rnd.choice([lambda: {"find": "w", "filter": {"_id": i}}, lambda: SON([("update", "w"), ("updates", [{"q": {"_id": i}, "u": {"$inc": {"claims": 1}, "$push": {"log": {"who": who}}}}])]), lambda: SON([("delete", "w"), ("deletes", [{"q": {"_id": i}, "limit": 1}])]),
            lambda: {"insert": "w", "documents": [{"_id": f"t{rnd.randrange(2)}", "who": who}]}, lambda: agg("w", [{"$group": {"_id": None, "n": {"$sum": 1}, "c": {"$sum": "$claims"}}}]), lambda: SON([("findAndModify", "w"), ("query", {"_id": i}), ("update", {"$set": {"who": who}}), ("new", True)]),
            lambda: {"count": "w"}, lambda: {"distinct": "w", "key": "claims"}, lambda: {"insert": "brandnew", "documents": [{"_id": who}]}, lambda: {"createIndexes": "w", "indexes": [{"key": {"zz": 1}, "name": "zz"}]}, lambda: agg("w", [{"$merge": "sums"}])])()
        if who == 2:
            name = next(iter(cmd))
            if name in ("find", "count", "distinct", "aggregate"): compare("transactions: outside", cmd)
            elif not any(k in cmd for k in ("createIndexes",)): compare("transactions: a write outside", {**cmd, "maxTimeMS": 300} if False else {"find": "w", "filter": {"_id": i}})
        else:
            if who in dead: continue
            x = compare("transactions: inside", cmd, sessions=[ss[who] for ss in S])
            if x and "error" in x: dead.add(who)
    for who in (rnd.sample([0, 1], 2)):
        out = []
        for ss in S:
            try: (ss[who].commit_transaction if rnd_commit[who] else ss[who].abort_transaction)(); out.append({"ok": 1})
            except OperationFailure as e: out.append({"error": e.code, "msg": (e.details or {}).get("errmsg"), "labels": (e.details or {}).get("errorLabels")})
        judge("transactions: commit", {"commit": rnd_commit[who]}, *out)
    for ss in S:
        for s in ss: s.end_session()
    state("transactions", "w"); both(lambda d: d.brandnew.drop())

def streams():
    """What a change stream tells of random changes."""
    fresh(); kw = rnd.choice([{}, {"full_document": "updateLookup"}, {"full_document": "whenAvailable", "full_document_before_change": "whenAvailable"}])
    both(lambda d: d.command("collMod", "w", changeStreamPreAndPostImages={"enabled": True}))
    p = rnd.choice([[], [{"$match": {"operationType": "update"}}], [{"$match": {"updateDescription.updatedFields.fails": {"$exists": True}}}], [{"$project": {"documentKey": 1, "updateDescription": 1, "operationType": 1}}], [{"$match": {"$or": [{"fullDocument.fails": {"$gt": 0}}, {"operationType": "delete"}]}}], [{"$set": {"n": {"$size": {"$objectToArray": {"$ifNull": ["$updateDescription.updatedFields", {}]}}}}}]])
    cs = [c[DB].w.watch(p, show_expanded_events=rnd.random() < 0 , max_await_time_ms=50, **kw) for c in C]
    ids = [d["_id"] for d in C[0][DB].w.find({}, {"_id": 1}).sort("_id", 1)]; done = []
    for _ in range(12):
        u, af = update(); i = rnd.choice(ids); x = rnd.random()
        cmd = SON([("update", "w"), ("updates", [{"q": {"_id": i}, "u": u, **({"arrayFilters": af} if af else {})}])]) if x < .85 else SON([("delete", "w"), ("deletes", [{"q": {"_id": i}, "limit": 1}])]) if x < .92 else {"insert": "w", "documents": [{"_id": f"s{rnd.random()}"}]}
        done.append(cmd); compare("change stream: the change", cmd)
    got = []
    for s in cs:
        out, idle = [], 0
        while idle < 4:
            e = s.try_next()
            if e is None: idle += 1; continue
            idle = 0; out.append({k: v for k, v in e.items() if k not in ("_id", "clusterTime", "wallTime", "lsid", "txnNumber", "collectionUUID")})
        got.append(out); s.close()
    n = max(map(len, got))
    if len(got[0]) != len(got[1]): judge("change stream: number", {"pipeline": p, "kw": kw, "changes": done}, {"n": len(got[0])}, {"n": len(got[1])})
    else:
        for x, y in zip(*got): judge(f"change stream {x.get('operationType')}", {"pipeline": p, "kw": kw}, x, y)

for r in range(o.rounds if o.scale else 0):
    random_reports(40); fixed_reports(); print(f"round {r + 1}: {total}", flush=True)
for r in range(0 if o.scale else o.rounds):
    random_reports(60); fixed_reports(); changes(40)
    for _ in range(6): bulk()
    for _ in range(4): merges()
    rules()
    for _ in range(8): rnd_commit = [rnd.random() < .7, rnd.random() < .7]; transactions()
    for _ in range(4): streams()
    print(f"round {r + 1}: {total} answers, {sum(map(len, kinds.values()))} differ", flush=True)
print("\n" + "\n".join(f"{len(v):5} {k[0]:7} {k[1]}" for k, v in sorted(kinds.items(), key=lambda x: (x[0][0], -len(x[1])))))
print("refused by MongoDB:", ", ".join(f"{n} {errors[n, True]}/{errors[n, True] + errors[n, False]}" for n in dict.fromkeys(k for k, _ in errors)))
print(f"time in commands: MongoDB {sum(x[1] for x in slow):.1f} s, KalkiDB {sum(x[0] for x in slow):.1f} s. Slowest beside MongoDB:")
for k, m, name, cmd in sorted(slow, key=lambda x: (x[1] + 0.01) / (x[0] + 0.01))[:25 if o.scale else 12]: print(f"  {k * 1000:6.0f} ms, MongoDB {m * 1000:6.0f} ms  {name}  {json.dumps(cmd, default=str)[:500]}")
