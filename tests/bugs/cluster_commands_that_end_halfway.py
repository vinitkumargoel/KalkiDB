"""What a shard alone can't do works at a router, and what can't be done says why: $out and mapReduce where users sign in, explain of stages that read elsewhere, moves of a collection with a validator, a rename where there is no database, and the first change after the config servers' primary was away."""
from guarded import *
from door_lab import check, done
import bson

with Guarded(2) as k:
    r, a = k.r, k.r.admin
    a.command("enableSharding", "app", primaryShard="s0")
    a.command("shardCollection", "app.sh", key={"_id": 1})
    for n in ("plain", "sh", "far"):
        r.app[n].insert_many([{"_id": i, "g": i % 3} for i in range(50)])
    a.command("split", "app.sh", middle={"_id": 25})
    a.command("moveChunk", "app.sh", find={"_id": 30}, to="s1")
    a.command("moveCollection", "app.far", toShard="s1")
    r.app.command("create", "v", viewOn="sh", pipeline=[{"$match": {"g": 1}}])

    # the router's own steps are not the user's
    u = k.user("writer", {"role": "readWrite", "db": "app"}, {"role": "readWrite", "db": "other"})().app
    for src in ("plain", "sh"):
        for what, f in {
            "$out": lambda: list(u[src].aggregate([{"$out": "o1"}])),
            "$out into another database": lambda: list(u[src].aggregate([{"$out": {"db": "other", "coll": "o2"}}])),
            "mapReduce": lambda: u.command({"mapReduce": src, "map": bson.Code("function() { emit(this.g, 1) }"), "reduce": bson.Code("function(k, v) { return Array.sum(v) }"), "out": "o3"}),
        }.items():
            said = attempt(f)
            check(not isinstance(said, str), f"{what} from {src}: {str(said)[:120]}")
    check([u.o1.count_documents({}), r.other.o2.count_documents({}), u.o3.count_documents({})] == [50, 50, 3], "and all of it is there")
    reader = k.user("reader", {"role": "read", "db": "app"})().app
    check("authorized" in str(attempt(lambda: list(reader.plain.aggregate([{"$out": "o4"}])))), "who may only read still can't")

    # explain
    for src in ("plain", "sh", "far", "v"):
        for to in ("plain", "sh", "far", "v"):
            for stage in ({"$lookup": {"from": to, "localField": "g", "foreignField": "g", "as": "x"}}, {"$unionWith": to}, {"$graphLookup": {"from": to, "startWith": "$g", "connectFromField": "g", "connectToField": "_id", "as": "x"}}):
                for p in ([{"$match": {"g": 1}}, stage], [{"$facet": {"a": [stage]}}]):
                    said = attempt(r.app.command, "explain", {"aggregate": src, "pipeline": p, "cursor": {}}, verbosity="queryPlanner")
                    if isinstance(said, str) or not ("shards" in said or "queryPlanner" in said):
                        check(False, f"explain of {p} on {src}: {str(said)[:120]}")
        said = attempt(lambda: r.app[src].find({"_id": {"$gt": 3}}).sort("g", 1).explain())
        check(not isinstance(said, str), f"explain of a find on {src}: {str(said)[:120]}")
    said = attempt(r.app.command, "explain", {"aggregate": "sh", "pipeline": [{"$match": {"g": 1}}, {"$lookup": {"from": "far", "localField": "g", "foreignField": "g", "as": "x"}}], "cursor": {}}, verbosity="executionStats")
    parts = said.get("splitPipeline", {}) if isinstance(said, dict) else {}
    check([list(s)[0] for s in parts.get("mergerPart", [])] == ["$lookup"] and len(said["shards"]) == 2, "it shows what the router does and what the shards do")

    # a validator goes with its collection
    for i, (op, more) in enumerate({"reshardCollection": {"key": {"g": 1, "_id": 1}}, "unshardCollection": {"toShard": "s1"}, "moveCollection": {"toShard": "s1"}}.items()):
        n = f"c{i}"
        r.app[n].insert_many([{"_id": i, "g": i % 7} for i in range(40)])
        r.app.command("collMod", n, validator={"g": {"$lt": 5}})   # some of those that are there break it
        if op != "moveCollection":
            a.command("shardCollection", f"app.{n}", key={"_id": 1})
        said = attempt(a.command, op, f"app.{n}", **more)
        check(not isinstance(said, str) and r.app[n].count_documents({}) == 40, f"{op} of a collection with a validator: {str(said)[:140]}")
        check("121" in str(attempt(r.app[n].insert_one, {"g": 6})) or "validation" in str(attempt(r.app[n].insert_one, {"g": 6})), "which still holds")
    check("validator" in str(attempt(r.app.command, "create", "system.resharding.mine", validator={"g": 1})).lower() or "system" in str(attempt(r.app.command, "create", "system.resharding.mine", validator={"g": 1})), "nobody else makes such a collection")

    for to in ("no.b", "no2.b"):
        said = attempt(lambda: a.command("renameCollection", "no.a", to=to))
        code = None
        try:
            a.command("renameCollection", "no.a", to=to)
        except pymongo.errors.OperationFailure as e:
            code = e.code
        check(code == 26, f"a rename to {to} where there is no such database: {said[:100]}")

    # the config servers' primary was away for a moment
    for i in range(3):
        k.servers["config"].stop()
        k.servers["config"].start()
        said = attempt(a.command, "createUser", f"new{i}", pwd="pw", roles=[])
        check(not isinstance(said, str), f"the first user made after that: {str(said)[:120]}")
done()
