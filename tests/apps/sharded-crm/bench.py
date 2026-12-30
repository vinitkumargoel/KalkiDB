"""How fast the main operations of the CRM are. One database at a time; the servers share two cores, the clients have the other two.

python3 bench.py kalki 1           one run; writes bench/kalki-1.json.  python3 bench.py table: medians of all runs
"""
import copy, glob, json, multiprocessing as mp, os, pickle, random, statistics, subprocess, sys, time
os.environ.setdefault("CRM_CORES", "0,1")
from bson import Decimal128, Int64
from bson.son import SON
from pymongo import MongoClient, ReturnDocument, UpdateOne, InsertOne, UpdateMany
from pymongo.errors import PyMongoError
from pymongo.read_concern import ReadConcern
import crm, servers

HERE = os.path.dirname(os.path.abspath(__file__)); CLIENTS, SECONDS, ACCOUNTS = 8, float(os.environ.get("SECONDS_EACH", 2.5)), 12000; FILE = "/tmp/crm-bench-data"

def data():
    if not os.path.exists(FILE):
        d = crm.Data(5, small=60); docs = crm.fill(d, ACCOUNTS); docs.pop("emails"); pickle.dump(docs, open(FILE + ".new", "wb")); os.rename(FILE + ".new", FILE)
    return pickle.load(open(FILE, "rb"))

class Ops:
    """Each method is one operation as the application does it."""
    def __init__(self, uri, me, D): self.c = MongoClient(uri, w='majority', journal=True); self.db, self.me, self.n = self.c.crm, me, 0; self.D = D; self.R = random.Random(me); self.small = [t["_id"] for t in D["tenants"] if t["_id"] != "big"]
    def new(self, p): self.n += 1; return f"{p}{self.me}-{self.n}-{self.R.randrange(10**9)}"
    def account_by_shard_key(self): a = self.R.choice(self.D["accounts"]); assert self.db.accounts.find_one({"region": a["region"], "tenant": a["tenant"], "_id": a["_id"]})
    def deal_by_id_on_all_shards(self): assert self.db.deals.find_one({"_id": self.R.choice(self.D["deals"])["_id"]})
    def page_of_deals_merged_from_shards(self): assert len(list(self.db.deals.find({"tenant": "big", "stage": self.R.choice(crm.STAGES)}, {"history": 0}).sort([("close", -1), ("_id", 1)]).limit(25))) == 25
    def page_of_deals_in_index_order(self): assert len(list(self.db.deals.find({"tenant": "big", "stage": self.R.choice(crm.STAGES)}, {"history": 0}).sort("close", -1).limit(25))) == 25
    def tasks_of_a_seller(self): list(self.db.tasks.find({"tenant": "big", "owner": f"u{self.R.randrange(12)}", "done": False}).sort("due", 1).limit(30))
    def board_of_a_small_company(self): list(self.db.deals.aggregate(self.board(self.R.choice(self.small))))
    def board_of_the_huge_company(self): assert len(list(self.db.deals.aggregate(self.board("big")))) == 5
    def board(self, t): return [{"$match": {"tenant": t}}, {"$group": {"_id": "$stage", "n": {"$sum": 1}, "sum": {"$sum": {"$toDecimal": "$amount"}}}}, {"$sort": {"_id": 1}}]
    def account_with_people_deals_log(self):
        a = self.R.choice(self.D["accounts"])
        list(self.db.accounts.aggregate([{"$match": {"region": a["region"], "tenant": a["tenant"], "_id": a["_id"]}}, {"$lookup": {"from": "contacts", "localField": "_id", "foreignField": "account", "as": "people"}},
            {"$lookup": {"from": "deals", "localField": "_id", "foreignField": "account", "as": "deals", "pipeline": [{"$lookup": {"from": "activities", "localField": "_id", "foreignField": "deal", "as": "log"}}]}}]))
    def time_line_of_a_company(self):
        t = self.R.choice(self.small); list(self.db.activities.aggregate([{"$match": {"tenant": t}}, {"$project": {"at": 1, "what": "$kind"}}, {"$unionWith": {"coll": "tasks", "pipeline": [{"$match": {"tenant": t}}, {"$project": {"at": "$due"}}]}}, {"$sort": {"at": -1, "_id": 1}}, {"$limit": 40}]))
    def search_in_activities(self): list(self.db.activities.find({"$text": {"$search": self.R.choice(["renewal angry", "demo legal", "budget"])}}, {"s": {"$meta": "textScore"}}).sort([("s", {"$meta": "textScore"})]).limit(15))
    def forecast_over_all_deals(self): list(self.db.deals.aggregate([{"$match": {"close": {"$exists": True}}}, {"$group": {"_id": {"m": {"$dateTrunc": {"date": "$close", "unit": "month"}}, "t": "$tenant"}, "sum": {"$sum": {"$toDouble": "$amount"}}}}, {"$setWindowFields": {"partitionBy": "$_id.t", "sortBy": {"_id.m": 1}, "output": {"run": {"$sum": "$sum", "window": {"documents": ["unbounded", "current"]}}}}}, {"$sort": {"_id.t": 1, "_id.m": 1}}, {"$limit": 50}]))
    def sales_by_product_with_names(self): list(self.db.deals.aggregate([{"$match": {"stage": "won"}}, {"$unwind": "$lines"}, {"$group": {"_id": "$lines.sku", "q": {"$sum": "$lines.qty"}}}, {"$lookup": {"from": "products", "localField": "_id", "foreignField": "_id", "as": "p"}}, {"$sort": {"q": -1}}]))
    def audit_in_a_snapshot(self):
        with self.c.start_session(snapshot=True) as s: list(self.db.accounts.aggregate([{"$group": {"_id": "$region", "n": {"$sum": 1}, "open": {"$sum": "$open"}}}], session=s))
    # writes. All with {w: 'majority', j: true} on both: on disk before the answer
    def insert_10_activities(self): self.db.activities.insert_many([{"_id": self.new("b"), "deal": self.R.choice(self.D["deals"])["_id"], "tenant": "big", "kind": "call", "at": crm.T0, "text": "demo renewal call", "mins": 5} for _ in range(10)])
    def change_stage_by_shard_key(self): d = self.R.choice(self.D["deals"]); self.db.deals.find_one_and_update({"_id": d["_id"], "tenant": d["tenant"]}, {"$set": {"stage": self.R.choice(crm.STAGES)}, "$inc": {"v": 1}}, return_document=ReturnDocument.AFTER)
    def update_deal_by_id_only(self): self.db.deals.update_one({"_id": self.R.choice(self.D["deals"])["_id"]}, {"$inc": {"v": 1}})
    def bulk_of_50_updates(self): self.db.deals.bulk_write([UpdateOne({"_id": d["_id"], "tenant": d["tenant"]}, {"$inc": {"v": 1}}) for d in self.R.sample(self.D["deals"], 50)], ordered=False)
    def new_deal_in_a_transaction(self):
        a = self.R.choice(self.D["accounts"]); i = self.new("n")
        def f(s):
            self.db.deals.insert_one({"_id": i, "tenant": a["tenant"], "account": a["_id"], "stage": "lead", "amount": 5, "owner": "u1", "lines": []}, session=s); self.db.activities.insert_one({"_id": i, "deal": i, "tenant": a["tenant"], "text": "intro", "at": crm.T0}, session=s)
            self.db.accounts.update_one({"region": a["region"], "tenant": a["tenant"], "_id": a["_id"]}, {"$inc": {"open": 1}}, session=s)
        with self.c.start_session() as s: s.with_transaction(f, ReadConcern("snapshot"))
    def task_to_another_seller(self): t = self.R.choice(self.D["tasks"]); self.db.tasks.find_one_and_update({"_id": t["_id"]}, {"$set": {"owner": f"u{self.R.randrange(12)}"}})
OPS = [m for m in vars(Ops) if not m.startswith("_") and m not in ("new", "board")]

def worker(uri, me, pipe, D):
    os.sched_setaffinity(0, {2, 3}); o = Ops(uri, me, D)
    while (job := pipe.recv()):
        name, sec = job; f = getattr(o, name); out, bad = [], {}; f0 = time.perf_counter(); warm = f0 + sec * .2; end = warm + sec
        while (t := time.perf_counter()) < end:
            try: f()
            except PyMongoError as e: bad[str(getattr(e, "code", type(e).__name__))] = bad.get(str(getattr(e, "code", type(e).__name__)), 0) + 1; continue
            if t >= warm: out.append(time.perf_counter() - t)
        pipe.send((out, bad))

def size(c):
    mem = 0
    for s in c.all():
        with open(f"/proc/{s.p.pid}/smaps_rollup") as f: mem += next(int(l.split()[1]) for l in f if l.startswith("Pss:"))
    du = lambda *a: int(subprocess.run(["du", "-sm", *a, *(f"{s.dir}/data" for s in c.all() if not s.router)], capture_output=True, text=True).stdout.split("\n")[0].split()[0]) if False else sum(int(l.split()[0]) for l in subprocess.run(["du", "-sm", *a, *(f"{s.dir}/data" for s in c.all() if not s.router)], capture_output=True, text=True).stdout.splitlines())
    return {"memory MB": round(mem / 1024), "disk MB": du(), "disk without journal MB": du("--exclude=journal")}

def run(db, n):
    D = data(); c = servers.Cluster(db); k = c.client(); crm.create(k, "crm"); res = {"load": {}}
    pipes, W = [], []
    for i in range(CLIENTS):
        a, b = mp.Pipe(); p = mp.Process(target=worker, args=(c.uri, i, b, D), daemon=True); p.start(); pipes.append(a); W.append(p)
    t = time.time(); docs = 0; os.sched_setaffinity(0, {2, 3})
    for coll, d in D.items():
        for i in range(0, len(d), 2000): k.crm[coll].insert_many(d[i:i + 2000], ordered=False)
        docs += len(d)
    res["load"] = {"documents": docs, "seconds": round(time.time() - t, 2)}; time.sleep(3); res["after load"] = size(c)
    for name in OPS:
        [p.send((name, SECONDS)) for p in pipes]; got = [p.recv() for p in pipes]; l = sorted(x for g in got for x in g[0]); bad = {}
        for g in got:
            for e, m in g[1].items(): bad[e] = bad.get(e, 0) + m
        res[name] = {"per second": round(len(l) / SECONDS, 1), "median ms": round(l[len(l) // 2] * 1000, 2), "p99 ms": round(l[int(len(l) * .99)] * 1000, 2), "errors": bad}
    [p.send(None) for p in pipes]; a = k.admin
    t = time.time(); a.command("moveChunk", "crm.contacts", find={"tenant": "big", "email": "i"}, to="us", _waitForDelete=False); res["move a chunk of contacts"] = {"seconds": round(time.time() - t, 2)}
    t = time.time(); a.command("reshardCollection", "crm.deals", key={"_id": "hashed"}, numInitialChunks=6); res["reshard all deals"] = {"seconds": round(time.time() - t, 2)}
    time.sleep(2); res["at the end"] = size(c); c.stop(); os.makedirs(f"{HERE}/bench", exist_ok=True); json.dump(res, open(f"{HERE}/bench/{db}-{n}.json", "w"), indent=1); print(db, n, "done", res["load"], res["after load"])

def table():
    r = {d: [json.load(open(f)) for f in sorted(glob.glob(f"{HERE}/bench/{d}-*.json"))] for d in ("kalki", "mongo")}; med = lambda d, *k: statistics.median(__import__("functools").reduce(lambda a, b: a[b], k, x) for x in r[d])
    print(f"Medians of {len(r['kalki'])} and {len(r['mongo'])} runs, {CLIENTS} clients\n\n| Operation | KalkiDB per second | MongoDB per second | KalkiDB median / p99 ms | MongoDB median / p99 ms | KalkiDB is |\n| --- | ---: | ---: | ---: | ---: | --- |")
    for o in OPS:
        a, b = med("kalki", o, "per second"), med("mongo", o, "per second"); print(f"| {o.replace('_', ' ')} | {a:,.0f} | {b:,.0f} | {med('kalki', o, 'median ms'):.2f} / {med('kalki', o, 'p99 ms'):.2f} | {med('mongo', o, 'median ms'):.2f} / {med('mongo', o, 'p99 ms'):.2f} | {f'{a / b:.1f} times faster' if a >= b else f'{b / a:.1f} times slower'} |")
    print("\n| | KalkiDB | MongoDB |\n| --- | ---: | ---: |")
    for w, *k in (("Load, seconds", "load", "seconds"), ("Move a chunk of contacts, seconds", "move a chunk of contacts", "seconds"), ("Reshard all deals, seconds", "reshard all deals", "seconds"), *((f"{m}, {w}", w, m) for w in ("after load", "at the end") for m in ("memory MB", "disk MB", "disk without journal MB"))): print(f"| {w} | {med('kalki', *k):,.2f} | {med('mongo', *k):,.2f} |".replace(".00", ""))
    for d in r: print(d, "errors:", {o: [x[o]["errors"] for x in r[d]] for o in OPS if any(x[o]["errors"] for x in r[d])})
    for d in r: print(d, "spread of ops/s, lowest to highest:", {o: [min(x[o]["per second"] for x in r[d]), max(x[o]["per second"] for x in r[d])] for o in OPS})

if __name__ == "__main__": table() if sys.argv[1] == "table" else run(sys.argv[1], int(sys.argv[2]))
