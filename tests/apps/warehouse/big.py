"""Millions of rows, made inside the database from a small loaded warehouse, and the heavy reports over them on both servers.
usage: big.py [--rows 3000000] [--keep] [--only name,name]      Give the servers little memory (servers.sh start 2g 2), so that much goes to disk."""
import argparse, subprocess, time
from compare import *
import warehouse as w

def fill(db, rows, seed=9):
    """The same few days again and again, moved in time and to other customers. Gives the seconds that each step took."""
    db.client.drop_database(db.name); w.create(db); s = w.Source(seed, customers=1000, products=400); took = {}
    for d in range(3):
        c, p, lo, os_, ev = s.customer_changes(d), s.product_changes(d), s.order, s.orders(d, 700), s.events(d, 500)
        for t, x in (("stg_customer", c), ("stg_product", p), ("stg_orders", os_), ("fact_events", ev)): db[t].insert_many(x)
        w.scd2(db, "stg_customer", "dim_customer", "ck", ["region", "country", "tier", "tags", "limit"], d); w.scd2(db, "stg_product", "dim_product", "pk", ["price", "attrs"], d); w.load_sales(db, lo, s.order)
    w.roll_up(db, 0, s.order)
    def times(src, to, sets):
        n = db[src].count_documents({}); t = time.perf_counter()
        db[src].aggregate([{"$set": {"r": {"$range": [0, -(-rows // n)]}}}, {"$unwind": "$r"}, {"$set": sets}, {"$unset": "r"}, {"$out": to}]); took[to] = time.perf_counter() - t
    move = lambda f: {"$dateAdd": {"startDate": f, "unit": "day", "amount": {"$mod": [{"$multiply": ["$r", 7]}, 360]}}}
    times("fact_sales", "big_sales", {"_id": {"o": {"$add": [{"$multiply": ["$_id.o", 100000]}, "$r"]}, "l": "$_id.l"}, "t": move("$t"), "day": move("$day"), "c.ck": {"$mod": [{"$add": [{"$multiply": ["$c.ck", 31]}, {"$multiply": ["$r", 977]}]}, 50021]}, "qty": {"$add": ["$qty", {"$mod": ["$r", 3]}]}, "f": {"$multiply": ["$f", {"$add": [1, {"$divide": [{"$mod": ["$r", 97]}, 64]}]}]}})
    times("fact_events", "big_events", {"_id": {"$add": [{"$multiply": ["$_id", 100000]}, "$r"]}, "u": {"$concat": [{"$toString": "$u"}, "-", {"$toString": {"$mod": ["$r", 211]}}]}, "t": {"$dateAdd": {"startDate": move("$t"), "unit": "second", "amount": {"$mod": [{"$multiply": ["$r", 13]}, 1000]}}}})
    t = time.perf_counter()
    db.big_sales.create_index([("day", 1), ("store", 1)]); db.big_sales.create_index([("c.ck", 1), ("t", 1)]); db.big_events.create_index([("u", 1), ("t", 1)]); took["indexes"] = time.perf_counter() - t
    return took

def heavy():
    R = {n: ("big_" + c[5:], p, o) for n, (c, p, o) in w.reports(300).items() if c in ("fact_sales", "fact_events") and n not in ("ledger", "basket", "pareto")}
    ok = {"$match": {"status": "ok"}}
    R["per_customer"] = ("big_sales", [{"$group": {"_id": "$c.ck", "n": {"$sum": 1}, "net": {"$sum": "$net"}, "last": {"$max": "$t"}}}, {"$sort": {"net": -1, "_id": 1}}, {"$limit": 100}], True)
    R["per_order"] = ("big_sales", [{"$group": {"_id": "$_id.o", "net": {"$sum": "$net"}, "p": {"$push": "$pk"}}}, {"$group": {"_id": {"$size": "$p"}, "n": {"$sum": 1}, "net": {"$avg": "$net"}}}, {"$sort": {"_id": 1}}], True)
    R["rank_all"] = ("big_sales", [ok, {"$setWindowFields": {"partitionBy": "$store", "sortBy": {"f": -1}, "output": {"r": {"$rank": {}}}}}, {"$match": {"r": {"$lte": 5}}}, {"$group": {"_id": "$store", "n": {"$sum": 1}, "f": {"$min": "$f"}}}, {"$sort": {"_id": 1}}], True)
    R["running_total"] = ("big_sales", [{"$setWindowFields": {"partitionBy": "$c.ck", "sortBy": {"t": 1, "_id": 1}, "output": {"run": {"$sum": "$net", "window": {"documents": ["unbounded", "current"]}}, "week": {"$sum": "$qty", "window": {"documents": [-7, 0]}}}}}, {"$group": {"_id": None, "run": {"$max": "$run"}, "week": {"$sum": "$week"}, "n": {"$sum": 1}}}], True)
    R["thirty_days"] = ("big_sales", [{"$setWindowFields": {"partitionBy": "$c.ck", "sortBy": {"t": 1}, "output": {"m": {"$sum": "$qty", "window": {"range": [-30, 0], "unit": "day"}}}}}, {"$group": {"_id": None, "hi": {"$max": "$m"}, "all": {"$sum": "$m"}}}], True)
    R["sort_all"] = ("big_sales", [{"$sort": {"f": 1, "_id": 1}}, {"$skip": 500000}, {"$limit": 5}, {"$project": {"f": 1}}], True)
    R["join_all"] = ("big_sales", [{"$match": {"store": 3}}, {"$lookup": {"from": "dim_product", "localField": "pk", "foreignField": "pk", "as": "p", "pipeline": [{"$match": {"current": True}}, {"$project": {"sku": 1, "_id": 0}}]}}, {"$unwind": "$p"}, {"$group": {"_id": "$p.sku", "net": {"$sum": "$net"}}}, {"$sort": {"_id": 1}}, {"$limit": 50}], True)
    R["distinct_buyers"] = ("big_sales", [{"$group": {"_id": {"d": "$day", "c": "$c.ck"}}}, {"$group": {"_id": "$_id.d", "n": {"$sum": 1}}}, {"$sort": {"_id": 1}}], True)
    R["exists_both"] = ("big_sales", [{"$bucketAuto": {"groupBy": "$f", "buckets": 20, "output": {"n": {"$sum": 1}}}}], True)
    R["big_facet"] = ("big_sales", [ok, {"$facet": {"a": [{"$group": {"_id": "$c.ck", "n": {"$sum": "$net"}}}, {"$sort": {"n": -1, "_id": 1}}, {"$limit": 5}], "b": [{"$setWindowFields": {"partitionBy": "$pk", "sortBy": {"t": 1, "_id": 1}, "output": {"x": {"$shift": {"output": "$net", "by": 1}}}}}, {"$group": {"_id": None, "x": {"$sum": "$x"}}}]}}], True)
    return R

if __name__ == "__main__":
    ap = argparse.ArgumentParser(); ap.add_argument("--rows", type=int, default=3000000); ap.add_argument("--keep", action="store_true"); ap.add_argument("--only", default=""); o = ap.parse_args()
    dbs = {s: database(s, "wh_big") for s in PORTS}
    if not o.keep:
        for s, d in dbs.items(): print(s, {k: round(v, 1) for k, v in fill(d, o.rows).items()}, d.big_sales.estimated_document_count(), d.big_events.estimated_document_count(), flush=True)
    for n, (c, p, order) in heavy().items():
        if o.only and n not in o.only.split(","): continue
        got = []
        for s, d in dbs.items(): got.append(run(lambda d: list(d[c].aggregate(p, allowDiskUse=True, maxTimeMS=100000)), d))
        (a, ta), (b, tb) = got
        if isinstance(a, list) and isinstance(b, list) and not order: a, b = sorted(a, key=key), sorted(b, key=key)
        say = f"mongo: {a['msg'][:150]}" if isinstance(a, dict) else f"kalki: {b['msg'][:250]}" if isinstance(b, dict) else same(a, b) or "same"
        print(f"{n:18} mongo {ta:7.2f} s  kalki {tb:7.2f} s  {ta / tb:6.2f} times  {say}"[:420], flush=True)
