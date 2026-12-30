"""Kills KalkiDB in the middle of the delivery service's writes, starts it again and checks that everything it had confirmed is there,
that indexes and documents agree, and that no transaction is there by half. Needs pymongo.   python3 crash.py ./target/release/kalkidb [--kills 6]"""
import argparse, datetime as dt, os, random, shutil, signal, subprocess, tempfile, threading, time
import pymongo
from pymongo.errors import PyMongoError
a = argparse.ArgumentParser(); a.add_argument("exe"); a.add_argument("--kills", type=int, default=6); a.add_argument("--port", type=int, default=27103); a = a.parse_args()
folder = tempfile.mkdtemp(prefix="delivery-crash-"); BASE = dt.datetime(2026, 10, 24, 18)
def start():
    p = subprocess.Popen([a.exe, "--dbpath", folder, "--port", str(a.port), "--replSet", "rs0", "--bind_ip", "127.0.0.1"], stdout=open(folder + ".log", "a"), stderr=subprocess.STDOUT)
    c = pymongo.MongoClient("127.0.0.1", a.port, directConnection=True, serverSelectionTimeoutMS=30000); c.admin.command("ping")
    try: c.admin.command("replSetInitiate")
    except PyMongoError: pass
    while not c.admin.command("hello").get("isWritablePrimary"): time.sleep(.05)
    c.close(); return p, pymongo.MongoClient("127.0.0.1", a.port, directConnection=True, serverSelectionTimeoutMS=2000) # it learns now that there are sessions
def point(r): return {"type": "Point", "coordinates": [13 + r.random(), 52 + r.random()]}
server, c = start(); db = c.delivery
db.drivers.create_index([("loc", "2dsphere"), ("status", 1)]); db.orders.create_index("driver"); db.orders.create_index([("drop", "2dsphere")])
db.create_collection("pings", timeseries={"timeField": "at", "metaField": "m", "granularity": "seconds"}); db.pings.create_index([("m.driver", 1), ("at", 1)])
db.drivers.insert_many([{"_id": i, "loc": {"type": "Point", "coordinates": [13, 52]}, "status": "idle", "v": 0, "held": 0} for i in range(200)])
orders, pings, versions, faults, number = set(), set(), {}, [], [0]
lock = threading.Lock()
def work(c, w, stop):
    r, db = random.Random(w * 1000 + number[0]), c.delivery
    try:
        while not stop.is_set():
            with lock: number[0] += 1; n = number[0]
            d = r.randrange(200 // 8) * 8 + w
            with c.start_session() as s, s.start_transaction():
                db.orders.insert_one({"_id": n, "driver": d, "drop": point(r), "pad": "x" * r.randrange(3000)}, session=s)
                db.drivers.update_one({"_id": d}, {"$inc": {"held": 1}}, session=s)
            orders.add(n)
            got = db.drivers.find_one_and_update({"_id": d}, {"$set": {"loc": point(r), "status": r.choice(["idle", "busy"])}, "$inc": {"v": 1}}, return_document=True); versions[d] = got["v"]
            ids = [f"{n}-{i}" for i in range(20)]
            db.pings.insert_many([{"_id": i, "at": BASE + dt.timedelta(seconds=r.randrange(90000)), "m": {"driver": d}, "loc": point(r)} for i in ids]); pings.update(ids)
            if n % 7 == 0: db.pings.delete_many({"m.driver": 999})
    except PyMongoError as e:
        if not stop.is_set() and server.poll() is None: print('a writer stopped:', repr(e)[:300], flush=True)
for k in range(a.kills):
    stop = threading.Event(); t = [threading.Thread(target=work, args=(c, w, stop)) for w in range(8)]
    [x.start() for x in t]; time.sleep(random.uniform(1, 3)); server.send_signal(signal.SIGKILL); server.wait(); stop.set(); [x.join() for x in t]
    t0 = time.time(); server, c = start(); db = c.delivery; t1 = time.time()
    def rule(name, ok):
        if not ok: faults.append(f"kill {k + 1}: {name}")
    stored = {o["_id"]: o for o in db.orders.find({}, {"driver": 1})}; seen = {p["_id"] for p in db.pings.find({}, {"_id": 1})}; drivers = list(db.drivers.find())
    rule(f"confirmed orders lost: {len(orders - set(stored))}", orders <= set(stored)); rule(f"confirmed pings lost: {len(pings - seen)}", pings <= seen)
    rule("confirmed move lost", all(x["v"] >= versions.get(x["_id"], 0) for x in drivers))
    held = {}
    for o in stored.values(): held[o["driver"]] = held.get(o["driver"], 0) + 1
    rule("a transaction by half", all(x["held"] == held.get(x["_id"], 0) for x in drivers))
    near = [x["_id"] for x in db.drivers.aggregate([{"$geoNear": {"near": {"type": "Point", "coordinates": [13, 52]}, "key": "loc", "distanceField": "d"}}])]
    rule("place index and drivers differ", sorted(near) == list(range(200)))
    rule("place index and orders differ", sum(1 for _ in db.orders.aggregate([{"$geoNear": {"near": {"type": "Point", "coordinates": [13, 52]}, "key": "drop", "distanceField": "d"}}])) == len(stored))
    rule("driver index and orders differ", all(db.orders.count_documents({"driver": d}, hint="driver_1") == n for d, n in held.items()))
    rule("ping index and pings differ", sum(db.pings.count_documents({"m.driver": d}) for d in range(200)) == len(seen))
    for n in ("orders", "drivers", "pings"): v = db.command("validate", n, full=True); rule(f"validate {n}: {v.get('errors')}", v["valid"])
    print(f"kill {k + 1}: {len(stored)} orders, {len(seen)} pings, faults so far {len(faults)}; start took {t1 - t0:.1f} s, checks {time.time() - t1:.1f} s", flush=True)
c.close(); server.terminate(); server.wait(); shutil.rmtree(folder); print("\n".join(faults) or "nothing lost, nothing by half")
