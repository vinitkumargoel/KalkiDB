"""What the second fifteen applications (tests/apps) found, by cause: dates, numbers and indexes, plans, joins, stages, updates, feeds, rights, transactions, regular
expressions and what a cluster does with zones and shard keys."""
import datetime
import time
import uuid

from bson import Binary, Code, Decimal128, Int64, MaxKey, MinKey
from bson.son import SON
from cases._make import adm, agg, modules, no, rows
from lib import Ref
from pymongo.errors import PyMongoError

LISTS, area = modules()
expr, _ = area("Expression operators")
stage, _ = area("Aggregation stages")
windows, _ = area("Window functions")
index, _ = area("Index types and options")
other, _ = area("Other commands")
kind, _ = area("Collection types, validation and collation")
query, _ = area("Query and projection operators")
crud, _ = area("Reading and writing")
update, _ = area("Update operators")
large, _ = area("Large features and tools", on="replset")
shard, _ = area("Large features and tools", on="sharded")
role, _ = area("Users and security", on="auth")

D = Decimal128
at = lambda s: datetime.datetime.fromisoformat(s)
maybe = lambda cmd, **more: {"run": cmd, "fails": "maybe", **more}
one = lambda e: agg({"$limit": 1}, {"$project": {"r": e}})
put = lambda *d, on="c": {"insert": on, "documents": list(d)}
mod = lambda u, q=None, **more: {"update": "c", "updates": [{"q": q or {}, "u": u, **more}]}
make = lambda key, name="i", **o: {"createIndexes": "c", "indexes": [{"key": key, "name": name, **o}]}
BY = {"sort": {"_id": 1}}
ONE = {"c": [{"_id": 1}]}

# ---------------------------------------------------------------- dates: zones that gave up changing their clocks, times that a clock skips or shows twice

PLACES = {"America/Mexico_City": "2022-10-30", "America/Phoenix": "1967-10-29", "America/Cancun": "2015-02-01", "America/Regina": "1960-04-24", "Asia/Kolkata": "1945-10-15", "Europe/Moscow": "2014-10-26", "Asia/Tehran": "2022-09-21",
          "America/Santiago": "2026-04-04", "Pacific/Easter": "2026-04-04", "Australia/Hobart": "2026-04-05", "America/New_York": "2026-11-01", "Europe/Dublin": "2026-10-25", "Africa/Casablanca": "2026-02-15", "Pacific/Apia": "2011-12-31", "Europe/London": "2027-03-28"}
for zone, day in PLACES.items():
    y, m, d = map(int, day.split("-"))
    hours = [(h, half) for h in (0, 1, 2, 3, 21, 23) for half in (0, 30)]
    expr("$dateFromParts", f"every hour of the day on which the clocks change, {zone}", one([{"$dateFromParts": {"year": y, "month": m, "day": d, "hour": h, "minute": n, "timezone": zone}} for h, n in hours]), setup=ONE)
    expr("$dateFromString", f"every hour of the day on which the clocks change, {zone}", one([{"$dateFromString": {"dateString": f"{day}T{h:02}:{n:02}:00", "timezone": zone}} for h, n in hours]), setup=ONE)
    noon = at(day + "T12:00:00")
    expr("$dateTrunc", f"around a change of the clocks, {zone}", one([{"$dateTrunc": {"date": noon + datetime.timedelta(hours=h), "unit": u, "timezone": zone}} for h in (-30, -9, -5, 0, 7, 30, 96) for u in ("hour", "day", "week", "month")]), setup=ONE)
    expr("$dateToString", f"around a change of the clocks, {zone}", one([{"$dateToString": {"date": noon + datetime.timedelta(hours=h), "timezone": zone, "format": "%Y-%m-%d %H:%M %z"}} for h in range(-30, 31, 3)]), setup=ONE)
    for op, sign in (("$dateAdd", 1), ("$dateSubtract", -1)):
        expr(op, f"to a time on the day of a change, {zone}", one([{op: {"startDate": {op: {"startDate": noon + datetime.timedelta(minutes=30 * k), "unit": u, "amount": -n, "timezone": "UTC"}}, "unit": u, "amount": n, "timezone": zone}} for k in range(-24, 25, 2) for u, n in (("day", 1), ("week", 6), ("month", 6))]), setup=ONE)

# ---------------------------------------------------------------- numbers: NaN, long decimals, the sign of zero, which of two equal numbers is kept

NUMBERS = [D("NaN"), float("nan"), D("-1"), 2, 2.0, D("1E+300"), D("1E-6100"), D("1E+6000"), D("0.00"), -0.0, Int64(5), D("-Infinity"), float("inf"), None, "x", [1, D("NaN")]]
crud("distinct", "numbers of all sizes, by an index", make({"n": 1, "m": 1}), *[{"run": {"distinct": "c", "key": k, "query": {"n": q}}, "only": ["values"], "sets": ["values"]} for k in ("n", "m") for q in ({"$lte": 0}, {"$lt": 3}, {"$gt": 0}, {"$gte": D("1E+300")}, {"$eq": D("NaN")}, {"$exists": True})],
     setup={"c": [{"_id": i, "n": n, "m": f"m{i % 7}"} for i, n in enumerate(NUMBERS)]})
crud("distinct", "a sparse index and documents it leaves out", make({"g": 1, "r": -1}, sparse=True), *[{"distinct": "c", "key": "g", "query": q} for q in ({"g": {"$exists": True}}, {}, {"g": {"$ne": None}}, {"r": {"$gt": 0}})],
     setup={"c": [{"_id": 1, "g": "a", "r": 1}, {"_id": 2, "r": 2}, {"_id": 3, "g": None, "r": 3}, {"_id": 4}]})
FIVES = [{"_id": 1, "n": Int64(5)}, {"_id": 2, "n": D("5")}, {"_id": 3, "n": [5]}, {"_id": 4, "n": 7.0}, {"_id": 5, "n": 5}, {"_id": 6, "n": "5"}, {"_id": 7}]
for t in ("int", "long", "double", "decimal", "number", ["int", "string"], 16):
    index("Partial", f"for one type of number: {t}", make({"n": 1}, partialFilterExpression={"n": {"$type": t}}), *[{"run": {"find": "c", "filter": {"n": q}}, "unordered": True} for q in (5, D("5"), 7, {"$in": [5, 7]}, {"$gt": 4}, {"$type": "number"}, {"$type": t})],
          {"update": "c", "updates": [{"q": {"n": 7}, "u": {"$set": {"seen": 1}}, "upsert": True}]}, {"count": "c", "query": {}}, {"delete": "c", "deletes": [{"q": {"n": 5}, "limit": 0}]}, setup={"c": FIVES})
ZERO = {"_id": 1, "zero": D("0.00"), "list": [1], "x": 0.3, "i": 0, "n": -4, "d": -3.5}
SAME = {"max": {"$max": [0, "$zero"]}, "min": {"$min": [D("0"), "$zero"]}, "max2": {"$max": ["$zero", 0]}, "union": {"$setUnion": [[D("1.0")], "$list"]}, "both": {"$setIntersection": [[D("1.0")], "$list"]}, "less": {"$setDifference": [[D("1.0"), 2], "$list"]},
        "sum": {"$sum": [0.1, "$x", 0.2]}, "add": {"$add": [0.1, "$x", 0.2]}, "sign": {"$multiply": ["$i", "$n", "$d"]}, "sign2": {"$multiply": ["$i", "$n", 4.0]}, "if": {"$ifNull": ["$gone", D("0.0")]}}
expr("$max", "a constant and a field that are equal: which one is stored, by each way to write",
     {**mod([{"$set": SAME}])}, {"find": "c"}, {"delete": "c", "deletes": [{"q": {}, "limit": 0}]}, put(ZERO), {"findAndModify": "c", "query": {}, "update": [{"$set": SAME}], "new": True}, {"delete": "c", "deletes": [{"q": {}, "limit": 0}]}, put(ZERO),
     agg({"$merge": {"into": "c", "whenMatched": [{"$set": SAME}]}}), agg({"$set": SAME}), setup={"c": [ZERO]})

# ---------------------------------------------------------------- windows (MongoDB finds nothing for the later of two days whose range ends on the same last day of a month: not compared)

WHEN = ["2023-01-30T20:00:00", "2023-01-31T08:00:00", "2023-02-28T07:00:00", "2023-02-28T12:00:00", "2023-02-28T21:00:00", "2023-03-31T01:00:00", "2023-05-31T05:00:00"]
for unit, r in (("month", [0, 1]), ("month", [-1, 0]), ("month", [-1, 1]), ("quarter", [0, 1]), ("year", [-1, 0])):
    windows("$sum", f"a range of {r} {unit}s from days that shorter months lack", agg({"$setWindowFields": {"sortBy": {"t": 1}, "output": {"n": {"$sum": 1, "window": {"range": r, "unit": unit}}}}}, {"$sort": {"_id": 1}}), setup={"c": [{"_id": i, "t": at(t)} for i, t in enumerate(WHEN) if unit != "month" or r[1] == 0 or i != 1]})
for w in ([5, 6], [-6, -5], [1, 2], [0, 0]):
    windows("$sum", f"a value with an error, windows of {w}", maybe(agg({"$setWindowFields": {"sortBy": {"_id": 1}, "output": {"x": {"$sum": {"$first": "$v"}, "window": {"documents": w}}}}})), fails="maybe", setup={"c": [{"_id": 1, "v": 5}, {"_id": 2, "v": 6}]})

# ---------------------------------------------------------------- the place of a field that is taken away and set again

for name, p in {"was there": [{"$set": {"prev": "$nothing"}}, {"$set": {"prev": 9}}], "is new": [{"$set": {"q": "$nothing", "r": 1}}, {"$set": {"q": 2}}], "is nested": [{"$set": {"o.x": "$$REMOVE"}}, {"$set": {"o.x": 9}}],
                "is taken by $project": [{"$project": {"prev": "$$REMOVE", "body": 1}}, {"$set": {"a": 1, "prev.b": 2}}], "is taken by $unset": [{"$unset": "prev"}, {"$set": {"prev": 9}}], "stands before a $match on another": [{"$lookup": {"from": "c", "localField": "body", "foreignField": "_id", "as": "l"}}, {"$project": {"x": {"$size": "$l"}, "y": {"$add": ["$body", 1]}}}, {"$match": {"x": {"$gte": 0}}}]}.items():
    writes = [] if name.startswith("stands") else [mod(p), {"find": "c"}]
    stage("$set", f"the place of a field that {name}", agg(*p), *writes, setup={"c": [{"_id": 1, "prev": 2, "body": 3, "o": {"x": 1, "y": 2}}]})

# ---------------------------------------------------------------- indexes and sorts on places in lists

BAGS = {"_id": 1, "bags": [{"id": "main", "items": [{"uid": "a", "qty": 1}, {"uid": "b", "qty": 2}]}, {"id": "stash", "items": [{"uid": "c", "qty": 3}]}]}
NEST = [{"a": [[1, 2]], "b": [1]}, {"a": [None], "b": [-1, 2]}, {"a": [[["x"], [1]]]}, {"a": [{"b": [1, 2]}]}, {"a": [{"b": 1}, {"b": [2]}], "b": 3}, {"a": {"0": [1, 2]}, "b": [4]}, {"a": [1, 2]}, {"a": []}, BAGS]
for key in ({"a.0": 1, "b": 1}, {"a.0.b": 1, "a": 1}, {"a.b": 1, "a.0.b": 1}, {"b": 1, "a.0": 1}, {"a.0": "hashed"}, {"a.0.b": "hashed", "b": 1}, {"bags.0.items.uid": 1, "bags.id": 1}, {"bags.items.qty": 1, "bags.0.items.0.qty": 1}, {"bags.0.items.0.uid": 1, "bags.1.items.0.uid": 1}):
    index("Multikey (arrays)", f"which lists an index on {key} takes", make(key), *[maybe(put({**d, "_id": i})) for i, d in enumerate(NEST)], {"run": {"find": "c", "hint": "i"}, "unordered": True}, fails="maybe")
crud("find", "sorts by places in lists", *[maybe({"find": "c", "sort": SON(s)}) for s in ([("bags.0.items.qty", 1), ("bags.id", 1)], [("bags.items.qty", -1), ("bags.0.items.0.qty", 1)], [("a.0", 1), ("b", 1), ("_id", 1)], [("a.b", -1), ("_id", 1)], [("a.0.b", 1), ("a", 1)])], fails="maybe", setup={"c": [{**d, "_id": i} for i, d in enumerate(NEST)]})

for name, (u, f) in {"by number and by filter": ({"$set": {"bags.$[].items.0.new": True, "bags.$[b].items.$[i].qty": 9}}, [{"b.id": "main"}, {"i.uid": "b"}]), "with a mistake about a number beside it": ({"$set": {"bags.$[].items.0.new": True}, "$inc": {"bags.$[b].items.$[].uid": 1}}, [{"b.id": "main"}]),
                     "where nothing fits the filter": ({"$set": {"bags.$[].items.$[i].qty": 8, "bags.$[b].items.$[i].qty": 9}}, [{"b.id": "main"}, {"i.uid": "none"}]), "where something fits both": ({"$set": {"bags.$[].items.$[i].qty": 8, "bags.$[b].items.$[i].qty": 9}}, [{"b.id": "main"}, {"i.uid": "a"}]),
                     "a $ below a filter that takes nothing": ({"$set": {"bags.$[b].items.$.qty": 9}}, [{"b.id": "none"}]), "a $ below a filter that takes one": ({"$set": {"bags.$[b].items.$.qty": 9}}, [{"b.id": "main"}]), "a filter with an empty $all": ({"$set": {"bags.$[b].x": 2}}, [{"b": {"$all": []}}])}.items():
    update("$[name] (filtered)", f"two paths in a list of lists: {name}", maybe(mod(u, {"_id": 1}, arrayFilters=f)), fails="maybe", setup={"c": [BAGS]})
for name, (q, u) in {"filter and update": ({"$bad": 1}, {"$set": {"n": 1}, "$inc": {"n": 1}}), "two paths that meet": ({}, {"$set": {"a.b": 1, "a": 2}, "$bad": {"x": 1}}), "wrong path and wrong number": ({}, {"$inc": {"a..b": 1}, "$push": {"n": {"$slice": 1}}}), "sort with multi": ({"$or": 5}, {"$set": {}})}.items():
    update("$set", f"two mistakes in one update, {name}", maybe(mod(u, q)), maybe(mod(u, q, upsert=True)), {"count": "c"}, fails="maybe", setup=ONE)
crud("update", "sort with multi in a later statement", maybe({"update": "c", "updates": [{"q": {"_id": 1}, "u": {"$set": {"x": 1}}}, {"q": {"_id": 2}, "u": {"$set": {"x": 1}}, "multi": True, "sort": {"_id": 1}}]}), fails="maybe", setup={"c": rows(3)})
crud("findAndModify", "a positional projection beside $expr", *[maybe({"findAndModify": "c", "query": q, "update": {"$set": {"x": 1}}, "fields": {"g.$": 1}}) for q in ({"$expr": {"$eq": ["$_id", 1]}}, {"$expr": {"$eq": ["$_id", 1]}, "g": 1}, {"$expr": True, "g": 2}, {"$or": [{"$expr": True}], "g": 1}, {"_id": 2})], fails="maybe", setup={"c": [{"_id": 1, "g": [1, 2]}, {"_id": 2}]})
crud("bulkWrite", "`constants` of an update and `let` of the command", adm("bulkWrite", ops=[{"update": 0, "filter": {"_id": 1}, "updateMods": [{"$set": {"x": "$$k"}}], "constants": {"k": 3}}, {"delete": 0, "filter": {"$expr": {"$eq": ["$_id", "$$k"]}}}], nsInfo=[{"ns": "@db.c"}], let={"k": 5}), setup={"c": [{"_id": 1}, {"_id": 3}, {"_id": 5}]})


def again(x, ordered, ids):
    """The same bulkWrite twice: which operation each line of the answers is about."""
    c = {"bulkWrite": 1, "ops": [{"insert": 0, "document": {"_id": i}} for i in ids], "nsInfo": [{"ns": x.name + ".c"}], "ordered": ordered, "lsid": {"id": Binary(uuid.uuid4().bytes, 4)}, "txnNumber": Int64(1), "$db": "admin"}
    return [[(d["idx"], d["ok"], d.get("code")) for d in x.run(c)["cursor"]["firstBatch"]] for _ in range(2)]


for ordered, ids in ((False, (2, 1, 3)), (False, (1, 1, 2)), (True, (4, 5, 4, 6))):
    large("Retryable writes", f"a bulkWrite of {ids} sent again, {'' if ordered else 'not '}ordered", lambda x, o=ordered, i=ids: again(x, o, i))

# ---------------------------------------------------------------- plans: the answers, and that few documents are read


def reads(x, cmd, most, coll="c"):
    """What a command finds, and whether it reads no more than `most` documents and keys on the way."""
    r = x.db.command(SON(cmd))
    r = r["cursor"]["firstBatch"] if "cursor" in r else r["n"]
    docs = keys = 0

    def go(e):
        nonlocal docs, keys
        if isinstance(e, dict):
            if "totalDocsExamined" in e:
                docs, keys = max(docs, e["totalDocsExamined"]), max(keys, e["totalKeysExamined"])
            for v in e.values():
                go(v)
        elif isinstance(e, list):
            for v in e:
                go(v)
    go(x.db.command(SON([("explain", SON(cmd)), ("verbosity", "executionStats")])))
    return r, docs <= most or f"{docs} documents", keys <= 3 * most or f"{keys} keys"


def plans(feature, name, docs, indexes, cases, area=query):
    """Each case is a command and how many documents it may read."""
    def f(x):
        x.db.c.insert_many(docs())
        for key, o in indexes:
            x.db.c.create_index(list(key.items()), **o)
        return {what: reads(x, cmd, most) for what, (cmd, most) in cases.items()}
    area(feature, name, f, timeout=120)


L = "abcd"
page = {"sort": {"at": -1}, "limit": 25}
seek = lambda f, **o: {"find": "c", "filter": f, "projection": {"_id": 1}, "batchSize": 1000, **o}
plans("$or", "branches that each have an index with the order of the sort", lambda: [{"_id": i, "state": "queued" if i % 9 else "running", "prio": i % 3, "lease": i % 100, "box": 1, "labels": [L[i % 4], "z"], "at": i} for i in range(6000)],
      [({"state": 1, "prio": -1, "_id": 1}, {}), ({"box": 1, "labels": 1, "at": -1}, {})],
      {"the next job": (seek({"$or": [{"state": "queued"}, {"state": "running", "lease": {"$lt": 50}}]}, sort=SON([("prio", -1), ("_id", 1)]), limit=1), 200), "labels $in": (seek({"box": 1, "labels": {"$in": ["a", "b"]}}, **page), 200), "labels $or": (seek({"box": 1, "$or": [{"labels": "a"}, {"labels": "b"}]}, **page), 200)})
plans("$expr", "in a branch of $or, and a narrower condition in all branches", lambda: [{"_id": i, "camp": i % 600, "buf": [{"ms": i % 3000}, {"ms": 5}], "dev": i % 4, "s": i % 7} for i in range(6000)], [({"camp": 1}, {}), ({"buf.ms": 1}, {})],
      {"$expr in a branch": (seek({"$or": [{"camp": 9}, {"$expr": {"$eq": ["$camp", 7]}}]}, sort={"_id": 1}), 100), "shared by the branches": (seek({"buf.ms": {"$gt": 10}, "$or": [{"buf.ms": {"$gt": 2950}, "dev": 1}, {"buf.ms": {"$gt": 2950}, "s": 2}]}, sort=SON([("s", 1), ("_id", 1)]), limit=10), 300)})
plans("Wildcard", "for a place in an array", lambda: [{"_id": i, "freq": [{"n": i % 7}, {"n": i}], "o": {"1": {"n": i}}} for i in range(3000)], [({"freq.$**": 1}, {})],
      {"the second": (seek({"freq.1.n": 777}), 20), "the first": (seek({"freq.0.n": 3}, sort={"_id": 1}, limit=5), 3000), "a third": (seek({"freq.2.n": 777}), 20), "any": (seek({"freq.n": 777}), 20)}, area=index)
plans("$nor", "null, and conditions that nothing can meet", lambda: [{"_id": i, "box": 1, "held": i % 3 == 0, "at": i, **({} if i % 1000 else {"snooze": i})} for i in range(4000)], [({"snooze": 1}, {"sparse": True}), ({"box": 1, "at": 1}, {})],
      {"$nor null": (seek({"box": 1, "$nor": [{"snooze": None}]}, sort={"_id": 1}), 50), "$nor missing": (seek({"box": 1, "$nor": [{"snooze": {"$exists": False}}]}, sort={"_id": 1}), 4000), "$nor of two": (seek({"box": 1, "$nor": [{"snooze": None}, {"x": 1}]}, sort={"_id": 1}), 50),
       "held and not held": (seek({"box": 1, "held": True, "$and": [{"held": {"$ne": True}}]}), 4000), "x and $nor x": (seek({"box": 1, "held": True, "$nor": [{"held": True}]}), 4000), "$in without it": (seek({"box": 1, "held": {"$in": [True], "$nin": [True]}}), 4000)})
plans("count", "of what a partial index holds", lambda: [{"_id": i, "box": 1, "read": i % 4 > 0, "at": i} for i in range(4000)], [({"box": 1, "at": -1}, {"partialFilterExpression": {"read": False}})],
      {"count": ({"count": "c", "query": {"box": 1, "read": False}}, 1100), "$group": (agg({"$match": {"box": 1, "read": False}}, {"$group": {"_id": None, "n": {"$sum": 1}}}), 1100), "of another half": ({"count": "c", "query": {"box": 1, "read": True}}, 4000)}, area=crud)
SHAPE = lambda x, y, s: {"type": "Polygon", "coordinates": [[[x, y], [x + s, y], [x + s, y + s], [x, y + s], [x, y]]]}
plans("2dsphere", "areas that have many keys: each is read once", lambda: [{"_id": i, "a": SHAPE(10 + i % 40 * .02, 50 + i // 40 * .02, .05)} for i in range(1600)], [({"a": "2dsphere"}, {})],
      {"$geoIntersects": ({"count": "c", "query": {"a": {"$geoIntersects": {"$geometry": SHAPE(10.1, 50.1, .2)}}}}, 1200), "$geoWithin": (seek({"a": {"$geoWithin": {"$centerSphere": [[10.4, 50.4], .002]}}}, sort={"_id": 1}), 400)}, area=index)
plans("$in", "many values spread over an index", lambda: [{"_id": i, "k": f"B{i:05}"} for i in range(20000)], [({"k": 1}, {})], {"2,000 values": ({"count": "c", "query": {"k": {"$in": [f"B{i:05}" for i in range(0, 20000, 10)]}}}, 2100)})

# ---------------------------------------------------------------- filters behind renamed fields and joins, and joins that read all of it for each document


def sales(x):
    x.db.sales.insert_many([{"_id": i, "c": {"ck": i % 500}, "store": i % 50, "q": i % 97} for i in range(5000)])
    x.db.sales.create_index("c.ck")
    x.db.sales.create_index("store")
    x.db.people.insert_many([{"_id": i, "seg": i % 50, "to": f"{i:024x}"} for i in range(500)])
    x.db.create_collection("v", viewOn="sales", pipeline=[{"$project": {"customer": "$c.ck", "q": 1}}])
    x.db.create_collection("all", viewOn="v", pipeline=[{"$unionWith": "people"}])
    n, join = {"$count": "n"}, [{"$lookup": {"from": "people", "localField": "c.ck", "foreignField": "_id", "as": "p"}}, {"$unwind": "$p"}]
    grouped = [{"$match": {"_id": {"$lt": 500}}}, {"$group": {"_id": "$store", "n": {"$sum": 1}}}]
    from_let = lambda e: agg({"$match": {"_id": {"$lt": 5}}}, {"$lookup": {"from": "people", "let": {"n": "$_id", "l": ["$_id", 7]}, "pipeline": [{"$match": {"$expr": e}}, {"$project": {"seg": 1}}, {"$sort": {"_id": 1}}], "as": "x"}}, {"$sort": {"_id": 1}}, on="sales")
    out = {"$set of a nested one": reads(x, agg({"$set": {"customer": "$c.ck"}}, {"$match": {"customer": 7}}, n, on="sales"), 50), "$or on a view": reads(x, agg({"$match": {"$or": [{"customer": 7}, {"customer": 9}]}}, n, on="v"), 50),
           "behind a $group": reads(x, agg({"$group": {"_id": {"s": "$store", "q": "$q"}, "n": {"$sum": 1}}}, {"$set": {"store": "$_id.s"}}, {"$match": {"store": 7}}, n, on="sales"), 200), "one $match for both sides": reads(x, agg(*join, {"$match": {"p.seg": 5, "store": 5}}, n, on="sales"), 300)}
    for name, cmd in {"behind $unionWith": agg({"$match": {"customer": 7}}, n, on="all"), "$lookup into such a view": agg({"$limit": 5}, {"$lookup": {"from": "v", "localField": "seg", "foreignField": "customer", "as": "x"}}, {"$project": {"n": {"$size": "$x"}}}, on="people"),
                      "a subquery with let at its end": agg({"$match": {"_id": {"$lt": 60}}}, {"$lookup": {"from": "sales", "let": {"s": "$_id"}, "pipeline": [*grouped, {"$match": {"$expr": {"$eq": ["$_id", "$$s"]}}}], "as": "x"}}, {"$sort": {"_id": 1}}, on="people"),
                      "computed $eq": from_let({"$eq": ["$_id", {"$add": ["$$n", 1]}]}), "computed $in": from_let({"$in": ["$_id", {"$ifNull": ["$$l", []]}]}), "computed $lt": from_let({"$lt": ["$_id", {"$multiply": ["$$n", 2]}]}), "computed and missing": from_let({"$eq": ["$_id", {"$getField": {"field": "k", "input": "$$n"}}]})}.items():
        out[name] = x.db.command(cmd)["cursor"]["firstBatch"]
    return out


stage("$lookup", "filters pass renamed fields and joins", sales, timeout=120)
for f in ("from", "from.lot", "d", "_id", "k"):
    stage("$graphLookup", f"depthField {f}, also where the links are", maybe(agg({"$match": {"_id": 1}}, {"$graphLookup": {"from": "c", "startWith": "$k", "connectFromField": "from.lot", "connectToField": "k", "as": "r", "depthField": f}}, {"$project": {"found": {"$size": "$r"}}})), fails="maybe",
          setup={"c": [{"_id": 1, "k": "a", "from": {"lot": "b"}}, {"_id": 2, "k": "b", "from": {"lot": "c"}}, {"_id": 3, "k": "c"}, {"_id": 4, "k": "a"}]})
LONG = [s for i in range(60) for s in ({"$set": {"a": {"$add": [{"$ifNull": ["$a", 0]}, "$q", i]}}}, {"$unset": "b"}, {"$set": {f"t{i}": "$a"}})]
stage("$set", "a long pipeline that uses little of what it computes", agg(*LONG, {"$group": {"_id": None, "x": {"$sum": "$a"}, "y": {"$sum": "$t3"}}}), agg(*LONG, {"$project": {"a": 1, "t58": 1}}, {"$sort": {"_id": 1}}, {"$limit": 5}), agg(*LONG[:9], {"$sort": {"_id": 1}}), setup={"c": rows(50, lambda i: {"q": i % 9, "b": i})})
BIG = [{"_id": i, "share": ["x", "y", None][: i % 4], "o": {"l": [{"k": i}, 5]}, "pad": {"p": "x" * 200, "q": list(range(30))}} for i in range(20)]
for name, p in {"counted": [{"$unwind": "$share"}, {"$count": "n"}], "grouped": [{"$unwind": "$share"}, {"$group": {"_id": "$share", "n": {"$sum": 1}}}, {"$sort": {"_id": 1}}], "whole": [{"$unwind": "$share"}, {"$sort": {"_id": 1, "share": 1}}, {"$limit": 9}], "empty kept": [{"$unwind": {"path": "$share", "includeArrayIndex": "at", "preserveNullAndEmptyArrays": True}}, {"$project": {"share": 1, "at": 1}}, {"$sort": {"_id": 1, "at": 1}}],
                "another field": [{"$unwind": "$o.l"}, {"$project": {"o": 1, "share": 1}}, {"$sort": {"_id": 1, "o.l": 1}}], "two": [{"$unwind": "$share"}, {"$unwind": "$o.l"}, {"$match": {"o.l": 5}}, {"$group": {"_id": "$share", "s": {"$sum": "$o.l"}}}, {"$sort": {"_id": 1}}]}.items():
    stage("$unwind", f"large documents, {name}", agg(*p), setup={"c": BIG})

# ---------------------------------------------------------------- views

HOMES = {"homes": {"docs": [{"_id": 1, "price": 10, "at": {"type": "Point", "coordinates": [1, 1]}}, {"_id": 2, "price": 99, "at": {"type": "Point", "coordinates": [2, 2]}}, {"_id": 3, "price": 50, "status": "draft", "at": {"type": "Point", "coordinates": [2, 2]}}], "indexes": [{"key": {"at": "2dsphere"}, "name": "at"}]},
         "shown": {"options": {"viewOn": "homes", "pipeline": [{"$match": {"status": {"$ne": "draft"}}}, {"$set": {"nice": True}}]}}, "matched": {"options": {"viewOn": "homes", "pipeline": [{"$match": {"status": {"$ne": "draft"}}}]}}, "texts": {"options": {"viewOn": "nothing", "pipeline": [{"$match": {"$text": {"$search": "a"}}}]}}}
NEAR = {"$geoNear": {"near": {"type": "Point", "coordinates": [2, 2]}, "key": "at", "distanceField": "far", "maxDistance": 1000}}
for v in ("shown", "matched"):
    kind("Views", f"stages that must come first, on the view `{v}`", *[maybe(c) for c in (agg(NEAR, on=v), agg({"$lookup": {"from": v, "pipeline": [NEAR], "as": "x"}}, on="homes"), agg({"$limit": 1}, {"$unionWith": {"coll": v, "pipeline": [NEAR]}}, on="homes"), agg(NEAR, {"$out": "copied"}, on=v),
         agg({"$indexStats": {}}, on=v), agg({"$planCacheStats": {}}, on=v), {"find": v, "filter": {"at": {"$near": [1, 1]}}})], fails="maybe", setup=HOMES, state=False)
kind("Views", "that search text in a collection that is not there", maybe({"find": "texts"}), fails="maybe", setup=HOMES, state=False)
query("$text", "without its index, beside conditions that nothing meets", *[maybe({"find": "homes", "filter": f}) for f in ({"$text": {"$search": "x"}, "price": {"$in": []}}, {"at2": {"$near": [1, 1]}, "price": {"$gte": 5, "$lt": 1}}, {"$text": {"$search": "x"}, "$and": [{"price": 1}, {"price": {"$ne": 1}}]})], fails="maybe", setup=HOMES, state=False)
SCORE = {"$score": {"score": "$a"}}
RANK = {"$rankFusion": {"input": {"pipelines": {"z": [{"$sort": {"a": 1}}], "b": [{"$sort": {"a": -1}}]}}, "scoreDetails": True}}
FUSE = {"$scoreFusion": {"input": {"pipelines": {"z": [SCORE], "b": [{"$score": {"score": "$_id"}}]}, "normalization": "none"}, "scoreDetails": True}}
for name, s in {"$score": SCORE, "$rankFusion": RANK, "$scoreFusion": FUSE}.items():
    other("create", f"a view with {name}", *[maybe({"create": f"v{i}", "viewOn": "c", "pipeline": p}) for i, p in enumerate(([s], [{"$lookup": {"from": "c", "pipeline": [s], "as": "x"}}], [{"$unionWith": {"coll": "c", "pipeline": [s]}}]))], fails="maybe", setup={"c": rows(3, lambda i: {"a": i})})
for s in (RANK, FUSE):
    stage(next(iter(s)), "the order of the details", agg(s, {"$sort": {"_id": 1}}, {"$project": {"d": {"$meta": "scoreDetails"}}}), setup={"c": rows(3, lambda i: {"a": 5 - i})})
VIEWS = {"c": rows(3), "v": {"options": {"viewOn": "c", "pipeline": [{"$set": {f"f{i}": i}} for i in range(20)]}}}
for name, c in {"on a view": lambda n: agg(*[{"$set": {"a": i}} for i in range(n)], on="v"), "in a $lookup from one": lambda n: agg({"$lookup": {"from": "v", "pipeline": [{"$set": {"a": i}} for i in range(n)], "as": "x"}}), "in a $unionWith": lambda n: agg({"$unionWith": {"coll": "v", "pipeline": [{"$set": {"a": i}} for i in range(n)]}})}.items():
    kind("Views", f"the most stages of a pipeline, {name}", *[maybe(c(n), only=["ok", "code"]) for n in (979, 981, 1000)], fails="maybe", setup=VIEWS)
CHAIN = lambda n: {"c": rows(1), **{f"w{i}": {"options": {"viewOn": f"w{i - 1}" if i else "c", "pipeline": []}} for i in range(n)}}
for n in (3, 19, 20):
    kind("Views", f"a ring in a chain of {n}", *[maybe({"collMod": "w0", "viewOn": w, "pipeline": []}, message=True) for w in ("w1", f"w{n - 1}", "w0")], fails="maybe", setup=CHAIN(n), state=False)
other("validate", "of the collections that hold views and users", maybe({"validate": "system.views"}, only=["ok", "valid", "nrecords", "ns"]), maybe({"validate": "v"}), maybe({"validate": "nothing"}), fails="maybe", setup=VIEWS)

# ---------------------------------------------------------------- $merge

SCANS = {"src": [{"_id": "AL1", "dev": "A", "n": 1, "lot": "L1"}], "scans": {"docs": [{"_id": "AL1", "dev": "A", "n": 1, "lot": "L1"}], "indexes": [{"key": {"dev": 1, "n": 1}, "name": "u", "unique": True}]}}
for w in ("discard", "fail", "insert"):
    stage("$merge", f"a variable that is missing and a pipeline that uses it, whenNotMatched {w}", maybe(agg({"$merge": {"into": "other", "let": {"k": "$nothing"}, "whenMatched": [{"$set": {"x": "$$k"}}], "whenNotMatched": w}})), fails="maybe", setup=ONE)


def follow(x, act, pipeline=(), coll="scans"):
    """What a change stream tells of what act does."""
    out = []
    with x.db[coll].watch(list(pipeline), max_await_time_ms=300) as s:
        act(x.db)
        x.db[coll].insert_one({"_id": "last", "n": "last"})
        end = time.time() + 20
        while time.time() < end:
            e = s.try_next()
            if e and e["documentKey"]["_id"] == "last":
                break
            if e:
                out.append((e["operationType"], e["documentKey"], e.get("updateDescription", {}).get("updatedFields")))
    return out


def merged(x, p, on):
    x.db.src.insert_one({"_id": "AL1", "dev": "A", "n": 1, "lot": "L1"})
    x.db.scans.insert_one({"_id": "AL1", "dev": "A", "n": 1, "lot": "L1"})
    x.db.scans.create_index([("dev", 1), ("n", 1)], unique=True)
    return follow(x, lambda d: list(d.src.aggregate([p, {"$merge": {"into": "scans", "whenMatched": "replace", **on}}])))


for name, p, on in (("without _id", {"$project": {"_id": 0}}, {"on": ["dev", "n"]}), ("_id made anew", {"$project": {"_id": {"$concat": ["$dev", "$lot"]}, "dev": 1, "n": 1, "lot": 1}}, {}), ("_id in front", {"$set": {"_id": "AL1"}}, {})):
    large("Change streams", f"a $merge that replaces a document by the same one, {name}", lambda x, p=p, on=on: merged(x, p, on))


def capped(x, **o):
    x.db.create_collection("log", capped=True, size=100_000, **o)
    return follow(x, lambda d: [d.log.insert_one({"_id": i}) for i in range(5)], coll="log")


large("Change streams", "documents that a capped collection lets go of", lambda x: capped(x, max=2))

# ---------------------------------------------------------------- capped collections and their readers


def tail(x, *steps, batch=None, n=3, **o):
    """The batches of a tailing reader; a step is a size for getMore or something to do before the next."""
    d = x.db
    d.drop_collection("log")
    d.create_collection("log", capped=True, size=100_000)
    if n:
        d.log.insert_many([{"_id": i, "a": i} for i in range(n)])
        d.log.create_index("a", name="a_1")
    with d.client.start_session() as s:
        r = d.command(SON([("find", "log"), ("tailable", True), *([("batchSize", batch)] if batch is not None else []), *o.items()]), session=s, check=False)
        if not r["ok"]:
            return "refused: " + str(r["code"])
        out, i = [[e["_id"] for e in r["cursor"]["firstBatch"]]], r["cursor"]["id"]
        for step in steps:
            if callable(step):
                step(d)
                continue
            if not i:
                return out + ["closed"]
            r = d.command(SON([("getMore", Int64(i)), ("collection", "log"), ("batchSize", step)]), session=s, check=False)
            if not r["ok"]:
                return ["refused", out, r["code"]]
            i = r["cursor"]["id"]
            out.append([e["_id"] for e in r["cursor"]["nextBatch"]])
        return out + ["open" if i else "finished"]


new = lambda d: d.log.insert_one({"_id": "new", "a": 9})
grow = lambda **o: lambda d: (d.command("collMod", "log", **o), new(d))
for name, steps, o in (("readConcern majority", (new, 10), {"readConcern": {"level": "majority"}}), ("a new cappedSize", (grow(cappedSize=200_000), 10), {}), ("a new cappedMax", (grow(cappedMax=50), 10), {}), ("backwards", (2, 2), {"batch": 2, "n": 6, "hint": {"$natural": -1}}),
                       ("min and max", (new, 10), {"min": {"a": 1}, "max": {"a": 2}, "hint": {"a": 1}}), ("hint of an index", (new, 10), {"hint": {"a": 1}}), ("a hint that is not there", (), {"hint": "nope"})):
    kind("Tailable cursors", f"tailing with {name}", lambda x, s=steps, o=o: tail(x, *s, **o), on="replset")
CAP = {"log": {"options": {"capped": True, "size": 100_000, "max": 3}, "docs": rows(3)}, "a": [{"_id": 1, "p": "x" * 6000}]}
other("cloneCollectionAsCapped", "keeps max, and takes a document larger than the new size", {"cloneCollectionAsCapped": "log", "toCollection": "log2", "size": 9000}, {"cloneCollectionAsCapped": "a", "toCollection": "b", "size": 4096}, {"find": "b", "projection": {"_id": 1}}, setup=CAP)
other("convertToCapped", "of a capped collection keeps max", {"convertToCapped": "log", "size": 9000}, *[put({"_id": i}, on="log") for i in range(3, 6)], {"find": "log"}, setup=CAP)

# ---------------------------------------------------------------- rules, index options, constants that fail

for name, v in {"$sampleRate 1": {"$sampleRate": 1.0}, "$sampleRate 0.5": {"$sampleRate": .5}, "$rand in $expr": {"$expr": {"$lt": [{"$rand": {}}, 1]}}, "title no list": {"$jsonSchema": {"dependencies": {"a": ["b"], "title": "x"}}}, "description a list": {"$jsonSchema": {"dependencies": {"description": ["a"]}}},
                "x no list": {"$jsonSchema": {"dependencies": {"x": "x"}}}, "encrypt of no type": {"$jsonSchema": {"properties": {"a": {"encrypt": {"bsonType": []}}}}}}.items():
    kind("Validator with query operators", f"rules that may not be one: {name}", maybe({"create": "r", "validator": v}), maybe({"find": "c", "filter": v, "limit": 0}, only=["ok", "code"]), fails="maybe", setup=ONE)
for o in ({"default_language": {"x": 1}}, {"default_language": 5}, {"language_override": 5}, {"weights": 5}, {"textIndexVersion": "x"}, {"bits": "x"}, {"min": "x"}, {"2dsphereIndexVersion": "x"}, {"coarsestIndexedLevel": "x"}, {"collation": 5}, {"storageEngine": 5}):
    index("Single field", f"an option for another kind of index: {o}", maybe(make({"a": 1}, **o)), fails="maybe", setup=ONE)
FAIL = {"$reduce": {"input": {"$objectToArray": {"$literal": 1}}, "initialValue": 0, "in": 1}}
for name, e in {"$setField of nothing": {"$setField": {"field": "k", "input": "$gone", "value": FAIL}}, "$map of nothing": {"$map": {"input": "$gone", "in": FAIL}}, "$ifNull": {"$ifNull": [1, FAIL]}, "$cond": {"$cond": [True, 1, FAIL]}, "$cond of a field": {"$cond": ["$gone", FAIL, 1]}, "$let": {"$let": {"vars": {"a": FAIL}, "in": 1}}, "$switch": {"$switch": {"branches": [{"case": "$gone", "then": FAIL}], "default": 1}}}.items():
    expr(e and next(iter(e)), f"a constant that fails where nobody gets to it: {name}", maybe(one(e)), fails="maybe", setup=ONE)
expr("$toHashedIndexKey", "of code with a scope", *[agg({"$project": {"h": {"$toHashedIndexKey": "$v"}}})], setup={"c": [{"_id": 1, "v": Code("x+1", {"x": 1})}, {"_id": 2, "v": {"a": Code("x", {})}}, {"_id": 3, "v": Code("x")}, {"_id": 4, "v": [Code("x", {"o": {"y": 1.5}})]}]})
other("ping", "help: true answers with a text and does nothing", *[maybe({**c, "help": True}, only=["ok", "code"]) for c in ({"drop": "c"}, {"dropDatabase": 1}, {"delete": "c", "deletes": [{"q": {}, "limit": 0}]}, {"insert": "c", "documents": [{"_id": 9}]}, {"nothing": 1})], {"count": "c"}, fails="maybe", setup=ONE)

# ---------------------------------------------------------------- text and regular expressions

WORDS = {"c": {"docs": [{"_id": 1, "box": 1, "t": "final plan", "l": "a"}, {"_id": 2, "box": 1, "t": "hotel", "l": "a"}, {"_id": 3, "box": 2, "t": "plan", "l": "a"}, {"_id": 4, "box": 2, "t": "hotel plans", "l": "b"}], "indexes": [{"key": {"box": 1, "t": "text"}, "name": "t"}, {"key": {"box": 1, "l": 1}, "name": "l"}]}}
TEXT = {"$text": {"$search": "plan"}}
query("$text", "with a compound text index inside $or", *[maybe({"find": "c", "filter": f, **BY}) for f in ({"$or": [{"box": 1}], **TEXT}, {"$and": [{"box": 1}], **TEXT}, {"$and": [{"$or": [{"box": 1}]}, TEXT]}, {"$or": [{"box": 1, **TEXT}, {"box": {"$ne": 1}, "l": "a"}]}, {"$or": [{"box": 1, **TEXT}, {"box": {"$exists": True}, "l": "a"}]}, {"$or": [{"box": 1, **TEXT}, {"box": {"$gt": 1}, "l": "a"}]})], fails="maybe", setup=WORDS)
for language, words in {"turkish": "deniz güzel ev çiçek şehir iyi", "french": "plage élève château forêt calme cœur", "german": "ruhig schöne häuser garten küche straße", "english": "beach quiet garden running water beautiful"}.items():
    w = words.split()
    query("$text", f"words left out, in {language}", {"createIndexes": "c", "indexes": [{"key": {"text": "text"}, "name": "t"}]}, *[{"count": "c", "query": {"$text": {"$search": q, "$language": language}}} for q in ("zzz", "zzz -nothere", f"zzz -{w[0]}", f"{w[1]} -{w[2]}", f"zzz -{w[5]} -{w[3]}", f'"zzz {w[0]}" -{w[4]}')],
          setup={"c": [{"_id": k, "language": language, "text": f"zzz {' '.join(w[(k * 7 + j * j * 3 + k % 5) % 6] for j in range(k % 4))}"} for k in range(60)]})
LINES = {"c": [{"_id": i, "t": t} for i, t in enumerate(["aa b", "\r\n", "a\r\nb", "aab", "a+b", "\n\r", "\r", "привет", "pаypal", "日本語です", "abc 日本", "", "x\u2028y"])]}
for name, res in {"a space between a quantifier and its sign": [("a+ ?b", "x"), ("a{1,2} +b", "x"), ("a +b", "x"), ("a+(?#c)?b", ""), ("a* +b", "x"), ("a+ ?b", "")], "line ends of two characters": [("(*CRLF)\\N", ""), ("(*ANYCRLF)[^x]b", ""), ("(*CRLF)^b", "m"), ("(*ANYCRLF)a$", "m"), ("(*CRLF)\\n", ""), ("(*ANY)^y", "m")],
                  "texts of one script": [("(*sr:\\w+)", ""), ("^(*sr:\\w+)$", ""), ("^(*script_run:.+)$", ""), ("(*asr:\\w+)\\w", ""), ("^(*atomic_script_run:.*)$", "")], "recursion that takes nothing": [("(?R)?", ""), ("(a|(?1))", ""), ("(?:b|(?R))*c", ""), ("a(?R)?b", "")]}.items():
    query("$regex", name, *[maybe({"find": "c", "filter": {"t": {"$regex": r, "$options": o}}, **BY}) for r, o in res], fails="maybe", setup=LINES)

# ---------------------------------------------------------------- transactions: what ends one, and what only refuses a statement


def txn(x, *commands, end="commitTransaction", client=None):
    """The code of each command, of the end, and what is there afterwards."""
    db, out, n = (client or x.client())[x.name], [], {"lsid": {"id": Binary(uuid.uuid4().bytes, 4)}, "txnNumber": Int64(1), "autocommit": False}
    for i, c in enumerate(commands):
        c = dict(c)
        r = x.run({**c, **n, **({"startTransaction": True} if i == 0 else {})})
        out.append([e["code"] for e in r["writeErrors"]] if r.get("writeErrors") else r.get("code", "ok"))
    r = x.run({end: 1, **n, "$db": "admin"})
    return out + [r.get("code", end)], list(db.c.find().sort("_id", 1))


SHUT = {"c": rows(1)}
PUT = put({"_id": 7})
for name, cs in {"an update without its u": [PUT, {"update": "c", "updates": [{"q": {}}]}], "a bulkWrite of no collection": [PUT, {"bulkWrite": 1, "ops": [{"insert": 4, "document": {}}], "nsInfo": [{"ns": "x.a"}], "$db": "admin"}], "a hint of nothing, on a collection that is not there": [PUT, {"update": "gone", "updates": [{"q": {"n": 1}, "u": {"$set": {"a": 1}}, "upsert": True, "hint": "nope"}]}],
                 "a hint of nothing": [PUT, {"update": "c", "updates": [{"q": {"n": 1}, "u": {"$set": {"a": 1}}, "hint": "nope"}]}], "findAndModify with it": [PUT, {"findAndModify": "gone", "query": {"_id": 7}, "remove": True, "hint": "nope"}], "an update of a capped collection that finds nothing": [PUT, {"update": "cap", "updates": [{"q": {"_id": 5}, "u": {"$set": {"n": 1}}}]}],
                 "a command that is not allowed in one": [PUT, {"count": "c"}, PUT], "a command that is not known": [PUT, {"nothing": 1}], "$unionWith": [PUT, agg({"$unionWith": "c"})], "$unionWith in a view": [PUT, {"find": "both"}], "$unionWith in a $lookup": [PUT, agg({"$lookup": {"from": "c", "pipeline": [{"$unionWith": "c"}], "as": "x"}})], "a wrong field of a find": [PUT, {"find": "c", "nope": 1}]}.items():
    def f(x, cs=cs):
        x.db.c.insert_one({"_id": 1})
        x.db.create_collection("cap", capped=True, size=4096)
        x.db.create_collection("both", viewOn="c", pipeline=[{"$unionWith": "c"}])
        return txn(x, *cs)
    large("Transactions", f"after {name}", f)

# ---------------------------------------------------------------- rights

P = lambda coll, *actions, db="@db": {"resource": {"db": db, "collection": coll}, "actions": list(actions)}
CLUSTER = lambda *actions: {"resource": {"cluster": True}, "actions": list(actions)}


def may(name, privileges, *commands, feature="createRole", **more):
    """One who may do just that."""
    me = lambda c: {"run": c, "user": ("probe", "pw", "@db"), "fails": "maybe", "only": ["ok", "code", "writeErrors.*.code"], **more}
    role(feature, name, {"createRole": "r", "privileges": privileges, "roles": []}, {"createUser": "probe", "pwd": "pw", "roles": ["r"]}, *[me(c) for c in commands], fails="maybe",
         setup={"c": {"options": {"validator": {"a": {"$type": "int"}}}, "docs": [{"_id": 1, "a": 1}]}, "z": {"options": {"validator": {"a": {"$type": "int"}}}, "docs": [{"_id": 1, "a": 1}]}, "ts": {"options": {"timeseries": {"timeField": "t"}}}})


PAST = agg({"$set": {"a": "no number"}}, {"$merge": "z"}, bypassDocumentValidation=True)
OUT = agg({"$set": {"a": "no number"}}, {"$out": "z"}, bypassDocumentValidation=True)
may("$merge and $out past the rules of the target, right held on the source", [P("c", "find", "bypassDocumentValidation"), P("z", "insert", "update", "remove")], PAST, OUT)
may("$merge and $out past the rules of the target, right held on the target", [P("c", "find"), P("z", "insert", "update", "remove", "bypassDocumentValidation")], PAST, OUT)
WHO = {"users": [{"user": "somebody", "db": "admin"}]}
LOOK = [{"$listLocalSessions": WHO}, {"$listLocalSessions": {"allUsers": True}}, {"$listLocalSessions": {}}]
may("sessions of other people", [P("c", "find")], *[agg(s, {"$limit": 1}, on=1) for s in LOOK], *[{**agg({"$listSessions": o}, {"$count": "n"}, on="system.sessions"), "$db": "config"} for o in (WHO, {"allUsers": True}, {})], *[agg({"$lookup": {"from": "c", "pipeline": [s], "as": "x"}}) for s in LOOK[:2]], *[agg({"$unionWith": {"pipeline": [s]}}) for s in LOOK[:2]], *[agg({"$facet": {"x": [s]}}) for s in LOOK[:2]])
HIDE = {"transformIdentifiers": {"algorithm": "hmac-sha-256", "hmacKey": Binary(bytes(32), 8)}}
for right in ("queryStatsRead", "queryStatsReadTransformed"):
    may(f"$queryStats with {right}", [CLUSTER(right)], *[{**agg({"$queryStats": o}, {"$limit": 1}, on=1), "$db": "admin"} for o in ({}, HIDE)])
may("killAllSessionsByPattern without impersonate", [CLUSTER("killAnySession")], adm("killAllSessionsByPattern", [{"users": [{"user": "nobody", "db": "x"}]}]))
may("rawData without the right for it", [P("ts", "find"), P("c", "find", "insert")], {"find": "ts", "rawData": True}, {"insert": "c", "documents": [{"_id": 7, "a": 1}], "rawData": True})
may("explain of an upsert", [P("c", "find", "update")], {"explain": {"update": "c", "updates": [{"q": {"_id": 9}, "u": {"$set": {"a": 1}}, "upsert": True}]}}, {"explain": {"update": "c", "updates": [{"q": {"_id": 9}, "u": {"$set": {"a": 1}}}]}})
may("find by a uuid without useUUID", [P("c", "find")], {"find": Binary(bytes(6) + b"\x40\0\x80" + bytes(6) + b"\1", 4)})
role("rolesInfo", "of a role held through another", {"createRole": "inner", "privileges": [], "roles": []}, {"createRole": "outer", "privileges": [], "roles": ["inner"]}, {"createUser": "probe", "pwd": "pw", "roles": ["outer"]}, *[{"run": {"rolesInfo": r}, "user": ("probe", "pw", "@db"), "fails": "maybe"} for r in ("inner", "outer", "read")], fails="maybe")

# ---------------------------------------------------------------- clusters: the shard key's index, options, zones, resharding

HOME = maybe(adm("enableSharding", "@db"), only=["ok"])
BY_K = adm("shardCollection", "@db.c", key={"k": 1})
short = lambda c: maybe(c, only=["ok", "code"])
NAMES = {"run": {"listIndexes": "c"}, "only": ["cursor.firstBatch.*.name"], "sets": ["cursor.firstBatch"]}
SH = "Sharding"
KS = {"c": {"docs": rows(60, lambda i: {"k": i, "z": 3 * i, "l": [i, 1]}), "indexes": [{"key": {"k": 1}, "name": "k_1"}]}}
sh = lambda name, *steps, **more: shard(SH, name, HOME, *steps, **{"fails": "maybe", "alone": True, "timeout": 120, "setup": KS, **more})
sh("the last index that the shard key needs", short(BY_K), *[s for c in ({"dropIndexes": "c", "index": "k_1"}, {"dropIndexes": "c", "index": {"k": 1}}, {"collMod": "c", "index": {"name": "k_1", "hidden": True}}, {"dropIndexes": "c", "index": ["k_1"]}, {"dropIndexes": "c", "index": "*"}) for s in (short(c), NAMES)], short(make({"k": 1, "z": 1}, "k_z")), short({"dropIndexes": "c", "index": "k_1"}), NAMES)
sh("options that shardCollection refuses", *[short(adm("shardCollection", f"@db.s{i}", key=key, **o)) for i, (key, o) in enumerate((({"k": "hashed"}, {"presplitHashedZones": True}), ({"k": 1}, {"collation": {"locale": "en"}}), ({"k": 1}, {"implicitlyCreateIndex": False}), ({"k": 1}, {"collation": {"locale": "simple"}})))], state=False)
sh("splits: twice at one point, at a list, with find and middle", short(BY_K), *[short(adm("split", "@db.c", **o)) for o in ({"middle": {"k": 10}}, {"middle": {"k": 10}}, {"middle": {"k": [1]}}, {"find": {"k": 1}, "middle": {"k": 2}}, {"find": {"k": 1}, "bounds": [{"k": 1}, {"k": 2}]})])
sh("resharding that is refused leaves no index", short(BY_K), short(adm("reshardCollection", "@db.c", key={"l": 1}, numInitialChunks=2)), NAMES, short(adm("reshardCollection", "@db.c", key={"_id": 1}, numInitialChunks=1, collation={"locale": "en"})), NAMES)


def tidy(f, *a, **k):
    try:
        r = f(*a, **k)
        return "ok" if isinstance(r, dict) and r.get("ok") else r
    except PyMongoError as e:
        return f"refused: {e.code}"


def clustered(f):
    """With two shards by name, a home for the database, and a way to see which shard holds what."""
    def go(x):
        a, ns = x.client().admin, x.name + ".c"
        shards = sorted(s["_id"] for s in a.command("listShards")["shards"])
        a.command("enableSharding", x.name, primaryShard=shards[0])
        a.command("balancerStop")
        cmd = lambda name, **k: tidy(a.command, name, ns, **k)

        def where(field="k"):
            """The values of a field on each shard, by $collStats' and $indexStats' own word."""
            return sorted((shards.index(d["shard"]), d["count"]) for d in x.db.c.aggregate([{"$collStats": {"count": {}}}]) if d["count"])
        try:
            return f(x, a, ns, shards, cmd, where)
        finally:
            x.db.drop_collection("c")
            for i, s in enumerate(shards):
                tidy(a.command, "removeShardFromZone", s, zone=f"{x.name}{i}")
            a.command("balancerStart")
    return go


LOW, HIGH = MinKey(), MaxKey()


def zoned(x, a, cmd, shards, cut=30):
    for i, s in enumerate(shards[:2]):
        a.command("addShardToZone", s, zone=f"{x.name}{i}")
    cmd("updateZoneKeyRange", min={"k": LOW}, max={"k": cut}, zone=x.name + "0")
    cmd("updateZoneKeyRange", min={"k": cut}, max={"k": HIGH}, zone=x.name + "1")


@clustered
def first_chunks(x, a, ns, shards, cmd, where):
    zoned(x, a, cmd, shards)
    out = [cmd("shardCollection", key={"k": 1})]
    x.db.c.insert_many(rows(60, lambda i: {"k": i}))
    return out + where()


@clustered
def reshard_zones(x, a, ns, shards, cmd, where):
    zoned(x, a, cmd, shards)
    out = [cmd("shardCollection", key={"k": 1})]
    x.db.c.insert_many(rows(60, lambda i: {"k": i, "z": i}))
    out.append(cmd("reshardCollection", key={"k": 1, "z": 1}, numInitialChunks=2))
    out.append(cmd("reshardCollection", key={"z": 1}, numInitialChunks=2, zones=[{"min": {"z": LOW}, "max": {"z": 50}, "zone": x.name + "0"}, {"min": {"z": 50}, "max": {"z": HIGH}, "zone": x.name + "1"}]))
    return out + where() + [x.client().config.tags.count_documents({"ns": ns})]


@clustered
def distribution(x, a, ns, shards, cmd, where):
    x.db.c.insert_many(rows(60, lambda i: {"k": i}))
    x.db.c.create_index("k")
    return [cmd("shardCollection", key={"k": 1}), cmd("reshardCollection", key={"k": 1}, forceRedistribution=True, shardDistribution=[{"shard": shards[1], "min": {"k": LOW}, "max": {"k": 20}}, {"shard": shards[0], "min": {"k": 20}, "max": {"k": HIGH}}])] + where()


@clustered
def moved_then_sharded(x, a, ns, shards, cmd, where):
    x.db.c.insert_many(rows(60, lambda i: {"k": i}))
    x.db.c.create_index("k")
    return [cmd("moveCollection", toShard=shards[1]), cmd("shardCollection", key={"k": 1})] + where()


@clustered
def range_over_chunks(x, a, ns, shards, cmd, where):
    out = [cmd("shardCollection", key={"_id": 1})]
    x.db.c.insert_many(rows(60))
    out += [cmd("split", middle={"_id": 10}), cmd("split", middle={"_id": 50}), cmd("moveRange", min={"_id": 0}, max={"_id": 55}, toShard=shards[1])]
    return out + where()


@clustered
def names_of_shards(x, a, ns, shards, cmd, where):
    out = [cmd("shardCollection", key={"_id": "hashed"})]
    x.db.c.insert_many(rows(300))
    for p in ([{"$collStats": {"count": {}}}], [{"$indexStats": {}}]):
        out.append(tidy(lambda: sorted({(d["shard"] in shards, "host" in d) for d in x.db.c.aggregate(p)})))
    return out + [tidy(lambda: [d["ns"] == ns for d in a.aggregate([{"$shardedDataDistribution": {}}, {"$match": {"ns": ns}}])])]


for name, f in {"zones that were there first make the first chunks": first_chunks, "a new shard key where there are zones": reshard_zones, "resharding with a shardDistribution": distribution, "sharding a collection that was moved": moved_then_sharded, "moveRange over several chunks": range_over_chunks, "stages say whose numbers they are": names_of_shards}.items():
    shard(SH, name, f, alone=True, timeout=180)
sh("cursors and hello of a router", *[maybe(c, only=["ok", "code"]) for c in ({"getMore": Int64(77), "collection": "c"}, {"killCursors": "c", "cursors": [Int64(77)]}, {"getMore": Int64(77), "collection": 5})], {"run": {"find": "c", "batchSize": 2, "sort": {"_id": 1}}, "as": "f"}, maybe({"getMore": Ref("f.cursor.id"), "collection": "other"}, only=["ok", "code"]), maybe({"hello": 1}, only=["ok", "msg", "readOnly", "isWritablePrimary"]), alone=False)

CASES = [case for one_list in LISTS for case in one_list]
