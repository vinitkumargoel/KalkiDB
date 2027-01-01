"""Databases that move away and back, shards that come back at another address, and zones whose only shard is to go: what was dropped stays dropped, every collection is listed, and nobody waits for what can't happen."""
from lab import *
from door_lab import check, done

with Cluster(shards=3) as c:
    a, r = c.r.admin, c.r
    # dropped while the database is elsewhere
    a.command("enableSharding", "e", primaryShard="s0")
    r.e.keep.insert_one({"_id": 1})
    r.e.gone.insert_many([{"_id": i} for i in range(5)])
    a.command("shardCollection", "e.sharded", key={"k": 1})
    r.e.sharded.insert_one({"k": 1})
    a.command("movePrimary", "e", to="s1")
    names = sorted(r.e.list_collection_names())
    check("sharded" in names, f"a sharded collection is listed after movePrimary: {names}")
    r.e.gone.drop()
    a.command("movePrimary", "e", to="s0")
    check("gone" not in r.e.list_collection_names() and r.e.gone.count_documents({}) == 0, "what was dropped stays dropped when the database comes back")
    check(r.e.keep.count_documents({}) == 1, "the rest is there")

    # the only shard of a zone
    for d in "zf":
        a.command("enableSharding", d, primaryShard="s0")
    a.command("shardCollection", "z.c", key={"k": 1})
    a.command("addShardToZone", "s2", zone="eu")
    a.command("updateZoneKeyRange", "z.c", min={"k": 0}, max={"k": 10}, zone="eu")
    said = attempt(a.command, "removeShard", "s2")
    check(isinstance(said, str) and "eu" in said, f"removing the only shard of a zone says why it can't be: {str(said)[:120]}")
    a.command("updateZoneKeyRange", "z.c", min={"k": 0}, max={"k": 10}, zone=None)
    a.command("removeShardFromZone", "s2", zone="eu")

    # a shard that is being removed takes nothing more
    a.command("shardCollection", "f.c", key={"k": 1})
    r.f.c.insert_one({"k": 1})
    a.command("moveChunk", "f.c", find={"k": 1}, to="s2")
    a.command("balancerStop")
    a.command("removeShard", "s2")
    check(isinstance(attempt(a.command, "enableSharding", "new", primaryShard="s2"), str), "a draining shard gets no new database")
    check(isinstance(attempt(a.command, "movePrimary", "e", to="s2"), str), "nor one that moves")
    a.command("addShard", f"s2/127.0.0.1:{c.servers['s2'].port}")
    now = next(s for s in a.command("listShards")["shards"] if s["_id"] == "s2")
    check(not now.get("draining"), "addShard of a draining shard keeps it")

    # the same name at another address
    a.command("moveChunk", "f.c", find={"k": 1}, to="s0")
    if not until(lambda: "'completed'" in str(attempt(a.command, "removeShard", "s2")), 40, .2):
        setup(str(attempt(a.command, "removeShard", "s2")))
    c.servers["s2"].kill()
    new = Server("--shardsvr", "--replSet", "s2")
    initiate([new], "s2")
    a.command("addShard", f"s2/127.0.0.1:{new.port}")
    for to in ("s2", "s0"):
        said = attempt(a.command, "moveChunk", "f.c", find={"k": 1}, to=to, maxTimeMS=30000)
        check(not isinstance(said, str), f"a chunk goes to {to}: {str(said)[:100]}")
    check(r.f.c.count_documents({}) == 1, "and is whole")
done()
