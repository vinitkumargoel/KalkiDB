"""The checks with PyMongo, also in versions that applications still pin. usage: python.py <uri>"""
import datetime, sys, threading
import bson, gridfs, pymongo
from bson.codec_options import CodecOptions
from pymongo import InsertOne, UpdateOne, DeleteOne

client = pymongo.MongoClient(sys.argv[1])
name = "drv_py" + pymongo.version.replace(".", "_")
client.drop_database(name)
db = client[name]
c, bank = db.c, db.bank


def check(name):
    def run(f):
        try:
            r = f()
        except pymongo.errors.PyMongoError as e:
            r = f"error {getattr(e, 'code', None)} {type(e).__name__}"
        print(f"{name}: {r!r}", flush=True)
    return run


check("insert")(lambda: len(c.insert_many([{"_id": i, "a": i % 10, "s": "x" * i} for i in range(1000)]).inserted_ids))
check("cursor")(lambda: sum(d["_id"] for d in c.find({"a": {"$gt": 3}}, batch_size=37).sort("_id", -1)))
check("skip, limit and hint")(lambda: [d["_id"] for d in c.find({}, {"_id": 1}).sort([("a", 1), ("_id", -1)]).skip(3).limit(5)])
check("update")(lambda: c.update_many({"a": 1}, {"$inc": {"n": 1}}).raw_result["nModified"])
check("upsert")(lambda: c.replace_one({"_id": "u"}, {"b": 1}, upsert=True).upserted_id)
check("duplicate")(lambda: c.insert_one({"_id": 1}))


@check("bulk")
def bulk():
    try:
        c.bulk_write([InsertOne({"_id": 1}), InsertOne({"_id": 5000}), UpdateOne({"_id": 5000}, {"$set": {"a": 1}}), DeleteOne({"_id": 2})], ordered=False)
    except pymongo.errors.BulkWriteError as e:
        return [e.details[k] for k in ("nInserted", "nModified", "nRemoved")] + [x["code"] for x in e.details["writeErrors"]]


check("find and modify")(lambda: c.find_one_and_update({"_id": 3}, {"$set": {"z": 1}}, {"s": 0}, return_document=True))
check("aggregate")(lambda: list(c.aggregate([{"$match": {"a": {"$type": "number"}}}, {"$group": {"_id": "$a", "n": {"$sum": 1}}}, {"$sort": {"_id": 1}}])))
check("indexes")(lambda: [c.create_index([("a", 1), ("_id", -1)], background=True), c.create_index("n", sparse=True), sorted(c.index_information())])
check("explain")(lambda: "IXSCAN" in str(c.find({"a": 3}).explain()))
check("counts")(lambda: [c.count_documents({"a": 4}), c.estimated_document_count(), len(c.distinct("a")), sorted(db.list_collection_names())])
check("map reduce")(lambda: sorted(d["value"] for d in db.command("mapReduce", "c", map=bson.Code("function() { if (this.a < 3) emit(this.a, 1) }"), reduce=bson.Code("function(k, v) { return Array.sum(v) }"), out={"inline": 1})["results"]))


@check("types")
def types():
    c.insert_one({"_id": "t", "d": bson.Decimal128("1.10"), "l": bson.Int64(2**53 + 1), "b": b"hi", "t": datetime.datetime(1960, 1, 1), "ts": bson.Timestamp(1, 2), "r": bson.Regex("a", "i"), "m": bson.MinKey(), "n": None, "f": float("inf"), "j": bson.Code("x", {"y": 1})})
    d = c.with_options(CodecOptions(tz_aware=True)).find_one({"_id": "t"})
    return {**d, "t": d["t"].isoformat()}


@check("transaction")
def transaction():
    bank.insert_many([{"_id": "a", "n": 100}, {"_id": "b", "n": 0}])

    def move(s):
        bank.update_one({"_id": "a"}, {"$inc": {"n": -10}}, session=s)
        bank.update_one({"_id": "b"}, {"$inc": {"n": 10}}, session=s)
    with client.start_session() as s:
        s.with_transaction(move)
    return list(bank.find().sort("_id", 1))


@check("transactions that conflict")
def conflict():
    def add(s):
        bank.update_one({"_id": "a"}, {"$set": {"n": bank.find_one({"_id": "a"}, session=s)["n"] + 1}}, session=s)

    def one():
        with client.start_session() as s:
            s.with_transaction(add)
    ts = [threading.Thread(target=one) for _ in range(8)]
    [t.start() for t in ts]
    [t.join() for t in ts]
    return bank.find_one({"_id": "a"})["n"]


@check("change stream")
def stream():
    db.w.insert_one({"_id": 0})
    with db.w.watch(max_await_time_ms=500) as s:
        s.try_next()
        db.w.insert_many([{"_id": 1}, {"_id": 2}, {"_id": 3}])
        first = next(s)
    with db.w.watch(resume_after=first["_id"]) as s:
        return [d["documentKey"]["_id"] for d in (first, next(s), next(s))]


check("GridFS")(lambda: (lambda fs: len(fs.get(fs.put(b"q" * 600000, filename="f")).read()))(gridfs.GridFS(db)))
check("compression")(lambda: pymongo.MongoClient(sys.argv[1], compressors="zlib")[name].c.count_documents({"a": 5}))
