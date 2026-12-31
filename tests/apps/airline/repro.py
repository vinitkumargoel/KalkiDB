#!/usr/bin/env python3
"""Each difference found, as small as it gets, on both servers. python3 repro.py    (ends with 1 while any is there)"""
import statistics, sys, time
from pymongo import MongoClient
from pymongo.errors import OperationFailure
from app import *
import servers

uris, own = servers.pair(); dbs = [MongoClient(u, tz_aware=True).repro for u in uris]; left = 0
def ask(expr, **x):
    """One expression on both."""
    out = []
    for d in dbs:
        try: out.append(next(d.aggregate([{"$documents": [x or {"a": 1}]}, {"$project": {"r": expr}}])).get("r"))
        except OperationFailure as e: out.append(f"error {e.code}: {e}"[:160])
    return out
def show(what, a, b, same=None):
    global left; ok = a == b if same is None else same; left += not ok; t = lambda x: x.strftime("%Y-%m-%d %H:%MZ") if isinstance(x, dt.datetime) else str(x)
    print(f"  {'same     ' if ok else 'DIFFERENT'} {what:66} MongoDB {t(a):24} KalkiDB {t(b)}")
def parts(z, y, m, d, h, mi=0): return {"$dateFromParts": {"year": y, "month": m, "day": d, "hour": h, "minute": mi, "timezone": z}}
def keys(x):
    """The first totalKeysExamined in a plan."""
    if isinstance(x, dict): return x["totalKeysExamined"] if "totalKeysExamined" in x else keys(list(x.values()))
    return next((k for k in map(keys, x) if k is not None), None) if isinstance(x, list) else None
def took(d, coll, pipe):
    v = []
    for _ in range(7): t = time.perf_counter(); list(d[coll].aggregate(pipe)); v.append((time.perf_counter() - t) * 1000)
    return statistics.median(v[2:])

try:
    print("1. Wrong time around the last change of a clock that has stood still since")
    show("start of the day, Mexico City, noon on 2022-10-30", *ask({"$dateTrunc": {"date": "$t", "unit": "day", "timezone": "America/Mexico_City"}}, t=day(2022, 10, 30, 18)))
    show("start of the day, Phoenix, 1967-10-29", *ask({"$dateTrunc": {"date": "$t", "unit": "day", "timezone": "America/Phoenix"}}, t=day(1967, 10, 29, 18)))
    show("00:30 in Mexico City on 2022-10-30, $dateFromParts", *ask(parts("America/Mexico_City", 2022, 10, 30, 0, 30)))
    show("the same, $dateFromString", *ask({"$dateFromString": {"dateString": "2022-10-30T00:30:00", "timezone": "America/Mexico_City"}}))
    show("  and shown again as local time", *ask({"$dateToString": {"date": parts("America/Mexico_City", 2022, 10, 30, 0, 30), "timezone": "America/Mexico_City", "format": "%H:%M %z"}}))
    show("02:30 in Cancún on 2015-02-01, a time that was skipped", *ask(parts("America/Cancun", 2015, 2, 1, 2, 30)))
    show("02:30 in Regina on 1960-04-24, skipped", *ask(parts("America/Regina", 1960, 4, 24, 2, 30)))
    show("  for comparison: New York, whose clock still changes, skipped", *ask(parts("America/New_York", 2026, 3, 8, 2, 30)))
    print("2. The hour that comes twice, in Chile: MongoDB takes the first, KalkiDB the second")
    show("23:30 in Santiago on 2026-04-04", *ask(parts("America/Santiago", 2026, 4, 4, 23, 30)))
    show("21:30 on Easter Island on 2026-04-04", *ask(parts("Pacific/Easter", 2026, 4, 4, 21, 30)))
    show("  for comparison: New York on 2026-11-01, both the second", *ask(parts("America/New_York", 2026, 11, 1, 1, 30)))
    print("3. $dateAdd into an hour that comes twice, where winter time is the exception (Ireland, Morocco)")
    show("2026-04-26 01:30 in Dublin, less 6 months", *ask({"$dateAdd": {"startDate": "$t", "unit": "month", "amount": -6, "timezone": "Europe/Dublin"}}, t=day(2026, 4, 26, 0, 30)))
    show("2027-04-25 01:30 in Dublin, less 6 months", *ask({"$dateAdd": {"startDate": "$t", "unit": "month", "amount": -6, "timezone": "Europe/Dublin"}}, t=day(2027, 4, 25, 0, 30)))
    show("2019-11-05 02:00 in Casablanca, less 6 months", *ask({"$dateAdd": {"startDate": "$t", "unit": "month", "amount": -6, "timezone": "Africa/Casablanca"}}, t=day(2019, 11, 5, 1)))
    show("  for comparison: London", *ask({"$dateAdd": {"startDate": "$t", "unit": "month", "amount": -6, "timezone": "Europe/London"}}, t=day(2027, 4, 25, 0, 30)))
    print("4. Speed: $unwind of a short list in 12,000 documents that are large otherwise, and in small ones")
    for d in dbs:
        d.drop_collection("f"); d.f.insert_many([{"_id": i, "no": f"KA{i % 170}", "share": ["BA1", "QF2"][: i % 3], "rows": seatmap("B789")} for i in range(12000)])
        d.drop_collection("p"); d.p.create_index("k"); d.p.insert_many([{"_id": i, "k": f"B{i:07}", "amt": i} for i in range(100000)])
    def speed(what, coll, pipe): x, y = (took(d, coll, pipe) for d in dbs); show(what, f"{x:.1f} ms", f"{y:.1f} ms", y < 1.25 * x)
    speed("$unwind, $count", "f", [{"$unwind": "$share"}, {"$count": "n"}])
    for d in dbs: d.s.drop(); d.s.insert_many([{"_id": i, "share": ["BA1", "QF2"][: i % 3]} for i in range(12000)])
    speed("  for comparison: the same list in small documents", "s", [{"$unwind": "$share"}, {"$count": "n"}])
    speed("  for comparison: $size of the list, large documents", "f", [{"$group": {"_id": {"$size": "$share"}, "n": {"$sum": 1}}}])
    speed("$unwind, $group", "f", [{"$unwind": "$share"}, {"$group": {"_id": "$share", "n": {"$sum": 1}}}])
    speed("  with a $project of the list first", "f", [{"$project": {"share": 1}}, {"$unwind": "$share"}, {"$count": "n"}])
    print("5. Speed: $in with many values, spread over an index of 100,000 keys, reads the whole index")
    for n in (3000, 10000, 20000):
        q = [{"$match": {"k": {"$in": [f"B{i:07}" for i in range(0, 100000, 100000 // n)]}}}, {"$count": "n"}]; speed(f"{n:,} values, $count", "p", q)
        k = [keys(d.command("explain", {"aggregate": "p", "pipeline": q, "cursor": {}}, verbosity="executionStats")) for d in dbs]
        print(f"            keys read: MongoDB {k[0]:,}, KalkiDB {k[1]:,}")
    print("6. The order of fields, when a $match on a computed field follows a $lookup: MongoDB computes that field first")
    for d in dbs: d.o.drop(); d.o.insert_one({"_id": 1, "a": 1, "b": 2})
    show("$lookup, $project of x and y, $match on y", *(list(next(d.o.aggregate([{"$lookup": {"from": "o", "localField": "a", "foreignField": "_id", "as": "l"}}, {"$project": {"x": {"$size": "$l"}, "y": {"$add": ["$b", 1]}}}, {"$match": {"y": {"$gt": 0}}}]))) for d in dbs))
finally:
    for s in own: s.close()
print(left, "differences"); sys.exit(left > 0)
