"""reshardCollection with unique: true must be refused, or else be enforced."""
import sys
from _cluster import Cluster, attempt
with Cluster(sys.argv[1]) as c:
    adm, cfg = c.r.admin, c.config.config
    adm.command("balancerStop")
    adm.command("shardCollection", "d.c", key={"_id": 1})
    r = attempt(adm.command, "reshardCollection", "d.c", key={"k": 1}, unique=True)
    print("reshard:", r)
    print("config.collections:", cfg.collections.find_one({"_id": "d.c"}))
    print("indexes:", c.r.d.c.index_information())
    print([attempt(c.r.d.c.insert_one, {"k": 1}) for _ in range(2)])
    print("reshard hashed+unique:", attempt(adm.command, "reshardCollection", "d.c", key={"k": "hashed"}, unique=True))
    bad = isinstance(r, dict) and c.r.d.c.count_documents({"k": 1}) == 2
print("BUG" if bad else "fixed")
sys.exit(bad)
