"""Each difference found, as small as it gets, on both servers. usage: repro.py [NUMBER...]   (MongoDB on 27117, KalkiDB on 27118)"""
import pymongo, sys, time, random, datetime as dt
T = dt.datetime(2026, 6, 1); S = dt.timedelta(seconds=1)
def ts(d, n="ts"): return d.create_collection(n, timeseries={"timeField": "t", "metaField": "m", "granularity": "seconds"})
def fill(c, n):
    r = random.Random(1)
    for a in range(0, n, 10000): c.insert_many([{"t": T + i // 500 * 10 * S, "m": {"d": i % 500, "s": "plant"}, "v": round(r.gauss(20, 3), 2), "ok": True} for i in range(a, a + 10000)], ordered=False)
def timed(f): s = time.time(); r = f(); return f"{time.time() - s:.2f} s, {r}"

def r1(d):
    "Window functions and $fill over a large collection fail, even with allowDiskUse (4 million readings; needs a minute)"
    fill(d.r, 4000000)
    p = [{"$setWindowFields": {"partitionBy": "$m.d", "sortBy": {"t": 1}, "output": {"p": {"$shift": {"output": "$v", "by": -1}}}}}, {"$match": {"p": {"$gt": 0}}}, {"$count": "n"}]
    return timed(lambda: list(d.r.aggregate(p, allowDiskUse=True)))
def r2(d):
    "Time series take many times the space (1 million readings), as storageSize of collStats"
    fill(ts(d), 1000000); d.client.admin.command("fsync"); time.sleep(2)
    return f"{d.command('collStats', 'ts')['storageSize'] / 1e6:.1f} bytes a reading"
def r3(d):
    "Changing the metadata of all readings, and deleting old ones, in a time series is slower (1 million readings)"
    fill(ts(d), 1000000)
    return ["update " + timed(lambda: d.ts.update_many({"m.s": "plant"}, {"$set": {"m.s": "hall"}}).modified_count), "delete " + timed(lambda: d.ts.delete_many({"t": {"$lt": T + 10000 * S}}).deleted_count)]
def r4(d):
    "$densify leaves out the parent of a nested partition field that is missing"
    d.a.insert_one({"_id": 1, "t": 1, "u": "b"}); return list(d.a.aggregate([{"$densify": {"field": "t", "partitionByFields": ["m.d", "u"], "range": {"step": 1, "bounds": [1, 3]}}}]))
def r5(d):
    "collStats has none of the numbers about buckets of a time series"
    ts(d).insert_one({"t": T, "m": 1}); return len(d.command("collStats", "ts")["timeseries"])
def r6(d):
    "A hint by key pattern, with a TTL index on the same key"
    ts(d).insert_one({"t": T, "m": 1}); d.ts.create_index([("t", 1)]); d.ts.create_index([("t", 1)], name="ttl", expireAfterSeconds=10 ** 9, partialFilterExpression={"m": 1})
    return len(list(d.ts.find({"m": 1}).hint([("t", 1)])))
def r7(d):
    "_id that is an array in a time series"
    return str(ts(d).insert_one({"t": T, "_id": [1]}).inserted_id)
def r8(d):
    "Insert into a time series in a transaction: shape of the error"
    ts(d); s = d.client.start_session(); s.start_transaction(); d.ts.insert_one({"t": T}, session=s)
def r9(d):
    "findOneAndDelete on a time series with retryable writes (needs a replica set)"
    ts(d).insert_one({"_id": 1, "t": T, "m": 1}); return d.ts.find_one_and_delete({"m": 1})
def r10(d):
    "collMod with timeseriesBucketsMayHaveMixedSchemaData"
    ts(d); return d.command({"collMod": "ts", "timeseriesBucketsMayHaveMixedSchemaData": False})["ok"]
if __name__ == "__main__":
    for i in [int(x) for x in sys.argv[1:]] or range(1, 11):
        f = globals()[f"r{i}"]; print(f"{i}. {f.__doc__}")
        for n, p in (("MongoDB", 27117), ("KalkiDB", 27118)):
            c = pymongo.MongoClient("127.0.0.1", p, directConnection=True); c.drop_database("repro")
            try: x = f(c.repro)
            except pymongo.errors.PyMongoError as e: x = f"{type(e).__name__} {e.code} {(e.details or {}).get('codeName')}: {str(e).split(', full error')[0][-170:]}"
            print(f"   {n}: {x}", flush=True); c.drop_database("repro")
