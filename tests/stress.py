"""Many clients at once, with sums that must come out right whatever the order things happened in.
usage: stress.py <port> <seconds> [processes] [threads]"""
import multiprocessing as mp, random, sys, threading, time
import pymongo
from pymongo import ReturnDocument, UpdateOne, InsertOne, DeleteOne
port, secs = int(sys.argv[1]), float(sys.argv[2])
procs, threads = int(sys.argv[3]) if len(sys.argv) > 3 else 3, int(sys.argv[4]) if len(sys.argv) > 4 else 8

def work(p, out):
    res = dict(ops=0, inc=0, made=0, taken=[], unique=0, errors=[], moved=0)
    lock = threading.Lock()
    c = pymongo.MongoClient("127.0.0.1", port, maxPoolSize=threads, retryWrites=False)
    d = c.stress
    end = time.time() + secs
    def run(t):
        R = random.Random(p * 100 + t); n = 0
        while time.time() < end:
            k = R.random(); n += 1
            try:
                if k < .2:
                    d.counters.update_one({"_id": R.randrange(5)}, {"$inc": {"n": 1}}, upsert=True)
                    with lock: res["inc"] += 1
                elif k < .3:
                    d.jobs.insert_one({"_id": f"{p}/{t}/{n}", "state": "new", "pri": R.randrange(10), "pad": "x" * R.randrange(600)})
                    with lock: res["made"] += 1
                elif k < .4:
                    j = d.jobs.find_one_and_update({"state": "new"}, {"$set": {"state": "taken", "by": [p, t]}}, sort=[("pri", -1)], return_document=ReturnDocument.AFTER)
                    if j:
                        with lock: res["taken"].append(j["_id"])
                elif k < .45:
                    try:
                        d.unique.insert_one({"u": R.randrange(100000)})
                        with lock: res["unique"] += 1
                    except pymongo.errors.DuplicateKeyError: pass
                elif k < .55:  # money moves between two accounts in one document, so every reader sees the same total
                    a, b = R.sample("abcd", 2); m = R.randrange(9)
                    d.bank.update_many({"g": R.randrange(4)}, {"$inc": {f"acc.{a}": m, f"acc.{b}": -m}})
                elif k < .65:
                    for x in d.bank.find({"g": {"$gte": R.randrange(4)}}, batch_size=7):
                        if sum(x["acc"].values()) != 400: raise AssertionError(f"half an update seen: {x}")
                elif k < .7:
                    r = list(d.jobs.aggregate([{"$match": {"pri": {"$gt": 3}}}, {"$group": {"_id": "$state", "n": {"$sum": 1}, "p": {"$avg": "$pri"}}}, {"$sort": {"_id": 1}}]))
                    if any(not 3 < x["p"] <= 9 for x in r): raise AssertionError(r)
                elif k < .72:
                    x = [y["pri"] for y in d.jobs.find({}, {"pri": 1, "_id": 0}).sort("pri", 1).limit(500)]
                    if x != sorted(x): raise AssertionError("out of order")
                elif k < .9:
                    i = R.randrange(3000)
                    d.churn.bulk_write([UpdateOne({"_id": i}, {"$set": {"v": R.randrange(1000), "s": "y" * R.randrange(2000)}}, upsert=True), DeleteOne({"_id": R.randrange(3000)}), InsertOne({"v": R.randrange(1000)}), DeleteOne({"v": R.randrange(1000)})], ordered=False)
                elif k < .905:
                    f = R.choice(["v", "s", "w"])
                    if R.random() < .5: d.churn.create_index([(f, 1)])
                    else:
                        try: d.churn.drop_index([(f, 1)])
                        except pymongo.errors.OperationFailure as e:
                            if e.code != 27: raise
                elif k < .91:
                    x = d[f"tmp{R.randrange(3)}"]; x.insert_many([{"a": i} for i in range(200)]); x.drop() if R.random() < .7 else None
                else:
                    list(d.churn.find({"v": {"$gte": 100, "$lt": 130}}).sort("v", -1))
            except pymongo.errors.OperationFailure as e:
                if e.code not in (175, 43, 276, 27, 11600): res["errors"].append(str(e)[:200])  # killed by a dropped index or collection
            except Exception as e:
                res["errors"].append(repr(e)[:300]); return
        with lock: res["ops"] += n
    ts = [threading.Thread(target=run, args=(t,)) for t in range(threads)]
    [t.start() for t in ts]; [t.join() for t in ts]
    out.put(res)

if __name__ == "__main__":
    c = pymongo.MongoClient("127.0.0.1", port); c.drop_database("stress"); d = c.stress
    d.jobs.create_index([("state", 1), ("pri", -1)]); d.unique.create_index("u", unique=True)
    d.bank.insert_many([{"g": i % 4, "acc": dict.fromkeys("abcd", 100)} for i in range(200)])
    q = mp.Queue(); ps = [mp.Process(target=work, args=(i, q)) for i in range(procs)]
    [p.start() for p in ps]; r = [q.get() for _ in ps]; [p.join() for p in ps]
    taken = [x for y in r for x in y["taken"]]; tot = lambda k: sum(x[k] for x in r)
    checks = {
        "increments": (sum(x["n"] for x in d.counters.find()), tot("inc")), "jobs": (d.jobs.count_documents({}), tot("made")),
        "jobs taken once": (len(set(taken)), len(taken)), "taken jobs marked": (d.jobs.count_documents({"state": "taken"}), len(taken)),
        "unique values": (len(d.unique.distinct("u")), tot("unique")), "bank": (sum(sum(x["acc"].values()) for x in d.bank.find()), 80000),
        "counts agree": (d.churn.estimated_document_count(), sum(1 for _ in d.churn.find()))}
    bad = [f"{k}: {a} != {b}" for k, (a, b) in checks.items() if a != b] + [e for x in r for e in x["errors"]][:5]
    bad += [f"invalid: {v}" for n in d.list_collection_names() for v in [d.command("validate", n, full=True)] if not v["valid"]]
    s = c.admin.command("serverStatus")
    print(f"{tot('ops')} operations by {procs * threads} clients, resident {s['mem']['resident']} MB;", "OK" if not bad else "\n".join(bad))
