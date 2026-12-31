"""What $meta knows of a document (the score of a text search, a distance) goes with it from stage to stage, and only with it: on one server and in a cluster where part of the collection has moved. There $geoNear also gave the documents that had moved twice."""
from lab import *

T, G, S = {"$meta": "textScore"}, {"$meta": "geoNearDistance"}, {"$meta": "score"}
HIT, NEAR = {"$match": {"$text": {"$search": "apple"}}}, {"$geoNear": {"near": {"type": "Point", "coordinates": [0, 0]}, "key": "loc"}}
WORDS = ["apple pear plum fig", "apple apple apple", "apple apple pear", "pear"]
BY = {"$sort": {"_id": 1}}
IDS = [BY, {"$project": {"_id": 1}}]


def keep(x):
    return {"$redact": {"$cond": [x, "$$KEEP", "$$PRUNE"]}}


def fused(name, stages, **more):
    return [{name: {"input": {"pipelines": {"a": stages}, **more}}}, {"$project": {"s": S}}, {"$sort": {"s": -1, "_id": 1}}, {"$project": {"_id": 1}}]


CASES = {
    "$rankFusion ranks by the text score": (fused("$rankFusion", [HIT, {"$sort": {"s": T}}]), [2, 3, 1]),
    "$rankFusion with a limit": (fused("$rankFusion", [HIT, {"$sort": {"s": T}}, {"$limit": 1}]), [2]),
    "$scoreFusion of a text search": (fused("$scoreFusion", [HIT], normalization="none"), [2, 3, 1]),
    "$scoreFusion of a $score by the text score": (fused("$scoreFusion", [HIT, {"$score": {"score": T, "normalization": "none"}}], normalization="none"), [2, 3, 1]),
    "$redact by the text score": ([HIT, {"$set": {"s": T}}, keep({"$gt": [T, 1]}), *IDS], [2, 3]),
    "$redact by the distance": ([NEAR, keep({"$gt": [G, 200000]}), *IDS], [2, 3, 4]),
    "$densify gives new documents no score": ([HIT, {"$densify": {"field": "n", "range": {"step": 2, "bounds": [0, 11]}}}, {"$match": {"_id": None}}, {"$group": {"_id": {"$max": T}}}], [None]),
    "the text score behind $score": ([HIT, {"$score": {"score": "$n", "normalization": "none"}}, {"$match": {"$expr": {"$gt": [T, 1]}}}, *IDS], "code 40218"),
    "both scores behind $score": ([HIT, {"$score": {"score": "$n", "normalization": "none"}}, {"$set": {"t": T, "s": S}}, {"$match": {"t": {"$gt": 1}, "s": {"$gt": 5}}}, *IDS], [3]),
    "$unionWith of a text search and a $geoNear": ([HIT, {"$unionWith": {"coll": "p", "pipeline": [NEAR, BY, {"$limit": 1}]}}, {"$group": {"_id": "$_id", "t": {"$push": T}}}, {"$match": {"t": {"$size": 1}}}, *IDS], [1, 2, 3]),
    "$geoNear": ([NEAR, *IDS], [1, 2, 3, 4]),
    "$geoNear in a $lookup": ([{"$match": {"_id": 1}}, {"$lookup": {"from": "p", "pipeline": [NEAR], "as": "j"}}, {"$unwind": "$j"}, {"$replaceWith": "$j"}, *IDS], [1, 2, 3, 4]),
}


def wrong(c, where):
    bad = []
    for name, (p, want) in CASES.items():
        try:
            got = [x["_id"] if "_id" in x else None for x in c.d.p.aggregate(p)]
        except pymongo.errors.OperationFailure as e:
            got = f"code {e.code}"
        if got != want:
            bad.append(f"{where}, {name}: {got}, not {want}")
    return bad


def fill(c):
    c.d.p.insert_many([{"_id": i, "t": t, "n": n, "loc": {"type": "Point", "coordinates": [i, 0]}} for i, t, n in zip((1, 2, 3, 4), WORDS, (0, 5, 10, 9))])
    c.d.p.create_index([("t", "text")])
    c.d.p.create_index([("loc", "2dsphere")])


one = Server()
fill(one.c)
bad = wrong(one.c, "one server")
with Cluster(shards=2) as c:
    adm = c.r.admin
    adm.command("balancerStop")
    fill(c.r)
    adm.command("shardCollection", "d.p", key={"_id": 1})
    adm.command("split", "d.p", middle={"_id": 3})
    home = c.r.config.databases.find_one({"_id": "d"})["primary"]
    adm.command("moveChunk", "d.p", find={"_id": 3}, to="s1" if home == "s0" else "s0")
    bad += wrong(c.r, "cluster")
print(*bad, sep="\n")
verdict(bool(bad), f"{len(bad)} answers are wrong" if bad else "scores and distances stay with their documents")
