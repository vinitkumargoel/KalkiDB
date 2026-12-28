"""The last shard that is not draining must not be told to drain, and one that drains goes on telling how far it is."""
from lab import *

with Cluster(shards=2) as c:
    adm = c.r.admin
    adm.command("balancerStop")
    adm.command("enableSharding", "d", primaryShard="s0")
    adm.command("shardCollection", "d.c", key={"x": 1})
    c.r.d.c.insert_many([{"_id": i, "x": i} for i in range(100)])
    first = adm.command("removeShard", "s0")
    second = attempt(adm.command, "removeShard", "s1")
    again = attempt(adm.command, "removeShard", "s0")
    print(first, second, again, sep="\n")
    verdict(not (isinstance(second, str) and " 20:" in second) or isinstance(again, str) or again["state"] != "ongoing", "removeShard of the last shard that stays")
