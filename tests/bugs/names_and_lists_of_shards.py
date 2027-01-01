"""Each router lists all collections after a move at another one, addShard takes no name that nobody could use, removeShard says what it waits for, and what a router left half made goes."""
from lab import *
from door_lab import check, done

with Cluster(shards=3, routers=2) as k:
    a, (one, two) = k.r.admin, k.routers
    a.command("enableSharding", "app", primaryShard="s0")
    for n in ("x", "y", "z"):
        one.app[n].insert_one({"_id": 1})
    two.app.list_collection_names()
    a.command("moveCollection", "app.y", toShard="s1")
    check(sorted(two.app.list_collection_names()) == ["x", "y", "z"], f"the other router lists what has moved: {sorted(two.app.list_collection_names())}")

    spare = Server("--shardsvr", "--replSet", "s9")
    initiate([spare], "s9")
    at = f"s9/127.0.0.1:{spare.port}"
    for name in ("", "/self", "a\nb", "x" * 3000, "config"):
        said = attempt(a.command, "addShard", at, name=name)
        check(isinstance(said, str), f"addShard refuses the name {name[:10]!r}: {str(said)[:80]}")
    said = attempt(a.command, "addShard", f"{at},127.0.0.1:{k.servers['s0'].port}")
    check(isinstance(said, str), f"and hosts of two sets: {str(said)[:100]}")
    spare.c.App.c.insert_one({})
    said = attempt(a.command, "addShard", at)
    check(isinstance(said, str), f"and a database that differs from one of the cluster only in its letters: {str(said)[:100]}")
    said = attempt(a.command, "removeShard", "nobody")
    check(isinstance(said, str), f"removeShard of a shard that there is not is an error: {str(said)[:100]}")

    left = k.servers["s0"].c.app["tmp.agg_out." + "0a" * 16]   # the router that filled it is gone
    left.insert_one({})
    check(until(lambda: not left.estimated_document_count(), 60), "what an $out through a router left behind goes")

    a.command("movePrimary", "app", to="s2")
    wrong = [d.get("type") for d in one.app.command("checkMetadataConsistency")["cursor"]["firstBatch"]]
    check(not wrong, f"nothing is wrong after movePrimary: {wrong}")
    a.command("balancerStop")
    a.command("removeShard", "s1")
    said = a.command("removeShard", "s1")
    check("app.y" in str(said), f"removeShard names the collection that has to be moved: { {x: said[x] for x in said if not x.startswith('$') and x != 'operationTime'} }")
done()
