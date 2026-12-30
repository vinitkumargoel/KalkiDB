"""A time series larger than memory: ingestion, reports, index build beside writes, deletes and what comes back. usage: large.py PORT N"""
import os, pymongo, sys, time, random, subprocess, datetime as dt, threading
from bson import encode; from bson.raw_bson import RawBSONDocument
port, N = int(sys.argv[1]), int(sys.argv[2]); name = {27117: "mongo", 27118: "kalki", 27119: "kalkiz"}[port]
c = pymongo.MongoClient("127.0.0.1", port, directConnection=True, socketTimeoutMS=300000); d = c.large; c.drop_database("large")
T = dt.datetime(2026, 6, 1); r = random.Random(1); D = 500
def du(): return int(subprocess.run(["du", "-sm", os.environ.get("DATA", "/tmp/sensormon") + "/" + name], capture_output=True, text=True).stdout.split()[0])
def mem():
    s = subprocess.run(["docker", "exec", "sm-" + name, "cat", "/proc/1/status"], capture_output=True, text=True).stdout
    return ", ".join(f"{x.split()[0][:-1]} {int(x.split()[1]) // 1024} MB" for x in s.splitlines() if x.startswith(("RssAnon", "VmHWM")))
def rows(a, b): return [{"ts": T + dt.timedelta(seconds=i // D * 10), "meta": {"device": i % D, "site": "plant-" + str(i % D // 20), "kind": "temperature"}, "temperature": round(20 + (i % D) / 50 + r.gauss(0, .3), 2), "humidity": r.randrange(40, 60), "ok": True} for i in range(a, b)]
def step(what, f):
    s = time.time()
    try: x = f()
    except Exception as e: x = "ERROR " + str(e)[:200]
    print(f"{name:7} {what:34} {time.time() - s:8.2f}s  {str(x)[:110]}", flush=True)
d.create_collection("ts", timeseries={"timeField": "ts", "metaField": "meta", "granularity": "seconds"}); d.ts.create_index([("meta.device", 1), ("ts", -1)])
def ins(k): 
    for a in range(k * 5000, N, 20000): d.ts.insert_many(rows(a, min(N, a + 5000)), ordered=False)
def load():
    t = [threading.Thread(target=ins, args=(k,)) for k in range(4)]; [x.start() for x in t]; [x.join() for x in t]; return N
step("load", load); time.sleep(5); print(name, mem(), "folder", du(), "MB,", round(du() * 1048576 / N, 1), "bytes a reading")
last = N // D * 10
step("average of each device", lambda: len(list(d.ts.aggregate([{"$group": {"_id": "$meta.device", "a": {"$avg": "$temperature"}}}]))))
step("hourly roll-up with $merge", lambda: list(d.ts.aggregate([{"$group": {"_id": {"d": "$meta.device", "h": {"$dateTrunc": {"date": "$ts", "unit": "hour"}}}, "n": {"$sum": 1}, "a": {"$avg": "$temperature"}, "mx": {"$max": "$humidity"}}}, {"$merge": "hourly"}], allowDiskUse=True)) or d.hourly.count_documents({}))
step("percentiles of each device", lambda: len(list(d.ts.aggregate([{"$group": {"_id": "$meta.device", "a": {"$percentile": {"input": "$temperature", "p": [.5, .99], "method": "approximate"}}}}]))))
step("one hour of all devices", lambda: list(d.ts.aggregate([{"$match": {"ts": {"$gte": T + dt.timedelta(seconds=last // 2), "$lt": T + dt.timedelta(seconds=last // 2 + 3600)}}}, {"$group": {"_id": None, "a": {"$avg": "$temperature"}, "n": {"$sum": 1}}}])))
step("one device, all its readings", lambda: len(list(d.ts.find({"meta.device": 77}))))
step("newest 100 of 50 devices", lambda: sum(len(list(d.ts.find({"meta.device": k}).sort("ts", -1).limit(100))) for k in range(50)))
step("window: moving average of 5 devices", lambda: len(list(d.ts.aggregate([{"$match": {"meta.device": {"$lt": 5}}}, {"$setWindowFields": {"partitionBy": "$meta.device", "sortBy": {"ts": 1}, "output": {"m": {"$avg": "$temperature", "window": {"range": [-10, 0], "unit": "minute"}}}}}, {"$project": {"m": 1}}], allowDiskUse=True))))
step("window over every reading", lambda: list(d.ts.aggregate([{"$setWindowFields": {"partitionBy": "$meta.device", "sortBy": {"ts": 1}, "output": {"p": {"$shift": {"output": "$temperature", "by": -1}}}}}, {"$match": {"$expr": {"$gt": [{"$subtract": ["$temperature", "$p"]}, 1.5]}}}, {"$count": "n"}], allowDiskUse=True)))
step("sort of everything by a value", lambda: [x["temperature"] for x in d.ts.find().sort("temperature", -1).limit(3)])
step("index on a value", lambda: d.ts.create_index([("temperature", 1)]))
step("delete the older half", lambda: d.ts.delete_many({"ts": {"$lt": T + dt.timedelta(seconds=last // 2)}}).deleted_count)
time.sleep(10); print(name, mem(), "folder 10 s after", du(), "MB")
