"""Reading: what differed when MongoDB's own tests and the tests of its drivers were run against both servers."""
import datetime
from bson import Int64
from bson.code import Code
from bson.decimal128 import Decimal128
from bson.regex import Regex
from bson.son import SON
from cases._make import agg, modules, no
from lib import Ref

READ, QUERY, STAGE, OTHER = "Reading and writing", "Query and projection operators", "Aggregation stages", "Other commands"
CASES = []


LISTS, area = modules()
read, reads = area(READ)
query, queries = area(QUERY)
stage, stages = area(STAGE)


def find(**more):
    return {"find": "c", **more}


# ---------------------------------------------------------------- functions kept in system.js

STORED = {
    "c": [{"_id": 1, "x": 1}, {"_id": 2, "x": 2}],
    "system.js": [{"_id": "one", "value": 1}, {"_id": "add", "value": Code("function(x) { return x + one; }")},
                  {"_id": "text", "value": "function(x) { return 5; }"}, {"_id": "thing", "value": {"a": 1}}],
}
queries("$where", {
    "calls a stored function that uses a stored number": find(filter={"$where": "add(this.x) == 2"}),
    "a stored string stays a string": find(filter={"$where": "typeof text == 'string'"}),
    "a stored document": find(filter={"$where": "thing.a == 1"}),
    "stored function within $or": find(filter={"$or": [{"$where": "add(this.x) == 2"}, {"x": 7}]}),
    "count with a stored function": {"count": "c", "query": {"$where": "add(this.x) == 2"}},
    "distinct with a stored function": {"distinct": "c", "key": "x", "query": {"$where": "add(this.x) == 3"}},
    "findAndModify with a stored function": {"findAndModify": "c", "query": {"$where": "add(this.x) == 2"}, "update": {"$set": {"y": 1}}},
    "delete with a stored function": {"delete": "c", "deletes": [{"q": {"$where": "add(this.x) == 3"}, "limit": 0}]},
}, setup=STORED)
queries("$where", {"a function that is not stored": find(filter={"$where": "nope(1)"})}, ok=False, setup=STORED)
MAP, REDUCE = Code("function() { emit(add(this.x), 1); }"), Code("function(k, v) { return add(v.length); }")
reads("mapReduce", {
    "stored functions": {"mapReduce": "c", "map": MAP, "reduce": REDUCE, "out": {"inline": 1}},
    "the scope wins over a stored function": {"mapReduce": "c", "map": MAP, "reduce": REDUCE, "out": {"inline": 1}, "scope": {"add": Code("function(x) { return 'mine'; }")}},
    "stored function in the query": {"mapReduce": "c", "map": Code("function() { emit(this.x, z); }"), "reduce": REDUCE, "out": {"inline": 1}, "scope": {"z": 4}, "query": {"x": 2}},
}, setup=STORED, unordered=True)
stage("$project", "$function does not see stored functions", no(agg({"$project": {"r": {"$function": {"body": "function() { return add(1); }", "args": [], "lang": "js"}}}})), setup=STORED)

# ---------------------------------------------------------------- references and projections

REFS = {"c": [SON([("_id", 1), ("s", SON([("$ref", "q"), ("$id", [{"x": 1}, {"x": 2}]), ("$db", "d")])), ("t", [SON([("$ref", "q"), ("$id", 3)])])])]}
queries("$ (projection)", {
    "the $id of a reference": find(projection={"s.$id": 1}),
    "without the $ref": find(projection={"s.$ref": 0}),
    "references in an array": find(projection={"t.$id": 1, "t.$db": 1}),
    "below the $id": find(projection={"s.$id.x": 1}),
    "the $id by position": find(filter={"s.$id": {"$elemMatch": {"x": 2}}}, projection={"s.$id.$": 1}),
}, setup=REFS)
stages("$project", {
    "a reference's $id": agg({"$project": {"s.$id": 1, "_id": 0}}), "group by a reference's $id": agg({"$group": {"_id": "$s.$id"}}),
    "unset a reference's $id": agg({"$unset": "s.$id"}), "a computed field from a reference": agg({"$project": {"r": "$s.$id"}}),
}, setup=REFS)
stages("$project", {"another name with a dollar": agg({"$project": {"s.$other": 1}})}, ok=False, setup=REFS)

NESTED = {"c": [{"_id": 1, "a": {"b": [1, 2, 3]}}, {"_id": 2, "a": [{"b": [1, 2, 3]}, {"b": 4}]}, {"_id": 3, "a": [[{"b": [1, 2, 3]}]]}, {"_id": 4, "a": [{"b": [1, 2]}, [{"b": [1, 2]}]]}]}
queries("$slice (projection)", {
    "arrays in arrays are left alone": find(projection={"a.b": {"$slice": [1, 1]}}, sort={"_id": 1}),
    "from the end, arrays in arrays": find(projection={"a.b": {"$slice": -1}}, sort={"_id": 1}),
}, setup=NESTED)

LIST = {"c": [{"_id": 1, "a": [1, 100, 3], "b": [1, 2], "x": {"y": [{"z": 1}, {"z": 2}]}}]}
queries("$ (projection)", {
    "a list of numbers": find(filter={"a": 100}, projection={"a.$": 1}), "another list than the filter's": find(filter={"b": 2}, projection={"a.$": 1}),
    "in a nested list": find(filter={"x.y.z": 2}, projection={"x.y.$": 1}), "with $elemMatch in the filter": find(filter={"x.y": {"$elemMatch": {"z": 2}}}, projection={"x.y.$": 1}),
}, setup=LIST)
queries("$ (projection)", {
    "without a list in the filter": find(projection={"a.$": 1}), "two of them": find(filter={"a": 100}, projection={"a.$": 1, "b.$": 1}), "excluded": find(filter={"a": 100}, projection={"a.$": 0}),
    "in the middle": find(filter={"a": 100}, projection={"a.$.b": 1}), "alone": find(filter={"a": 100}, projection={"$": 1}), "twice in a path": find(filter={"a": 100}, projection={"a.$.$": 1}),
    "with $where": find(filter={"$where": "true"}, projection={"a.$": 1}), "with $expr": find(filter={"$expr": {"$eq": [1, 1]}}, projection={"a.$": 1}),
    "with an excluded field": find(filter={"a": 100}, projection={"b": 0, "a.$": 1}),
}, ok=False, setup=LIST)

KEYS = {"c": {"docs": [{"_id": i, "a": i, "b": 4 - i} for i in (1, 2, 3)], "indexes": [{"key": {"a": 1}, "name": "a_1"}]}}
reads("find", {
    "returnKey keeps the order asked for": find(hint={"a": 1}, sort={"b": 1}, returnKey=True), "returnKey, the other way": find(hint={"a": 1}, sort={"b": -1}, returnKey=True),
    "returnKey and a sort key": find(filter={"a": {"$gt": 1}}, projection={"b": 1, "z": {"$meta": "sortKey"}}, sort={"a": 1}, returnKey=True),
    "returnKey and a sort key that is not in the index": find(hint={"a": 1}, projection={"z": {"$meta": "sortKey"}}, sort={"b": 1}, returnKey=True),
    "returnKey by _id": find(filter={"_id": 1}, returnKey=True), "returnKey without an index": find(sort={"b": 1}, returnKey=True),
    "returnKey and a projection": find(filter={"a": {"$gt": 1}}, projection={"b": 1}, returnKey=True),
}, setup=KEYS)
reads("find", {
    "a hint that names no index": find(hint="zz"), "singleBatch and tailable": find(tailable=True, singleBatch=True), "a sort by something else than numbers": find(sort={"a": "up"}),
}, ok=False, setup=KEYS)

reads("find", {f"options given as null: {k}": find(**{k: None}) for k in ("filter", "projection", "sort", "limit", "skip", "batchSize", "collation", "let", "hint", "singleBatch", "comment")}, setup=KEYS, fails="maybe")
reads("count", {f"options given as null: {k}": {"count": "c", k: None} for k in ("query", "limit", "skip", "hint", "collation")}, setup=KEYS, fails="maybe")

# ---------------------------------------------------------------- distinct, and which way it reads

# An index has null for a missing field, documents have nothing: so the answer shows which of the two was read.
SOME = [{"_id": 0, "a": 1, "b": 1, "n": 1}, {"_id": 1, "a": 2, "b": 2, "n": 2}, {"_id": 2, "b": 1, "n": 1}, {"_id": 3, "a": "x", "b": 3}, {"_id": 4, "a": "X", "b": 1}]
LISTS_TOO = [*SOME, {"_id": 5, "a": []}, {"_id": 6, "a": [5, [6, 7]]}]
LONG_TOO = [*SOME, {"_id": 5, "a": "k" * 3000, "b": 1}, {"_id": 6, "a": "k" * 1010}, {"_id": 7, "a": "k" * 1020, "n": 3}]
BY = {"no index": [], "an index": [{"key": {"a": 1}, "name": "a"}], "two fields": [{"key": SON([("a", 1), ("b", 1)]), "name": "ab"}], "as the second field": [{"key": SON([("b", 1), ("a", 1)]), "name": "ba"}],
      "one that serves the filter as well": [{"key": SON([("a", 1), ("n", 1)]), "name": "an"}, {"key": SON([("a", 1), ("b", 1)]), "name": "ab"}]}
ASKED = {"no filter": None, "an empty filter": {}, "an empty $and": {"$and": [{}]}, "$expr true": {"$expr": True}, "$nin of nothing": {"a": {"$nin": []}}, "only a comment": {"$comment": "x"}, "not equal": {"a": {"$ne": 1}}, "at least": {"a": {"$gte": 1}},
         "null": {"a": None}, "there": {"a": {"$exists": True}}, "the other field": {"b": 1}, "a range of long texts": {"a": {"$gt": "k" * 1010}}, "not a long text": {"a": {"$ne": "k" * 3000}}}
distinct = lambda q, **more: {"distinct": "c", "key": "a", **({} if q is None else {"query": q}), **more}
for how, indexes in BY.items():
    for what, docs in {"plain values": SOME, "arrays": LISTS_TOO, "long texts": LONG_TOO}.items():
        for kind, options in {"": {}, ", clustered": {"clusteredIndex": {"key": {"_id": 1}, "unique": True}}}.items():
            reads("distinct", {f"{how}, {what}{kind}: {t}": distinct(q) for t, q in ASKED.items()}, setup={"c": {"options": options, "docs": docs, "indexes": indexes}}, sets=["values"])
    reads("distinct", {f"{how}, a collation: {t}": distinct(q, collation={"locale": "en", "strength": 2}) for t, q in ASKED.items()}, setup={"c": {"docs": SOME, "indexes": indexes}}, sets=["values"])
    TIMED = {"c": {"options": {"timeseries": {"timeField": "t", "metaField": "m"}}, "docs": [{**d, "t": datetime.datetime(2026, 1, 1)} for d in SOME], "indexes": indexes}}
    reads("distinct", {f"{how}, a time series: {t}": distinct(q) for t, q in ASKED.items()}, setup=TIMED, sets=["values"], state=False)
reads("distinct", {f"many documents: {t}": {**distinct(q), "key": k} for k in ("a", "b") for t, q in {f"{k}, no filter": None, f"{k}, not equal": {k: {"$ne": 3}}}.items()},
      setup={"c": {"docs": [{"_id": i, **{k: i % 40 for k in "ab" if (i + ord(k)) % 7}} for i in range(5000)], "indexes": BY["two fields"] + BY["as the second field"]}}, sets=["values"])
PAIRS = {"c": {"docs": [{"_id": 0, "b": 1}, {"_id": 1, "a": None, "b": 1}, {"_id": 2, "a": "k" * 3000, "b": 1}, {"_id": 3, "a": 1}], "indexes": BY["two fields"]}}
stages("$group", {"pairs out of an index with long texts": agg({"$match": {"a": {"$ne": 1}}}, {"$group": {"_id": {"a": "$a", "b": "$b"}}}, {"$count": "n"})}, setup=PAIRS)

# ---------------------------------------------------------------- explain

EXPLAINED = ["executionStats.executionSuccess", "executionStats.errorMessage", "executionStats.errorCode", "executionStats.failed", "queryPlanner.namespace"]
BROKEN = {"$divide": [1, "$a"]}
DATES = {"c": [{"_id": 1, "a": datetime.datetime(2020, 1, 1)}, {"_id": 2, "a": 1}]}
reads("explain", {
    f"{name}, {v}": {"explain": cmd, "verbosity": v} for v in ("queryPlanner", "executionStats", "allPlansExecution") for name, cmd in {
        "a filter that fails": find(filter={"$expr": BROKEN}), "a projection that fails": find(projection={"x": BROKEN}), "a count that fails": {"count": "c", "query": {"$expr": BROKEN}},
        "a distinct that fails": {"distinct": "c", "key": "a", "query": {"$expr": BROKEN}}, "an update that fails": {"update": "c", "updates": [{"q": {"$expr": BROKEN}, "u": {"$set": {"q": 1}}}]},
        "a delete that fails": {"delete": "c", "deletes": [{"q": {"$expr": BROKEN}, "limit": 0}]}, "a findAndModify that fails": {"findAndModify": "c", "query": {"$expr": BROKEN}, "remove": True},
        "a $project that fails": agg({"$project": {"x": BROKEN}}),
    }.items()}, setup=DATES, only=EXPLAINED)
reads("explain", {
    "an explain of an explain": {"explain": {"explain": find()}}, "no collection of that id": {"explain": {"find": 5}}, "an unknown verbosity": {"explain": find(), "verbosity": "much"},
    "an unknown option": {"explain": find(nope=1)}, "a filter that is no document": {"explain": find(filter=5)}, "a hint that names no index": {"explain": find(filter={"a": 1}, hint="zz")},
    "several updates": {"explain": {"update": "c", "updates": [{"q": {}, "u": {"$set": {"a": 1}}}] * 2}}, "findAndModify without an update": {"explain": {"findAndModify": "c"}},
}, ok=False, setup=DATES)
read("explain", "a query of a view", {"run": {"explain": {"find": "v", "filter": {"a": 2}}}, "only": ["queryPlanner.namespace", "stages.0.$cursor.queryPlanner.namespace"]},
     setup={"c": KEYS["c"], "v": {"options": {"viewOn": "c", "pipeline": [{"$match": {"a": {"$gt": 1}}}]}}})

# ---------------------------------------------------------------- $near with an index on more fields

PLACE = {"type": "Point", "coordinates": [5, 5]}
AROUND = [{"_id": 2, "a": "abcd", "b": 1, "p": [5, 5]}, {"_id": 3, "b": 2, "p": [6, 6]}, {"_id": 4, "a": None, "p": [7, 5]}, {"_id": 5, "a": ["x", "yy"], "p": {"type": "Point", "coordinates": [5, 6]}}, {"_id": 6, "a": "q"}]
for n, key in enumerate([SON([("a", 1), ("p", "2dsphere")]), SON([("a", 1), ("b", 1), ("p", "2dsphere")]), SON([("p", "2dsphere"), ("a", 1)]), SON([("a", -1), ("p", "2dsphere"), ("b", 1)])]):
    have = {"c": {"docs": AROUND, "indexes": [{"key": key, "name": "i"}]}}
    first = n == 2
    for title, f in {"equal": {"a": "abcd"}, "there": {"a": {"$exists": True}}, "null": {"a": None}, "range": {"a": {"$gt": "a"}}, "one of": {"a": {"$in": ["abcd", "q", "x"]}}, "a type": {"a": {"$type": "string"}}}.items():
        query("$near", f"index {n}, first field {title}", find(filter={**f, "p": {"$near": {"$geometry": PLACE}}}), setup=have)
    for title, f in {"nothing": {}, "another field": {"b": 1}, "$or": {"$or": [{"a": "abcd"}, {"b": 2}]}}.items():
        query("$near", f"index {n}, filter by {title}", find(filter={**f, "p": {"$near": {"$geometry": PLACE}}}), setup=have, fails=not first)
stage("$geoNear", "an index that starts with another field", agg({"$geoNear": {"near": PLACE, "distanceField": "d", "query": {"a": {"$gt": "a"}}}}),
      setup={"c": {"docs": AROUND, "indexes": [{"key": SON([("a", 1), ("b", 1), ("p", "2dsphere")]), "name": "i"}]}})
query("$near", "an endless $maxDistance", find(filter={"p": {"$near": {"$geometry": PLACE, "$maxDistance": float("inf")}}}), setup={"c": {"docs": AROUND, "indexes": [{"key": {"p": "2dsphere"}, "name": "p"}]}}, fails="maybe")

# ---------------------------------------------------------------- operators

SOME = {"c": [{"_id": 1, "a": 1, "s": "abc"}, {"_id": 2, "a": [1, 2], "s": "ABC"}, {"_id": 3, "a": {"x": None}}, {"_id": 4}]}
queries("$jsonSchema", {f"names with a dollar or a dot: {k}": find(filter={"$jsonSchema": s}) for k, s in {"required $foo": {"required": ["$foo"]}, "required a.b": {"required": ["a.b"]}, "property $x": {"properties": {"$x": {}}}, "empty name": {"required": [""]}}.items()}, setup=SOME, fails="maybe")
query("$jsonSchema", "strings of an enum under a collation", find(filter={"$jsonSchema": {"properties": {"s": {"enum": ["abc"]}}}}, collation={"locale": "en", "strength": 2}, sort={"_id": 1}), setup=SOME)
queries("$jsonSchema", {
    "encrypt needs a document": find(filter={"$jsonSchema": {"properties": {"a": {"encrypt": 1}}}}), "encrypt with an unknown keyword": find(filter={"$jsonSchema": {"properties": {"a": {"encrypt": {"foo": 1}}}}}),
    "an unknown keyword": find(filter={"$jsonSchema": {"foo": 1}}), "required twice the same": find(filter={"$jsonSchema": {"required": ["a", "a"]}}), "required empty": find(filter={"$jsonSchema": {"required": []}}),
}, ok=False, setup=SOME)
queries("$in", {"a regular expression that doesn't compile": find(filter={"s": {"$in": [Regex("(a")]}}), "an operator within": find(filter={"s": {"$in": [{"$gt": 1}]}})}, ok=False, setup=SOME)
queries("$expr", {
    "a constant that is true": find(filter={"$expr": 1}), "a constant that is false": find(filter={"$expr": 0}), "a constant expression": find(filter={"$expr": {"$eq": [1, 1]}}),
    "null counts as false": find(filter={"$expr": None}), "a missing field": find(filter={"$expr": "$zz"}),
}, setup=SOME, unordered=True)

DEEP = {f"{n} dots": ".".join("a" * (n + 1)) for n in (99, 178, 179)}
queries("$eq", {f"a path with {k}": find(filter={p: 1}) for k, p in DEEP.items()}, setup=SOME)
query("$eq", "a path that is too long", no(find(filter={".".join("a" * 181): 1})), setup=SOME)

MISSING = [{"_id": 1, "a": None}, {"_id": 2}, {"_id": 3, "a": {"b": None}}, {"_id": 4, "a": []}, {"_id": 5, "a": {}}, {"_id": 6, "a": 4}, {"_id": 7, "a": [None]}, {"_id": 8, "a": [{"b": None}, {"b": 1}]}, {"_id": 9, "a": [{}]}, {"_id": 10, "a": {"b": "hi"}}, {"_id": 11, "a": [[]]}]
for name, key in {"no index": None, "an index on a": {"a": 1}, "an index on a.b": {"a.b": 1}, "a wildcard index": {"$**": 1}}.items():
    asked = [{"a": None}, {"a": {"$ne": None}}, {"a": {"$in": [None, []]}}, {"a": {"$not": {"$in": [None, []]}}}, {"a.b": None}, {"a.b": {"$ne": None}}, {"a.b": {"$in": [None, []]}}, {"a.b": {"$not": {"$gte": None}}},
             {"a": {"$elemMatch": {"b": None}}}, {"a": {"$elemMatch": {"b": {"$ne": None}}}}, {"a": {"$exists": False}}, {"a.b": {"$exists": False}}, {"a": {"$gte": None}}, {"a": {"$nin": [None]}}]
    query("$exists", f"null and missing, {name}", *(find(filter=f, projection=p, sort={"_id": 1}) for f in asked for p in ({"_id": 1}, {"a.b": 1})), setup={"c": {"docs": MISSING, "indexes": [{"key": key, "name": "i"}] if key else []}})

# ---------------------------------------------------------------- stages

stages("$bucketAuto", {f"{g}, numbers without end": agg({"$bucketAuto": {"groupBy": "$a", "buckets": 3, "granularity": g}}) for g in ("POWERSOF2", "R5", "1-2-5", "E6")},
       setup={"c": [{"_id": i, "a": a} for i, a in enumerate([1, 5, 9, 1e308, float("inf")])]}, fails="maybe", timeout=20)
stages("$bucketAuto", {f"{g}, the largest numbers": agg({"$bucketAuto": {"groupBy": "$a", "buckets": 2, "granularity": g}}) for g in ("POWERSOF2", "R5", "1-2-5", "E192")},
       setup={"c": [{"_id": i, "a": a} for i, a in enumerate([1.7e308, 1.79e308, 1.0e308])]}, fails="maybe", timeout=20)
TWO = {"c": [{"_id": 1, "k": 1, "b": 5}, {"_id": 2, "k": 2, "b": 6}], "t": {"docs": [{"_id": 9, "k": 1, "g": 1}], "indexes": [{"key": {"k": 1}, "name": "k", "unique": True}]}}
stage("$merge", "makes up an _id for what is new", agg({"$project": {"_id": 0}}, {"$merge": {"into": "t", "on": "k"}}), agg({"$sort": {"k": 1}}, on="t"), setup=TWO, ignore=["cursor.firstBatch.*._id"], state=False)
stage("$merge", "a sparse index will do", agg({"$merge": {"into": "t", "on": "k"}}), setup={**TWO, "t": {"docs": [], "indexes": [{"key": {"k": 1}, "name": "k", "unique": True, "sparse": True}]}})
stage("$merge", "a partial index is not enough", no(agg({"$merge": {"into": "t", "on": "k"}})), setup={**TWO, "t": {"docs": [], "indexes": [{"key": {"k": 1}, "name": "k", "unique": True, "partialFilterExpression": {"k": {"$gt": 0}}}]}})
stage("$merge", "an index with another collation", no(agg({"$merge": {"into": "t", "on": "k"}}, collation={"locale": "fr"})), setup=TWO)
VIEWS = {"c": [{"_id": i, "next": i + 1, "on": i % 2 == 0} for i in range(5)], "v": {"options": {"viewOn": "c", "pipeline": [{"$match": {"_id": {"$ne": 3}}}]}}}
stage("$graphLookup", "through a view", agg({"$graphLookup": {"from": "v", "startWith": "$next", "connectFromField": "next", "connectToField": "_id", "as": "all", "depthField": "d"}}), setup=VIEWS, sets=["cursor.firstBatch.*.all"])
stages("$setWindowFields", {"$accumulator is no window function": agg({"$setWindowFields": {"sortBy": {"a": 1}, "output": {"x": {"$accumulator": {"init": "function() {}", "accumulate": "function() {}", "merge": "function() {}", "lang": "js"}}}}})}, ok=False, setup=SOME)
stages("$sort", {f"an inner name of MongoDB's: {k}": agg({"$sort": {"a": k}}) for k in ("up", 0, {"$meta": "nope"})}, ok=False, setup=SOME)
stages("$match", {"$text after another stage": agg({"$limit": 1}, {"$match": {"$text": {"$search": "x"}}}), "$text without an index": agg({"$match": {"$text": {"$search": "x"}}})}, ok=False, setup=SOME)
stage("$project", "the whole pipeline is checked before the cursor option", no({"aggregate": "c", "pipeline": 5}), no({"aggregate": "c", "pipeline": []}), setup=SOME)

# ---------------------------------------------------------------- expressions

_, maths = area("Expression operators")
VALUES = {"c": [{"_id": 1, "arr": [3, 1, 2], "s": "abc", "n": -4, "big": Decimal128("1e30"), "o": {"x": 1}, "d": datetime.datetime(2020, 1, 1)}]}


def each(op, rows, **more):
    maths(op, {name: agg({"$project": {"_id": 0, "r": {op: arg}}}) for name, arg in rows.items()}, setup=VALUES, fails="maybe", **more)


each("$trim", {"4096 characters": {"input": "$s", "chars": "a" * 4096}, "4097 characters": {"input": "$s", "chars": "a" * 4097}})
each("$ltrim", {"too many characters": {"input": "$s", "chars": "b" * 5000}})
each("$filter", {"arrayIndexAs": {"input": "$arr", "arrayIndexAs": "i", "cond": {"$gt": ["$$i", 0]}}, "unknown argument": {"input": "$arr", "cond": 1, "foo": 1}})
each("$map", {"arrayIndexAs": {"input": "$arr", "arrayIndexAs": "i", "in": {"$add": ["$$this", "$$i"]}}, "unknown argument": {"input": "$arr", "in": 1, "foo": 1}})
each("$reduce", {"arrayIndexAs": {"input": "$arr", "initialValue": 0, "in": {"$add": ["$$value", "$$i"]}, "arrayIndexAs": "i"}, "unknown argument": {"input": "$arr", "initialValue": 0, "in": 0, "foo": 1}})
each("$toLong", {"the largest": Decimal128("9223372036854775807"), "one more": Decimal128("9223372036854775808"), "far too large": "$big"})
each("$regexMatch", {"options twice": {"input": "$s", "regex": Regex("a", "i"), "options": "i"}, "no input": {"regex": "a"}, "bad option": {"input": "$s", "regex": "a", "options": "z"}, "bad pattern": {"input": "$s", "regex": "(a"}, "a number": {"input": 1, "regex": "a"}})
each("$dateFromString", {"text behind": {"dateString": "2020-01-01 foo"}, "too short a format": {"dateString": "2020-01-01", "format": "%Y-%m"}, "month 13": {"dateString": "2020-13-01"}, "zone twice": {"dateString": "2020-01-01T00:00:00+0500", "timezone": "UTC"}, "week and day": {"dateString": "2017-W10-3", "format": "%G-W%V-%u"}, "in words": {"dateString": "July 4 2017"}})
each("$range", {"far too long": [0, 1000000000], "no step": [0, 5, 0], "half": [0.5, 5]})
each("$slice", {"nothing": ["$arr", 0], "negative count": ["$arr", 1, -1], "text": ["$arr", "x"]})
each("$sortArray", {"by a number": {"input": "$arr", "sortBy": 1}, "by 2": {"input": "$arr", "sortBy": {"a": 2}}, "a string": {"input": "$s", "sortBy": 1}})
each("$dateDiff", {"not a date": {"startDate": datetime.datetime(1970, 1, 1), "endDate": "$n", "unit": "second"}, "missing": {"startDate": "$zz", "endDate": "$n", "unit": "second"}})
maths("$setIntersection", {"strings that only differ in case": agg({"$project": {"r": {"$setIntersection": [["a", "A"], ["A", "a"]]}}}, collation={"locale": "en", "strength": 2})}, setup=VALUES)

# ---------------------------------------------------------------- let, cursors, time limits

reads("find", {
    "variables build on each other": find(filter={"$expr": {"$eq": ["$a", "$$b"]}}, let={"a": 1, "b": {"$add": ["$$a", 1]}}), "a variable in the projection": find(projection={"r": "$$v"}, let={"v": {"$literal": "$a"}}),
}, setup=KEYS, fails="maybe")
reads("aggregate", {"a variable that reads a field": agg(let={"v": "$a"}), "a variable named NOW": agg(let={"NOW": 1}), "a bad name": agg(let={"1x": 1})}, ok=False, setup=KEYS)
SLOW = {"$where": "function() { sleep(40); return true; }"}
read("getMore", "a time limit holds for all batches", {"run": find(filter=SLOW, batchSize=10, maxTimeMS=1000), "as": "f"}, no({"getMore": Ref("f.cursor.id"), "collection": "c", "batchSize": 20}), setup={"c": [{"_id": i} for i in range(40)]}, state=False)
read("getMore", "a batch size below zero", {"run": find(batchSize=1), "as": "f"}, no({"getMore": Ref("f.cursor.id"), "collection": "c", "batchSize": -1}), {"getMore": Ref("f.cursor.id"), "collection": "c"}, setup=KEYS)
read("getMore", "another collection", {"run": find(batchSize=1), "as": "f"}, no({"getMore": Ref("f.cursor.id"), "collection": "d"}), setup=KEYS)
read("getMore", "a cursor that is no number", no({"getMore": 5, "collection": "c"}), no({"getMore": Int64(0), "collection": "c"}), setup=KEYS)

# Pipelines that need few documents of many: each has to answer what it would after reading them all.
MANY = [{"_id": i, "k": i, "g": [1, "p", None, {"x": 1}, 2.5][i % 5], "v": i % 7, "t": datetime.datetime(2025, 1, 1, 0, 0, i)} for i in range(60)]
def rest(*p, coll="c", **more): return {"run": {"aggregate": coll, "pipeline": list(p), "cursor": {}, **more}, "all": True, "unordered": "$group" in p[-1]}
FEW = [[{"$count": "n"}], [{"$count": "n"}, {"$project": {"m": {"$add": ["$n", 1]}}}], [{"$group": {"_id": "$g"}}], [{"$sort": {"g": 1, "v": 1, "_id": 1}}, {"$group": {"_id": "$g", "x": {"$first": "$_id"}}}], [{"$sort": {"g": -1, "v": -1, "_id": -1}}, {"$group": {"_id": "$g", "x": {"$first": "$$ROOT"}, "y": {"$last": "$$ROOT"}}}],
       [{"$unset": "v"}, {"$sort": {"k": -1}}, {"$limit": 4}], [{"$addFields": {"z": "$g"}}, {"$sort": {"k": 1}}, {"$skip": 3}, {"$limit": 4}], [{"$project": {"k": 1, "g": 1}}, {"$sort": {"k": -1}}, {"$limit": 4}], [{"$addFields": {"k": "$v"}}, {"$sort": {"k": -1, "_id": 1}}, {"$limit": 4}]]
INDEXED = {"createIndexes": "c", "indexes": [{"key": {"g": 1, "v": 1, "_id": 1}, "name": "gv"}, {"key": {"k": 1}, "name": "k"}]}
for what, setup in (("a plain collection", []), ("a capped one", [{"create": "c", "capped": True, "size": 1 << 20, "max": 50}]), ("a time series", [{"create": "c", "timeseries": {"timeField": "t", "metaField": "g"}}])):
    stage("$group", f"few documents of many, {what}", *setup, *([] if "series" in what else [INDEXED]), {"insert": "c", "documents": MANY}, *[rest(*p) for p in (FEW[:4] if "series" in what else FEW)], *([] if "capped" in what or "series" in what else [{"delete": "c", "deletes": [{"q": {"v": 3}, "limit": 0}]}, *[rest(*p) for p in FEW]]), state=False)
stage("$group", "few documents of many, a view", INDEXED, {"insert": "c", "documents": MANY}, {"create": "w", "viewOn": "c", "pipeline": [{"$unset": "v"}]}, {"create": "x", "viewOn": "c", "pipeline": [{"$match": {"v": {"$gt": 1}}}, {"$addFields": {"z": "$g"}}]}, *[rest(*p, coll=c) for c in "wx" for p in FEW], state=False)
stage("$addFields", "an error in a document that a later limit leaves out", INDEXED, {"insert": "c", "documents": MANY}, *[no({"aggregate": "c", "pipeline": [{"$project": {"k": 1, "z": e}}, {"$sort": {"k": -1}}, {"$limit": 2}], "cursor": {}}) for e in ({"$divide": [1, "$v"]}, {"$ifNull": [None, {"$toInt": "$g"}]})], state=False)

other, _ = area(OTHER, setup=KEYS)
other("currentOp", "open cursors", {"run": find(batchSize=1, comment="@db mine"), "as": "f"},
      {"run": {"aggregate": 1, "pipeline": [{"$currentOp": {"idleCursors": True}}, {"$match": {"type": "idleCursor", "ns": "@db.c"}}, {"$project": {"_id": 0, "ns": 1, "op": 1, "cursor.nDocsReturned": 1, "cursor.nBatchesReturned": 1, "cursor.tailable": 1, "cursor.awaitData": 1, "cursor.noCursorTimeout": 1, "cursor.originatingCommand.find": 1, "cursor.originatingCommand.batchSize": 1}}], "cursor": {}, "$db": "admin"}},
      {"run": {"killCursors": "c", "cursors": [Ref("f.cursor.id")]}, "ignore": ["cursorsKilled"]})

for one in LISTS:
    CASES += one
