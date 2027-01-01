"""Commands that are sent to the database admin of a shard, and name collections of others, take the right to go past the router too."""
from guarded import *

with Guarded(2) as k:
    a = k.r.admin
    a.command("enableSharding", "app", primaryShard="s0")
    a.command("shardCollection", "app.c", key={"_id": 1})
    k.r.app.c.insert_one({"_id": 1})
    k.shard(0).admin.command("createUser", "low", pwd="pw", roles=[{"role": "readWrite", "db": "app"}, {"role": "readWrite", "db": "admin"}])
    w, bad = wire(k.servers["s0"], "low"), []
    bulk = {"bulkWrite": 1, "ops": [{"insert": 0, "document": {"_id": 7}}], "nsInfo": [{"ns": "app.c"}]}
    for c in (bulk, {"explain": {"bulkWrite": 1, "ops": [{"delete": 0, "filter": {}, "multi": True}], "nsInfo": [{"ns": "app.c"}]}}, {"dataSize": "app.c"}, {"renameCollection": "app.c", "to": "app.d"},
              {"aggregate": 1, "pipeline": [{"$documents": [{"_id": 8}]}, {"$merge": {"into": {"db": "app", "coll": "c"}}}], "cursor": {}},
              {"aggregate": 1, "pipeline": [{"$documents": [{"_id": 8}]}, {"$out": {"db": "app", "coll": "e"}}], "cursor": {}}):
        r = w.run(c)
        if r.get("code") != 13:
            bad.append(f"{next(iter(c))}: {r}"[:200])
    r = w.run({"bulkWrite": 1, "ops": [{"insert": 0, "document": {"_id": 7}}], "nsInfo": [{"ns": "admin.own"}]})
    if r["ok"] != 1:
        bad.append(f"the shard's own database: {r}")
    if k.r.app.c.count_documents({}) != 1:
        bad.append("the collection has changed")
verdict(bool(bad), "; ".join(bad) or "refused")
