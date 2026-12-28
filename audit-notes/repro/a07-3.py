"""A unique index must go on holding after reshardCollection and refineCollectionShardKey, or they must refuse."""
import sys
from _cluster import Cluster, attempt
bad = []
with Cluster(sys.argv[1]) as c:
    adm, d = c.r.admin, c.r.d
    adm.command("balancerStop")
    adm.command("enableSharding", "d", primaryShard="s0")
    # reshard: sharded by the unique field itself, then by another
    d.a.create_index("email", unique=True)
    adm.command("shardCollection", "d.a", key={"email": 1})
    d.a.insert_many([{"_id": i, "email": f"e{i}", "k": i} for i in range(100)])
    print("dup before reshard:", attempt(d.a.insert_one, {"email": "e1", "k": 99}))
    r = attempt(adm.command, "reshardCollection", "d.a", key={"k": 1}, numInitialChunks=2)
    print("reshardCollection:", r if isinstance(r, str) else r["ok"])
    print("indexes:", {k: v.get("unique") for k, v in d.a.index_information().items()})
    print("chunks:", c.config.config.chunks.count_documents({}), {x["shard"] for x in c.config.config.chunks.find()})
    r = attempt(d.a.insert_one, {"email": "e1", "k": 99})
    n = d.a.count_documents({"email": "e1"})
    print("dup after reshard:", r, "documents with that email:", n)
    if n > 1: bad.append("reshard")
    # refine
    d.b.create_index("a", unique=True)
    d.b.create_index([("a", 1), ("b", 1)])
    adm.command("shardCollection", "d.b", key={"a": 1})
    d.b.insert_one({"a": 1, "b": 1})
    r = attempt(adm.command, "refineCollectionShardKey", "d.b", key={"a": 1, "b": 1})
    print("refineCollectionShardKey:", r if isinstance(r, str) else r["ok"])
    if not isinstance(r, str):
        adm.command("split", "d.b", middle={"a": 1, "b": 5})
        adm.command("moveChunk", "d.b", find={"a": 1, "b": 9}, to="s1")
    r = attempt(d.b.insert_one, {"a": 1, "b": 9})
    n = d.b.count_documents({"a": 1})
    print("dup after refine:", r, "documents with a=1:", n)
    if n > 1: bad.append("refine")
print("BUG:" if bad else "fixed", *bad)
sys.exit(bool(bad))
