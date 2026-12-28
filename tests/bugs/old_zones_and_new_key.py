"""Zones from before shardCollection must go with the key: those that leave out fields are filled up, others refused."""
from lab import *

bad = []
with Cluster(shards=2) as c:
    adm, cfg = c.r.admin, c.config.config
    adm.command("balancerStop")
    adm.command("addShardToZone", "s1", zone="z")
    adm.command("updateZoneKeyRange", "d.c", min={"y": 1, "q": 1, "w": 1}, max={"y": 5, "q": 1, "w": 1}, zone="z")
    r = attempt(adm.command, "shardCollection", "d.c", key={"x": 1})
    print("mismatched zone:", r)
    if not isinstance(r, str) or cfg.collections.find_one({"_id": "d.c"}):
        bad.append("mismatched zone accepted")
    adm.command("updateZoneKeyRange", "d.p", min={"a": 1}, max={"a": 5}, zone="z")
    print("prefix zone:", attempt(adm.command, "shardCollection", "d.p", key={"a": 1, "b": 1}))
    tags = [(list(t["min"]), list(t["max"])) for t in cfg.tags.find({"ns": "d.p"})]
    print("tags:", tags)
    if tags != [(["a", "b"], ["a", "b"])]:
        bad.append("zone not filled up")
verdict(bool(bad), f"zones defined before the collection was sharded: {bad}")
