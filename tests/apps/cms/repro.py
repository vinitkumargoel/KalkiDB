#!/usr/bin/env python3
"""The differences found, each as small as it gets. Ends with 1 while KalkiDB's answer differs.

    python3 repro.py            python3 repro.py 1 2        # only these"""
import sys, time
from lib import *
from values import *
p = Pair("cms_repro"); found = []; only = set(sys.argv[1:])

def put(c, docs, *indexes, **options):
    p.ask({"drop": c}); p.ask({"create": c, **options}); p.ask({"insert": c, "documents": docs})
    for n, i in enumerate(indexes): p.ask({"createIndexes": c, "indexes": [{"name": f"i{n}", **i}]})
def step(what, cmd, ordered=False):
    a, b = p.ask(cmd); d = differ(a, b, ordered, False); s = lambda x: show(x.get("rows", x) if "error" not in x else f"error {x['error']}: {plain(x['text'])}", 260)
    print(f"  {what}\n    MongoDB  {s(a)}\n    KalkiDB  {s(b)}"); return bool(d)
def case(n, title):
    def deco(f):
        if only and str(n) not in only: return
        print(f"\n{n}. {title}")
        if f(): found.append(n)
        else: print("  -> the same")
    return deco

@case(1, "A number is not found when a partial index is for one type of number")
def _():
    put("c", [{"_id": 1, "sku": Int64(5), "n": 0}, {"_id": 2, "sku": Decimal128("5"), "n": 0}, {"_id": 3, "sku": [5], "n": 0}, {"_id": 4, "sku": 7.0, "n": 0}], {"key": {"sku": 1}, "partialFilterExpression": {"sku": {"$type": "int"}}})
    return any([step("find {sku: 5}", {"find": "c", "filter": {"sku": 5}}), step("find {sku: {$in: [5, 7]}}", {"find": "c", "filter": {"sku": {"$in": [5, 7]}}}),
        step("upsert {sku: 7}: KalkiDB stores a second one", {"update": "c", "updates": [{"q": {"sku": 7}, "u": {"$inc": {"n": 1}}, "upsert": True}]}), step("which are there now", {"count": "c", "query": {}}), step("delete all {sku: 5}", {"delete": "c", "deletes": [{"q": {"sku": 5}, "limit": 0}]})])

@case(2, "$lookup reads the whole collection when $expr compares with something computed from `let`")
def _():
    N = 50000; docs = [{"_id": ObjectId(f"{i + 1:024x}"), "n": i, "to": f"{(i * 7) % N + 1:024x}", "ids": [ObjectId(f"{(i * 3) % N + 1:024x}")]} for i in range(N)]
    for d in p.dbs: d.drop_collection("c"); d.c.insert_many(docs); d.c.create_index("n")
    bad = False
    for name, x in {"$eq: ['$_id', '$$own']  (for comparison)": {"$eq": ["$_id", "$$own"]}, "$eq: ['$_id', {$toObjectId: '$$to'}]": {"$eq": ["$_id", {"$toObjectId": "$$to"}]}, "$in: ['$_id', {$ifNull: ['$$ids', []]}]": {"$in": ["$_id", {"$ifNull": ["$$ids", []]}]}, "$eq: ['$n', {$add: ['$$n', 1]}]": {"$eq": ["$n", {"$add": ["$$n", 1]}]}}.items():
        cmd = {"aggregate": "c", "pipeline": [{"$match": {"n": {"$lt": 5}}}, {"$lookup": {"from": "c", "let": {"own": "$_id", "to": "$to", "ids": "$ids", "n": "$n"}, "pipeline": [{"$match": {"$expr": x}}, {"$project": {"n": 1}}], "as": "w"}}, {"$project": {"w": 1}}], "cursor": {}}; ts = []
        for d in p.dbs:
            best = 9
            for _ in range(5): t = time.perf_counter(); run(d, cmd); best = min(best, time.perf_counter() - t)
            ts.append(best * 1e3)
        print(f"  {name:45} MongoDB {ts[0]:7.2f} ms   KalkiDB {ts[1]:7.2f} ms"); bad |= ts[1] > 5 * ts[0]
    return bad

@case(3, "Compound indexes with a position in a path: arrays that MongoDB refuses are taken, and the other way round")
def _():
    out = []
    for key, d in [({"a.0": 1, "b": 1}, {"a": [[1, 2]], "b": [1]}), ({"d": 1, "f.d.0": 1}, {"d": [None], "f": {"d": [-1, 2]}}), ({"a.0.b": 1, "a": 1}, {"a": [[["x"], [1]]]}), ({"a.b": 1, "a.0.b": 1}, {"a": [{"b": [1, 2]}]})]:
        put("c", [], {"key": key}); out.append(step(f"index {show(key)}, insert {show(d)}", {"insert": "c", "documents": [{"_id": 1, **d}]}))
    return any(out)

@case(4, "A hashed index on a position in an array takes documents that MongoDB refuses")
def _(): put("c", [], {"key": {"a.0": "hashed"}}); return step("index {a.0: 'hashed'}, insert {a: [1, 2]}", {"insert": "c", "documents": [{"_id": 1, "a": [1, 2]}]})

@case(5, "An index may have a default_language that is no text")
def _(): put("c", [{"_id": 1}]); return step("createIndexes", {"createIndexes": "c", "indexes": [{"key": {"a": 1}, "name": "a", "default_language": {"x": 1}}]})

@case(6, "A failing constant is an error even where MongoDB never gets to it")
def _(): put("c", [{"_id": 1}]); return step("$setField on a missing object", {"aggregate": "c", "pipeline": [{"$project": {"x": {"$setField": {"field": "k", "input": "$gone", "value": {"$reduce": {"input": {"$objectToArray": {"$literal": 1}}, "initialValue": 0, "in": 1}}}}}}], "cursor": {}})

@case(7, "arrayFilters with an empty $all")
def _(): put("c", [{"_id": 1, "a": [1]}]); return step("{x: {$all: []}}", {"update": "c", "updates": [{"q": {}, "u": {"$set": {"a.$[x]": 2}}, "arrayFilters": [{"x": {"$all": []}}]}]})

@case(8, "Validation rules: $sampleRate of 1, and a dependency named title or description")
def _():
    p.ask({"drop": "c"}); p.ask({"create": "c"})
    return any([step("$sampleRate: 1", {"collMod": "c", "validator": {"$sampleRate": 1.0}}), step("dependencies: {title: 'x'}", {"collMod": "c", "validator": {"$jsonSchema": {"dependencies": {"a": ["b"], "title": "x"}}}})])

@case(9, "A view that searches text in a collection that does not exist gives nothing, not an error")
def _(): p.ask({"drop": "v"}); p.ask({"create": "v", "viewOn": "nothing", "pipeline": [{"$match": {"$text": {"$search": "a"}}}]}); return step("find in the view", {"find": "v"})

@case(10, "The change event of an update that gives _id another type of number has the new _id as documentKey")
def _():
    out = []
    for d in p.dbs:
        d.drop_collection("c"); d.c.insert_one({"_id": 0, "pad": "x" * 50})
        with d.c.watch(max_await_time_ms=200) as s: d.c.update_one({"_id": 0}, [{"$set": {"_id": 0.0}}]); e = next(s); out.append(e["documentKey"])
    print(f"    MongoDB  {out[0]}\n    KalkiDB  {out[1]}"); return raw(out[0]) != raw(out[1])

@case(11, "A field that $project removes with $$REMOVE keeps its place in MongoDB when a later stage sets it")
def _(): put("c", [{"_id": 1, "b": 5}]); return step("$project, $set", {"aggregate": "c", "pipeline": [{"$project": {"f": "$$REMOVE", "b": 1}}, {"$set": {"a": 1, "f.b": 2}}], "cursor": {}})

print("\nstill different:", found or "nothing"); [c.drop_database("cms_repro") for c in p.clients]; sys.exit(bool(found))
