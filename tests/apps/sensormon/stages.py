"""Which reports over a whole collection fail for lack of memory, with allowDiskUse. usage: stages.py PORT N..."""
import pymongo, sys, time, random, datetime as dt
port = int(sys.argv[1]); c = pymongo.MongoClient("127.0.0.1", port, directConnection=True, tz_aware=True); d = c.stages; c.drop_database("stages"); T = dt.datetime(2026, 6, 1); r = random.Random(1)
P = {
 "window: $shift": [{"$setWindowFields": {"partitionBy": "$meta.device", "sortBy": {"ts": 1}, "output": {"p": {"$shift": {"output": "$v", "by": -1}}}}}, {"$match": {"p": {"$gt": 1e9}}}, {"$count": "n"}],
 "window: 10 minutes": [{"$setWindowFields": {"partitionBy": "$meta.device", "sortBy": {"ts": 1}, "output": {"p": {"$avg": "$v", "window": {"range": [-10, 0], "unit": "minute"}}}}}, {"$group": {"_id": None, "a": {"$sum": 1}}}],
 "fill: last value": [{"$fill": {"partitionByFields": ["meta.device"], "sortBy": {"ts": 1}, "output": {"v": {"method": "locf"}}}}, {"$group": {"_id": None, "a": {"$sum": 1}}}],
 "densify": [{"$densify": {"field": "ts", "partitionByFields": ["meta.device"], "range": {"step": 10, "unit": "second", "bounds": "partition"}}}, {"$group": {"_id": None, "a": {"$sum": 1}}}],
 "bucketAuto": [{"$bucketAuto": {"groupBy": "$v", "buckets": 20}}],
 "sort then group": [{"$sort": {"meta.device": 1, "ts": 1}}, {"$group": {"_id": "$meta.device", "first": {"$first": "$v"}, "n": {"$sum": 1}}}, {"$count": "n"}],
}
n = 0; d.r.create_index([("meta.device", 1), ("ts", 1)])
for N in map(int, sys.argv[2:]):
    while n < N: d.r.insert_many([{"ts": T + dt.timedelta(seconds=i // 500 * 10), "meta": {"device": i % 500, "site": "plant-3", "kind": "temperature"}, "v": round(r.gauss(20, 3), 2), "h": 44, "ok": True} for i in range(n, n + 5000)], ordered=False); n += 5000
    for k, p in P.items():
        s = time.time()
        try: x = list(d.r.aggregate(p, allowDiskUse=True)); x = "ok"
        except Exception as e: x = "FAILS " + str(getattr(e, "code", "")) + " " + str(e).split("caused by :: ")[-1][:140]
        print(f"{port} {N:8} {k:20} {time.time()-s:6.2f}s {x}", flush=True)
