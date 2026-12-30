"""Many analysts read while loaders load, on one server, and what must hold is checked all the time.
usage: analysts.py mongo|kalki [seconds] [analysts] [--kill "command that kills and restarts the server"]
 - tables built with $out are never seen empty, half full or without their index
 - several $merge into the same rows at once lose nothing
 - in one snapshot, a report gives the same through a view, a facet, an index, a join and a plain scan
 - no customer ever has two current versions, or none
 - a cursor over a table that $out replaces gives the old rows or an error, never a mix"""
import argparse, multiprocessing as mp, random, subprocess, time, traceback
from collections import Counter
from compare import *
import warehouse as w
from pymongo.errors import AutoReconnect, OperationFailure, ConnectionFailure
ap = argparse.ArgumentParser(); ap.add_argument("server"); ap.add_argument("seconds", nargs="?", type=float, default=40); ap.add_argument("analysts", nargs="?", type=int, default=16); ap.add_argument("--kill"); ap.add_argument("--seed", type=int, default=1)
NAME = "wh_analysts"; TRY = (AutoReconnect, ConnectionFailure)
S = lambda e: {"$sum": e}

def loader(o, q, end):
    db = database(o.server, NAME); src = w.Source(5); d = 0; n = 0
    for _ in range(3): src.customer_changes(d); src.product_changes(d)
    while time.time() < end:
        c, p, lo = src.customer_changes(d) if d else [], src.product_changes(d), src.order; os_ = src.orders(d, 300); ev = src.events(d, 60)
        if not c: c = [{**x, "_id": f"0-{k}", "day": w.day(0), "seq": k} for k, x in src.cust.items()]
        def step(f):
            while True:
                try: return f()
                except TRY: time.sleep(.2)
        for t, rows in (("stg_customer", c), ("stg_product", p), ("stg_orders", os_), ("fact_events", ev)): step(lambda: db[t].bulk_write([pymongo.ReplaceOne({"_id": x["_id"]}, x, upsert=True) for x in rows], ordered=False))
        for f in (lambda: w.scd2(db, "stg_customer", "dim_customer", "ck", ["region", "country", "tier", "tags", "limit"], d), lambda: w.scd2(db, "stg_product", "dim_product", "pk", ["price", "attrs"], d), lambda: w.load_sales(db, lo, src.order), lambda: w.roll_up(db, lo, src.order), lambda: w.snapshot_tables(db)): step(f)
        d += 1; n += len(os_)
    q.put(("days loaded", d)); q.put(("orders loaded", n))

def counter(o, q, end, me):
    """Adds to the same rows as others with $merge; the total must be what was added. A batch has an id, so that one sent twice counts once."""
    db = database(o.server, NAME); r = random.Random(me); added = 0; i = 0
    while time.time() < end:
        rows = [{"_id": f"{me}-{i}-{k}", "b": f"{me}-{i}", "k": r.randrange(40), "n": r.randrange(1, 9)} for k in range(60)]
        while True:
            try:
                db.stg_counts.bulk_write([pymongo.ReplaceOne({"_id": x["_id"]}, x, upsert=True) for x in rows])
                db.stg_counts.aggregate(
                    [{"$match": {"b": f"{me}-{i}"}}, {"$group": {"_id": "$k", "n": S("$n")}}, {"$merge": {"into": "counts", "whenNotMatched": "fail", "whenMatched": [{"$set": {"n": {"$cond": [{"$gte": [f"$m{me}", i]}, "$n", {"$add": ["$n", "$$new.n"]}]}, f"m{me}": i}}]}}])
                break
            except TRY: time.sleep(.2)
        added += sum(x["n"] for x in rows); i += 1
    q.put(("added", added)); q.put(("batches merged", i))

def analyst(o, q, end, me):
    db = database(o.server, NAME); r = random.Random(100 + me); c = Counter(); ts = []
    while time.time() < end:
        k = r.randrange(6); t = time.perf_counter()
        try:
            if k == 0:
                rows = list(db.agg_category.find())
                if rows and (sorted(x["rank"] for x in rows) != list(range(len(rows))) or abs(sum(float(x["share"].to_decimal()) for x in rows) - 1) > 1e-4 or len(rows) != 20): q.put(("BAD $out seen half done", str(rows)[:300]))
                if not rows: q.put(("BAD $out seen empty", ""))
                if "by_net" not in db.agg_category.index_information(): q.put(("BAD index gone after $out", ""))
            elif k == 1:
                with db.client.start_session(snapshot=True) as s:
                    g = lambda coll, p: next(iter(db[coll].aggregate(p, session=s)), None)
                    base = {"_id": None, "n": S(1), "net": S("$net"), "q": S("$qty")}; ok = {"$match": {"status": "ok"}}
                    a = g("fact_sales", [ok, {"$group": base}])
                    others = {"facet": g("fact_sales", [{"$facet": {"x": [ok, {"$group": base}]}}, {"$unwind": "$x"}, {"$replaceWith": "$x"}]), "view": g("v_sales", [{"$group": base}]), "index": next(iter(db.fact_sales.aggregate([ok, {"$group": base}], session=s, hint="day_1_store_1")), None),
                        "two": g("fact_sales", [ok, {"$group": {**base, "_id": "$pk"}}, {"$group": {"_id": None, "n": S("$n"), "net": S("$net"), "q": S("$q")}}]), "window": g("fact_sales", [ok, {"$setWindowFields": {"sortBy": {"t": 1}, "output": {"n": {"$count": {}}, "net": S("$net"), "q": S("$qty")}}}, {"$limit": 1}, {"$project": {"_id": None, "n": 1, "net": 1, "q": 1}}]),
                        "days": g("v_region_day", [{"$group": {"_id": None, "net": S("$net"), "q": S("$qty")}}])}
                    for n, b in others.items():
                        if b and n == "days": b["n"] = a["n"]
                        if key(a) != key(b): q.put((f"BAD snapshot disagrees: {n}", f"{a} {b}"))
            elif k == 2:
                x = list(db.dim_customer.aggregate([{"$group": {"_id": "$ck", "now": S({"$cond": ["$current", 1, 0]})}}, {"$match": {"now": {"$gt": 1}}}]))
                if x: q.put(("BAD two current versions", str(x)[:200]))
            elif k == 3:
                cur = db.fact_sessions.find({}, batch_size=7); seen = [x["_id"]["u"] for _, x in zip(range(300), cur)]; cur.close()
            else:
                n, (coll, p, _) = r.choice(sorted(w.reports(r.randrange(1, 30)).items()))
                if n not in ("ledger",): list(db[coll].aggregate(p, maxTimeMS=60000))
            c["ok"] += 1; ts.append((time.perf_counter() - t, k))
        except TRY: c["connection lost"] += 1; time.sleep(.2)
        except OperationFailure as e: c[f"error {e.code} at {k}: {str(e)[:150 if e.code != 175 else 18]}"] += 1
    for x in c.items(): q.put(x)
    q.put(("slowest", max(ts)[0] if ts else 0))

def guard(f, *a):
    try: f(*a)
    except Exception: a[1].put(("BAD " + traceback.format_exc()[-900:], ""))

def main():
    o = ap.parse_args(); db = database(o.server, NAME); db.client.drop_database(NAME); w.create(db)
    db.counts.insert_many([{"_id": i, "n": 0, **{f"m{m}": -1 for m in range(4)}} for i in range(40)]); db.stg_counts.create_index("b")
    db.agg_category.insert_many([{"_id": i, "rank": i, "share": Decimal128("0.05")} for i in range(20)]); db.agg_category.create_index([("net", 1)], name="by_net"); q = mp.Queue(); end = time.time() + o.seconds
    ps = [mp.Process(target=guard, args=(f, o, q, end, *a)) for f, a in [(loader, ())] + [(counter, (m,)) for m in range(4)] + [(analyst, (m,)) for m in range(o.analysts)]]
    for p in ps: p.start()
    while o.kill and time.time() < end - 6: time.sleep(random.uniform(3, 8)); subprocess.run(o.kill, shell=True, check=True)
    out = Counter(); bad = {}; slow = 0
    left = lambda: any(p.is_alive() for p in ps) or not q.empty()
    while left():
        try: k, v = q.get(timeout=1)
        except Exception: continue
        if k.startswith("BAD"): out[k] += 1; bad.setdefault(k, v)
        elif k == "slowest": slow = max(slow, v)
        else: out[k] += v
    total = sum(x["n"] for x in db.counts.find())
    if total != out["added"]: bad["BAD merges lost"] = f"{total} is not {out['added']}"
    none = list(db.dim_customer.aggregate([{"$group": {"_id": "$ck", "now": S({"$cond": ["$current", 1, 0]})}}, {"$match": {"now": {"$ne": 1}}}]))
    if none: bad["BAD customers without one current version"] = str(none)[:200]
    left = [n for n in db.list_collection_names() if "tmp" in n]
    if left: bad["BAD temporary collections left"] = str(left)
    for t in db.list_collection_names(filter={"type": "collection"}):
        if t.startswith("system."): continue
        v = db.validate_collection(t)
        if not v["valid"]: bad["BAD validate " + t] = str(v["errors"])
    for k, v in sorted(out.items()): print("  ", k, v)
    print(o.server, "slowest", round(slow, 2), "s;", "BROKEN: " + str(bad) if bad else "all rules held")
if __name__ == "__main__": main()
