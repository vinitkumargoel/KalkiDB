"""A router must not pass on to a shard, in its own name, options that only the servers of a cluster may use."""
from guarded import *

with Guarded(1) as k:
    k.r.app.c.insert_one({"_id": 0})
    k.user("low", {"role": "dbOwner", "db": "app"})
    ids = lambda: {x["name"]: x["info"]["uuid"] for x in k.r.app.command("listCollections")["cursor"]["firstBatch"]}
    w, bad = wire(k.servers["router0"], "low"), []
    w.run({"cloneCollectionAsCapped": "c", "toCollection": "hushed", "size": 100000, "_quiet": True}, "app")
    if "hushed" in ids() and not k.shard().local["oplog.rs"].find_one({"op": "i", "ns": "app.hushed"}):
        bad.append("_quiet: a document was written that the log does not tell of")
    w.run({"cloneCollectionAsCapped": "c", "toCollection": "twin", "size": 100000, "_uuid": Binary(ids()["c"], 4)}, "app")
    if ids().get("twin") == ids()["c"]:
        bad.append("_uuid: two collections have the same UUID")
    verdict(bool(bad), "; ".join(bad) or "not passed on")
