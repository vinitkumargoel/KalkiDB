"""Bytes on disk for each reading, and what deleting old ones gives back. usage: size.py PORT [N]"""
import os, pymongo, sys, time, random, subprocess, datetime as dt
from app import UTC
port, N = int(sys.argv[1]), int(sys.argv[2]) if len(sys.argv) > 2 else 1000000
c = pymongo.MongoClient("127.0.0.1", port, directConnection=True); d = c.size; c.drop_database("size")
folder = os.environ.get("DATA", "/tmp/sensormon") + "/" + ("mongo" if port == 27117 else "kalki")
def du(): c.admin.command("fsync"); return int(subprocess.run(["du", "-sm", folder], capture_output=True, text=True).stdout.split()[0])
T = dt.datetime(2026, 6, 1, tzinfo=UTC); r = random.Random(1)
def rows(a, b): return [{"ts": T + dt.timedelta(seconds=i // 100 * 10), "meta": {"device": i % 100, "site": "plant-" + str(i % 100 // 20), "kind": "temperature"}, "temperature": round(20 + (i % 100) / 10 + r.gauss(0, .3), 2), "humidity": r.randrange(40, 60), "ok": True} for i in range(a, b)]
for kind in ("ts", "plain"):
    if kind == "ts": d.create_collection("ts", timeseries={"timeField": "ts", "metaField": "meta", "granularity": "seconds"})
    b0, s = du(), time.time()
    for a in range(0, N, 5000): d[kind].insert_many(rows(a, a + 5000), ordered=False)
    el = time.time() - s; time.sleep(3); st = d.command("collStats", kind)
    print(f"{port} {kind}: {N} readings in {el:.1f}s; collStats size {st['size']/N:.1f} storage {st['storageSize']/N:.1f} index {st['totalIndexSize']/N:.1f} bytes each; folder grew {du()-b0} MB")
    s = time.time(); x = list(d[kind].aggregate([{"$group": {"_id": "$meta.device", "a": {"$avg": "$temperature"}, "m": {"$max": "$humidity"}}}])); t1 = time.time() - s
    s = time.time(); x = list(d[kind].aggregate([{"$match": {"ts": {"$gte": T + dt.timedelta(hours=10), "$lt": T + dt.timedelta(hours=11)}}}, {"$group": {"_id": "$meta.device", "a": {"$avg": "$temperature"}}}])); t2 = time.time() - s
    s = time.time(); x = list(d[kind].find({"meta.device": 5}).sort("ts", -1).limit(10)); t3 = time.time() - s
    cut = T + dt.timedelta(seconds=N // 100 * 10 * .8); s = time.time(); n = d[kind].delete_many({"ts": {"$lt": cut}}).deleted_count; t4 = time.time() - s
    print(f"{port} {kind}: average by device {t1*1000:.0f} ms, one hour {t2*1000:.0f} ms, last 10 of a device {t3*1000:.0f} ms, delete of {n} old readings {t4:.2f}s", flush=True); time.sleep(8); print(f"{port} {kind}: folder {du()} MB 8 s after the delete (began at {b0})", flush=True)
