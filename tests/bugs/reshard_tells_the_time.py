"""What the shards do because the config servers have decided it has a later time than the decision: a cluster that is restored to a moment between the two would have one without the other."""
from lab import *

with Cluster(2) as k:
    a = k.r.admin
    a.command("enableSharding", "app", primaryShard="s0")
    a.command("shardCollection", "app.big", key={"_id": 1})
    k.r.app.big.insert_many([{"_id": i, "a": i % 97} for i in range(3000)])
    # the config servers hear of a time that the shards don't know yet, as they do when others are ahead
    bad, late = [], k.config.admin.command("hello")["operationTime"]
    for n in range(300):
        k.config.admin.command("appendOplogNote", data={"n": n})
    a.command("reshardCollection", "app.big", key={"a": 1, "_id": 1}, numInitialChunks=4)
    a.command("movePrimary", "app", to="s1")
    k.r.app.big.rename("big2")
    log = lambda c, q: list(c.local["oplog.rs"].find({"ts": {"$gt": late}, **q}, sort=[("ts", 1)]))
    routes = [e for e in log(k.config, {"ns": {"$in": ["config.collections", "config.$cmd", "admin.$cmd"]}}) if "app.big" in str(e["o"]) or "app.big" in str(e.get("o2"))]
    decided = [e["ts"] for e in routes if "'a'" in str(e["o"]) and "'key'" in str(e["o"])]
    done = [e["ts"] for s in k.shards for e in log(s, {"op": "c"}) if "resharding" in str(e["o"].get("renameCollection"))]
    print("decided:", decided, "\ndone:", done)
    if not decided or not done:
        setup(f"the logs look different: {[e['o'] for e in routes][:5]}")
    if min(done) <= min(decided):
        bad.append(f"a shard has done at {min(done)} what was decided at {min(decided)}")
verdict(bool(bad), "; ".join(bad) or "later than the decision")
