"""How long single inserts, reads by index and small deletes wait while something big runs on the same collection. usage: stall.py PORT [N]"""
import pymongo, sys, time, random, datetime as dt, threading
port, N = int(sys.argv[1]), int(sys.argv[2]) if len(sys.argv) > 2 else 1000000
c = pymongo.MongoClient("127.0.0.1", port, directConnection=True); d = c.stall; c.drop_database("stall"); T = dt.datetime(2026, 6, 1); r = random.Random(1)
d.create_collection("ts", timeseries={"timeField": "ts", "metaField": "m", "granularity": "seconds"})
def rows(a, b): return [{"_id": i, "ts": T + dt.timedelta(seconds=i // 100), "m": {"d": i % 100}, "v": r.random(), "k": i % 1000, "p": "x" * 40} for i in range(a, b)]
for n in ("ts", "raw"):
    d[n].create_index([("m.d", 1), ("ts", -1)])
    def ins(k):
        for a in range(k * 5000, N, 20000): d[n].insert_many(rows(a, a + 5000), ordered=False)
    t = [threading.Thread(target=ins, args=(k,)) for k in range(4)]; [x.start() for x in t]; [x.join() for x in t]
def during(what, coll, f):
    lat, stop = {"insert": [], "find": [], "update other": []}, []
    def go(k, g):
        i = 0
        while not stop: s = time.time(); g(i); lat[k].append(time.time() - s); i += 1; time.sleep(.002)
    now = T + dt.timedelta(days=30)
    ts = [threading.Thread(target=go, args=a) for a in (("insert", lambda i: d[coll].insert_one({"ts": now, "m": {"d": 7}, "v": 1})), ("find", lambda i: list(d[coll].find({"m.d": i % 100}).sort("ts", -1).limit(5))), ("update other", lambda i: d.state.update_one({"_id": i % 50}, {"$inc": {"n": 1}}, upsert=True)))]
    [t.start() for t in ts]; time.sleep(.3)
    for v in lat.values(): v.clear()
    s = time.time()
    try: x = f()
    except Exception as e: x = "ERROR " + str(e)[:150]
    el = time.time() - s; stop.append(1); [t.join() for t in ts]
    print(f"{port} {coll:4} {what:26} {el:6.2f}s {str(x)[:60]:60}  longest wait: " + ", ".join(f"{k} {max(v or [0])*1000:.0f} ms ({len(v)})" for k, v in lat.items()), flush=True)
half = T + dt.timedelta(seconds=N // 200)
for coll in ("ts", "raw"):
    during("build an index", coll, lambda: d[coll].create_index([("v", 1), ("ts", 1)]))
    during("update every reading" if coll == "raw" else "update meta of all", coll, lambda: d[coll].update_many({"m.d": {"$gte": 0}}, {"$set": {"m.x": 1}}).modified_count)
    during("roll-up with $merge", coll, lambda: list(d[coll].aggregate([{"$group": {"_id": {"d": "$m.d", "t": {"$dateTrunc": {"date": "$ts", "unit": "second", "binSize": 10}}}, "v": {"$avg": "$v"}}}, {"$merge": "roll_" + coll}])))
    during("delete the older half", coll, lambda: d[coll].delete_many({"ts": {"$lt": half}}).deleted_count)
    during("$out of the rest", coll, lambda: list(d[coll].aggregate([{"$out": "copy_" + coll}])))
    during("validate full", coll, lambda: d.command("validate", coll, full=True)["valid"])
    during("drop an index", coll, lambda: d[coll].drop_index("v_1_ts_1"))
