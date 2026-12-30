#!/usr/bin/env python3
"""The differences that the factory ERP found, each as small as it gets. Prints both answers.

    python3 repro.py mongodb://127.0.0.1:27101 mongodb://127.0.0.1:27102 [name ...]        (single-member replica sets)
"""
import datetime as dt, statistics, sys, time
from pymongo import MongoClient
from pymongo.errors import PyMongoError
from bson import SON

def fill(o, n, **more): o.insert_many([{"_id": i, "text": "x" * 10000, **more} for i in range(n)])

def gather_more_than_64_mb(c, db):
    """1. All orders gathered in one group, then counted, unwound or filtered. MongoDB: 8000. KalkiDB: error 13548 until it was fixed."""
    fill(db.orders, 8000)
    return list(db.orders.aggregate([{"$group": {"_id": None, "all": {"$push": "$$ROOT"}}}, {"$project": {"n": {"$size": "$all"}}}]))

def gather_by_lookup(c, db):
    """1b. The same by $lookup."""
    fill(db.orders, 8000)
    return list(db.orders.aggregate([{"$match": {"_id": 1}}, {"$lookup": {"from": "orders", "pipeline": [], "as": "all"}}, {"$project": {"n": {"$size": "$all"}}}]))

def gather_by_facet(c, db):
    """1c. The same by $facet."""
    fill(db.orders, 8000)
    return list(db.orders.aggregate([{"$facet": {"all": [{"$match": {}}]}}, {"$project": {"n": {"$size": "$all"}}}]))

def merge_let_and_discard(c, db):
    """2. $merge with `let`, an update pipeline that uses $$new, and whenNotMatched: "discard". Here MongoDB is odd: error 17276, though the same with
    "insert" works. KalkiDB: works with both."""
    db.a.insert_one({"_id": 1, "v": 2}); out = {}
    for missed in ("insert", "discard"):
        db.sums.replace_one({"_id": 1}, {"v": 10}, upsert=True)
        try: list(db.a.aggregate([{"$merge": {"into": "sums", "let": {"who": "x"}, "whenMatched": [{"$set": {"v": {"$add": ["$v", "$$new.v"]}, "by": "$$who"}}], "whenNotMatched": missed}}])); out[missed] = db.sums.find_one()
        except PyMongoError as e: out[missed] = f"error {e.code}: {str(e).split(', full error')[0][:200]}"
    return out

def rule_title_left_out(c, db):
    """3. The title and description of a $jsonSchema that stands beside other conditions. MongoDB: has them in errInfo. KalkiDB: not."""
    db.create_collection("po", validator={"$jsonSchema": {"title": "order", "description": "an order", "required": ["no"]}, "cust": {"$ne": 9}})
    try: db.po.insert_one({"_id": 1})
    except PyMongoError as e: return e.details["errInfo"]["details"]

def rule_title_alone(c, db):
    """3b. The same when the $jsonSchema stands alone."""
    db.create_collection("po", validator={"$jsonSchema": {"title": "order", "description": "an order", "required": ["no"]}})
    try: db.po.insert_one({"_id": 1})
    except PyMongoError as e: return e.details["errInfo"]["details"]

def retried_change_in_time_series(c, db):
    """4. findAndModify with retryable writes (the drivers' default) on a time series. MongoDB: error 7308305. KalkiDB: does it."""
    db.create_collection("sensor", timeseries={"timeField": "t", "metaField": "m"}); db.sensor.insert_one({"_id": 1, "t": dt.datetime(2026, 1, 1), "m": 1}); return db.sensor.find_one_and_delete({"_id": 1})

def hint_for_a_later_index(c, db):
    """5. A snapshot that is older than an index, and a hint for that index. MongoDB: error 2. KalkiDB: uses it (the answer is right)."""
    db.o.insert_many([{"_id": i, "n": i} for i in range(100)])
    with c.start_session(snapshot=True) as s: list(db.o.find({}, session=s)); db.o.create_index("n"); return len(list(db.o.find({"n": {"$lt": 5}}, session=s, hint="n_1")))

def window_at_month_ends(c, db):
    """6. A window over months, at the end of a long month. Here KalkiDB is right: March 31 lies in its own window. MongoDB: 0 documents."""
    db.m.insert_many([{"_id": i, "at": d} for i, d in enumerate([dt.datetime(2024, 1, 31, 12), dt.datetime(2024, 3, 10), dt.datetime(2024, 3, 30, 20), dt.datetime(2024, 3, 31, 4), dt.datetime(2024, 4, 30, 1), dt.datetime(2024, 4, 30, 12), dt.datetime(2024, 4, 30, 23)])])
    return [(str(d["at"]), d["n"]) for d in db.m.aggregate([{"$setWindowFields": {"sortBy": {"at": 1}, "output": {"n": {"$sum": 1, "window": {"range": [-2, 1], "unit": "month"}}}}}])]

def pairs_in_a_transaction(c, db):
    """7. Speed: different pairs counted inside a transaction, ms. KalkiDB takes the slower way there, as docs/columns.md says."""
    db.m.insert_many([{"_id": i, "shift": i % 3, "period": f"2025-{i % 24:02}", "item": f"RAW{i % 110:03}", "text": "x" * 150} for i in range(100000)]); p = [{"$group": {"_id": {"a": "$shift", "b": "$period"}}}, {"$group": {"_id": "$_id.a", "n": {"$sum": 1}}}]; out = {}
    for tx in (False, True):
        ts = []
        for _ in range(9):
            with c.start_session() as s:
                if tx: s.start_transaction()
                t = time.perf_counter(); list(db.m.aggregate(p, session=s)); ts.append(time.perf_counter() - t)
        out["in a transaction" if tx else "as usual"] = round(statistics.median(ts) * 1000, 1)
    return out

def newest_of_each_group(c, db):
    """8. Speed: $top by two fields, ms, as usual (no transaction)."""
    db.m.insert_many([{"_id": i, "g": i % 20, "at": dt.datetime(2025, 1, 1) + dt.timedelta(minutes=i * 7919 % 100000), "v": i, "text": "x" * 150} for i in range(100000)]); out = {}
    for name, by in (("by one field", {"at": -1}), ("by two", SON([("at", -1), ("_id", 1)]))):
        ts = []
        for _ in range(9): t = time.perf_counter(); list(db.m.aggregate([{"$group": {"_id": "$g", "x": {"$top": {"sortBy": by, "output": "$v"}}}}])); ts.append(time.perf_counter() - t)
        out[name] = round(statistics.median(ts) * 1000, 1)
    return out

def time_series_in_a_transaction(c, db):
    """9. An insert into a time series inside a transaction. MongoDB: the command fails. KalkiDB: the code comes in writeErrors, which a raw command does not raise, so here only the commit fails."""
    db.create_collection("sensor", timeseries={"timeField": "t"})
    with c.start_session() as s, s.start_transaction(): return db.command("insert", "sensor", documents=[{"t": dt.datetime(2026, 1, 1)}], session=s).get("writeErrors")

if __name__ == "__main__":
    for name in sys.argv[3:] or [k for k, v in list(globals().items()) if callable(v) and v.__module__ == "__main__" and k != "fill"]:
        f = globals()[name]; print(f"{f.__doc__}\n    [{name}]")
        for who, uri in zip(("MongoDB", "KalkiDB"), sys.argv[1:3]):
            c = MongoClient(uri, directConnection=True); db = c.erp_repro; c.drop_database("erp_repro")
            try: r = f(c, db)
            except PyMongoError as e: r = f"error {getattr(e, 'code', None)}: {str(e).split(', full error')[0][:230]}"
            print(f"    {who}: {r}"); c.drop_database("erp_repro")
