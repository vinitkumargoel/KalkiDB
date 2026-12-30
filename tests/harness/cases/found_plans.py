"""Indexes, views and stages: what differed when applications (tests/apps) ran on both servers."""
import datetime
from bson import MaxKey, MinKey
from cases._make import modules, no
from lib import Ref

LISTS, area = modules()
index, _ = area("Index types and options")
stage, _ = area("Aggregation stages")
other, _ = area("Other commands")
large, _ = area("Large features and tools")
kind, _ = area("Collection types, validation and collation")

ODD = [None, 0, 1, "a", MinKey(), MaxKey(), [], [None], [1, 2], [MinKey()], [[]], {}, {"b": 1}, {"b": None}, {"b": []}, [{"b": 1}, {}], [{}]]
DOCS = [{"_id": i, "a": v} for i, v in enumerate(ODD)] + [{"_id": 90}]
# (not $gt: MinKey and its like: which documents MongoDB finds for them changes when it has such an index)
THERE = [None, {"$ne": None}, {"$nin": [None]}, {"$not": {"$eq": None}}, {"$not": {"$exists": False}}, {"$exists": True}, {"$exists": False}, {"$type": "null"}, {"$in": [MinKey(), 1]}, {}, {"$mod": [2, 1]}]
for name, o in {"Partial": {"partialFilterExpression": {"a": {"$exists": True}}}, "Sparse": {"sparse": True}, "Wildcard": {}}.items():
    key = {"$**": 1} if name == "Wildcard" else {"a": 1}
    index(name, "each way to say that a field is there or null", *[{"run": {"find": "c", "filter": {p: v}}, "unordered": True} for p in ("a", "a.b") for v in THERE],
          setup={"c": {"docs": DOCS, "indexes": [{"key": key, "name": "i", **o}]}})
index("Partial", "of what is null", {"find": "c", "filter": {"o": 1, "a": None}, "hint": "i"}, {"count": "c", "query": {"o": 1, "a": None}}, setup={"c": {"docs": [{"_id": i, "o": i % 2, **({"a": None} if i % 3 else {"a": 1})} for i in range(30)], "indexes": [{"key": {"o": 1}, "name": "i", "partialFilterExpression": {"a": None}}]}})
index("Unique", "a build that finds duplicates says so", {"run": {"createIndexes": "c", "indexes": [{"key": {"x": 1}, "name": "x_1", "unique": True}]}, "fails": True}, setup={"c": [{"_id": 1, "x": 1}, {"_id": 2, "x": 1}]}, fails=True)

T = datetime.datetime(2026, 1, 1)
TIMES = lambda *ix: {"ts": {"options": {"timeseries": {"timeField": "t", "metaField": "m"}}, "docs": [{"_id": 1, "t": T, "m": 1}], "indexes": list(ix)}}
kind("Time series", "a hint by key beside an expiring index on the same key", {"find": "ts", "hint": {"t": 1}}, setup=TIMES({"key": {"t": 1}, "name": "t_1"}, {"key": {"t": 1}, "name": "ttl", "expireAfterSeconds": 10**9, "partialFilterExpression": {"m": 1}}))

stage("$match", "two in a row behind an $unwind", {"aggregate": "c", "pipeline": [{"$unwind": "$l"}, {"$match": {"l": {"$gt": 1}}}, {"$match": {"r": 5}}], "cursor": {}}, {"aggregate": "c", "pipeline": [{"$match": {"r": 5}}, {"$unwind": "$l"}, {"$match": {"l": {"$gt": 1}}}, {"$set": {"z": 1}}, {"$match": {"z": 1}}, {"$match": {"_id": {"$lt": 20}}}], "cursor": {}},
      setup={"c": {"docs": [{"_id": i, "r": i % 10, "l": [i % 3, 1, 2]} for i in range(40)], "indexes": [{"key": {"r": 1}, "name": "r_1"}]}})
WAS = {"c": [{"_id": 1, "r": 5, "p": 9, "q": 7}]}
stage("$set", "fields that were there keep their order in a chain", *[{"aggregate": "c", "pipeline": p, "cursor": {}} for p in (
    [{"$set": {"p": 1}}, {"$set": {"r": 2}}, {"$project": {"p": 1, "r": 1}}], [{"$set": {"r": 2}}, {"$set": {"p": 1}}, {"$project": {"p": 1, "r": 1}}],
    [{"$set": {"p": 1}}, {"$set": {"r": 2}}, {"$set": {"q": 3}}, {"$project": {"p": 1, "r": 1, "q": 1}}], [{"$set": {"p": 1, "r": 2}}, {"$project": {"p": 1, "r": 1}}])], setup=WAS)
other("create", "a view with a name that is taken", {"run": {"create": "v", "viewOn": "v", "pipeline": []}, "fails": True}, {"run": {"create": "v", "viewOn": "w", "pipeline": []}, "fails": True}, {"run": {"create": "x", "viewOn": "x", "pipeline": []}, "fails": True}, fails=True, setup={"v": {"options": {"viewOn": "c", "pipeline": []}}, "c": [{"_id": 1}]})
snap = lambda more, at=None: {"find": "c", **more, "readConcern": {"level": "snapshot", **({"atClusterTime": at} if at else {})}}
large("Snapshot reads", "a hint for an index that is younger", {"run": snap({}), "as": "f"}, {"createIndexes": "c", "indexes": [{"key": {"r": 1}, "name": "r_1"}]},
      *[{"run": snap({"filter": {"r": 5}, **h}, Ref("f.cursor.atClusterTime")), "fails": "maybe"} for h in ({}, {"hint": "r_1"}, {"hint": {"r": 1}})], on="replset", fails="maybe", setup=WAS)

CASES = [case for one in LISTS for case in one]
