"""Zone ranges from before shardCollection that do not go with the key."""
import sys, time
from _cluster import Cluster, attempt
bad = []
with Cluster(sys.argv[1]) as c:
    adm, cfg = c.r.admin, c.config.config
    adm.command("balancerStop")
    adm.command("addShardToZone", "s1", zone="z")
    print("zone:", attempt(adm.command, "updateZoneKeyRange", "d.c", min={"y": 1, "q": 1, "w": 1}, max={"y": 5, "q": 1, "w": 1}, zone="z"))
    r = attempt(adm.command, "shardCollection", "d.c", key={"x": 1})
    print("shardCollection:", r)
    if isinstance(r, dict): bad.append("mismatched zone accepted")
    c.r.d.c.create_index([("x", 1), ("v", 1)])
    print("refine:", attempt(adm.command, "refineCollectionShardKey", "d.c", key={"x": 1, "v": 1}))
    print("prefix zone:", attempt(adm.command, "updateZoneKeyRange", "d.p", min={"a": 1}, max={"a": 5}, zone="z"))
    print("shard:", attempt(adm.command, "shardCollection", "d.p", key={"a": 1, "b": 1}))
    c.r.d.p.insert_many([{"a": i, "b": i} for i in range(8)])
    adm.command("balancerStart")
    time.sleep(20)
    for x in cfg.chunks.find(): print(x["min"], x["max"], x["shard"])
    for n in "c", "p": print(n, attempt(c.r.d[n].count_documents, {}))
    if any(x["min"].keys() not in ({"x"}, {"x", "v"}, {"a", "b"}) for x in map(lambda y: {"min": y["min"]}, cfg.chunks.find())): bad.append("chunk bounds with wrong fields")
    print([l[:300] for l in c.log("config").splitlines() if "panic" in l or "balancing" in l][:6])
print("BUG:" if bad else "fixed", bad)
sys.exit(bool(bad))
