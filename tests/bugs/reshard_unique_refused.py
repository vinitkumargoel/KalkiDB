"""reshardCollection with unique: true must be refused, as no index is made that would enforce it."""
from lab import *

with Cluster(shards=2) as c:
    adm = c.r.admin
    adm.command("balancerStop")
    adm.command("shardCollection", "d.c", key={"_id": 1})
    said = [attempt(adm.command, "reshardCollection", "d.c", key={"k": k}, unique=True) for k in (1, "hashed")]
    print(said)
    print("config.collections:", c.config.config.collections.find_one({"_id": "d.c"}))
    ok = adm.command("reshardCollection", "d.c", key={"k": 1}, unique=False)
    print(ok)
    verdict(any(not (isinstance(r, str) and "The unique field must be false" in r) for r in said), "reshardCollection with unique: true")
