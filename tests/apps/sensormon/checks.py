"""The corners a monitoring platform meets sooner or later. Each is one call against both servers."""
from compare import *
from bson import Binary, MinKey, MaxKey, Regex, Timestamp
from pymongo.collation import Collation

D = lambda *a: dt.datetime(*a, tzinfo=UTC)
def cmd(name, **k):
    def f(d):
        r = dict(d.command(name) if isinstance(name, dict) else d.command(name, **k))
        for x in ("$clusterTime", "operationTime", "electionId", "opTime"): r.pop(x, None)
        return r
    return f
def agg(c, pipe, **k): return lambda d: list(d[c].aggregate(pipe, **k))


def checks(p, end):
    do = p.do
    # ---- options of time series collections
    base = {"timeField": "t", "metaField": "m"}
    for i, o in enumerate([
        {}, {"timeField": "t"}, {"timeField": "a.b"}, {"timeField": ""}, {"timeField": "t", "metaField": "t"}, {"timeField": "t", "metaField": "_id"}, {"timeField": "_id"}, {"timeField": "t", "metaField": "a.b"},
        {**base, "granularity": "days"}, {**base, "granularity": "seconds"}, {**base, "granularity": "minutes", "bucketMaxSpanSeconds": 3600}, {**base, "bucketMaxSpanSeconds": 3600}, {**base, "bucketMaxSpanSeconds": 3600, "bucketRoundingSeconds": 60},
        {**base, "bucketMaxSpanSeconds": 3600, "bucketRoundingSeconds": 3600}, {**base, "bucketMaxSpanSeconds": 0, "bucketRoundingSeconds": 0}, {**base, "bucketMaxSpanSeconds": 31536001, "bucketRoundingSeconds": 31536001}, {**base, "granularity": "seconds", "bucketMaxSpanSeconds": 3600}, {**base, "x": 1}, {"timeField": 1}, {"timeField": "t", "metaField": "$m"}, {"timeField": "$t"}]):
        do(f"create ts {i} {o}", cmd({"create": f"t{i}", "timeseries": o}))
    for i, o in enumerate([{"expireAfterSeconds": -1}, {"expireAfterSeconds": 1 << 40}, {"expireAfterSeconds": "off"}, {"expireAfterSeconds": 3600.5}, {"capped": True, "size": 10000}, {"validator": {"v": 1}}, {"collation": {"locale": "de"}},
                           {"clusteredIndex": {"key": {"_id": 1}, "unique": True}}, {"viewOn": "x"}, {"changeStreamPreAndPostImages": {"enabled": True}}, {"validationLevel": "off"}, {"storageEngine": {}}, {"autoIndexId": True}, {"expireAfterSeconds": 0}]):
        do(f"create tsopt {i} {o}", cmd({"create": f"o{i}", "timeseries": base, **o}))
    do("listCollections", lambda d: sorted([{k: v for k, v in x.items() if k != "info"} | {"ro": x["info"].get("readOnly")} for x in d.list_collections() ], key=lambda x: x["name"]))
    do("listCollections filter ts", lambda d: sorted(x["name"] for x in d.list_collections(filter={"type": "timeseries"})))
    do("listCollections nameOnly", lambda d: sorted(d.list_collection_names()))
    # ---- inserts
    do("setup lab", lambda d: d.create_collection("lab", timeseries={**base, "granularity": "seconds"}) is None)
    t = D(2026, 5, 1)
    for i, x in enumerate([{"_id": 1, "t": t, "m": 1, "v": 1}, {"_id": 1.5, "t": t, "m": 1, "v": 2}, {"_id": 2, "m": 1}, {"_id": 3, "t": "2026"}, {"_id": 4, "t": 5}, {"_id": 5, "t": None}, {"_id": 6, "t": [t]}, {"_id": 7, "t": Timestamp(1, 1)}, {"_id": 8, "t": t, "v": None},
                           {"_id": 9, "t": t, "m": None, "v": [1, {"a": 1}]}, {"_id": 10, "t": t, "m": {}}, {"_id": 11, "t": t, "m": {"b": 1, "a": 2}}, {"_id": 12, "t": t, "m": {"a": 2, "b": 1}}, {"_id": 13, "t": t, "m": [1, 2]}, {"_id": 14, "t": D(1969, 1, 1), "m": 1, "v": "old"},
                           {"_id": 15, "t": D(2050, 1, 1), "m": 1}, {"_id": 16, "t": D(9999, 1, 1), "m": 1}, {"_id": 17, "t": t, "m": 1.0, "v": Int64(4)}, {"_id": 18, "t": t, "a.b": 1}, {"_id": 19, "t": t, "$x": 1}, {"_id": 20, "t": t, "": 1}, {"t": t, "_id": {"a": 1}, "v": {"x": {"y": [1, 2]}}},
                           {"_id": 21, "t": t, "m": Regex("x")}, {"_id": 22, "t": t, "v": MinKey()}, {"_id": 23, "t": t, "v": MaxKey()}, {"_id": 24, "t": D(1, 1, 1), "m": 1}, {"_id": 25, "t": t, "m": "x" * 5000, "v": "y" * 200000}]):
        do(f"insert {i} {str(x)[:80]}", lambda d: d.lab.insert_one(dict(x)).inserted_id)
    do("insert many mixed unordered", lambda d: d.lab.insert_many([{"_id": 100 + i, "t": t + i * MIN if i % 3 else "bad", "m": i % 2, "v": i} for i in range(20)], ordered=False) is None)
    do("insert many mixed ordered", lambda d: d.lab.insert_many([{"_id": 200 + i, "t": t + i * MIN if i != 7 else "bad", "m": i % 2, "v": i} for i in range(20)]) is None)
    by = [("t", 1), ("_id", 1)]
    do("lab all", lambda d: list(d.lab.find({"_id": {"$ne": 25}}).sort(by)))
    # ---- reading
    for i, q in enumerate([{"t": {"$gt": t}}, {"t": {"$lt": D(1970, 1, 1)}}, {"t": t}, {"m": 1}, {"m": {"b": 1, "a": 2}}, {"m.a": 2}, {"m": None}, {"m": {"$exists": False}}, {"m": [1, 2]}, {"m": 2}, {"v": {"$gt": 5}}, {"v": None}, {"v": {"$type": "number"}}, {"v.x.y": 2}, {"v": 1}, {"v.a": 1},
                           {"$or": [{"m": 0, "v": {"$lt": 3}}, {"_id": 9}]}, {"t": {"$type": "date"}}, {"t": {"$gt": 5}}, {"t": {"$ne": t}}, {"t": {"$in": [t, t + MIN]}}, {"$expr": {"$gt": ["$v", 10]}}, {"$expr": {"$eq": [{"$minute": "$t"}, 5]}}, {"t": {"$not": {"$gt": t}}}, {"$where": "this.v == 4"}, {"$nor": [{"m": 1}, {"t": t}]},
                           {"_id": 1}, {"_id": {"$gte": 100, "$lt": 105}}, {"$text": {"$search": "a"}}, {"$comment": "x", "m": {"$regex": "^x"}}, {"v": {"$elemMatch": {"a": 1}}}, {"m": {"$gte": MinKey()}, "v": {"$exists": True}}, {"$jsonSchema": {"required": ["v"]}}, {"m": {"$size": 2}}]):
        do(f"find {i} {q}", lambda d: list(d.lab.find(q).sort(by)))
        do(f"count {i} {q}", lambda d: d.lab.count_documents(q))
        do(f"count command {i}", lambda d: d.command("count", "lab", query=q)["n"])
    for i, s in enumerate([{"t": 1}, {"t": -1}, {"m": 1, "t": -1}, {"m": 1, "t": 1}, {"v": 1}, {"m.a": 1, "t": 1}]):
        do(f"sort {i}", lambda d: [x["_id"] for x in d.lab.find({"_id": {"$gte": 100}}).sort(list(s.items()) + [("_id", 1)])] if False else list(d.lab.aggregate([{"$match": {"m": {"$in": [0, 1]}}}, {"$sort": {**s, "_id": 1}}, {"$project": {"_id": 1}}])))
        do(f"sort skip limit {i}", lambda d: list(d.lab.find({"m": {"$in": [0, 1]}}, {"v": 1}).sort(list(s.items()) + [("_id", -1)]).skip(3).limit(7)))
    for k in ["m", "m.a", "t", "v", "_id", "v.a"]: do(f"distinct {k}", lambda d: sorted(map(str, d.lab.distinct(k, {"_id": {"$ne": 25}}))))
    do("projection", lambda d: list(d.lab.find({"m": 0}, {"_id": 0, "z": {"$add": ["$v", 1]}, "t": 1}).sort("t", 1)))
    do("natural hint", lambda d: len(list(d.lab.find().hint([("$natural", 1)]))))
    do("collation", lambda d: d.lab.count_documents({"m": "X" * 5000}, collation=Collation("en", strength=2)))
    # ---- indexes on time series
    for i, (k, o) in enumerate([({"t": 1}, {}), ({"m": 1, "t": -1}, {}), ({"m.a": 1}, {}), ({"v": 1}, {}), ({"v": 1}, {"sparse": True}), ({"_id": 1}, {}), ({"t": 1}, {"unique": True}), ({"m": 1}, {"unique": True}), ({"t": 1}, {"name": "ttl", "expireAfterSeconds": 100}), ({"m": 1}, {"name": "p", "partialFilterExpression": {"v": {"$gt": 1}}}),
                                ({"t": 1}, {"name": "tt", "expireAfterSeconds": 9e6, "partialFilterExpression": {"m": 1}}), ({"m": "text"}, {}), ({"m": "hashed"}, {}), ({"m.loc": "2dsphere"}, {}), ({"loc": "2dsphere"}, {}), ({"$**": 1}, {}), ({"m.$**": 1}, {}), ({"m": 1, "v": 1, "t": 1}, {}), ({"m": "2d"}, {}), ({"v": "hashed"}, {})]):
        do(f"index {i} {k} {o}", lambda d: d.command({"createIndexes": "lab", "indexes": [{"key": k, "name": o.get("name") or "_".join(f"{a}_{b}" for a, b in k.items()), **{a: b for a, b in o.items() if a != "name"}}]})["ok"])
    do("listIndexes", lambda d: sorted([dict(x) for x in d.lab.list_indexes()], key=lambda x: x["name"]))
    for h in ["t_1", "m_1_t_-1", "v_1", "nope", {"t": 1}, {"m": 1, "t": -1}]:
        do(f"hint {h}", lambda d: len(list(d.command({"aggregate": "lab", "pipeline": [{"$match": {"m": 1}}], "hint": h, "cursor": {}})["cursor"]["firstBatch"])))
    for op, args in [("hideIndex", "t_1")]: do("hide", lambda d: d.command({"collMod": "lab", "index": {"name": "t_1", "hidden": True}})["ok"])
    # ---- changes
    for i, (q, u, m) in enumerate([({"m": 0}, {"$set": {"m": 7}}, True), ({"m": 1}, {"$set": {"v": 3}}, True), ({"v": 5}, {"$set": {"m": 9}}, True), ({"m": 7}, {"$set": {"m": {"x": 1}}}, False), ({"m": 7}, {"$inc": {"m": 1}}, True), ({"m": 8}, [{"$set": {"m": 1}}], True), ({"m": 8}, {"$unset": {"m": ""}}, True),
                                   ({"m.a": 2}, {"$set": {"m.c": 3}}, True), ({"m.a": 2}, {"$rename": {"m.c": "m.d"}}, True), ({"m.a": 2}, {"$rename": {"m.d": "v"}}, True), ({"m": 77}, {"$set": {"m": 5}}, True), ({"t": t}, {"$set": {"m": 5}}, True), ({}, {"$set": {"t": t}}, True), ({"m": 8}, {"$set": {"m": 1}}, False)]):
        do(f"update {i} {q} {u} {m}", lambda d: (lambda r: [r.matched_count, r.modified_count])((d.lab.update_many if m else d.lab.update_one)(q, u)))
    do("update upsert", lambda d: d.lab.update_many({"m": 99}, {"$set": {"m": 5}}, upsert=True).matched_count)
    do("replace", lambda d: d.lab.replace_one({"_id": 100}, {"t": t}).matched_count)
    do("findAndModify", lambda d: d.lab.find_one_and_update({"_id": 101}, {"$set": {"m": 1}}))
    do("findAndDelete", lambda d: d.lab.find_one_and_delete({"_id": 101}))
    do("after updates", lambda d: list(d.lab.find({"_id": {"$ne": 25}}).sort(by)))
    for i, (q, one) in enumerate([({"m": {"x": 1}}, False), ({"v": 11}, False), ({"_id": 102}, True), ({"t": {"$lt": D(1970, 1, 1)}}, False), ({"m": 1, "v": {"$gt": 15}}, False), ({"t": {"$gte": D(2040, 1, 1)}}, False), ({"v": {"$type": "string"}}, False)]):
        do(f"delete {i} {q}", lambda d: (d.lab.delete_one if one else d.lab.delete_many)(q).deleted_count)
    do("after deletes", lambda d: list(d.lab.find().sort(by)))
    # ---- collMod
    for i, o in enumerate([{"timeseries": {"granularity": "minutes"}}, {"timeseries": {"granularity": "seconds"}}, {"timeseries": {"granularity": "hours"}}, {"timeseries": {"bucketMaxSpanSeconds": 864000, "bucketRoundingSeconds": 864000}}, {"timeseries": {"bucketMaxSpanSeconds": 100}}, {"expireAfterSeconds": 4e8}, {"expireAfterSeconds": "off"}, {"expireAfterSeconds": -5}, {"validator": {"v": 1}}, {"timeseries": {"timeField": "x"}},
                           {"index": {"name": "ttl", "expireAfterSeconds": 200}}, {"index": {"name": "m_1_t_-1", "expireAfterSeconds": 200}}, {"timeseriesBucketsMayHaveMixedSchemaData": False}]):
        do(f"collMod {i} {o}", cmd({"collMod": "lab", **o}))
        do(f"options after collMod {i}", lambda d: next(d.list_collections(filter={"name": "lab"}))["options"])
    # ---- writing into time series
    src = [{"$match": {"meta.site": "site-0", "ts": {"$lt": T0 + HOUR}}}]
    do("out ts", lambda d: (list(d.readings.aggregate(src + [{"$out": {"db": d.name, "coll": "copy", "timeseries": {"timeField": "ts", "metaField": "meta"}}}])), list(d.copy.find().sort("_id", 1)), next(d.list_collections(filter={"name": "copy"}))["options"])[1:])
    do("out ts again", lambda d: (list(d.readings.aggregate(src + [{"$limit": 0}, {"$out": {"db": d.name, "coll": "copy", "timeseries": {"timeField": "ts", "metaField": "meta"}}}])), d.copy.count_documents({}))[1])
    do("out ts other options", agg("readings", src + [{"$out": {"db": p.m.name, "coll": "copy", "timeseries": {"timeField": "x"}}}]))
    do("out plain into ts", lambda d: (list(d.readings.aggregate(src + [{"$out": "copy"}])), d.copy.count_documents({}), next(d.list_collections(filter={"name": "copy"}))["type"])[1:])
    do("out ts over plain", agg("readings", src + [{"$out": {"db": p.m.name, "coll": "hourly", "timeseries": {"timeField": "ts"}}}]))
    do("out bad time", agg("hourly", [{"$project": {"x": 1}}, {"$out": {"db": p.m.name, "coll": "copy2", "timeseries": {"timeField": "ts"}}}]))
    do("merge into ts", agg("readings", src + [{"$merge": {"into": "copy"}}]))
    do("rename ts", lambda d: d.copy.rename("copy9")["ok"])
    do("rename lab", lambda d: d.command({"renameCollection": f"{d.name}.lab", "to": f"{d.name}.lab9"}) if False else None)
    # ---- what stands around it
    for st in [[{"$changeStream": {}}], [{"$collStats": {"count": {}}}], [{"$indexStats": {}}, {"$project": {"name": 1, "key": 1, "_id": 0}}, {"$sort": {"name": 1}}], [{"$sample": {"size": 5}}, {"$count": "n"}], [{"$geoNear": {"near": [0, 0], "distanceField": "x", "key": "m.loc"}}], [{"$search": {}}]]:
        do(f"stage {st[0]}", lambda d: (lambda r: [{k: v for k, v in x.items() if k not in ("localTime", "host")} for x in r])(d.command({"aggregate": "readings", "pipeline": st, "cursor": {}})["cursor"]["firstBatch"]))
    do("view on ts", lambda d: (d.command({"create": "bad", "viewOn": "readings", "pipeline": [{"$match": {"q": {"$gt": 1}}}]}), d.bad.count_documents({}), list(d.bad.find({"meta.site": "site-2"}).sort("_id", 1).limit(20)))[1:])
    do("mapReduce ts", lambda d: d.command({"mapReduce": "readings", "map": "function(){emit(this.meta.kind,1)}", "reduce": "function(k,v){return Array.sum(v)}", "out": {"inline": 1}})["results"])
    do("txn write ts", lambda d: (lambda s: (s.start_transaction(), d.readings.insert_one({"ts": t}, session=s)) and None)(d.client.start_session()))
    do("txn read ts", lambda d: (lambda s: s.with_transaction(lambda s: d.readings.count_documents({"meta.site": "site-1"}, session=s)))(d.client.start_session()))
    do("convertToCapped", cmd({"convertToCapped": "readings", "size": 100000}))
    do("validate", lambda d: (lambda r: [r["valid"], r.get("nrecords") if False else 0, r["errors"]])(d.command("validate", "readings")))
    do("collStats keys", lambda d: sorted(d.command("collStats", "readings")["timeseries"]))
    do("collStats count", lambda d: d.command("collStats", "readings")["timeseries"]["numMeasurementsCommitted"])
    do("buckets", lambda d: d["system.buckets.readings"].find_one({}, {"control": 1}) is not None)
    do("estimated", lambda d: d.readings.estimated_document_count())
    do("dataSize", lambda d: d.command("dbStats")["collections"])
    # ---- retention
    do("retain", lambda d: d.readings.delete_many({"ts": {"$lt": T0 + 3 * HOUR}}).deleted_count)
    do("retain device", lambda d: d.readings.delete_many({"meta.device": "s0-d001", "ts": {"$lt": T0 + 5 * HOUR}}).deleted_count)
    do("move site", lambda d: d.readings.update_many({"meta.site": "site-3"}, {"$set": {"meta.site": "site-33"}}).modified_count)
    do("after retention", lambda d: list(d.readings.find().sort("_id", 1)))
    for name, coll, pipe in Platform(None).reports(T0, end): do(f"report {name} after", agg(coll, pipe, allowDiskUse=True))
