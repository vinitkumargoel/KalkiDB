#!/usr/bin/env python3
"""The first, last, newest or largest document of each group, such as every sensor's last reading, is read from the ends of an index where
there is one, and must be what a scan finds: for $first and $last behind a $sort, $top, $bottom, $min and $max, in time series and in plain
collections, with every kind of value, orders that the index has only backwards, filters, writes and arrays that come later. Sums by the hour,
day or week of a time zone must be what Python adds up from each document's own, also where clocks change.
usage: ends.py <port> [seconds] [seed]"""
import datetime as dt, os, random, sys, time
sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
import pymongo
from bson import Decimal128, Int64, decode, encode
from pymongo.errors import OperationFailure
port = int(sys.argv[1]); seconds = float(sys.argv[2]) if len(sys.argv) > 2 else 20; seed = int(sys.argv[3]) if len(sys.argv) > 3 else random.randrange(1 << 30)
R = random.Random(seed); client = pymongo.MongoClient("127.0.0.1", port, directConnection=True); db = client[f"ends{seed}"]; client.drop_database(db)
START = dt.datetime(2026, 3, 28)
KEYS = [None, 0, 1, 1.0, Int64(2), 2.5, "a", "B", "", True, Decimal128("1.0"), START, {"x": 1}, float("nan")]
def plain(d):
    """Of 1, 1.0 and Decimal128("1.0") the one that came first names the group."""
    k = d["_id"]; k = k.to_decimal() if isinstance(k, Decimal128) else k
    return {**d, "_id": float(k) if not isinstance(k, (bool, str, dict, list, dt.datetime, type(None))) else k}
bytes_of = lambda docs: sorted(bytes(encode(plain(d))) for d in docs)
def keys_read(e):
    if isinstance(e, dict): return e["totalKeysExamined"] if "totalKeysExamined" in e else next((n for n in map(keys_read, e.values()) if n is not None), None)
    if isinstance(e, list): return next((n for n in map(keys_read, e) if n is not None), None)
def ask(c, p, **o):
    try: return bytes_of(c.aggregate(p, **o))
    except OperationFailure as e: return e.code
def pipeline(by, t, others):
    """$group stages whose answer is one: the order ends with a field that no two documents of a group share."""
    out = lambda: R.choice(["$" + t, "$v", "$$ROOT", ["$" + t, "$v"], "$none", "$o.x"]); way = R.choice([1, -1]); kind = R.randrange(4)
    order = R.choice([{t: way}, {t: way}, {by: R.choice([1, -1]), t: way}, {"v": 1, t: way}])
    f = R.choice([{}, {}, {}, {by: {"$in": R.sample(others, min(3, len(others)))}}, {by: {"$gte": R.choice(others)}} if not any(isinstance(x, float) and x != x for x in others) else {}, {"v": {"$gt": 20}}])
    head = [{"$match": f}] if f else []
    if kind == 0: return head + [{"$sort": order}, {"$group": {"_id": "$" + by, **{f"a{i}": {R.choice(["$first", "$first", "$last"]) if R.random() < .2 else "$first" if R.random() < .7 else "$last": out()} for i in range(R.randrange(1, 4))}}}]
    if kind == 1: op = R.choice(["$first", "$last"]); return head + [{"$sort": order}, {"$group": {"_id": "$" + by, **{f"a{i}": {op: out()} for i in range(R.randrange(1, 4))}}}]
    if kind == 2: op = R.choice(["$top", "$bottom"]); order = {t: way} if R.random() < .7 else {"v": 1, t: way}; return head + [{"$group": {"_id": "$" + by, **{f"a{i}": {op: {"sortBy": order, "output": out()}} for i in range(R.randrange(1, 3))}}}]
    return head + [{"$group": {"_id": "$" + by, **{f"a{i}": {R.choice(["$max", "$min"]): R.choice(["$" + t, "$" + t, "$v"])} for i in range(R.randrange(1, 3))}}}]
runs = zoned = 0; end = time.time() + seconds
# every sensor's last reading costs a few keys and not all of them
N = 30_000
db.create_collection("s", timeseries={"timeField": "t", "metaField": "m"}); db.s.create_index([("m.s", 1), ("t", 1)])
db.s.insert_many([{"t": START + dt.timedelta(seconds=i), "m": {"s": i % 12}, "v": i % 1000} for i in range(N)])
for p in ([{"$sort": {"m.s": 1, "t": -1}}, {"$group": {"_id": "$m.s", "v": {"$first": "$v"}}}], [{"$sort": {"t": -1}}, {"$group": {"_id": "$m.s", "v": {"$first": "$v"}}}], [{"$group": {"_id": "$m.s", "t": {"$max": "$t"}}}], [{"$group": {"_id": "$m.s", "x": {"$top": {"sortBy": {"t": -1}, "output": ["$t", "$v"]}}}}]):
    n = keys_read(db.command("explain", {"aggregate": "s", "pipeline": p, "cursor": {}}, verbosity="executionStats"))
    if n is not None and n > 200: sys.exit(f"{n} keys read for the ends of 12 groups: {p}")
    assert ask(db.s, p) == ask(db.s, p, hint={"$natural": 1}), p
while time.time() < end:
    series = R.random() < .5; by, t = ("m.s", "t") if series else ("s", "n"); size = R.choice([300, 3000, 12000]); some = R.sample(KEYS, R.choice([2, 4, len(KEYS)])) if R.random() < .5 else list(range(R.choice([1, 3, 9])))
    c = db.c; c.drop(); zone = R.choice(["Europe/Berlin", "America/St_Johns", "Asia/Kolkata", "Australia/Lord_Howe", "America/New_York"]); step = R.choice([7, 61, 977, 3600])
    if series: db.create_collection("c", timeseries={"timeField": "t", "metaField": "m"})
    def doc(i):
        k = R.choice(some); d = {"_id": i, "v": R.randrange(40), "o": {"x": i % 7}, **({"t": START + dt.timedelta(seconds=i * step), "m": {"s": k}} if series else {"n": i * 3, "s": k})}
        if R.random() < .03: d.pop("v")
        if R.random() < .03: d["m"].pop("s") if series else d.pop("s")
        return d
    docs = [doc(i) for i in range(size)]; c.insert_many(docs)
    more = {"sparse": True} if not series and R.random() < .2 else {}
    for keys in R.sample([[by, t], [by, t], [by, "v", t], [by], [t]], R.randrange(1, 4)):
        keys = [(k, R.choice([1, 1, -1])) for k in keys]
        c.create_index(keys, **more)
    for n in range(40):
        p = pipeline(by, t, some); a, b = ask(c, p), ask(c, p, hint={"$natural": 1}); runs += 1
        if a != b:
            if "KEEP" in os.environ: print([(decode(x), decode(y)) for x, y in zip(a, b) if x != y][:3]); print(c.database.command("explain", {"aggregate": "c", "pipeline": p, "cursor": {}})); print([list(c.find({"s": decode(x)["_id"]}).sort("n", -1)) for x, y in zip(a, b) if x != y][:1])
            sys.exit(f"DIFFERS, seed {seed}: {p}: {a if isinstance(a, int) else len(a)} and {b if isinstance(b, int) else len(b)}; {list(c.index_information().values())}")
        if R.random() < .2:
            size += 1; docs.append(doc(size - 1)); c.insert_one(docs[-1])
            if not series and R.random() < .3: c.update_one({"_id": R.randrange(size)}, {"$set": R.choice([{"s": R.choice(some)}, {"s": [1, 2]}, {"v": [3, 99]}])})
    if not series: continue
    # by the clock of a place
    unit = R.choice(["hour", "day", "minute", "week"]); key = {"$dateTrunc": {"date": "$t", "unit": unit, "timezone": zone, "binSize": R.choice([1, 1, 2, 5])}}; sums = {}
    for d in c.find({}, {"k": key, "v": 1}): s = sums.setdefault(d["k"], [0, 0]); s[0] += d.get("v", 0); s[1] += 1
    got = {d["_id"]: [d["s"], d["n"]] for d in c.aggregate([{"$group": {"_id": key, "s": {"$sum": "$v"}, "n": {"$sum": 1}}}])}; zoned += 1
    if got != sums: k = min(set(got) ^ set(sums) or [k for k in got if got[k] != sums[k]]); sys.exit(f"DIFFERS, seed {seed}: {key} at {k}: {got.get(k)} and one by one {sums.get(k)}")
client.drop_database(db); print(f"seed {seed}: OK, {runs} groups, {zoned} sums by the clock")
