"""reshardCollection and refineCollectionShardKey must refuse a key under which a unique index could not go on holding."""
from lab import *

bad = []
with Cluster(shards=2) as c:
    adm, d = c.r.admin, c.r.d
    adm.command("balancerStop")
    adm.command("enableSharding", "d", primaryShard="s0")
    d.a.create_index("email", unique=True)
    adm.command("shardCollection", "d.a", key={"email": 1})
    d.a.insert_many([{"_id": i, "email": f"e{i}", "k": i} for i in range(100)])
    d.b.create_index("a", unique=True)
    d.b.create_index([("a", 1), ("b", 1)])
    adm.command("shardCollection", "d.b", key={"a": 1})
    d.p.create_index("a")
    d.p.create_index([("a", 1), ("b", 1)])
    adm.command("shardCollection", "d.p", key={"a": 1})
    d.command("collMod", "p", index={"keyPattern": {"a": 1}, "prepareUnique": True})
    for what, ns, cmd in (("reshard", "d.a", {"reshardCollection": "d.a", "key": {"k": 1}}), ("refine", "d.b", {"refineCollectionShardKey": "d.b", "key": {"a": 1, "b": 1}}),
                          ("refine with prepareUnique", "d.p", {"refineCollectionShardKey": "d.p", "key": {"a": 1, "b": 1}})):
        had = c.config.config.collections.find_one({"_id": ns})["key"]
        indexes = sorted(d[ns[2:]].index_information())
        r = attempt(adm.command, cmd)
        print(what, "->", r if isinstance(r, str) else r["ok"])
        if not (isinstance(r, str) and " 72:" in r):
            bad.append(what)
        elif c.config.config.collections.find_one({"_id": ns})["key"] != had or sorted(d[ns[2:]].index_information()) != indexes:
            bad.append(what + " changed something")
    # a key that the unique index allows still works
    r = attempt(adm.command, "reshardCollection", "d.a", key={"email": 1}, forceRedistribution=True)
    print("reshard to a prefix ->", r if isinstance(r, str) else r["ok"])
    if isinstance(r, str):
        bad.append("a good key refused")
verdict(bool(bad), f"unique indexes and a new shard key: {bad}")
