"""Shapes of pipelines that people and tools write over a warehouse, where the order of the work decides how much is read.
Prints how many documents each server looks at and how long it takes. usage: shapes.py [--keep] [--only text]"""
import argparse, re, statistics
from compare import *
ap = argparse.ArgumentParser(); ap.add_argument("--keep", action="store_true"); ap.add_argument("--only", default=""); o = ap.parse_args()
UTC = dt.timezone.utc; T0 = dt.datetime(2026, 1, 1, tzinfo=UTC); N = 200000
DB = {s: database(s, "wh_shapes") for s in PORTS}
g = {"$group": {"_id": {"k": "$c.ck", "d": "$day"}, "n": {"$sum": 1}, "q": {"$sum": "$q"}}}
if not o.keep:
    for d in DB.values():
        d.client.drop_database(d.name)
        d.seed.insert_many([{"_id": i} for i in range(N // 1000)])
        d.seed.aggregate([{"$set": {"r": {"$range": [0, 1000]}}}, {"$unwind": "$r"}, {"$set": {"_id": {"$add": [{"$multiply": ["$_id", 1000]}, "$r"]}}}, {"$project": {"c": {"ck": {"$mod": [{"$multiply": ["$_id", 7919]}, 5003]}, "tier": {"$mod": ["$_id", 5]}}, "store": {"$mod": ["$_id", 200]}, "day": {"$dateAdd": {"startDate": T0, "unit": "day", "amount": {"$mod": [{"$multiply": ["$_id", 31]}, 365]}}}, "q": {"$mod": ["$_id", 97]}, "f": {"$divide": [{"$mod": [{"$multiply": ["$_id", 104729]}, 1000003]}, 64]}, "o": {"$floor": {"$divide": ["$_id", 3]}},
            "lines": [{"p": {"$mod": ["$_id", 1009]}, "n": 1}, {"p": {"$mod": ["$_id", 499]}, "n": 2}]}}, {"$out": "f"}])
        for i in ([("c.ck", 1), ("day", 1)], [("day", 1), ("store", 1)], [("store", 1), ("f", 1)], [("o", 1)], [("lines.p", 1)]): d.f.create_index(i)
        d.cust.insert_many([{"_id": i, "ck": i, "name": f"n{i}", "seg": i % 50} for i in range(5003)]); d.cust.create_index("ck"); d.cust.create_index("seg")
        d.few.insert_many([{"_id": i, "ck": i * 7, "store": i} for i in range(200)])
        for v, p in {"v_flat": [{"$project": {"customer": "$c.ck", "tier": "$c.tier", "date": "$day", "q": 1}}], "v_group": [g, {"$project": {"_id": 0, "customer": "$_id.k", "date": "$_id.d", "n": 1, "q": 1}}], "v_simple": [{"$group": {"_id": "$c.ck", "n": {"$sum": 1}}}, {"$project": {"_id": 0, "customer": "$_id", "n": 1}}],
            "v_join": [{"$lookup": {"from": "cust", "localField": "c.ck", "foreignField": "ck", "as": "cu"}}, {"$unwind": "$cu"}], "v_union": [{"$project": {"ck": "$c.ck", "q": 1}}, {"$unionWith": {"coll": "cust", "pipeline": [{"$project": {"ck": 1}}]}}], "v_win": [{"$setWindowFields": {"partitionBy": "$c.ck", "sortBy": {"day": 1}, "output": {"run": {"$sum": "$q", "window": {"documents": ["unbounded", "current"]}}}}}], "v_both": [{"$set": {"customer": "$c.ck"}}, {"$group": {"_id": "$customer", "n": {"$sum": 1}}}]}.items(): d.create_collection(v, viewOn="f", pipeline=p)
sample = {"$match": {"_id": {"$lt": 100}}}; tot = {"$group": {"_id": None, "n": {"$sum": 1}}}
use = lambda v, l, f, p=(): [sample, {"$lookup": {"from": v, "localField": l, "foreignField": f, "as": "x", **({"pipeline": list(p)} if p else {})}}, {"$project": {"n": {"$size": "$x"}}}]
S = {
    "filter a view that renames c.ck": ("v_flat", [{"$match": {"customer": 7}}]),
    "sort + limit a view that renames day": ("v_flat", [{"$sort": {"date": 1}}, {"$limit": 5}, {"$project": {"date": 1, "_id": 0}}]),
    "filter a grouped view, {k: $_id.k}": ("v_group", [{"$match": {"customer": 7}}]),
    "filter a grouped view, simple key": ("v_simple", [{"$match": {"customer": 7}}]),
    "filter a view: $set dotted, then $group": ("v_both", [{"$match": {"_id": 7}}]),
    "join with a grouped view": ("few", use("v_group", "ck", "customer")),
    "join with a view that renames": ("few", use("v_flat", "ck", "customer")),
    "filter a joined view by the fact": ("v_join", [{"$match": {"c.ck": 7}}, tot]),
    "filter a joined view by the dimension": ("v_join", [{"$match": {"cu.seg": 3, "store": 5}}, tot]),
    "filter a union view": ("v_union", [{"$match": {"ck": 7}}, tot]),
    "filter a window view by its partition": ("v_win", [{"$match": {"c.ck": 7}}, tot]),
    "filter a window view by its partition and more": ("v_win", [{"$match": {"c.ck": {"$in": [7, 8]}, "run": {"$gt": 50}}}, tot]),
    "latest row of each customer ($sort, $first)": ("f", [{"$sort": {"c.ck": 1, "day": 1}}, {"$group": {"_id": "$c.ck", "d": {"$first": "$day"}}}, {"$sort": {"_id": 1}}, {"$limit": 3}]),
    "latest row of each customer ($top)": ("f", [{"$group": {"_id": "$c.ck", "d": {"$top": {"sortBy": {"day": -1}, "output": "$day"}}}}, {"$sort": {"_id": 1}}, {"$limit": 3}]),
    "best row of each store, last by index": ("f", [{"$sort": {"store": 1, "f": 1}}, {"$group": {"_id": "$store", "f": {"$last": "$f"}}}, tot]),
    "window in index order": ("f", [{"$match": {"store": 5}}, {"$setWindowFields": {"sortBy": {"f": 1}, "output": {"r": {"$rank": {}}}}}, {"$limit": 5}, {"$project": {"r": 1, "_id": 0}}]),
    "unwind, filter lines": ("f", [{"$unwind": "$lines"}, {"$match": {"lines.p": 77}}, tot]),
    "filter behind unwind of another": ("f", [{"$unwind": "$lines"}, {"$match": {"c.ck": 7}}, tot]),
    "top 10 behind a join": ("f", [{"$lookup": {"from": "cust", "localField": "c.ck", "foreignField": "ck", "as": "cu"}}, {"$sort": {"day": 1, "store": 1, "_id": 1}}, {"$limit": 10}, {"$project": {"_id": 1}}]),
    "replaceRoot, then filter": ("f", [{"$replaceWith": {"$mergeObjects": ["$$ROOT", {"z": 1}]}}, {"$match": {"c.ck": 7}}, tot]),
    "filter behind a computed field": ("f", [{"$set": {"big": {"$gt": ["$q", 50]}, "z": {"$add": ["$q", 1]}}}, {"$match": {"big": True, "c.ck": 7}}, tot]),
    "date range written with $expr": ("f", [{"$match": {"$expr": {"$and": [{"$gte": ["$day", T0 + dt.timedelta(days=5)]}, {"$lt": ["$day", T0 + dt.timedelta(days=6)]}]}}}, tot]),
    "group by the start of an index, limit": ("f", [{"$group": {"_id": {"d": "$day", "s": "$store"}, "n": {"$sum": 1}}}, {"$sort": {"_id.d": 1, "_id.s": 1}}, {"$limit": 5}]),
    "count pairs": ("f", [{"$group": {"_id": {"a": "$c.ck", "b": "$store"}}}, tot]),
    "semi-join of a report with itself": ("f", [{"$match": {"store": 5}}, {"$group": {"_id": "$c.ck"}}, {"$lookup": {"from": "f", "localField": "_id", "foreignField": "c.ck", "pipeline": [{"$match": {"store": {"$ne": 5}}}, {"$limit": 1}], "as": "o"}}, {"$match": {"o": []}}, tot]),
    "join: grouped, joined subquery with a let": ("few", [sample, {"$lookup": {"from": "f", "let": {"s": "$store"}, "pipeline": [{"$match": {"day": {"$lt": T0 + dt.timedelta(days=3)}}}, {"$lookup": {"from": "cust", "localField": "c.ck", "foreignField": "ck", "as": "cu"}}, {"$group": {"_id": {"$first": "$cu.seg"}, "n": {"$sum": 1}}}, {"$match": {"$expr": {"$eq": ["$_id", "$$s"]}}}], "as": "x"}}, tot]),
    "facet with two filters": ("f", [{"$match": {"c.ck": {"$in": [7, 8, 9]}}}, {"$facet": {"a": [{"$match": {"c.ck": 7}}, tot], "b": [{"$match": {"q": 5}}, tot]}}]),
    "week by week with a zone": ("f", [{"$group": {"_id": {"$dateTrunc": {"date": "$day", "unit": "week", "timezone": "Europe/Berlin"}}, "q": {"$sum": "$q"}}}, {"$sort": {"_id": 1}}, {"$limit": 3}]),
    "filter a joined view, $expr on the dimension": ("v_join", [{"$match": {"$expr": {"$eq": ["$cu.seg", 3]}, "store": 5}}, tot]),
    "filter a joined view, $or over both sides": ("v_join", [{"$match": {"c.ck": 7, "$or": [{"cu.seg": 3}, {"store": 5}]}}, tot]),
    "either of two renamed fields": ("v_flat", [{"$match": {"$or": [{"customer": 7}, {"date": T0}]}}, tot]),
    "joined, sorted by the dimension": ("f", [{"$match": {"store": 5}}, {"$lookup": {"from": "cust", "localField": "c.ck", "foreignField": "ck", "as": "cu"}}, {"$unwind": "$cu"}, {"$sort": {"cu.name": 1, "_id": 1}}, {"$limit": 5}, {"$project": {"_id": 1}}]),
    "count a view that ends in a sort": ("f", [{"$set": {"z": {"$add": ["$q", 1]}}}, {"$sort": {"q": 1, "f": 1}}, {"$count": "n"}]),
    "count a joined view": ("v_join", [{"$count": "n"}]),
    "first rows of a joined view": ("v_join", [{"$sort": {"_id": 1}}, {"$limit": 20}, {"$project": {"_id": 1}}]),
    "sort by count of a computed text": ("f", [{"$sortByCount": {"$concat": ["s", {"$toString": "$store"}]}}, {"$sort": {"_id": 1}}, {"$limit": 5}]),
    "having": ("f", [{"$group": {"_id": "$c.ck", "n": {"$sum": "$q"}}}, {"$match": {"n": {"$gt": 2500}}}, tot]),
    "group of an indexed range": ("f", [{"$match": {"day": {"$gte": T0 + dt.timedelta(days=30), "$lt": T0 + dt.timedelta(days=60)}}}, {"$group": {"_id": "$store", "q": {"$sum": "$q"}, "f": {"$max": "$f"}}}, {"$sort": {"_id": 1}}, {"$limit": 5}]),
    "group by month as text": ("f", [{"$group": {"_id": {"$dateToString": {"date": "$day", "format": "%Y-%m", "timezone": "America/New_York"}}, "q": {"$sum": "$q"}}}, {"$sort": {"_id": 1}}]),
    "group a filtered list": ("f", [{"$project": {"s": "$store", "l": {"$filter": {"input": "$lines", "as": "l", "cond": {"$gt": ["$$l.p", 900]}}}}}, {"$match": {"l": {"$ne": []}}}, {"$group": {"_id": None, "n": {"$sum": {"$size": "$l"}}}}]),
    "sum over a list without unwind": ("f", [{"$group": {"_id": "$store", "n": {"$sum": {"$sum": "$lines.n"}}}}, {"$sort": {"_id": 1}}, {"$limit": 5}]),
    "median by group": ("f", [{"$group": {"_id": "$c.tier", "m": {"$median": {"input": "$q", "method": "approximate"}}}}, {"$project": {"_id": 1}}]),
    "distinct count by $addToSet": ("f", [{"$group": {"_id": "$store", "c": {"$addToSet": "$c.ck"}}}, {"$project": {"n": {"$size": "$c"}}}, {"$sort": {"_id": 1}}, {"$limit": 5}]),
    "window, 7 rows back, by store": ("f", [{"$setWindowFields": {"partitionBy": "$store", "sortBy": {"f": 1}, "output": {"m": {"$avg": "$q", "window": {"documents": [-6, 0]}}}}}, {"$group": {"_id": None, "m": {"$max": "$m"}}}]),
    "share of total by window": ("f", [{"$group": {"_id": "$store", "q": {"$sum": "$q"}}}, {"$setWindowFields": {"output": {"all": {"$sum": "$q"}}}}, {"$set": {"p": {"$divide": ["$q", "$all"]}}}, {"$match": {"p": {"$gt": .0051}}}, tot]),
    "gaps and islands": ("f", [{"$match": {"c.ck": {"$lt": 500}}}, {"$setWindowFields": {"partitionBy": "$c.ck", "sortBy": {"day": 1}, "output": {"b": {"$shift": {"output": "$day", "by": -1}}}}}, {"$group": {"_id": {"$gt": [{"$dateDiff": {"startDate": "$b", "endDate": "$day", "unit": "day"}}, 9]}, "n": {"$sum": 1}}}, {"$sort": {"_id": 1}}]),
    "densify a report by day": ("f", [{"$match": {"store": {"$lt": 20}}}, {"$group": {"_id": {"d": "$day", "s": "$store"}, "q": {"$sum": "$q"}}}, {"$project": {"_id": 0, "d": "$_id.d", "s": "$_id.s", "q": 1}}, {"$densify": {"field": "d", "partitionByFields": ["s"], "range": {"step": 1, "unit": "day", "bounds": "full"}}}, {"$group": {"_id": None, "n": {"$sum": 1}}}]),
    "graph of customers below a filter": ("few", [sample, {"$graphLookup": {"from": "cust", "startWith": "$ck", "connectFromField": "seg", "connectToField": "seg", "maxDepth": 1, "as": "x", "restrictSearchWithMatch": {"ck": {"$lt": 1000}}}}, {"$group": {"_id": None, "n": {"$sum": {"$size": "$x"}}}}]),
    "join by two fields": ("few", [sample, {"$lookup": {"from": "f", "let": {"c": "$ck", "s": "$store"}, "pipeline": [{"$match": {"$expr": {"$and": [{"$eq": ["$c.ck", "$$c"]}, {"$gte": ["$store", "$$s"]}]}}}, {"$count": "n"}], "as": "x"}}, {"$group": {"_id": None, "n": {"$sum": {"$first": "$x.n"}}}}]),
    "join by a range": ("few", [{"$limit": 20}, {"$lookup": {"from": "f", "let": {"a": {"$dateAdd": {"startDate": T0, "unit": "day", "amount": "$_id"}}, "b": {"$dateAdd": {"startDate": T0, "unit": "day", "amount": {"$add": ["$_id", 1]}}}}, "pipeline": [{"$match": {"$expr": {"$and": [{"$gte": ["$day", "$$a"]}, {"$lt": ["$day", "$$b"]}]}}}, {"$group": {"_id": None, "q": {"$sum": "$q"}}}], "as": "x"}}, {"$group": {"_id": None, "q": {"$sum": {"$first": "$x.q"}}}}]),
    "join by a computed key": ("few", [{"$limit": 20}, {"$lookup": {"from": "f", "let": {"s": {"$add": ["$store", 1]}}, "pipeline": [{"$match": {"$expr": {"$eq": ["$store", "$$s"]}}}, {"$count": "n"}], "as": "x"}}, {"$group": {"_id": None, "n": {"$sum": {"$first": "$x.n"}}}}]),
    "join without an index": ("few", [{"$limit": 100}, {"$lookup": {"from": "f", "localField": "ck", "foreignField": "q", "as": "x", "pipeline": [{"$limit": 1}]}}, {"$group": {"_id": None, "n": {"$sum": {"$size": "$x"}}}}]),
    "running report, top of each": ("f", [{"$group": {"_id": {"s": "$store", "t": "$c.tier"}, "q": {"$sum": "$q"}}}, {"$setWindowFields": {"partitionBy": "$_id.s", "sortBy": {"q": -1}, "output": {"r": {"$denseRank": {}}}}}, {"$match": {"r": 1}}, tot]),
}
if __name__ == "__main__":
    for n, (c, p) in S.items():
        if o.only not in n: continue
        row = {}
        for s, d in DB.items():
            ts = []
            for _ in range(5):
                r, t = run(lambda d: list(d[c].aggregate(p, maxTimeMS=20000)), d); ts.append(t)
                if t > 2: break
            try: e = str(d.command("explain", {"aggregate": c, "pipeline": p, "cursor": {}}, verbosity="executionStats")); read = max(map(int, re.findall(r"'totalDocsExamined': (?:Int64\()?'?(\d+)", e)), default=None)
            except PyMongoError as x: read = str(x)[:20]
            row[s] = (statistics.median(ts), read, r)
        (a, x, ra), (b, y, rb) = row["mongo"], row["kalki"]
        ok = same(sorted(ra, key=key), sorted(rb, key=key)) if type(ra) is type(rb) is list else f"{ra} {rb}"[:200]
        print(f"{n:48} mongo {a * 1000:8.1f} ms, read {x!s:>7}   kalki {b * 1000:8.1f} ms, read {y!s:>7}  {'<<< ' + format(b / a, '.1f') + ' times slower' if b > 1.5 * a and b > .002 else ''} {'DIFF ' + ok[:200] if ok else ''}")
