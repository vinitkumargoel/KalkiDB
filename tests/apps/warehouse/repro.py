"""Each finding of the README as small as it gets, on both servers. usage: repro.py [number]
MongoDB on 27117 and KalkiDB on 27118 (servers.sh start), or MONGODB and KALKIDB with their addresses. Uses a database of its own, wh_repro."""
import os, re, sys, time
import pymongo
from pymongo.errors import OperationFailure
DB = {n: pymongo.MongoClient(os.environ.get(v, f"mongodb://127.0.0.1:{p}"), directConnection=True).wh_repro for n, v, p in (("MongoDB", "MONGODB", 27117), ("KalkiDB", "KALKIDB", 27118))}
N = 100000
for d in DB.values():
    d.client.drop_database("wh_repro")
    d.sales.insert_many([{"_id": i, "c": {"ck": i % 5000}, "store": i % 200, "q": i % 97} for i in range(N)]); d.sales.create_index("c.ck"); d.sales.create_index("store")
    d.customers.insert_many([{"_id": i, "seg": i % 50} for i in range(5000)]); d.customers.create_index("seg"); d.stores.insert_many([{"_id": i, "ck": i} for i in range(200)])
def read(d, c, p):
    e = str(d.command("explain", {"aggregate": c, "pipeline": p, "cursor": {}}, verbosity="executionStats")); return max(map(int, re.findall(r"'totalDocsExamined': (\d+)", e)), default=0)
def fast(title, c, p, looks=True):
    print("  " + title)
    for n, d in DB.items():
        t = []
        for _ in range(3): a = time.perf_counter(); r = list(d[c].aggregate(p)); t.append(time.perf_counter() - a)
        print(f"    {n}: {min(t) * 1000:9.1f} ms" + (f", {read(d, c, p):,} documents read" if looks else "") + f", answer {str(r)[:60]}")
def say(title, f):
    print("  " + title)
    for n, d in DB.items():
        try: r = f(d)
        except OperationFailure as e: r = f"code {e.code}: {e.details['errmsg'][:110]}"
        print(f"    {n}: {r}")
n1 = {"$group": {"_id": None, "n": {"$sum": 1}}}; join = [{"$lookup": {"from": "customers", "localField": "c.ck", "foreignField": "_id", "as": "cu"}}, {"$unwind": "$cu"}]
def one():
    "A filter on a field that a view renames from a nested one doesn't reach the index"
    fast("{$set: {customer: '$c.ck'}}, {$match: {customer: 7}}", "sales", [{"$set": {"customer": "$c.ck"}}, {"$match": {"customer": 7}}, n1])
    for d in DB.values(): d.create_collection("v_sales", viewOn="sales", pipeline=[{"$project": {"customer": "$c.ck", "q": 1}}]); d.create_collection("v_all", viewOn="v_sales", pipeline=[{"$unionWith": "customers"}])
    fast("the same in a $project of a view, with $or", "v_sales", [{"$match": {"$or": [{"customer": 7}, {"customer": 9}]}}, n1]); fast("behind a $unionWith", "v_all", [{"$match": {"customer": 7}}, n1])
    fast("behind a $group by two fields, {store: '$_id.s'}", "sales", [{"$group": {"_id": {"s": "$store", "q": "$q"}, "n": {"$sum": 1}}}, {"$set": {"store": "$_id.s"}}, {"$match": {"store": 7}}, n1])
    fast("a $lookup into such a view: reads all of it for each document", "stores", [{"$limit": 50}, {"$lookup": {"from": "v_sales", "localField": "ck", "foreignField": "customer", "as": "x"}}, {"$group": {"_id": None, "n": {"$sum": {"$size": "$x"}}}}])
    fast("a field that is not nested works", "sales", [{"$set": {"shop": "$store"}}, {"$match": {"shop": 7}}, n1])
def two():
    "One $match with a field of a join and one of the document itself doesn't reach the index"
    fast("$lookup, $unwind, {$match: {'cu.seg': 5, store: 5}}", "sales", join + [{"$match": {"cu.seg": 5, "store": 5}}, n1]); fast("as two $match it works", "sales", join + [{"$match": {"store": 5}}, {"$match": {"cu.seg": 5}}, n1])
def three():
    "A $lookup with let runs its whole pipeline again for each document, also the part that needs no variable"
    p = [{"$match": {"_id": {"$lt": 5000}}}, {"$lookup": {"from": "customers", "localField": "c.ck", "foreignField": "_id", "as": "cu"}}, {"$group": {"_id": {"$first": "$cu.seg"}, "n": {"$sum": 1}}}]
    L = lambda more, **l: [{"$lookup": {"from": "sales", **l, "pipeline": p + more, "as": "x"}}, {"$group": {"_id": None, "n": {"$sum": {"$size": "$x"}}}}]
    fast("a grouped subquery, then {$match: {$expr: {$eq: ['$_id', '$$s']}}}, 200 times", "stores", L([{"$match": {"$expr": {"$eq": ["$_id", "$$s"]}}}], let={"s": "$ck"}), False); fast("without let it runs once", "stores", L([]), False)
def four():
    "Very long pipelines take 2 to 4 times as long"
    for n in (20, 100): fast(f"{n} times {{$set}} and {{$unset}}", "sales", [x for i in range(n) for x in ({"$set": {"a": {"$add": ["$q", i]}}}, {"$unset": "b"})] + [{"$group": {"_id": None, "x": {"$sum": "$a"}}}], False)
    fast("100 fields in one $set", "sales", [{"$set": {f"a{i}": {"$add": ["$q", i]} for i in range(100)}}, {"$group": {"_id": None, "x": {"$sum": "$a99"}}}], False)
def five():
    "Small ones"
    say("validate on system.views, which listCollections shows", lambda d: d.command("validate", "system.views")["valid"])
    def halt(d):
        d.t.drop(); d.t.create_index("a", unique=True); d.t.insert_one({"_id": "x", "a": 3}); d.s.drop(); d.s.insert_many([{"_id": i, "a": i} for i in range(5000)])
        try: d.s.aggregate([{"$sort": {"_id": 1}}, {"$merge": "t"}])
        except OperationFailure as e: return f"code {e.code}, {d.t.count_documents({}) - 1} of 5000 rows written"
    say("$merge that meets a duplicate in its 4th row", halt)
    def long(d): d.v20.drop(); d.create_collection("v20", viewOn="stores", pipeline=[{"$set": {"b": i}} for i in range(20)]); return len(list(d.v20.aggregate([{"$set": {"a": i}} for i in range(990)])))
    say("990 stages on a view of 20: the limit is 1000", long)
    def ring(d):
        for i in range(20): d.drop_collection(f"w{i}"); d.create_collection(f"w{i}", viewOn=f"w{i - 1}" if i else "stores", pipeline=[])
        d.command("collMod", "w0", viewOn="w5", pipeline=[])
    say("a ring in a chain of 20 views", ring)
def mongodb():
    "MongoDB 9.0.9 is the odd one: a $match with $expr on what was joined finds nothing"
    say("$lookup, $unwind, {$match: {$expr: {$eq: ['$cu.seg', 3]}}}: 2000 is right", lambda d: len(list(d.sales.aggregate(join + [{"$match": {"$expr": {"$eq": ["$cu.seg", 3]}}}]))))
for i, f in enumerate([one, two, three, four, five, mongodb], 1):
    if len(sys.argv) < 2 or sys.argv[1] == str(i): print(f"{i}. {f.__doc__}"); f()
