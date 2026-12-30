"""The edges of what a generated report may be: length, depth, number of views, loads into what they read. Compares answers on both servers."""
from compare import *
P = Pair("wh_limits")
for d in P.dbs: d.client.drop_database(d.name); d.f.insert_many([{"_id": i, "k": i % 10, "q": i, "p": i - 1} for i in range(3000)]); d.f.create_index("k")
def agg(c, p, **k): return lambda d: list(d[c].aggregate(p, **k))
for n in (100, 999, 1000, 1001, 1500): P.do(f"{n} stages", agg("f", [{"$set": {"a": i}} for i in range(n - 1)] + [{"$count": "n"}]))
P.do("990 stages through a view of 20", lambda d: [d.create_collection("v20", viewOn="f", pipeline=[{"$set": {"b": i}} for i in range(20)]), list(d.v20.aggregate([{"$set": {"a": i}} for i in range(989)] + [{"$count": "n"}]))][1:])
for n in (10, 40, 80, 120, 150, 170, 180, 195, 220):
    e = "$q"
    for i in range(n): e = {"$add": [e, 1]}
    P.do(f"expression {n} deep", agg("f", [{"$group": {"_id": None, "s": {"$sum": e}}}])); m = {"k": 3}
    for i in range(n // 2): m = {"$or": [m, {"q": i}]}
    P.do(f"filter {n} deep", agg("f", [{"$match": m}, {"$count": "n"}])); j = [{"$count": "n"}]
for n in (5, 18, 19, 20, 21, 25):
    j = [{"$match": {"_id": 1}}]
    for i in range(n): j = [{"$match": {"_id": 1}}, {"$lookup": {"from": "f", "pipeline": j, "as": "x"}}]
    P.do(f"{n} joins in each other", lambda d: [len(str(x)) for x in d.f.aggregate(j)]); u = [{"$match": {"_id": 1}}]
    for i in range(n): u = [{"$match": {"_id": 1}}, {"$unionWith": {"coll": "f", "pipeline": u}}]
    P.do(f"{n} unions in each other", agg("f", u))
def chain(d, n):
    at = "f"
    for i in range(n): d.create_collection(f"w{i}", viewOn=at, pipeline=[{"$set": {f"v{i}": 1}}]); at = f"w{i}"
    return [d[f"w{i}"].count_documents({}) for i in (n - 1,)]
P.do("chain of 19", lambda d: chain(d, 19)); P.do("view 20", lambda d: [d.create_collection("w19", viewOn="w18", pipeline=[])] and d.w19.count_documents({})); P.do("view 21", lambda d: [d.create_collection("w20", viewOn="w19", pipeline=[])] and d.w20.count_documents({}))
P.do("a ring of views", lambda d: d.command("collMod", "w0", viewOn="w5", pipeline=[]) and None)
P.do("view changed below others", lambda d: [d.command("collMod", "w3", viewOn="w2", pipeline=[{"$match": {"k": 3}}])] and d.w18.count_documents({}))
P.do("view gone below others", lambda d: [d.drop_collection("w5")] and d.w18.count_documents({}))
P.do("view on another collation", lambda d: [d.create_collection("vc", viewOn="f", pipeline=[], collation={"locale": "en", "strength": 2}), d.create_collection("vc2", viewOn="vc", pipeline=[])] and None)
P.do("join of views with two collations", agg("w4", [{"$lookup": {"from": "vc", "localField": "k", "foreignField": "k", "as": "x"}}]))
def same_after(f, c="f"): return lambda d: [f(d), sorted((x for x in d[c].find()), key=lambda x: str(x["_id"]))][1:]
P.do("$merge into itself, same keys", same_after(lambda d: list(d.f.aggregate([{"$set": {"k": {"$add": ["$k", 1]}}}, {"$merge": {"into": "f", "whenMatched": "replace"}}]))))
P.do("$merge into itself along the index it changes", same_after(lambda d: list(d.f.aggregate([{"$match": {"k": {"$gte": 0}}}, {"$set": {"k": {"$add": ["$k", 100]}}}, {"$merge": {"into": "f", "whenMatched": "merge"}}], hint="k_1"))))
P.do("$out into itself", same_after(lambda d: list(d.f.aggregate([{"$match": {"q": {"$lt": 2000}}}, {"$out": "f"}]))))
P.do("$out into what is joined", same_after(lambda d: [list(d.f.aggregate([{"$limit": 50}, {"$out": "g"}])), list(d.f.aggregate([{"$limit": 60}, {"$lookup": {"from": "g", "localField": "_id", "foreignField": "_id", "as": "x"}}, {"$out": "g"}]))], "g"))
P.do("$merge into what is joined", same_after(lambda d: list(d.f.aggregate([{"$limit": 60}, {"$lookup": {"from": "g", "localField": "_id", "foreignField": "_id", "as": "x"}}, {"$merge": "g"}])), "g"))
P.do("$out over a view", agg("f", [{"$out": "w0"}])); P.do("$out in a view", lambda d: [d.create_collection("vo", viewOn="f", pipeline=[{"$out": "z"}])] and None); P.do("$out in $lookup", agg("f", [{"$lookup": {"from": "f", "pipeline": [{"$out": "z"}], "as": "x"}}])); P.do("$merge in $facet", agg("f", [{"$facet": {"x": [{"$merge": "z"}]}}]))
P.do("$out, too large a document", lambda d: list(d.f.aggregate([{"$group": {"_id": None, "x": {"$push": {"a": "$$ROOT", "s": {"$reduce": {"input": {"$range": [0, 400]}, "initialValue": "", "in": {"$concat": ["$$value", "0123456789012345678901234"]}}}}}}}, {"$out": "g"}])))
P.do("and g is as it was", lambda d: d.g.count_documents({}))
P.do("$facet over 16 MB, then unwound", agg("f", [{"$set": {"s": {"$reduce": {"input": {"$range": [0, 400]}, "initialValue": "", "in": {"$concat": ["$$value", "0123456789012345678901234"]}}}}}, {"$facet": {"a": [{"$match": {}}], "b": [{"$match": {}}]}}, {"$unwind": "$a"}, {"$count": "n"}]))
P.do("5000 facets", agg("f", [{"$limit": 10}, {"$facet": {f"a{i}": [{"$count": "n"}] for i in range(3000)}}]))
P.do("group by 1000 accumulators", agg("f", [{"$group": {"_id": "$k", **{f"a{i}": {"$sum": {"$add": ["$q", i]}} for i in range(1000)}}}, {"$sort": {"_id": 1}}]))
P.do("$in of 100000", agg("f", [{"$match": {"q": {"$in": list(range(1, 200000, 2))}}}, {"$count": "n"}])); P.do("$switch of 1000", agg("f", [{"$group": {"_id": {"$switch": {"branches": [{"case": {"$eq": ["$q", i]}, "then": i % 7} for i in range(1000)], "default": -1}}, "n": {"$sum": 1}}}, {"$sort": {"_id": 1}}]))
P.do("sort by 32 fields", agg("f", [{"$sort": {**{f"z{i}": 1 for i in range(31)}, "_id": 1}}, {"$limit": 3}])); P.do("sort by 33 fields", agg("f", [{"$sort": {**{f"z{i}": 1 for i in range(32)}, "_id": 1}}, {"$limit": 3}]))
P.do("graph of 2000", agg("f", [{"$match": {"_id": 1999}}, {"$graphLookup": {"from": "f", "startWith": "$p", "connectFromField": "p", "connectToField": "_id", "as": "x", "depthField": "d"}}, {"$project": {"n": {"$size": "$x"}, "m": {"$max": "$x.d"}}}]))
P.do("$merge into itself, new keys (MongoDB meets its own new rows again)", same_after(lambda d: list(d.f.aggregate([{"$set": {"_id": {"$add": ["$_id", 10000]}}}, {"$merge": "f"}]))))
print(P.n, "asked,", len(P.diffs), "differ")
print("slower:", [(n, round(a * 1000), round(b * 1000)) for n, v in P.times.items() for a, b in v if b > 2 * a and b > .02])
