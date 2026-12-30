"""One document in config.shards that is no shard must not stop commands at the routers."""
from guarded import *

with Guarded(1) as k:
    k.r.app.c.insert_one({"_id": 0})
    k.user("low", "clusterManager")
    r = wire(k.servers["router0"], "low").run({"insert": "shards", "documents": [{"_id": "zz"}]}, "config")
    print(r)
    found = attempt(k.r.app.command, "create", "new")
    verdict(isinstance(found, str), f"{found}")
