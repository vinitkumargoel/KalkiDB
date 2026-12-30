"""Writers, roll-ups, dashboards, index builds, retention and a change stream at the same time on one server, then checks that nothing is lost or wrong.
usage: stress.py PORT [--seconds 50] [--writers 4] [--name stress]"""
import argparse, collections, datetime as dt, multiprocessing as mp, os, random, subprocess, sys, time, traceback
import pymongo
from pymongo.errors import PyMongoError, OperationFailure, BulkWriteError
from app import UTC, KINDS, MIN, HOUR, UpdateOne
START = dt.datetime(2026, 6, 1, tzinfo=UTC)
ap = argparse.ArgumentParser()
ap.add_argument("port", type=int); ap.add_argument("--seconds", type=float, default=45); ap.add_argument("--writers", type=int, default=4); ap.add_argument("--name", default="stress"); ap.add_argument("--rate", type=int, default=0, help="batches a second for each writer")
o = ap.parse_args()
KS = list(KINDS)

def db(): return pymongo.MongoClient("127.0.0.1", o.port, directConnection=True, tz_aware=True, socketTimeoutMS=120000)[o.name]

def writer(w, q, stop):
    d, r, n, i, errs, lat = db(), random.Random(w), 0, 0, collections.Counter(), []
    pad = "x" * 60
    began = time.time()
    while time.time() < stop:
        batch = []
        for _ in range(500):
            dev = w * 1000 + r.randrange(250)
            t = START + dt.timedelta(seconds=i // 50)
            if r.random() < .05: t -= dt.timedelta(seconds=r.randrange(40000))
            batch.append({"_id": f"{w}-{i}", "ts": t, "meta": {"device": dev, "kind": KS[dev % 5]}, "v": r.randrange(10000) / 100, "n": i, "fw": pad})
            i += 1
        s = time.time()
        try:
            d.raw.insert_many(batch, ordered=False); d.ts.insert_many(batch, ordered=False)
            c = collections.Counter(x["meta"]["device"] for x in batch)
            d.latest.bulk_write([UpdateOne({"_id": k}, {"$inc": {"n": v}, "$max": {"ts": batch[-1]["ts"]}, "$push": {"tail": {"$each": [batch[-1]["n"]], "$slice": -20}}}, upsert=True) for k, v in c.items()], ordered=False)
            n += 500
        except PyMongoError as e: errs["writer " + type(e).__name__ + " " + str(e)[:160]] += 1; i += 0
        lat.append(time.time() - s)
        if o.rate and len(lat) / o.rate > time.time() - began: time.sleep(max(0, len(lat) / o.rate - (time.time() - began)))
    lat.sort(); q.put(("writer", w, n, errs, lat[len(lat) // 2], lat[int(len(lat) * .99)], lat[-1]))

def loop(what, q, stop):
    d, n, errs, lat = db(), 0, collections.Counter(), []
    try: globals()[what](d, stop, errs, lat)
    except Exception as e: errs[what + " died: " + repr(e)[:200]] += 1
    lat.sort(); q.put((what, 0, len(lat), errs, lat[len(lat) // 2] if lat else 0, lat[int(len(lat) * .99)] if lat else 0, lat[-1] if lat else 0))

def timed(errs, lat, what, f):
    s = time.time()
    try: r = f()
    except PyMongoError as e: errs[what + " " + type(e).__name__ + " " + str(e)[:200]] += 1; r = None
    lat.append(time.time() - s); return r

def rollup(d, stop, errs, lat):
    while time.time() < stop:
        timed(errs, lat, "rollup", lambda: list(d.ts.aggregate([{"$group": {"_id": {"d": "$meta.device", "h": {"$dateTrunc": {"date": "$ts", "unit": "hour"}}}, "n": {"$sum": 1}, "s": {"$sum": "$v"}}}, {"$merge": {"into": "hourly", "whenMatched": "replace"}}], allowDiskUse=True)))
        time.sleep(.5)

def rollup2(d, stop, errs, lat):
    """A second one over the same target, as when a job is started twice."""
    while time.time() < stop:
        timed(errs, lat, "rollup2", lambda: list(d.raw.aggregate([{"$group": {"_id": {"d": "$meta.device", "h": {"$dateTrunc": {"date": "$ts", "unit": "hour"}}}, "n": {"$sum": 1}, "s": {"$sum": "$v"}}}, {"$merge": {"into": "hourly", "whenMatched": [{"$set": {"n": {"$max": ["$n", "$$new.n"]}, "s": "$$new.s"}}]}}], allowDiskUse=True)))
        time.sleep(.7)

def dashboard(d, stop, errs, lat):
    r = random.Random(1)
    while time.time() < stop:
        dev = r.randrange(o.writers) * 1000 + r.randrange(250)
        x = timed(errs, lat, "dash", lambda: list(d.ts.find({"meta.device": dev}).sort("ts", -1).limit(50))) or []
        if any(a["ts"] < b["ts"] for a, b in zip(x, x[1:])) or any(a["meta"]["device"] != dev for a in x): errs["dash: wrong order or device"] += 1
        timed(errs, lat, "dash2", lambda: list(d.raw.find({"meta.device": dev, "ts": {"$gte": START}}).sort("ts", 1).limit(100)))
        if r.random() < .02: timed(errs, lat, "pct", lambda: list(d.ts.aggregate([{"$match": {"meta.kind": "co2"}}, {"$group": {"_id": "$meta.device", "p": {"$percentile": {"input": "$v", "p": [.5, .99], "method": "approximate"}}}}])))

def indexes(d, stop, errs, lat):
    ks = [("v", {"v": 1}, {}), ("nv", {"n": 1, "v": -1}, {}), ("kindts", {"meta.kind": 1, "ts": -1, "v": 1}, {}), ("part", {"ts": 1, "v": 1}, {"partialFilterExpression": {"v": {"$gt": 95}}})]
    i = 0
    while time.time() < stop - 4:
        n, k, op = ks[i % 4]; i += 1
        timed(errs, lat, "index", lambda: d.command({"createIndexes": "raw", "indexes": [{"key": k, "name": n, **op}]}))
        time.sleep(1.5)
        if time.time() < stop - 8: timed(errs, [], "dropindex", lambda: d.raw.drop_index(n))
    for n, k, op in ks: timed(errs, lat, "index", lambda: d.command({"createIndexes": "raw", "indexes": [{"key": k, "name": n, **op}]}))

def retention(d, stop, errs, lat):
    """Another collection that is filled and emptied all the time: its disk space has to stay bounded."""
    i = 0
    while time.time() < stop:
        timed(errs, lat, "churn", lambda: d.churn.insert_many([{"_id": i + j, "ts": START + j * MIN, "meta": j % 9, "p": os.urandom(300)} for j in range(2000)])); i += 2000
        timed(errs, lat, "churndel", lambda: d.churn.delete_many({"_id": {"$lt": i - 20000}}))
        time.sleep(.05)

def stream(d, stop, errs, lat):
    seen, last = 0, {}
    with d.raw.watch([{"$match": {"operationType": "insert", "fullDocument.v": {"$gt": 99}}}, {"$project": {"documentKey": 1, "fullDocument.v": 1}}], max_await_time_ms=200, start_at_operation_time=d.meta.find_one()["at"]) as s:
        while time.time() < stop + 1:
            s_ = time.time(); x = s.try_next(); lat.append(time.time() - s_)
            if x: seen += 1; last[x["documentKey"]["_id"]] = 1
        while (x := s.try_next()): seen += 1; last[x["documentKey"]["_id"]] = 1
    d.stream.insert_one({"_id": 1, "seen": seen, "different": len(last)})

def main():
    d = db(); d.client.drop_database(o.name)
    d.create_collection("ts", timeseries={"timeField": "ts", "metaField": "meta", "granularity": "seconds"})
    d.ts.create_index([("meta.device", 1), ("ts", -1)]); d.raw.create_index([("meta.device", 1), ("ts", 1)]); d.create_collection("churn")
    d.meta.insert_one({"_id": 1, "at": d.command("ping")["operationTime"]})
    q, stop = mp.Queue(), time.time() + o.seconds
    ps = [mp.Process(target=writer, args=(w, q, stop)) for w in range(o.writers)] + [mp.Process(target=loop, args=(x, q, stop)) for x in ("rollup", "rollup2", "dashboard", "indexes", "retention", "stream")]
    for p in ps: p.start()
    name, dir_ = ("sm-mongo", "mongo") if o.port == 27117 else ("sm-kalki", "kalki")
    while time.time() < stop:
        time.sleep(o.seconds / 5)
        s = subprocess.run(["docker", "stats", "--no-stream", "--format", "{{.MemUsage}} cpu {{.CPUPerc}}", name], capture_output=True, text=True).stdout.strip()
        du = subprocess.run(["du", "-sm", os.environ.get("DATA", "/tmp/sensormon") + "/" + dir_], capture_output=True, text=True).stdout.split()[0]
        try: rss = [x.split()[1] for x in open(f"/proc/{subprocess.run(['docker', 'inspect', '-f', '{{.State.Pid}}', name], capture_output=True, text=True).stdout.strip()}/status") if x.startswith(("RssAnon"))]
        except Exception: rss = "?"
        print(f"  {o.seconds - (stop - time.time()):5.0f}s mem {s} anon {rss} kB  disk {du} MB", flush=True)
    res = [q.get(timeout=180) for _ in ps]
    for p in ps: p.join(30)
    acked = sum(r[2] for r in res if r[0] == "writer")
    print(f"port {o.port}: {acked} readings acknowledged, {acked / o.seconds:.0f}/s in each of 2 collections")
    for r in sorted(res, key=lambda r: r[:2]):
        print(f"  {r[0]:10} {r[1]} n={r[2]:7} p50={r[4]*1000:7.1f}ms p99={r[5]*1000:8.1f}ms max={r[6]*1000:8.1f}ms {dict(r[3]) or ''}")
    bad = []
    def check(n, a, b): (bad.append(n), print("  WRONG", n, a, b)) if a != b else None
    failed = any(r[3] for r in res if r[0] == "writer")
    check("raw count", d.raw.count_documents({}), acked) if not failed else print("  (writers had errors, counts not exact)", d.raw.count_documents({}), d.ts.count_documents({}), acked)
    if not failed: check("ts count", d.ts.count_documents({}), acked)
    check("raw natural count", len(list(d.raw.find({}, {"_id": 1}).hint([("$natural", 1)]))), d.raw.count_documents({}))
    if not failed: check("latest", list(d.latest.aggregate([{"$group": {"_id": None, "n": {"$sum": "$n"}}}]))[0]["n"], acked)
    for f, h in [({"v": {"$gt": 97.5}}, "v"), ({"n": {"$gte": 100, "$lt": 9000}}, "nv"), ({"meta.kind": "co2", "ts": {"$lt": START}}, "kindts"), ({"v": {"$gt": 95}, "ts": {"$gt": START}}, "part"), ({"meta.device": 1100}, "meta.device_1_ts_1")]:
        try: check("index " + h, sorted(x["_id"] for x in d.raw.find(f, {"_id": 1}).hint(h)), sorted(x["_id"] for x in d.raw.find(f, {"_id": 1}).hint([("$natural", 1)])))
        except PyMongoError as e: print("  ERROR", h, str(e)[:200])
    def tot(c): return list(d[c].aggregate([{"$group": {"_id": "$meta.kind", "n": {"$sum": 1}, "s": {"$sum": {"$toDecimal": {"$round": ["$v", 2]}}}, "mx": {"$max": "$ts"}, "mn": {"$min": "$ts"}}}, {"$sort": {"_id": 1}}]))
    if not failed: check("ts against raw", tot("ts"), tot("raw"))
    s = d.stream.find_one() or {}
    if s: check("stream duplicates", s["seen"], s["different"]); check("stream complete", s["different"], d.raw.count_documents({"v": {"$gt": 99}}))
    for c in ("raw", "ts", "hourly", "latest", "churn"):
        v = d.command("validate", c, full=True); 
        if not v["valid"] or v["errors"]: print("  INVALID", c, v["errors"][:3], v.get("warnings"))
    print("  WRONG:" if bad else "  every check passed", bad or "")

if __name__ == "__main__": main()
