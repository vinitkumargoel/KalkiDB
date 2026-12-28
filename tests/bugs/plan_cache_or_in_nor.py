"""$planCacheStats must list a query with $or in $nor even when one with $and in its place ran before."""
from lab import *

a, = replset(1)
a.ok({"insert": "t", "documents": [{"_id": i, "a": i % 5, "b": i % 7, "c": i % 3} for i in range(300)]}, "db")
a.ok({"createIndexes": "t", "indexes": [{"key": {"a": 1}, "name": "a"}, {"key": {"a": 1, "c": 1}, "name": "ac"}]}, "db")


def listed():
    r = a.ok({"aggregate": "t", "pipeline": [{"$planCacheStats": {}}], "cursor": {}}, "db")
    return [x.get("createdFromQuery", {}).get("query") for x in r["cursor"]["firstBatch"]]


two = [{"x": 1}, {"y": 1}]
both, either = {"a": 1, "$nor": [{"$and": two}]}, {"a": 1, "$nor": [{"$or": two}]}
a.ok({"find": "t", "filter": either}, "db")
if either not in listed():
    setup("the $or by itself is not listed")
a.ok({"planCacheClear": "t"}, "db")
a.ok({"find": "t", "filter": both}, "db")
a.ok({"find": "t", "filter": either}, "db")
l = listed()
print(l)
verdict(either not in l, "the $or after the $and")
