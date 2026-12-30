"""Only what leaves a pipeline has the limit of a document: between two stages one may have more than 64 MB, as in MongoDB."""
from lab import *

s = Server()
d = s.c.db
N, KB = 900, 100   # 90 MB
for at in range(0, N, 100):
    d.o.insert_many([{"_id": i, "g": 0, "t": "x" * (KB * 1000)} for i in range(at, at + 100)])
one = {"$match": {"_id": 1}}
size = {"$project": {"_id": 0, "n": {"$size": "$a"}}}
every = {"$group": {"_id": None, "a": {"$push": "$$ROOT"}}}


def made(expression):
    return [every, {"$project": {"_id": 0, "n": {"$size": expression}}}]


PIPES = {
    "$group": [every, size],
    "$group with $addToSet": [{"$group": {"_id": "$g", "a": {"$addToSet": "$$ROOT"}}}, size],
    "$bucketAuto": [{"$bucketAuto": {"groupBy": "$g", "buckets": 1, "output": {"a": {"$push": "$t"}}}}, size],
    "$lookup": [one, {"$lookup": {"from": "o", "localField": "g", "foreignField": "g", "as": "a"}}, size],
    "$lookup with a pipeline": [one, {"$lookup": {"from": "o", "pipeline": [], "as": "a"}}, size],
    "$graphLookup": [one, {"$graphLookup": {"from": "o", "startWith": 0, "connectFromField": "g", "connectToField": "g", "as": "a"}}, size],
    "$facet": [{"$facet": {"a": [{"$match": {}}]}}, size],
    "$setWindowFields": [{"$setWindowFields": {"output": {"a": {"$push": "$t"}}}}, {"$limit": 1}, size],
    "stages after it": [every, {"$match": {"a.g": 0}}, {"$set": {"q": 1}}, {"$sort": {"q": 1}}, {"$replaceWith": {"$mergeObjects": ["$$ROOT", {"z": 1}]}}, size],
    "two copies": [every, {"$set": {"b": "$a"}}, size],
    "$map": made({"$map": {"input": "$a", "in": {"x": {"$concat": ["$$this.t", "y"]}, "y": {"$replaceAll": {"input": "$$this.t", "find": "y", "replacement": ""}}}}}),
    "$filter": made({"$filter": {"input": "$a", "cond": {"$gte": ["$$this._id", 0]}}}),
    "$concatArrays": made({"$slice": [{"$concatArrays": ["$a", "$a"]}, N]}),
    "$sortArray": made({"$sortArray": {"input": "$a", "sortBy": {"_id": -1}}}),
    "$setUnion": made({"$setUnion": ["$a", "$a"]}),
}
wrong = {}
for name, p in PIPES.items():
    got = attempt(lambda: list(d.o.aggregate(p, allowDiskUse=True)))
    if got != [{"n": N}]:
        wrong[name] = str(got)[:200]
got = attempt(lambda: list(d.o.aggregate([every, {"$unwind": "$a"}, {"$count": "n"}])))
if got != [{"n": N}]:
    wrong["$unwind"] = str(got)[:200]
# what leaves the pipeline still has the limit
got = attempt(lambda: list(d.o.aggregate([every])))
if isinstance(got, list):
    wrong["the result"] = "a document of 90 MB was sent"
verdict(wrong, f"{len(PIPES) + 2} pipelines, wrong: {wrong}")
