"""While user writes are blocked at a shard, those that come through a router are blocked too."""
from guarded import *

with Guarded(1) as k:
    k.r.app.c.insert_one({"_id": 0})
    k.user("low", {"role": "readWrite", "db": "app"})
    try:
        k.shard().admin.command("setUserWriteBlockMode", 1, **{"global": True})
    except pymongo.errors.OperationFailure as e:
        verdict(False, f"a shard does not promise it: {e}")
    r = wire(k.servers["router0"], "low").run({"insert": "c", "documents": [{"_id": 1}]}, "app")
    took = r["ok"] == 1 and not r.get("writeErrors")
    verdict(took, "a user's write got past the block through the router" if took else "blocked")
