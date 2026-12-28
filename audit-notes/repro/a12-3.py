"""$planCacheStats leaves out a query with $or when one with $and in its place ran before. (Not for an $or at the top: that is never listed.)"""
import sys
from _c6 import *
a, = replset(sys.argv[1], 1)
a.ok({"insert": "t", "documents": [{"_id": i, "a": i % 5, "b": i % 7, "c": i % 3} for i in range(300)]}, "db")
a.ok({"createIndexes": "t", "indexes": [{"key": {"a": 1}, "name": "a"}, {"key": {"a": 1, "c": 1}, "name": "ac"}]}, "db")
def listed(): return [x.get("createdFromQuery", {}).get("query") for x in a.ok({"aggregate": "t", "pipeline": [{"$planCacheStats": {}}], "cursor": {}}, "db")["cursor"]["firstBatch"]]
two = [{"x": 1}, {"y": 1}]; bad = 0
for what, both, either in (("directly", {"a": 1, "$and": two}, {"a": 1, "$or": two}), ("in $nor", {"a": 1, "$nor": [{"$and": two}]}, {"a": 1, "$nor": [{"$or": two}]})):
    a.ok({"planCacheClear": "t"}, "db"); a.ok({"find": "t", "filter": either}, "db")
    if either not in listed(): setup("the $or by itself is not listed")
    a.ok({"planCacheClear": "t"}, "db"); a.ok({"find": "t", "filter": both}, "db"); a.ok({"find": "t", "filter": either}, "db")
    l = listed(); print(what, "- listed:", l); bad += either not in l
verdict(bad, "the $or after the $and")
