"""Times the warehouse's main operations on one server that runs alone. usage: bench.py mongo|kalki <run number> <results file>
bench.sh runs both in turn, three times. Writes: majority and j: true on both. Each operation is asked once before the clock starts."""
import json, multiprocessing as mp, random, subprocess, sys, threading, time
from pymongo import WriteConcern
from compare import *
import warehouse as w, big
S, RUN, OUT = sys.argv[1], int(sys.argv[2]), sys.argv[3]; ROWS = 1000000
def db_(): return client(S).get_database("wh_bench", codec_options=OPT, write_concern=WriteConcern(w="majority", j=True))
def own():
    """The memory of the server itself, without the files that the system keeps in memory for it."""
    x = subprocess.run(["docker", "exec", f"wh-{S}", "sh", "-c", "cat /sys/fs/cgroup/memory.stat /sys/fs/cgroup/memory/memory.stat 2>/dev/null"], capture_output=True, text=True).stdout
    return next(int(l.split()[1]) for l in x.splitlines() if l.split()[0] in ("anon", "rss"))
peak = [0]
def watch():
    while True:
        try: peak[0] = max(peak[0], own())
        except Exception: pass
        time.sleep(1)
def agg(c, p): return lambda db: list(db[c].aggregate(p, allowDiskUse=True, maxTimeMS=120000))
r = random.Random(RUN)
H = big.heavy(); flat = [{"$project": {"customer": "$c.ck", "date": "$t", "net": 1}}]
small = lambda n: agg(*w.reports(2)[n][:2])
REPORTS = {
    "revenue per day and store, 20 days": agg(*H["revenue_day_store"][:2]), "five reports at once ($facet)": agg(*H["cube"][:2]), "totals and subtotals ($unionWith)": agg(*H["rollup_union"][:2]), "percentiles by tier": agg(*H["percentiles"][:2]), "top products": agg(*H["top_products"][:2]), "histogram ($bucket)": agg(*H["bucket"][:2]), "equal buckets ($bucketAuto)": agg(*H["histogram"][:2]),
    "cohorts and retention": agg(*H["cohorts"][:2]), "customer segments (RFM)": agg(*H["rfm"][:2]), "best customers": agg(*H["per_customer"][:2]), "buyers per day (two $group)": agg(*H["distinct_buyers"][:2]), "orders by size, 1 group per order": agg(*H["per_order"][:2]), "funnel over 1 million events": agg(*H["funnel"][:2]), "sessions from 1 million events": agg(*H["sessions"][:2]),
    "daily, weekly, monthly active users": agg(*H["active_users"][:2]), "running total per customer (window)": agg(*H["running_total"][:2]), "last 30 days per sale (window)": agg(*H["thirty_days"][:2]), "rank all sales by store (window)": agg(*H["rank_all"][:2]), "sort all sales, take 5": agg(*H["sort_all"][:2]), "join sales with products": agg(*H["join_all"][:2]), "report of 136 stages over a twelfth": agg("big_sales", [{"$match": {"store": 3}}] + w.deep(60)),
    "views on views, 5 deep": small("view_trend"),
    "view that renames a field, one customer": lambda db: list(db.v_flat.aggregate([{"$match": {"customer": r.randrange(5000)}}])), "joined view, filter on both sides": agg("v_bjoin", [{"$match": {"s.region": "EU", "c.ck": {"$lt": 200}}}, {"$group": {"_id": "$s._id", "n": {"$sum": "$net"}}}]),
    "subreport for each store ($lookup with let)": agg("dim_store", [{"$lookup": {"from": "fact_sales", "let": {"r": "$_id"}, "pipeline": [{"$lookup": {"from": "dim_product", "localField": "p", "foreignField": "pk", "as": "x"}}, {"$group": {"_id": "$store", "n": {"$sum": "$net"}}}, {"$match": {"$expr": {"$eq": ["$_id", "$$r"]}}}], "as": "s"}}, {"$project": {"s": 1}}]),
}
def customer(db): return list(db.big_sales.find({"c.ck": r.randrange(50000)}).sort("t", -1).limit(20))
def daystore(db): return list(db.big_sales.aggregate([{"$match": {"day": w.day(r.randrange(360)), "store": r.randrange(12)}}, {"$group": {"_id": "$cat", "net": {"$sum": "$net"}, "n": {"$sum": 1}}}]))
SHORT = {"one customer's last 20 sales": customer, "one store, one day": daystore}
def pct(v, p): v = sorted(v); return v[min(len(v) - 1, int(len(v) * p))]
res = []
def note(kind, name, ts, clients=1, wall=None):
    res.append({"server": S, "run": RUN, "kind": kind, "name": name, "clients": clients, "ops": len(ts) / (wall or sum(ts)), "times": ts if len(ts) <= 300 else [pct(ts, i / 300) for i in range(300)]}); print(f"{name:46} {clients:3} {len(ts) / (wall or sum(ts)):10.2f}/s  p50 {pct(ts, .5) * 1000:9.2f} ms  p99 {pct(ts, .99) * 1000:9.2f} ms  ({len(ts)})", flush=True)
def timed(db, f, secs=4, least=3, most=3000):
    f(db); ts = []; end = time.time() + secs
    while len(ts) < least or time.time() < end and len(ts) < most: t = time.perf_counter(); f(db); ts.append(time.perf_counter() - t)
    return ts
def worker(f, secs, i, q, go):
    r.seed(i); db = db_(); f(db); go.wait(); ts = []; end = time.time() + secs
    while time.time() < end: t = time.perf_counter(); f(db); ts.append(time.perf_counter() - t)
    q.put(ts)
def crowd(name, f, clients, secs=8):
    q = mp.Queue(); go = mp.Barrier(clients); ps = [mp.Process(target=worker, args=(f, secs, i, q, go)) for i in range(clients)]; [p.start() for p in ps]; ts = [x for _ in ps for x in q.get()]; [p.join() for p in ps]; note("crowd", name, ts, clients, secs)
def mix(db): r.choice([customer, daystore, customer, daystore, *[REPORTS[n] for n in ("top products", "percentiles by tier", "revenue per day and store, 20 days", "histogram ($bucket)", "cohorts and retention", "totals and subtotals ($unionWith)")]])(db)
if __name__ == "__main__":
    threading.Thread(target=watch, daemon=True).start(); db = db_(); took = big.fill(db, ROWS)
    note("load", "build 1 million sales ($out)", [took["big_sales"]]); note("load", "build 1 million events ($out)", [took["big_events"]]); note("load", "3 indexes over 2 million rows", [took["indexes"]])
    for v, on, p in (("v_flat", "big_sales", flat), ("v_bjoin", "big_sales", [{"$lookup": {"from": "dim_store", "localField": "store", "foreignField": "_id", "as": "s"}}, {"$unwind": "$s"}])): db.create_collection(v, viewOn=on, pipeline=p)
    src = w.Source(9, customers=1000, products=400); src.customer_changes(0); src.product_changes(0); src.order = 10**7; T = {}
    def clock(n, f): t = time.perf_counter(); f(); T.setdefault(n, []).append(time.perf_counter() - t)
    for d in range(3, 23):
        c, p, lo, os_ = src.customer_changes(d), src.product_changes(d), src.order, src.orders(d, 500)
        for i, x in enumerate(c): x["_id"] = f"b{d}-{i}"
        for i, x in enumerate(p): x["_id"] = f"b{d}-{i}"
        clock("stage 500 raw orders (insert)", lambda: db.stg_orders.insert_many(os_)); db.stg_customer.insert_many(c); db.stg_product.insert_many(p)
        clock("customer history, about 30 changes ($merge)", lambda: w.scd2(db, "stg_customer", "dim_customer", "ck", ["region", "country", "tier", "tags", "limit"], d)); w.scd2(db, "stg_product", "dim_product", "pk", ["price", "attrs"], d)
        clock("500 orders to facts, joined as of their day ($merge)", lambda: w.load_sales(db, lo, src.order)); clock("roll-ups of the days touched (2 $merge)", lambda: w.roll_up(db, lo, src.order)); clock("rebuild 2 tables ($out)", lambda: w.snapshot_tables(db))
    for n, ts in T.items(): note("load", n, ts[2:])
    for n, f in SHORT.items(): note("short", n, timed(db, f))
    for n, f in REPORTS.items(): note("report", n, timed(db, f))
    for n, f in SHORT.items(): crowd(n, f, 16)
    crowd("16 analysts, mixed dashboards", mix, 16, 15)
    time.sleep(5); idle = own(); db.client.admin.command("fsync"); time.sleep(3)
    disk = int(subprocess.run(["docker", "exec", f"wh-{S}", "du", "-sb", "--apparent-size", "/data/db"], capture_output=True, text=True).stdout.split()[0]); real = int(subprocess.run(["docker", "exec", f"wh-{S}", "du", "-sk", "/data/db"], capture_output=True, text=True).stdout.split()[0]) * 1024
    st = db.command("dbStats"); res.append({"server": S, "run": RUN, "kind": "size", "own_after": idle, "own_peak": peak[0], "disk": real, "apparent": disk, "dbStats": {k: st[k] for k in ("objects", "dataSize", "storageSize", "indexSize")}}); print(res[-1])
    with open(OUT, "a") as f: [f.write(json.dumps(x) + "\n") for x in res]
