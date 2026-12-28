"""What DocumentDB's and FerretDB's own tests (../../documentdb) showed to be different here, asked in this harness's way."""
import bson
from bson.raw_bson import RawBSONDocument
from oplib import *

CASES = []
add = adder(CASES)
RW, CM, IX, KIND, ST = "Reading and writing", "Other commands", "Index types and options", "Collection types, validation and collation", "Aggregation stages"
QP, UP, WF = "Query and projection operators", "Update operators", "Window functions"
def asks(area, feature, name, setup, cmds, **k): add(case(area, feature, name, setup, [maybe(c) for c in cmds], **k))
def twice(*pairs):
    """A document in which a field may come more than once."""
    parts = b"".join(bson.encode({k: v})[4:-1] for k, v in pairs); return RawBSONDocument((len(parts) + 5).to_bytes(4, "little") + parts + b"\0")
def index(key, name="i", **k): return {"createIndexes": "c", "indexes": [{"key": key, "name": name, **k}]}
def insert(*docs, coll="c", **k): return {"insert": coll, "documents": list(docs), **k}
def update(q, u, **k): return {"update": "c", "updates": [{"q": q, "u": u, **k}]}
ONE = {"c": [{"_id": 1, "a": 1}]}

# ---- documents ----
asks(RW, "insert", "more than one _id", ONE, [insert(twice(("_id", 2), ("a", 1), ("_id", 3))), insert(twice(("_id", 2), ("_id", 2))), insert(twice(("a", 1), ("_id", 2), ("a", 2))), insert({"_id": 4, "d": twice(("_id", 1), ("_id", 1))})])
asks(RW, "update", "a replacement with more than one _id", ONE, [update({}, twice(("_id", 1), ("b", 1), ("_id", 1))), update({"_id": 8}, twice(("_id", 8), ("b", 1), ("_id", 8)), upsert=True)])
asks(RW, "findAndModify", "a replacement with more than one _id", ONE, [{"findAndModify": "c", "query": {"_id": 1}, "update": twice(("_id", 1), ("_id", 2))}])
asks(RW, "update", "an upsert whose filter matches nothing", ONE, [update(q, {"$set": {"b": 1}}, upsert=True) for q in ({"_id": 5, "a": {"$in": []}}, {"_id": 6, "$nor": [{}]}, {"_id": 7, "$expr": False})])
asks(UP, "$ (positional)", "in a value that is no array", {"c": [{"_id": 1, "a": [1, 2], "b": 1}]}, [update({"a": 2}, {"$set": {"b.$": 1}}), update({"a": 2}, {"$set": {"a.$": 5}}), update({"b": 1}, {"$set": {"a.$": 5}})])

# ---- projections and filters ----
V = [{"_id": 1, "v": [{"a": 1}, 5, {"foo": 1}, {"foo": 2}, {"foo": 3}], "q": [1, 2, 3], "y": {"foo": [4, {"bar": 1}, {"bar": 2}]}}]
asks(QP, "$ (projection)", "of a field in the items", {"c": V}, [find(q, projection=p) for q, p in (({"v": 5}, {"v.foo.$": 1}), ({"v": {"foo": 1}}, {"v.foo.$": 1}), ({"v": {"foo": 3}}, {"v.foo.$": 1}), ({"v.foo": 2}, {"v.foo.$": 1}), ({"v.a": 1}, {"v.foo.$": 1, "v.a": 1}),
    ({"q": 3}, {"y.foo.bar.$": 1}), ({"q": 2}, {"y.foo.bar.$": 1}), ({"q": 2}, {"y.foo.$": 1}), ({"v": 5}, {"v.$": 1}))])
asks(ST, "$project", "$ in a path", ONE, [agg([{"$project": {p: 1}}]) for p in ("a.$.b", "$.a.b", "a.b.$", "a.$.b.$", "$")])
asks(QP, "$regex", "patterns that PCRE2 finds too large", {"c": [{"_id": 1, "v": "aaaaaaaaaaaa"}]}, [find({"v": {"$regex": p}}) for p in ("(aa){3,10001}", "a{3,65535}", "(aa){3,5001}", "(aa){3,1001}", "(abcdefgh){3,5001}", "((a){100}){1000}", "(a){65535}", "(?:aa){10000}")])
G = {"c": {"docs": [{"_id": 1, "p": [0, 0], "c": "hello"}, {"_id": 2, "p": [1, 1], "c": "hello"}], "indexes": [{"key": {"p": "2dsphere"}, "name": "g"}, {"key": {"c": "text"}, "name": "t"}]}}
near, text = {"$near": [0, 0]}, {"$text": {"$search": "hello"}}
asks(QP, "$near", "beside what it can't go with", G, [find(q) for q in ({"p": near, **text}, {**text, "p": near}, {"$and": [{"p": near}, text]}, {"p": {**near, "$nearSphere": [0, 0]}}, {"$and": [{"p": near}, {"p": {"$nearSphere": [0, 0]}}]}, {"p": {"$elemMatch": near}}, {"p": {"$not": near}}, {"$or": [{"p": near}]})])

# ---- stages ----
MANY = [{"_id": i * 37 % 101, "a": i % 3, "c": i * 7 % 5} for i in range(101)]
def windows(*first, **k): return agg([*first, {"$setWindowFields": {**k, "output": {"z": {"$push": "$_id"}}}}, {"$limit": 3}])
S1 = {"$sort": {"_id": 1}}
asks(WF, "$push", "the order when the window has none", {"c": MANY}, [windows(), windows(S1), windows(partitionBy="x"), windows(S1, partitionBy="x"), windows(partitionBy="$a"), windows(S1, partitionBy="$a"), windows(S1, partitionBy={"$add": ["$a", 0]}), windows(S1, partitionBy={"$add": ["$a", 0]}, sortBy={"c": 1}), windows(S1, sortBy={"c": 1})])
asks(ST, "$fill", "the order when it has none", {"c": MANY}, [agg([*s, {"$fill": {**k, "output": {"z": {"method": "locf"}}}}]) for s in ([], [S1]) for k in ({}, {"partitionByFields": ["a"]}, {"partitionBy": "$a"}, {"partitionByFields": ["a", "c"]})])
asks(WF, "$sum", "the least long leaves the window", {"c": [{"_id": i, "v": v} for i, v in enumerate((Int64(-2**63), Int64(5), 7, Int64(2**63 - 1), 1))]}, [agg([{"$setWindowFields": {"sortBy": {"_id": 1}, "output": {"r": {"$sum": "$v", "window": {"documents": [-1, 0]}}}}}])])
STRICT = {"c": [{"_id": 1, "a": "s"}, {"_id": 2, "a": 2}], "d": {"options": {"validator": {"a": {"$type": "int"}}}}}
into = lambda how: agg([S1, {"$merge": {"into": "d", "whenMatched": how}}])
asks(ST, "$merge", "what it would not change is validated too", STRICT, [insert({"_id": 1, "a": "s"}, {"_id": 2, "a": 2}, coll="d", bypassDocumentValidation=True), into("merge"), into("replace"), into("keepExisting"), into([{"$set": {"a": "s"}}]), {"collMod": "d", "validationLevel": "moderate"}, into("merge"),
    {"update": "d", "updates": [{"q": {"_id": 1}, "u": {"a": "s"}}]}, {"update": "d", "updates": [{"q": {"_id": 1}, "u": {"$set": {"a": "s"}}}]}])
asks(ST, "$graphLookup", "from a view", {"c": [{"_id": i, "up": i - 1, "x": i % 2} for i in range(6)]}, [{"create": "v", "viewOn": "c", "pipeline": [{"$match": {"_id": {"$ne": 2}}}]},
    agg([S1, {"$graphLookup": {"from": "v", "startWith": "$up", "connectFromField": "up", "connectToField": "_id", "as": "r", "depthField": "n"}}, {"$project": {"r": {"$sortArray": {"input": "$r", "sortBy": {"n": 1}}}}}])], state=False)
asks(RW, "aggregate", "what is checked before the cursor", ONE, [{"aggregate": "c", "pipeline": p} for p in (1, [1], ["$a"], [], {})] + [{"aggregate": "c"}])

# ---- collections and indexes ----
asks(KIND, "Tailable cursors", "with a limit", {"c": {"options": {"capped": True, "size": 10000}, "docs": [{"_id": i} for i in range(5)]}}, [{"find": "c", "tailable": True, "limit": n} for n in (0, 1, 3, -3)] + [{"find": "c", "tailable": True, "singleBatch": True}])
asks(IX, "Text", "only one for each collection", ONE, [index({"a": "text"}, "t1"), index({"b": "text"}, "t2"), index({"a": "text"}, "t2"), index({"a": "text", "c": 1}, "t1"), index({"$**": "text"}, "t3"), {"createIndexes": "c", "indexes": [{"key": {"a": "text", "b": 1, "c": "text"}}]}])
asks(IX, "2dsphere", "levels of cells", ONE, [index({"g": "2dsphere"}, f"g{i}", **k) for i, k in enumerate(({"coarsestIndexedLevel": 20}, {"coarsestIndexedLevel": 25, "finestIndexedLevel": 3}, {"finestIndexedLevel": 3}, {"coarsestIndexedLevel": -1}, {"coarsestIndexedLevel": 16, "2dsphereIndexVersion": 1}, {"2dsphereIndexVersion": 3.4}, {"2dsphereIndexVersion": "1"}))])
asks(IX, "Wildcard", "projections", ONE, [index({"$**": 1}, f"w{i}", wildcardProjection=p) for i, p in enumerate(({"a": 1}, {"a": 1, "_id": 0}, {"a": 1, "_id": 1}, {"b": 0}, {"_id": 0}, {}, {"b": {"$add": [1]}}, {"a": -1, "b": {"$aa": 1}}))])
asks(IX, "Single field", "names, versions and keys that are refused", ONE, [index({"a": 1}, "*"), index({"a": 1}, ""), index({"a": 1}, "_id_"), index({"a": 1}, v=1.5), index({"a": 1}, v=3), index({"a" * 2037: 1}, "x1"), index({"a" * 2038: 1}, "x2"), index({"_id": 1.0}, "_id_3"), index({"_id": -1}, "_id_4"), index({"_id": 5}, "_id_7"),
    index({"a": 0}), index({"a": 1}, commit=1), index({"b": 1}, "b"), index({"b": 1}, "b2"), index({"c": 1}, "b"), {"createIndexes": "c", "indexes": [{"key": {"k": 1}, "name": "k", "sparse": True}, {"key": {"k": 1}, "name": "k", "unique": False, "sparse": True}]}])
asks(CM, "createIndexes", "a refused one leaves no collection", {}, [index({"a": 0}), index({"a": "zz"}), index({"a": 1}, expireAfterSeconds="x"), {"listCollections": 1, "nameOnly": True}])
asks(CM, "dropIndexes", "lists with * and wrong types", {"c": {"docs": [{"_id": 1}], "indexes": [{"key": {k: 1}, "name": k} for k in "abcd"]}}, [{"dropIndexes": c, "index": i} for c, i in (("no", ["a", 1]), ("no", 1), ("no", "x"), ("c", ["a", 1]), ("c", {}), ("c", ["a", "*"]), ("c", ["_id_"]), ("c", ["no", "b"]), ("c", []), ("c", ["b"]), ("c", ["*", "no"]))])
asks(RW, "find", "a hint that names two indexes", {"c": {"docs": [{"_id": 1, "a": 1}], "indexes": [{"key": {"a": 1}, "name": "a1"}, {"key": {"a": 1}, "name": "a2", "sparse": True}]}}, [find({"a": 1}, hint=h) for h in ({"a": 1}, "a1", "a2")])
asks(CM, "create", "again, with a validator that is wrong", ONE, [{"create": "c"}, {"create": "c", "validator": {"a": {"$foo": 1}}}, {"create": "d", "validator": {"a": {"$foo": 1}}}, {"create": "d", "validator": {"$jsonSchema": {"bsonType": "oect"}}}])

# ---- the server ----
asks(CM, "killAllSessionsByPattern", "wrong types", {}, [{"killAllSessionsByPattern": [p], "$db": "admin"} for p in ({"uid": "a"}, {"uid": Binary(b"a", 1)}, {"users": 1}, {"users": [1]}, {"users": [{"user": "a", "db": True}]}, {"users": [{"user": "a"}]})])
asks(CM, "getParameter", "of the server's schema and noise", {}, [{"getParameter": {"showDetails": True}, "authSchemaVersion": 1, "quiet": 1, "$db": "admin"}, {"setParameter": 1, "authSchemaVersion": 5, "$db": "admin"}])
asks(CM, "compact", "a collection that isn't there", {}, [{"compact": "no"}, {"collStats": "no"}, {"dbStats": 1}], ignore=["fsUsedSize", "fsTotalSize"])

# ---- windows, collations and projections, found last ----
WORDS = {"c": {"docs": [{"_id": 1, "t": "apple pear apple"}, {"_id": 2, "t": "apple"}, {"_id": 3, "t": "apple pear"}], "indexes": [{"key": {"t": "text"}, "name": "t"}]}}
SCORE = {"s": {"$meta": "textScore"}}
asks(ST, "$setWindowFields", "the best by text score in a window that moves", WORDS, [agg([{"$match": {"$text": {"$search": "apple pear"}}}, {"$setWindowFields": {"sortBy": {"_id": 1}, "output": {"r": {op: {"output": "$_id", "sortBy": SCORE, **n}, "window": {"documents": w}}}}}])
    for op, n in (("$top", {}), ("$bottom", {}), ("$topN", {"n": 2}), ("$bottomN", {"n": 2})) for w in ([-1, 0], [0, 1])])
asks(ST, "$setWindowFields", "$minMaxScaler between numbers that differ in type alone", {"c": [{"_id": 1, "v": Decimal128("0.1"), "w": Int64(2**53 + 1), "x": 1}, {"_id": 2, "v": 0.1, "w": 2.0**53, "x": Int64(1)}]}, [agg([{"$setWindowFields": {"sortBy": {"_id": 1}, "output": {"r": {"$minMaxScaler": {"input": f}}}}}]) for f in ("$v", "$w", "$x")])
asks(ST, "$merge", "with a collation, into a collection that isn't there yet", {"c": [{"_id": "A", "v": 1}, {"_id": "b", "v": 2}], "old": [{"_id": "b"}]}, [q for i, m in enumerate(({}, {"on": "_id"}, {"on": "v"}, {"whenMatched": "replace"}))
    for q in (agg([{"$merge": {"into": f"new{i}", **m}}], collation={"locale": "en", "strength": 1}), find({}, coll=f"new{i}"), agg([{"$merge": {"into": "old", **m}}], collation={"locale": "en", "strength": 1}))])
asks(ST, "$densify", "partitions under a collation", {"c": [{"_id": 1, "k": "apple", "v": 0}, {"_id": 2, "k": "Apple", "v": 10}, {"_id": 3, "k": "fig", "v": 0}, {"_id": 4, "k": "FIG", "v": 5}]}, [agg([{"$densify": {"field": "v", "partitionByFields": ["k"], "range": {"step": 5, "bounds": b}}}], collation={"locale": "en", "strength": 1}) for b in ("full", "partition")])
asks(RW, "find", "two rules for one path", ONE, [f for p in ({"a": 1, "a.b": 0}, {"a.b": 1, "a": 0}, {"a": 0, "a.b": 1}, {"a": 1, "b": 0}, {"a.b": 1, "a.c": 0}, {"_id": 0, "a": 1, "a.b": 1}) for f in (find({}, projection=p), agg([{"$project": p}]))])
asks(ST, "$project", "a positional $ inside a path", {"c": [{"_id": 1, "o": {"x": 1}}]}, [agg([s]) for s in ({"$set": {"o.$.x": 1}}, {"$set": {"o.$": 1}}, {"$project": {"o.$.x": 1}}, {"$project": {"o.$": 1}}, {"$unset": "o.$.x"})] + [update({}, [{"$set": {"o.$.x": 1}}]), update({}, [{"$project": {"o.$.x": 1}}])])
