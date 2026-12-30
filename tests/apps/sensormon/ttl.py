"""Old readings that expire: in time series, by a partial TTL index, in a plain collection, beside late readings that are already too old. usage: ttl.py PORT"""
import pymongo, sys, time, datetime as dt
from app import UTC
c = pymongo.MongoClient("127.0.0.1", int(sys.argv[1]), directConnection=True, tz_aware=True); d = c.ttl; c.drop_database("ttl")
c.admin.command({"setParameter": 1, "ttlMonitorSleepSecs": 2})
now = dt.datetime.now(UTC).replace(microsecond=0); H = dt.timedelta(hours=1)
d.create_collection("ts", timeseries={"timeField": "ts", "metaField": "m", "granularity": "seconds"}, expireAfterSeconds=6 * 3600)
d.create_collection("part", timeseries={"timeField": "ts", "metaField": "m"}); d.part.create_index([("ts", 1)], expireAfterSeconds=6 * 3600, partialFilterExpression={"m": "short"})
d.plain.create_index("ts", expireAfterSeconds=6 * 3600); d.pp.create_index("ts", expireAfterSeconds=6 * 3600, partialFilterExpression={"m": "short"})
rows = [{"ts": now - i * dt.timedelta(minutes=6), "m": ["short", "long"][j], "i": i} for i in range(240) for j in range(2)]
rows += [{"ts": now - 5000 * H, "m": "short", "i": -1}, {"ts": dt.datetime(1960, 1, 1, tzinfo=UTC), "m": "short", "i": -2}, {"ts": now + 100 * H, "m": "short", "i": -3}]
for n in ("ts", "part", "plain", "pp"): d[n].insert_many([dict(x) for x in rows])
d.plain.insert_many([{"ts": None}, {"ts": "x"}, {"ts": [now, now - 20 * H]}, {"x": 1}])
for w in range(2):
    time.sleep(8); print(sys.argv[1], w, {n: [d[n].count_documents({}), d[n].count_documents({"m": "short"}), (d[n].find_one({"i": {"$gte": 0}}, sort=[("ts", 1)]) or {"i": None})["i"], d[n].count_documents({"i": -1}), d[n].count_documents({"i": -2})] for n in ("ts", "part", "plain", "pp")})
    if w == 0:
        d.command({"collMod": "ts", "expireAfterSeconds": 3600}); d.command({"collMod": "plain", "index": {"name": "ts_1", "expireAfterSeconds": 3600}}); 
        for n in ("ts", "plain"): d[n].insert_one({"ts": now - 50 * H, "m": "long", "i": 7})
d.command({"collMod": "ts", "expireAfterSeconds": "off"}); d.ts.insert_one({"ts": now - 50 * H, "m": 1, "i": 9}); time.sleep(5); print(sys.argv[1], "off", d.ts.count_documents({"i": 9}))
