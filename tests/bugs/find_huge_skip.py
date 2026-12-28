"""A find over several shards with limit and skip that do not add up in 64 bits must answer, not fail inside (needs overflow checks)."""
from lab import *

with Cluster(shards=2) as c:
    c.r.admin.command("shardCollection", "d.c", key={"_id": "hashed"})
    c.r.d.c.insert_many([{"_id": i} for i in range(50)])
    r = attempt(c.r.d.command, {"find": "c", "skip": 2**63 - 1, "limit": 1})
    print(r)
    verdict(isinstance(r, str) or r["cursor"]["firstBatch"] != [], "find with a huge skip over two shards")
