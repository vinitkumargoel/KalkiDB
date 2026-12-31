"""Kills a server with SIGKILL while sensors write, starts it again and looks for lost, doubled or damaged readings. usage: crash.py PORT [--rounds 4]"""
import argparse, collections, multiprocessing as mp, random, subprocess, time, datetime as dt
import pymongo
from pymongo.errors import PyMongoError
from app import UTC
ap = argparse.ArgumentParser(); ap.add_argument("port", type=int); ap.add_argument("--rounds", type=int, default=4); o = ap.parse_args()
name = "sm-mongo" if o.port == 27117 else "sm-kalki"
def db(ms=3000): return pymongo.MongoClient("127.0.0.1", o.port, directConnection=True, tz_aware=True, serverSelectionTimeoutMS=ms, retryWrites=False).crash
def w(k, rnd, q):
    d, ok, i, r = db(), [], 0, random.Random(rnd * 100 + k)
    while True:
        b = [{"_id": f"{rnd}/{k}/{i}/{j}", "ts": dt.datetime(2026, 7, 1, tzinfo=UTC) + dt.timedelta(seconds=i), "meta": {"device": j % 7 + k * 10}, "v": r.random(), "pad": "p" * r.randrange(400)} for j in range(50)]
        try:
            d.raw.insert_many(b, ordered=True); d.ts.insert_many(b); d.cnt.update_one({"_id": f"{rnd}/{k}"}, {"$inc": {"n": 1}, "$push": {"t": {"$each": [i], "$slice": -5}}}, upsert=True)
            d.raw.update_many({"_id": {"$gte": f"{rnd}/{k}/{i}/1", "$lt": f"{rnd}/{k}/{i}/2"}}, {"$set": {"seen": i}})
            if i > 20: d.raw.delete_many({"_id": {"$in": [f"{rnd}/{k}/{i-20}/{j}" for j in range(25)]}})
            i += 1
        except PyMongoError: break
    q.put((k, i))
def main():
    d = db(); d.client.drop_database("crash"); d.create_collection("ts", timeseries={"timeField": "ts", "metaField": "meta"}); d.raw.create_index([("meta.device", 1), ("ts", -1)]); d.raw.create_index("v"); d.ts.create_index([("meta.device", 1), ("ts", 1)])
    done, bad = {}, 0
    for rnd in range(o.rounds):
        q = mp.Queue(); ps = [mp.Process(target=w, args=(k, rnd, q)) for k in range(4)]
        for p in ps: p.start()
        time.sleep(random.uniform(3, 6)); subprocess.run(["docker", "kill", "-s", "KILL", name], capture_output=True)
        for p in ps: k, i = q.get(timeout=60); done[rnd, k] = i
        for p in ps: p.join()
        s = time.time(); subprocess.run(["docker", "start", name], capture_output=True)
        while True:
            try:
                if db(1000).client.admin.command("hello")["isWritablePrimary"]: break
            except PyMongoError: pass
            time.sleep(.05)
        up = time.time() - s; d = db(60000)
        have = collections.Counter(); hts = collections.Counter()
        for x in d.raw.find({}, {"_id": 1}): a = x["_id"].split("/"); have[int(a[0]), int(a[1]), int(a[2])] += 1
        for x in d.ts.find({}, {"_id": 1}): a = x["_id"].split("/"); hts[int(a[0]), int(a[1]), int(a[2])] += 1
        lost = []
        for (r, k), n in done.items():
            c = (d.cnt.find_one({"_id": f"{r}/{k}"}) or {}).get("n", 0)
            if c not in (n, n + 1): lost.append(("counter", r, k, n, c))
            for i in range(n):
                want = 25 if i <= n - 21 and i > 0 else 50
                if have[r, k, i] != want: lost.append(("raw", r, k, i, n, have[r, k, i], want))
                if hts[r, k, i] != 50: lost.append(("ts", r, k, i, n, hts[r, k, i]))
        for h in ("v_1", "meta.device_1_ts_-1"):
            a, b = [sorted(x["_id"] for x in d.raw.find({}, {"_id": 1}).hint(z)) for z in (h, [("$natural", 1)])]
            if a != b: lost.append(("index", h, len(a), len(b)))
        v = [d.command("validate", c)["valid"] for c in ("raw", "ts")]
        print(f"round {rnd}: {sum(done.values())} batches, up again after {up:.2f}s, lost or wrong: {len(lost)} {lost[:4]}, valid {v}", flush=True); bad += len(lost)
    print("port", o.port, "problems:", bad)
main()
