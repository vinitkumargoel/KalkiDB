#!/usr/bin/env python3
"""Situations of an ERP that ordinary work seldom meets, one after the other on both servers: sessions that get in each other's way, rules and their
messages, change streams with pictures of before, machine data in time series, summary tables by $merge, year-end postings in one transaction.

    python3 corners.py mongodb://127.0.0.1:27101 mongodb://127.0.0.1:27102 [name ...]
"""
import argparse, random, re, sys, threading, time, traceback
import bson
from bson import SON, Decimal128, Int64, json_util
from pymongo import DeleteOne, InsertOne, MongoClient, UpdateOne, ReplaceOne, UpdateMany
from base import *
from lockstep import NOISE

TESTS = {}
def test(f): TESTS[f.__name__] = f; return f
VOLATILE = NOISE | {"wallTime", "ui", "_data", "lsid", "txnNumber", "uuid", "collectionUUID", "signature", "electionId", "commitTimestamp", "$db", "connectionId", "indexSizes", "ts"}
def calm(x):
    if isinstance(x, dict): return {k: "*" if k in VOLATILE or k == "clusterTime" else calm(v) for k, v in x.items() if k not in ("electionId", "opTime", "$clusterTime", "operationTime")}
    if isinstance(x, (list, tuple)): return [calm(v) for v in x]
    if isinstance(x, bson.ObjectId): return "oid"
    if isinstance(x, bson.Timestamp): return "ts"
    if isinstance(x, str): return re.sub(r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}|Timestamp\(\d+, \d+\)|^Collection\(.*", "~", x).strip()
    return x if isinstance(x, (int, float, bool, type(None), Decimal128, dt.datetime, bytes)) else calm(str(x))
def attempt(f, *a, **k):
    """The answer, or the error with its code, labels and words."""
    try:
        r = f(*a, **k)
        if type(r).__name__ in ("Cursor", "CommandCursor"): r = list(r)
    except PyMongoError as x:
        d = calm(getattr(x, "details", None) or {}); d.pop("ok", None); return {"error": type(x).__name__, "code": getattr(x, "code", None), "labels": sorted(getattr(x, "_error_labels", [])), "details": d}
    if hasattr(r, "raw_result"): return calm(r.raw_result)
    if hasattr(r, "inserted_id"): return calm(["inserted", r.inserted_id])
    if hasattr(r, "inserted_ids"): return ["inserted", len(r.inserted_ids)]
    if hasattr(r, "bulk_api_result"): return calm({k: v for k, v in r.bulk_api_result.items()})
    return calm(r)
def late(f, *a, **k):
    """Starts something that has to wait; `.get()` gives its answer."""
    box = []; t = threading.Thread(target=lambda: box.append(attempt(f, *a, **k))); t.start(); time.sleep(0.15); t.waits = lambda: not box
    def get(): t.join(15); return box[0] if box else "still waits"
    t.get = get; return t

@test
def two_buyers(c, db):
    """Two transactions and a plain write want the same lot."""
    db.lots.insert_many([{"_id": i, "qty": dec(10), "k": i} for i in range(5)]); db.lots.create_index("k", unique=True); out = []
    with c.start_session() as a, c.start_session() as b:
        a.start_transaction(); b.start_transaction(); out += [attempt(db.lots.find_one, {"_id": 1}, session=b), attempt(db.lots.update_one, {"_id": 1}, {"$inc": {"qty": dec(-3)}}, session=a), attempt(db.lots.update_one, {"_id": 1}, {"$inc": {"qty": dec(-3)}}, session=b)]
        out.append(attempt(db.command, "update", "lots", updates=[{"q": {"_id": 1}, "u": {"$inc": {"qty": 1}}}], maxTimeMS=200))
        w = late(db.lots.find_one_and_update, {"_id": 1, "qty": {"$gte": dec(8)}}, {"$set": {"late": 1}}, return_document=True); out.append(w.waits()); a.commit_transaction(); out += [w.get(), attempt(b.commit_transaction), attempt(db.lots.find_one, {"_id": 1})]
        a.start_transaction(); b.start_transaction(); out += [attempt(db.lots.insert_one, {"_id": 9, "k": 9}, session=a), attempt(db.lots.insert_one, {"_id": 10, "k": 9}, session=b)]
        w = late(db.lots.insert_one, {"_id": 11, "k": 9}); out.append(w.waits()); a.abort_transaction(); out += [w.get(), attempt(db.lots.count_documents, {"k": 9})]
        a.start_transaction(); out += [attempt(db.lots.delete_one, {"_id": 2}, session=a), attempt(db.lots.insert_one, {"_id": 2, "k": 2, "again": True}, session=a), attempt(db.lots.update_one, {"k": 2}, {"$set": {"k": 3}}, session=a), attempt(db.lots.find_one, {"_id": 2}, session=a)]
        w = late(db.lots.delete_many, {"_id": {"$gte": 0}}); out.append(w.waits()); attempt(a.abort_transaction); out += [w.get(), attempt(db.lots.find, {})]
    return out

@test
def upsert_races(c, db):
    db.stock.create_index([("item", 1), ("wh", 1)], unique=True); out = []
    with c.start_session() as a, c.start_session() as b:
        a.start_transaction(); b.start_transaction(); f = {"item": "X", "wh": "MAIN"}; out += [attempt(db.stock.update_one, f, {"$inc": {"q": 1}, "$setOnInsert": {"_id": 1}}, upsert=True, session=a), attempt(db.stock.update_one, f, {"$inc": {"q": 1}, "$setOnInsert": {"_id": 2}}, upsert=True, session=b)]
        w = late(db.stock.update_one, f, {"$inc": {"q": 5}, "$setOnInsert": {"_id": 3}}, upsert=True); out.append(w.waits()); a.commit_transaction(); out += [w.get(), attempt(db.stock.find, {})]
        with c.start_session() as s:
            s.start_transaction(); out += [attempt(db.stock.count_documents, {}, session=s)]; db.stock.insert_one({"_id": 7, "item": "Y", "wh": "E"}); out += [attempt(db.stock.find_one, {"item": "Y"}, session=s), attempt(db.stock.insert_one, {"_id": 8, "item": "Y", "wh": "E"}, session=s)]
    return out

@test
def tables_in_transactions(c, db):
    """A new company's tables are made inside the transaction that opens its books."""
    db.a.insert_one({"_id": 1}); out = []
    with c.start_session() as s, c.start_session() as t:
        s.start_transaction(); out += [attempt(db.create_collection, "co2", session=s, validator={"n": {"$gt": 0}}), attempt(db.co2.create_index, [("n", 1)], session=s, unique=True), attempt(db.co2.insert_many, [{"_id": i, "n": i + 1} for i in range(4)], session=s), attempt(lambda: sorted(db.list_collection_names())), attempt(db.co2.find_one, {"n": 3}, session=s), attempt(db.co2.count_documents, {})]
        w = late(db.create_collection, "co2"); out.append(w.waits()); attempt(s.commit_transaction); out += [str(w.get())[:60], attempt(lambda: sorted(db.list_collection_names())), attempt(db.co2.insert_one, {"n": 0}), attempt(db.co2.insert_one, {"n": 3}), attempt(lambda: [dict(x) for x in db.co2.list_indexes()])]
        for f in (lambda: db.a.create_index("x", session=s), lambda: db.a.drop(session=s), lambda: db.a.rename("b", session=s), lambda: list(db.a.aggregate([{"$out": "z"}], session=s)), lambda: list(db.a.aggregate([{"$merge": "z"}], session=s)), lambda: db.command("collMod", "a", validator={}, session=s), lambda: db.command("count", "a", session=s), lambda: list(db.list_collections(session=s)), lambda: list(db.a.aggregate([{"$unionWith": "co2"}], session=s)),
                  lambda: list(db.a.aggregate([{"$collStats": {"count": {}}}], session=s)), lambda: list(db.a.aggregate([{"$facet": {"x": [{"$lookup": {"from": "co2", "pipeline": [{"$sort": {"_id": 1}}, {"$limit": 1}], "as": "l"}}]}}], session=s)), lambda: db.a.insert_one({"_id": 5}, session=s), lambda: db["system.x"].insert_one({"_id": 5}, session=s)):
            s.start_transaction(); out += [attempt(f), attempt(s.commit_transaction)]
        s.start_transaction(); db.a.insert_one({"_id": 77}, session=s); w = late(db.a.drop); out.append(w.waits()); s.commit_transaction(); out += [w.get(), attempt(lambda: sorted(db.list_collection_names()))]
        db.a.insert_one({"_id": 1}); s.start_transaction(); db.a.find_one({}, session=s); w = late(db.a.create_index, "zz"); out.append(w.waits()); s.abort_transaction(); out.append(w.get())
        s.start_transaction(ReadConcern("snapshot")); db.co2.find_one({}, session=s); db.later.insert_one({"_id": 1}); db.a.drop(); db.a.insert_one({"_id": 2}); out += [attempt(db.later.find_one, {}, session=s), attempt(s.abort_transaction)]
    return out

@test
def rules(c, db):
    """What the message says about a document that breaks the rules."""
    line = {"bsonType": "object", "required": ["item", "qty"], "additionalProperties": False, "properties": {"item": {"bsonType": "string", "pattern": "^[A-Z]{2}", "maxLength": 5}, "qty": {"bsonType": ["decimal", "int"], "minimum": 1, "multipleOf": 5}, "opt": {"oneOf": [{"type": "string"}, {"type": "number", "exclusiveMinimum": True, "minimum": 3}]}}}
    db.create_collection("po", validator={"$jsonSchema": {"title": "order", "description": "an order", "bsonType": "object", "required": ["no", "lines"], "properties": {"no": {"bsonType": "int", "description": "a number"}, "lines": {"bsonType": "array", "minItems": 1, "maxItems": 3, "uniqueItems": True, "items": line}, "st": {"enum": ["a", "b", None]}, "x": {"not": {"bsonType": "null"}}},
        "dependencies": {"paid": ["paidAt"]}, "patternProperties": {"^z_": {"type": "boolean"}}, "anyOf": [{"required": ["cust"]}, {"properties": {"st": {"enum": ["b"]}}}]}, "$expr": {"$lte": ["$from", "$to"]}, "cust": {"$ne": "C9"}, "$or": [{"no": {"$gt": 0}}, {"free": {"$exists": True}}]})
    ok = {"_id": 1, "no": 1, "cust": "C1", "lines": [{"item": "AB", "qty": 5}]}; out = [attempt(db.po.insert_one, dict(ok))]
    for n, ch in enumerate([{"no": "1"}, {"lines": []}, {"lines": [{"item": "ab", "qty": 5}]}, {"lines": [{"item": "ABCDEFG", "qty": 7}]}, {"lines": [{"item": "AB", "qty": 5}, {"item": "AB", "qty": 5}]}, {"lines": [{"item": "AB", "qty": 5, "more": 1}, {"qty": 0}]}, {"lines": [{"item": "AB", "qty": dec("2.5")}]}, {"st": "c"}, {"x": None}, {"paid": 1}, {"z_a": 3}, {"cust": "C9"}, {"from": 3, "to": 2}, {"no": 0}, {"lines": [{"item": "AB", "qty": 5, "opt": 3}]}, {"lines": {"a": 1}}, {"no": 2 ** 40}]):
        out.append([ch, attempt(db.po.insert_one, {**ok, "_id": 10 + n, **ch})])
    d = dict(ok, _id=99); d.pop("cust"); d.pop("no"); out += [attempt(db.po.insert_one, d), attempt(db.po.update_one, {"_id": 1}, {"$push": {"lines": {"item": "x", "qty": 1}}}), attempt(db.po.find_one_and_update, {"_id": 1}, {"$set": {"st": 7}}), attempt(db.po.bulk_write, [InsertOne({"_id": 50}), InsertOne({**ok, "_id": 51}), UpdateOne({"_id": 51}, {"$unset": {"lines": 1}})], ordered=False)]
    db.command("collMod", "po", validationAction="warn"); out.append(attempt(db.po.insert_one, {"_id": 60})); db.command("collMod", "po", validationAction="error", validationLevel="moderate"); out += [attempt(db.po.update_one, {"_id": 60}, {"$set": {"a": 1}}), attempt(db.po.update_one, {"_id": 1}, {"$set": {"no": "x"}}), attempt(lambda: calm([x for x in db.list_collections(filter={"name": "po"})]))]
    try: out.append(attempt(db.command, "collMod", "po", validationAction="errorAndLog"))
    except Exception as x: out.append(str(x))
    return out

@test
def pictures_of_changes(c, db):
    """An audit trail from a change stream: before and after of every change, also those of a transaction and of the tables themselves."""
    db.create_collection("wo", changeStreamPreAndPostImages={"enabled": True}); out = []
    with db.watch([{"$match": {"operationType": {"$ne": "x"}}}], full_document="whenAvailable", full_document_before_change="whenAvailable", show_expanded_events=True, max_await_time_ms=400) as s:
        db.wo.insert_one({"_id": 1, "ops": [{"s": 1, "d": 0}, {"s": 2, "d": 0}], "cost": {"mat": dec(1), "lab": 2}, "x.y": 1}); db.wo.update_one({"_id": 1}, {"$set": {"ops.1.d": 5, "cost.lab": 3}, "$unset": {"cost.mat": 1}}); db.wo.update_one({"_id": 1}, {"$push": {"ops": {"$each": [{"s": 0}], "$sort": {"s": 1}}}}); db.wo.update_one({"_id": 1}, {"$pop": {"ops": 1}})
        db.wo.update_one({"_id": 1}, [{"$set": {"ops": {"$slice": ["$ops", 1]}, "cost": {"a": {"b": [1, 2, {"c": 3}]}}, "n": {"$size": "$ops"}}}]); db.wo.update_one({"_id": 1}, [{"$set": {"cost.a.b": {"$concatArrays": ["$cost.a.b", [9]]}}}]); db.wo.update_one({"_id": 1}, {"$set": {"cost.a.7": 1, "n": 1}}); db.wo.replace_one({"_id": 1}, {"z": 1}); db.wo.update_one({"_id": 1}, {"$set": {"z": 1}}); db.wo.find_one_and_update({"_id": 5}, {"$inc": {"q": 1}}, upsert=True)
        with c.start_session() as t, t.start_transaction():
            db.wo.update_one({"_id": 1}, {"$inc": {"z": 1}}, session=t); db.wo.update_one({"_id": 1}, {"$inc": {"z": 1}}, session=t); db.wo.insert_one({"_id": 6}, session=t); db.wo.delete_one({"_id": 6}, session=t); db.wo.delete_one({"_id": 5}, session=t); db.other.insert_one({"_id": 1}, session=t)
        db.wo.create_index([("z", 1)], name="zz"); db.command("collMod", "wo", index={"name": "zz", "hidden": True}); db.wo.drop_index("zz"); db.command("collMod", "wo", validator={"z": {"$ne": 99}}); db.create_collection("v", viewOn="wo", pipeline=[{"$match": {"z": 1}}]); db.wo.rename("wo2"); db.wo2.delete_many({}); db.other.drop(); db.v.drop()
        quiet = 0
        while quiet < 2:
            x = s.try_next(); quiet = 0 if x else quiet + 1
            if x: out.append(calm(x))
    out.append(attempt(lambda: list(db.wo2.watch([{"$project": {"_id": 0}}], max_await_time_ms=100).try_next() or [])))
    return out

@test
def summary_tables(c, db):
    """$merge in all its ways, also onto a unique key, into itself and with mistakes."""
    db.src.insert_many([{"_id": i, "k": i % 4, "v": dec(i), "m": {"a": i}} for i in range(12)]); g = [{"$group": {"_id": "$k", "v": {"$sum": "$v"}, "n": {"$sum": 1}}}, {"$sort": {"_id": 1}}]; out = []
    db.sum.create_index([("k", 1), ("y", 1)], unique=True); db.sum.insert_many([{"_id": "old0", "k": 0, "y": 1, "v": 5, "keep": True}, {"_id": "old1", "k": 1, "y": 1, "v": "text"}])
    for wm in ("replace", "keepExisting", "merge", "fail", "delete", [{"$set": {"v": {"$add": ["$v", "$$new.v"]}, "by": "$$who"}}], [{"$set": {"v": "$$new.v", "t": "$$NOW"}}, {"$unset": "t"}]):
        for wn in ("insert", "discard", "fail"):
            p = g + [{"$project": {"_id": 0, "k": "$_id", "y": {"$literal": 1}, "v": 1, "n": 1}}, {"$merge": {"into": "sum", "on": ["y", "k"], "whenMatched": wm, "whenNotMatched": wn, **({"let": {"who": "x"}} if isinstance(wm, list) and len(wm) == 1 else {})}}]
            out += [[str(wm), wn], attempt(db.src.aggregate, p), attempt(lambda: list(db.sum.find({}, {"_id": 0}).sort([("k", 1)])))]
    for p in ([{"$merge": {"into": "src", "whenMatched": [{"$set": {"v": {"$multiply": ["$v", 2]}, "m.b": "$$new.k"}}]}}], [{"$set": {"_id": {"$add": ["$_id", 100]}}}, {"$merge": "src"}], [{"$project": {"k": 1}}, {"$merge": {"into": "sum", "on": "k"}}], [{"$project": {"k": [1], "y": "$k"}}, {"$merge": {"into": "sum", "on": ["k", "y"]}}], [{"$project": {"y": 1}}, {"$merge": {"into": "sum", "on": ["k", "y"]}}],
              [{"$set": {"_id": "$k"}}, {"$out": "outed"}], [{"$merge": {"into": {"db": db.name, "coll": "fresh"}, "whenMatched": "fail"}}], [{"$merge": {"into": "fresh", "whenMatched": "fail"}}], [{"$out": {"db": db.name, "coll": "fresh"}}], [{"$group": {"_id": None, "d": {"$push": "$$ROOT"}}}, {"$out": "fresh"}], [{"$lookup": {"from": "fresh", "pipeline": [{"$merge": "x"}], "as": "x"}}]):
        out += [str(p), attempt(db.src.aggregate, p)]
    return out + [attempt(lambda: list(db[x].find().sort("_id", 1))) for x in ("src", "outed", "fresh")]

@test
def machine_data(c, db):
    """Readings of machines in a time series, joined with orders and summed by shift."""
    r = random.Random(4); db.create_collection("sensor", timeseries={"timeField": "t", "metaField": "m", "granularity": "minutes"}, expireAfterSeconds=10 ** 9); out = []
    docs = [{"_id": n, "t": T0 + dt.timedelta(minutes=r.randrange(0, 60 * 24 * 20)), "m": r.choice([{"wc": f"WC{n % 5}", "line": n % 3}, {"wc": f"WC{n % 5}"}]), "temp": r.choice([r.random() * 90, r.randrange(90), None, dec("7.5")]), "ok": r.random() < .9, **({"note": r.choice(["a", {"b": n % 4}, [1, n % 3]])} if r.random() < .2 else {})} for n in range(6000)]
    for k in range(0, 6000, 1500): db.sensor.insert_many([dict(d) for d in docs[k:k + 1500]])
    db.wc.insert_many([{"_id": f"WC{n}", "rate": dec(n)} for n in range(4)]); D = {"$dateTrunc": {"date": "$t", "unit": "day"}}
    ps = [[{"$group": {"_id": {"m": "$m.wc", "d": D}, "n": {"$sum": 1}, "hi": {"$max": "$temp"}, "lo": {"$min": "$temp"}, "f": {"$first": "$_id"}}}, {"$project": {"f": 0}}, {"$sort": {"_id": 1}}], [{"$match": {"t": {"$gte": dt.datetime(2026, 1, 5), "$lt": dt.datetime(2026, 1, 7, 3)}, "m.wc": "WC2"}}, {"$sort": {"t": 1, "_id": 1}}], [{"$match": {"m": {"wc": "WC1"}}}, {"$count": "n"}], [{"$match": {"temp": {"$gt": 80}}}, {"$sort": {"_id": 1}}, {"$project": {"temp": 1}}],
        [{"$match": {"$or": [{"temp": None}, {"note.b": 2}]}}, {"$sort": {"_id": 1}}], [{"$match": {"note": 1}}, {"$count": "n"}], [{"$sort": {"t": -1, "_id": 1}}, {"$limit": 5}], [{"$group": {"_id": "$m.wc", "last": {"$top": {"sortBy": SON([("t", -1), ("_id", 1)]), "output": ["$t", "$temp", "$_id"]}}}}, {"$sort": {"_id": 1}}],
        [{"$group": {"_id": "$m"}}, {"$sort": {"_id": 1}}], [{"$lookup": {"from": "wc", "localField": "m.wc", "foreignField": "_id", "as": "w"}}, {"$group": {"_id": "$w.rate", "n": {"$sum": 1}, "a": {"$max": {"$multiply": ["$temp", {"$first": "$w.rate"}]}}}}, {"$sort": {"_id": 1}}], [{"$set": {"m.wc": "x", "t2": {"$hour": "$t"}}}, {"$match": {"m.wc": "x", "t2": {"$lt": 6}}}, {"$group": {"_id": "$t2", "n": {"$sum": 1}}}, {"$sort": {"_id": 1}}],
        [{"$setWindowFields": {"partitionBy": "$m.wc", "sortBy": {"t": 1}, "output": {"n": {"$count": {}, "window": {"range": [-1, 0], "unit": "hour"}}}}}, {"$group": {"_id": "$m.wc", "peak": {"$max": "$n"}, "all": {"$sum": "$n"}}}, {"$sort": {"_id": 1}}], [{"$match": {"t": dt.datetime(2026, 1, 3)}}], [{"$densify": {"field": "t", "partitionByFields": ["m.wc"], "range": {"step": 12, "unit": "hour", "bounds": "partition"}}}, {"$match": {"_id": {"$exists": False}}}, {"$group": {"_id": "$m.wc", "n": {"$sum": 1}}}, {"$sort": {"_id": 1}}], [{"$bucketAuto": {"groupBy": "$t", "buckets": 7}}], [{"$unset": "m"}, {"$match": {"m": {"$exists": False}, "ok": False}}, {"$count": "n"}], [{"$sortByCount": "$m.line"}]]
    def look(): return [attempt(db.sensor.aggregate, p) for p in ps] + [attempt(lambda: sorted(map(str, db.sensor.distinct("m.wc", {"ok": False})))), attempt(db.sensor.count_documents, {"temp": {"$lt": 5}})]
    out += look(); out += [attempt(db.sensor.create_index, [("m.wc", 1), ("t", -1)]), attempt(db.sensor.create_index, [("temp", 1)]), attempt(db.sensor.create_index, [("ok", 1)], unique=True)] + look()
    out += [attempt(db.sensor.update_many, {"m.wc": "WC3"}, {"$set": {"m.wc": "WC9"}}), attempt(db.sensor.update_many, {"temp": 5}, {"$set": {"temp": 6}}), attempt(db.sensor.delete_many, {"m.wc": "WC4", "t": {"$lt": dt.datetime(2026, 1, 9)}}), attempt(db.sensor.delete_one, {"_id": 77}), attempt(db.sensor.insert_one, {"m": 1}), attempt(db.sensor.insert_one, {"t": "x"}), attempt(db.sensor.find_one_and_delete, {"_id": 78}), attempt(db.sensor.replace_one, {"_id": 79}, {"t": T0})] + look()
    with c.start_session() as s:
        s.start_transaction(); out += [attempt(db.sensor.count_documents, {"ok": True}, session=s), attempt(db.sensor.insert_one, {"t": T0, "m": 1}, session=s)]; attempt(s.abort_transaction)
    out += [attempt(db.sensor.insert_many, [{"_id": 9000 + i, "t": dt.datetime(1960, 1, 1) + dt.timedelta(days=i * 9000), "m": None} for i in range(6)]), attempt(db.sensor.find, {"_id": {"$gte": 9000}}), attempt(db.command, "collMod", "sensor", timeseries={"granularity": "hours"}), attempt(db.command, "collMod", "sensor", timeseries={"granularity": "seconds"}), attempt(lambda: calm(list(db.list_collections(filter={"name": "sensor"}))))]
    return out

@test
def index_life(c, db):
    """Rules that become strict later, hidden and expiring indexes."""
    db.inv.insert_many([{"_id": i, "ext": f"E{i % 8}", "s": i % 2, "at": T0} for i in range(10)]); m = lambda **k: attempt(db.command, "collMod", "inv", index=k)
    out = [attempt(db.inv.create_index, "ext"), m(name="ext_1", unique=True), m(name="ext_1", prepareUnique=True), attempt(db.inv.insert_one, {"_id": 20, "ext": "E1"}), m(name="ext_1", unique=True), attempt(db.inv.update_one, {"_id": 9}, {"$set": {"s": 5}}), attempt(db.inv.delete_many, {"_id": {"$gte": 8}}), attempt(db.command, "collMod", "inv", index={"name": "ext_1", "unique": True}, dryRun=True), m(name="ext_1", unique=True), attempt(db.inv.insert_one, {"ext": "E1"}),
        attempt(db.inv.create_index, "ext", unique=True), attempt(db.inv.create_index, "ext", name="other"), attempt(db.inv.create_index, "ext", name="ci", collation={"locale": "en", "strength": 1}, unique=True), attempt(db.inv.insert_one, {"ext": "é1"}), attempt(db.inv.insert_one, {"ext": "e1"}), m(name="ci", hidden=True), attempt(db.inv.insert_one, {"ext": "È2"}), attempt(db.inv.create_index, "at", expireAfterSeconds=10 ** 9), m(name="at_1", expireAfterSeconds=5 * 10 ** 8), attempt(db.inv.create_index, [("s", 1), ("nested.$**", 1)]),
        attempt(db.inv.create_index, [("a", 1), ("b", 1)], partialFilterExpression={"$or": [{"s": 1}, {"s": {"$gt": 4}}]}), attempt(db.inv.create_index, "p", partialFilterExpression={"s": {"$ne": 1}}), attempt(db.inv.create_index, [("a", "hashed"), ("b", "hashed")]), attempt(db.inv.drop_index, "nope"), attempt(db.inv.create_index, "_id", unique=True), attempt(db.inv.drop_index, "_id_")]
    return out + [attempt(lambda: [dict(x) for x in db.inv.list_indexes()]), attempt(lambda: sorted(k for k in db.inv.index_information()))]

@test
def money_edges(c, db):
    """Sums that must be exact to the last cent, and values at the edge of what a decimal holds."""
    v = ["0.005", "0.015", "-0.005", "1E+3", "1.000", "9999999999999999999999999999999999", "1E-6176", "9.999999999999999999999999999999999E+6144", "-0", "NaN", "Infinity", "0E+10", "123456789012345678.123456789"]; db.m.insert_many([{"_id": i, "v": Decimal128(x), "d": float(x) if x not in ("NaN",) else 0.5, "l": Int64(2 ** 53 + i), "i": i} for i, x in enumerate(v)])
    ex = {"r2": {"$round": ["$v", 2]}, "r0": {"$round": "$v"}, "rm": {"$round": ["$v", -2]}, "t": {"$trunc": ["$v", 2]}, "a": {"$add": ["$v", "$d"]}, "s": {"$subtract": ["$v", "$l"]}, "m": {"$multiply": ["$v", 3, 0.1]}, "q": {"$cond": [{"$eq": ["$i", 0]}, 0, {"$divide": ["$v", "$i"]}]}, "md": {"$mod": ["$v", 7]}, "ab": {"$abs": "$v"}, "sg": {"$cmp": ["$v", "$d"]}, "st": {"$toString": "$v"}, "db": {"$toDouble": "$v"}, "li": {"$convert": {"input": "$v", "to": "long", "onError": "bad"}},
        "sq": {"$convert": {"input": {"$sqrt": {"$abs": "$v"}}, "to": "string"}}, "ln": {"$cond": [{"$gt": ["$v", 0]}, {"$log10": "$v"}, None]}, "pw": {"$pow": [{"$min": ["$v", 9]}, 2]}, "fl": {"$floor": "$v"}, "ce": {"$ceil": "$v"}, "ld": {"$add": ["$l", 0.5]}, "ll": {"$multiply": ["$l", "$l"]}, "e": {"$exp": {"$min": ["$v", 3]}}}
    out = [[k, attempt(db.m.aggregate, [{"$sort": {"_id": 1}}, {"$project": {"x": e}}])] for k, e in ex.items()]
    out += [attempt(db.m.aggregate, [{"$match": {"i": {"$nin": skip}}}, {"$sort": {"_id": 1}}, {"$group": {"_id": None, "s": {"$sum": "$v"}, "a": {"$avg": "$v"}, "sd": {"$sum": "$d"}, "l": {"$sum": "$l"}, "mx": {"$max": "$v"}, "mn": {"$min": "$v"}, "p": {"$stdDevPop": "$v"}, "mix": {"$sum": {"$cond": [{"$gt": ["$i", 3]}, "$v", "$d"]}}}}]) for skip in ([], [9], [9, 10], [7, 9, 10])]
    for u in ({"$inc": {"v": dec("0.1")}}, {"$mul": {"v": 1.1}}, {"$inc": {"l": 2 ** 62}}, {"$mul": {"l": 2 ** 40}}, {"$inc": {"i": 2 ** 31 - 1}}, {"$inc": {"i": 0.5}}, {"$inc": {"d": Int64(1)}}, {"$min": {"v": float("nan")}}, {"$max": {"v": dec("NaN")}}, {"$inc": {"l": 2 ** 62}}): out += [str(u)] + [attempt(db.m.update_one, {"_id": i}, u) for i in range(len(v))] + [attempt(db.m.find, {}, sort=[("_id", 1)])]
    return out + [attempt(db.m.find, {"v": q}, sort=[("_id", 1)], projection=["_id"]) for q in (1, 1000, {"$gt": 1e20}, dec("NaN"), float("nan"), {"$lt": 0.01}, {"$gte": dec("-0")}, {"$in": [dec("1.0"), 0]})] + [attempt(db.m.find, {}, sort=[("v", 1), ("_id", 1)], projection=["v"])]

@test
def many_tables_at_once(c, db):
    """The driver's bulkWrite over several collections, with results of each part."""
    db.b.create_index("k", unique=True); ns = lambda x: f"{db.name}.{x}"; out = []
    ops = [InsertOne({"_id": 1, "k": 1}, namespace=ns("a")), InsertOne({"_id": 1, "k": 1}, namespace=ns("b")), UpdateOne({"_id": 1}, {"$inc": {"n": 1}}, upsert=True, namespace=ns("a")), InsertOne({"_id": 2, "k": 1}, namespace=ns("b")), UpdateMany({}, [{"$set": {"z": {"$add": ["$k", 1]}}}], namespace=ns("a")), DeleteOne({"_id": 1}, namespace=ns("b")), UpdateOne({"_id": "new"}, {"$set": {"k": 9}}, upsert=True, namespace=ns("b")), ReplaceOne({"_id": 1}, {"r": 1}, namespace=ns("a"))]
    def run(o, v, s=None):
        try: x = c.bulk_write([type(q)({"_id": q._doc["_id"], **q._doc}, namespace=q._namespace) if isinstance(q, InsertOne) else q for q in ops], ordered=o, verbose_results=v, session=s)
        except PyMongoError as e: x = e; p = getattr(e, "partial_result", None); return calm([type(e).__name__, [{k: w for k, w in y.items() if k != "op"} for y in getattr(e, "write_errors", [])], getattr(e, "code", None), p.bulk_api_result if p else None])
        return calm(x.bulk_api_result)
    for o in (True, False):
        for v in (True, False): db.a.delete_many({}); db.b.delete_many({}); out += [str(run(o, v)), attempt(db.a.find, {}), attempt(db.b.find, {}, sort=[("_id", 1)])]
    db.a.delete_many({}); db.b.delete_many({})
    with c.start_session() as s: s.start_transaction(); out += [str(run(True, True, s)), attempt(s.commit_transaction), attempt(db.a.find, {})]
    return out

@test
def long_lists(c, db):
    """Lists read page by page while others change what is read, in and out of snapshots."""
    db.o.insert_many([{"_id": i, "s": i % 3, "n": i} for i in range(3000)]); db.o.create_index([("s", 1), ("n", 1)]); out = []
    with c.start_session(snapshot=True) as s:
        x = db.o.find({"s": 1}, batch_size=100, session=s).sort("n", 1); first = [next(x)["_id"] for _ in range(50)]; db.o.update_many({"s": 1}, {"$inc": {"n": 10000}}); db.o.delete_many({"_id": {"$gt": 2000}}); db.o.insert_many([{"_id": 5000 + i, "s": 1, "n": i} for i in range(100)]); rest = [d["_id"] for d in x]
        out += [first, rest, attempt(db.o.count_documents, {}, session=s) if False else len(list(db.o.find({}, session=s))), attempt(lambda: list(db.o.aggregate([{"$group": {"_id": "$s", "n": {"$sum": "$n"}}}, {"$sort": {"_id": 1}}], session=s))), attempt(lambda: sorted(db.o.distinct("s", {"n": {"$gt": 2000}}, session=s))), attempt(db.o.insert_one, {"x": 1}, session=s)]
        db.o.create_index("n"); out += [attempt(lambda: len(list(db.o.find({"n": {"$lt": 50}}, session=s)))), attempt(lambda: len(list(db.o.find({"n": {"$lt": 50}}, session=s, hint="n_1"))))]; db.o.drop(); out += [attempt(lambda: len(list(db.o.find({}, session=s))))]
    return out

@test
def views_of_views(c, db):
    db.i.insert_many([{"_id": i, "Name": n, "k": i % 2, "p": dec(i), "t": [i, {"z": i}]} for i, n in enumerate(["Äpfel", "apfel", "Zahn", "zahn", "Öl", "ol", "10", "9"])]); de = {"locale": "de", "strength": 1, "numericOrdering": True}
    db.create_collection("v1", viewOn="i", pipeline=[{"$set": {"q": {"$multiply": ["$p", 2]}}}], collation=de); db.create_collection("v2", viewOn="v1", pipeline=[{"$match": {"Name": {"$gte": "apfel"}}}, {"$lookup": {"from": "v1", "localField": "Name", "foreignField": "Name", "as": "same", "pipeline": [{"$sort": {"_id": 1}}, {"$project": {"q": 1}}]}}], collation=de)
    out = [attempt(db.v2.find, {}, sort=[("Name", 1), ("_id", 1)]), attempt(db.v1.find, {"Name": "ÄPFEL"}, sort=[("_id", 1)]), attempt(lambda: db.v1.distinct("Name")), attempt(db.v1.count_documents, {"Name": "zahn"}), attempt(db.v2.find, {}, sort=[("_id", 1)], collation={"locale": "fr"}), attempt(db.v1.insert_one, {"a": 1}), attempt(db.v1.update_one, {}, {"$set": {"a": 1}}), attempt(db.v1.find, {}, {"t": {"$elemMatch": {"z": 1}}}), attempt(db.v1.find, {"t.z": {"$gt": 5}}, {"t.$": 1}), attempt(db.v1.create_index, "a"),
        attempt(lambda: db.create_collection("v3", viewOn="v3") is not None), attempt(db.command, "collMod", "v1", viewOn="v2", pipeline=[]), attempt(lambda: db.create_collection("v4", viewOn="i", pipeline=[{"$lookup": {"from": "v1", "localField": "Name", "foreignField": "Name", "as": "x"}}]) is not None), attempt(lambda: list(db.v4.find())), attempt(lambda: list(db.i.aggregate([{"$unionWith": "v1"}, {"$count": "n"}]))), attempt(lambda: list(db.i.aggregate([{"$lookup": {"from": "v2", "localField": "_id", "foreignField": "_id", "as": "x"}}], collation=de))), attempt(db.v1.estimated_document_count), attempt(db.command, "collStats", "v1"), attempt(db.v1.rename, "v9")]
    return out

@test
def year_end(c, db):
    """Forty thousand entries posted and carried forward in one transaction, read back inside it, then undone, then done."""
    db.j.create_index([("acct", 1), ("n", 1)]); db.j.create_index("key", unique=True); db.b.insert_many([{"_id": a, "v": dec(0)} for a in range(50)]); out = []
    docs = [{"_id": n, "key": f"k{n}", "acct": n % 50, "n": n, "v": dec(D(n % 977) / 100), "text": "x" * 300} for n in range(40000)]
    for keep in (False, True):
        with c.start_session() as s:
            s.start_transaction()
            for k in range(0, 40000, 5000): out.append(attempt(db.j.insert_many, docs[k:k + 5000], session=s))
            r = attempt(lambda: list(db.j.aggregate([{"$group": {"_id": "$acct", "v": {"$sum": "$v"}}}, {"$sort": {"_id": 1}}], session=s))); out.append(r); out.append(attempt(db.b.bulk_write, [UpdateOne({"_id": x["_id"]}, {"$inc": {"v": x["v"]}}) for x in r], session=s))
            out += [attempt(db.j.update_many, {"acct": {"$lt": 25}}, {"$set": {"carried": True}, "$inc": {"n": 7}}, session=s), attempt(db.j.delete_many, {"acct": 49}, session=s), attempt(db.j.count_documents, {"carried": True, "n": {"$gt": 20000}}, session=s), attempt(lambda: [x["_id"] for x in db.j.find({"acct": 7, "n": {"$gt": 39000}}, session=s).sort("n", -1)]), attempt(db.j.count_documents, {}), attempt(s.commit_transaction if keep else s.abort_transaction), attempt(db.j.count_documents, {})]
    return out + [attempt(lambda: list(db.b.find().sort("_id", 1))), attempt(lambda: list(db.j.aggregate([{"$group": {"_id": "$carried", "n": {"$sum": "$n"}, "c": {"$sum": 1}}}, {"$sort": {"_id": 1}}])))]

@test
def drawings(c, db):
    """Drawings of parts as files, with a version for each release."""
    import gridfs, hashlib
    b = gridfs.GridFSBucket(db, "drawings", chunk_size_bytes=1000); r = random.Random(1); out = []; ids = []
    for v in range(3): data = r.randbytes(5500 + v); i = b.upload_from_stream("shaft.dwg", data, metadata={"rev": v}); ids.append(i); out.append(hashlib.md5(data).hexdigest())
    out += [hashlib.md5(b.open_download_stream_by_name("shaft.dwg", revision=v).read()).hexdigest() for v in (0, 1, 2, -1)]; g = b.open_download_stream(ids[1]); g.seek(2500); out.append(hashlib.md5(g.read(1700)).hexdigest()); b.delete(ids[0]); b.rename(ids[1], "old.dwg")
    return out + [attempt(db.drawings.files.find, {}, {"_id": 0, "uploadDate": 0}, sort=[("filename", 1)]), attempt(db.drawings.chunks.count_documents, {}), attempt(lambda: b.open_download_stream(ids[0]).read() and 1)]

@test
def price_rules(c, db):
    """Prices worked out by scripts and by nested joins with variables."""
    db.p.insert_many([{"_id": i, "g": i % 3, "q": i * 1.5, "breaks": [{"from": 0, "p": 10 - i % 4}, {"from": 5, "p": 8}]} for i in range(20)]); db.cust.insert_many([{"_id": i, "g": i % 3, "disc": dec(D(i) / 10), "min": i} for i in range(5)])
    js = {"$function": {"body": "function(q, b) { let r = null; for (const x of b) if (q >= x.from) r = x.p; return {total: Math.round(q * r * 100) / 100, t: typeof q, big: NumberLong(5), d: NumberDecimal('1.10')}; }", "args": ["$q", "$breaks"], "lang": "js"}}
    acc = {"$accumulator": {"init": "function(x) { return {s: 0, n: x} }", "initArgs": [1], "accumulate": "function(s, q, w) { return {s: s.s + q * w, n: s.n + 1} }", "accumulateArgs": ["$q", "$_id"], "merge": "function(a, b) { return {s: a.s + b.s, n: a.n + b.n - 1} }", "finalize": "function(s) { return s.s / (s.n - 1) }", "lang": "js"}}
    nest = [{"$lookup": {"from": "cust", "let": {"g": "$g", "q": "$q"}, "pipeline": [{"$match": {"$expr": {"$and": [{"$eq": ["$g", "$$g"]}, {"$lte": ["$min", "$$q"]}]}}}, {"$lookup": {"from": "p", "let": {"d": "$disc", "g2": "$$g"}, "pipeline": [{"$match": {"$expr": {"$eq": ["$g", "$$g2"]}}}, {"$sort": {"q": -1}}, {"$limit": 2}, {"$project": {"x": {"$multiply": ["$q", "$$d", "$$q"]}}}], "as": "in"}}, {"$sort": {"_id": 1}}], "as": "c"}}, {"$sort": {"_id": 1}}]
    return [attempt(db.p.aggregate, p) for p in ([{"$sort": {"_id": 1}}, {"$project": {"x": js}}], [{"$group": {"_id": "$g", "w": acc}}, {"$sort": {"_id": 1}}], nest, [{"$match": {"$where": "this.q > 5 && this.breaks[0].p == 9"}}, {"$sort": {"_id": 1}}])] + [attempt(lambda **k: sorted(map(str, db.command("mapReduce", "p", **k)["results"])), map="function() { emit(this.g, {n: 1, q: this.q}) }", reduce="function(k, v) { return {n: Array.sum(v.map(x => x.n)), q: Array.sum(v.map(x => x.q))} }", finalize="function(k, v) { return v.q / v.n }", out={"inline": 1}, sort={"g": 1}),
        attempt(db.p.update_many, {}, [{"$set": {"offer": {"$let": {"vars": {"b": {"$last": {"$filter": {"input": "$breaks", "cond": {"$gte": ["$q", "$$this.from"]}}}}}, "in": {"$multiply": ["$$b.p", {"$getField": "q"}]}}}}}, {"$set": {"d": {"$dateAdd": {"startDate": T0, "unit": "month", "amount": "$_id"}}}}]), attempt(db.p.find, {}, sort=[("offer", -1), ("_id", 1)])]

@test
def patience(c, db):
    """A clerk goes to lunch with a transaction open: it ends by itself, and lets go of what it held."""
    c.admin.command("setParameter", 1, transactionLifetimeLimitSeconds=2); db.l.insert_many([{"_id": i} for i in range(3)]); out = []
    try:
        with c.start_session() as s:
            s.start_transaction(); db.l.update_one({"_id": 1}, {"$set": {"a": 1}}, session=s); w = late(db.l.update_one, {"_id": 1}, {"$set": {"b": 1}}); out += [w.waits()]; t = time.time(); out += [w.get(), 1 < time.time() - t < 5, attempt(db.l.find_one, {"_id": 1}, session=s), attempt(s.commit_transaction) if s.in_transaction else "over", attempt(db.l.find, {})]
    finally: c.admin.command("setParameter", 1, transactionLifetimeLimitSeconds=60)
    return out

@test
def ledger_in_order(c, db):
    """A journal stored by its number, and one that only holds the newest."""
    out = [attempt(lambda: db.create_collection("j", clusteredIndex={"key": {"_id": 1}, "unique": True, "name": "by number"}) is not None), attempt(lambda: db.create_collection("last", capped=True, size=20000, max=50) is not None)]; db.j.insert_many([{"_id": f"{i % 7}-{i:04}", "v": i, "a": i % 5} for i in range(500)]); db.j.create_index([("a", 1), ("v", -1)])
    out += [attempt(db.j.find, {"_id": {"$gte": "3-", "$lt": "3-01"}}), attempt(db.j.find, {"_id": {"$gt": "6-04"}}, hint="by number"), attempt(db.j.find, {"a": 2}, sort=[("v", 1)], limit=4), attempt(db.j.find, {}, sort=[("$natural", -1)], limit=3), attempt(db.j.delete_many, {"_id": {"$regex": "^2-"}}), attempt(db.j.find, {}, min=[("_id", "4-")], max=[("_id", "4-01")], hint=[("_id", 1)]), attempt(db.j.insert_one, {"_id": "3-0003"}), attempt(db.j.drop_index, "by number"), attempt(lambda: [dict(x) for x in db.j.list_indexes()]), attempt(db.j.count_documents, {"_id": {"$lt": "5"}})]
    db["last"].insert_many([{"_id": i, "t": "x" * 100} for i in range(120)]); out += [attempt(lambda: db["last"].distinct("_id")), attempt(db["last"].delete_one, {"_id": 100}), attempt(db["last"].update_one, {"_id": 110}, {"$set": {"t": "y" * 500}}), attempt(db["last"].replace_one, {"_id": 111}, {"t": "z"}), attempt(db.command, "collMod", "last", cappedMax=10), attempt(db["last"].insert_one, {"_id": 500}), attempt(lambda: [d["_id"] for d in db["last"].find().sort("$natural", -1)])]
    with c.start_session() as s:
        s.start_transaction(); out += [attempt(db["last"].insert_one, {"_id": 501}, session=s)]; attempt(s.abort_transaction); s.start_transaction(); out += [attempt(db.j.insert_one, {"_id": "3-0003x"}, session=s), attempt(db.j.find, {"_id": {"$gte": "3-", "$lt": "3-002"}}, session=s), attempt(db.j.delete_many, {"_id": {"$lt": "1-"}}, session=s), attempt(s.commit_transaction), attempt(db.j.count_documents, {})]
    return out

@test
def places(c, db):
    """The nearest warehouse that has the part, and trucks in a region."""
    r = random.Random(2); db.w.insert_many([{"_id": i, "loc": {"type": "Point", "coordinates": [5 + r.random() * 5, 45 + r.random() * 4]}, "items": r.sample(["a", "b", "c", "d"], 2), "old": [r.random() * 9, r.random() * 9]} for i in range(300)]); db.w.create_index([("items", 1), ("loc", "2dsphere")]); db.w.create_index([("loc", "2dsphere")]); db.w.create_index([("old", "2d")]); here = {"type": "Point", "coordinates": [7.4, 46.9]}
    poly = {"type": "Polygon", "coordinates": [[[6, 46], [9, 46], [8, 48.5], [6, 46]]]}
    return [attempt(db.w.aggregate, [{"$geoNear": {"near": here, "distanceField": "d", "maxDistance": 60000, "query": {"items": "a"}, "spherical": True, "key": "loc", "includeLocs": "at"}}, {"$limit": 12}]), attempt(db.w.find, {"loc": {"$geoWithin": {"$geometry": poly}}, "items": "b"}, sort=[("_id", 1)]), attempt(db.w.find, {"loc": {"$nearSphere": {"$geometry": here, "$minDistance": 30000, "$maxDistance": 50000}}}, limit=9), attempt(db.w.find, {"old": {"$near": [4, 4], "$maxDistance": 1}}), attempt(db.w.count_documents, {"old": {"$geoWithin": {"$center": [[3, 3], 2]}}}), attempt(db.w.find, {"loc": {"$geoIntersects": {"$geometry": {"type": "LineString", "coordinates": [[5, 45], [10, 49]]}}}}),
        attempt(db.w.insert_one, {"loc": {"type": "Point", "coordinates": [200, 5]}}), attempt(db.w.aggregate, [{"$geoNear": {"near": here, "distanceField": "d"}}])]

@test
def big_orders(c, db):
    """Orders that grow to the largest size a document may have, alone and in a transaction."""
    db.o.insert_one({"_id": 1, "l": []}); s = "x" * 1000000; out = [attempt(db.o.update_one, {"_id": 1}, {"$push": {"l": {"$each": [s] * 15}}}), attempt(db.o.update_one, {"_id": 1}, {"$push": {"l": {"$each": [s] * 2}}}), attempt(db.o.update_one, {"_id": 1}, [{"$set": {"m": "$l"}}]), attempt(lambda: list(db.o.aggregate([{"$set": {"m": "$l"}}]))), attempt(lambda: len(list(db.o.aggregate([{"$set": {"m": "$l"}}, {"$project": {"n": {"$size": "$m"}}}]))))]
    with c.start_session() as t:
        t.start_transaction(); out += [attempt(db.o.insert_many, [{"_id": 10 + i, "l": [s] * 14} for i in range(4)], session=t), attempt(db.o.update_many, {"_id": {"$gte": 10}}, {"$set": {"x": 1}}, session=t), attempt(t.commit_transaction), attempt(db.o.count_documents, {"x": 1}), attempt(lambda: list(db.o.aggregate([{"$group": {"_id": None, "a": {"$push": "$l"}}}, {"$project": {"n": {"$size": "$a"}}}])))]
    return out + [attempt(db.o.find_one_and_update, {"_id": 1}, {"$set": {"l.3": "short"}}, projection={"l": {"$slice": [3, 1]}}, return_document=True), attempt(lambda: list(db.o.aggregate([{"$unwind": "$l"}, {"$group": {"_id": {"$strLenCP": "$l"}, "n": {"$sum": 1}}}, {"$sort": {"_id": 1}}])))]

@test
def follow_from_anywhere(c, db):
    """A follower that starts again from every event, also inside a transaction, gets exactly what comes after."""
    db.create_collection("a"); db.create_collection("b"); evs = []
    with c[db.name].watch(max_await_time_ms=300) as s:
        db.a.insert_one({"_id": 0})
        with c.start_session() as t, t.start_transaction():
            for i in range(1, 5): db.a.insert_one({"_id": i}, session=t); db.b.update_one({"_id": i}, {"$set": {"x": i}}, upsert=True, session=t)
            db.a.update_many({}, {"$inc": {"n": 1}}, session=t)
        db.a.bulk_write([DeleteOne({"_id": 2}), InsertOne({"_id": 9}), UpdateMany({}, {"$inc": {"n": 1}})]); db.a.insert_many([{"_id": 20}, {"_id": 21}]); db.b.drop()
        quiet = 0
        while quiet < 2:
            x = s.try_next(); quiet = 0 if x else quiet + 1
            if x: evs.append(x)
    out = [calm(evs)]
    for n, x in enumerate(evs):
        with c[db.name].watch(resume_after=x["_id"], max_await_time_ms=50, batch_size=2) as s:
            got = []
            while len(got) < len(evs) - n - 1 and (y := s.try_next()): got.append(y)
            out.append([len(got), got == evs[n + 1:], s.try_next()])
    return out + [attempt(lambda: db.b.watch(resume_after=evs[-1]["_id"]).try_next()), attempt(lambda: db.b.watch(start_after=evs[-1]["_id"], max_await_time_ms=50).try_next()), attempt(lambda: db.a.watch([{"$group": {"_id": 1}}]).try_next()), attempt(lambda: db.a.watch([{"$unset": "_id"}], start_after=evs[0]["_id"]).try_next())]

@test
def who_may(c, db):
    """Roles of an ERP: a clerk may post but not change, an auditor may read some tables, also in transactions and joins. Rights only bind with sign-in on, so here only the definitions are compared."""
    n = db.name; db.command("dropAllUsersFromDatabase"); db.command("dropAllRolesFromDatabase")
    out = [attempt(db.command, "createRole", "clerk", privileges=[{"resource": {"db": n, "collection": "journal"}, "actions": ["insert", "find"]}, {"resource": {"db": n, "collection": ""}, "actions": ["listIndexes"]}], roles=[]), attempt(db.command, "createRole", "auditor", privileges=[], roles=["clerk", {"role": "read", "db": n}], authenticationRestrictions=[{"clientSource": ["10.0.0.0/8"]}]), attempt(db.command, "grantPrivilegesToRole", "clerk", privileges=[{"resource": {"db": n, "collection": "journal"}, "actions": ["update"]}]), attempt(db.command, "createRole", "x", privileges=[{"resource": {"db": n, "collection": "a"}, "actions": ["fly"]}], roles=[]),
        attempt(db.command, "createUser", "eve", pwd="p", roles=["auditor"], customData={"dept": 4}), attempt(db.command, "createUser", "eve", pwd="p", roles=[]), attempt(db.command, "rolesInfo", "auditor", showPrivileges=True), attempt(db.command, "usersInfo", "eve", showPrivileges=True), attempt(db.command, "dropRole", "clerk"), attempt(db.command, "rolesInfo", "auditor", showPrivileges=True), attempt(db.command, "updateUser", "eve", roles=[{"role": "nope", "db": n}])]
    return [([{k: v for k, v in u.items() if k != "userId"} for u in x["users"]] if isinstance(x, dict) and "users" in x else x) for x in out]

@test
def fuzzy_search(c, db):
    """Search over parts in two languages, with weights and more conditions."""
    w = ["bearing", "bearings", "Welle", "Wellen", "shaft", "running", "run", "Gehäuse", "the", "steel-bolt", "M8x20", "naïve"]; r = random.Random(3); db.t.insert_many([{"_id": i, "kind": i % 3, "name": " ".join(r.choices(w, k=3)), "text": [" ".join(r.choices(w, k=5))], "language": r.choice(["english", "german"]), "n": i} for i in range(200)]); db.t.create_index([("kind", 1), ("name", "text"), ("text", "text"), ("n", 1)], weights={"name": 7}); sc = {"$meta": "textScore"}; out = []
    for q in ({"$search": "bearing"}, {"$search": "Wellen -shaft"}, {"$search": "wellen", "$language": "german"}, {"$search": "\"steel-bolt\" run"}, {"$search": "NAIVE", "$diacriticSensitive": True}, {"$search": "Run", "$caseSensitive": True}, {"$search": "the"}, {"$search": "gehause m8x20"}): out += [attempt(db.t.find, {"kind": 1, "$text": q}, {"s": sc}, sort=[("s", sc), ("_id", 1)]), attempt(lambda: list(db.t.aggregate([{"$match": {"kind": {"$eq": 2}, "$text": q, "n": {"$gt": 50}}}, {"$group": {"_id": None, "n": {"$sum": 1}, "s": {"$max": {"$round": [sc, 8]}}}}])))]
    return out + [attempt(db.t.find, {"$text": {"$search": "x"}}), attempt(db.t.create_index, [("name", "text")])]

def first(a, b, p=""):
    """The places where two answers differ."""
    if type(a) != type(b): return [(p, a, b)]
    if isinstance(a, dict):
        d = [(p + f".{k}", a.get(k, "(missing)"), b.get(k, "(missing)")) for k in {**a, **b} if (k in a) != (k in b)]
        return d + [x for k in a if k in b for x in first(a[k], b[k], f"{p}.{k}")] or []
    if isinstance(a, list): return ([(p, f"{len(a)} long: {str(a)[:200]}", f"{len(b)} long: {str(b)[:200]}")] if len(a) != len(b) else []) + [x for i, (x_, y_) in enumerate(zip(a, b)) for x in first(x_, y_, f"{p}[{i}]")]
    return [] if a == b or a != a and b != b else [(p, a, b)]

def main():
    a = argparse.ArgumentParser(); a.add_argument("mongodb"); a.add_argument("kalkidb"); a.add_argument("names", nargs="*"); a.add_argument("--show", type=int, default=14); a = a.parse_args(); n = 0
    from concurrent.futures import ThreadPoolExecutor
    for name in a.names or TESTS:
        def go(uri):
            c = MongoClient(uri, directConnection=True); db = c[f"corner_{name}"]; c.drop_database(db.name); t = time.time()
            try: r = TESTS[name](c, db)
            except Exception: r = ["the test itself failed: " + traceback.format_exc()[-700:]]; print(r[0])
            return calm(r), time.time() - t
        with ThreadPoolExecutor(2) as p: (x, t), (y, u) = p.map(go, (a.mongodb, a.kalkidb))
        d = first(x, y); n += bool(d); print(f"{name}: {len(x)} answers, {'the same' if not d else str(len(d)) + ' differences'} ({t:.1f} s on MongoDB, {u:.1f} s on KalkiDB)")
        for q, v, w in d[:a.show]: print(f"    {q}\n        MongoDB: {str(v)[:420]}\n        KalkiDB: {str(w)[:420]}")
    sys.exit(bool(n))
if __name__ == "__main__": main()
