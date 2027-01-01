"""An upsert whose update gives the document another shard key than its filter: one that is no value of a shard key is refused, and any other goes to the shard that it
belongs to. A unique index that the shard key does not begin cannot come by way of collMod either."""
from lab import *

bad = []
with Cluster(shards=2) as c:
    a, t = c.r.admin, c.r.app.t
    a.command("balancerStop")
    a.command("enableSharding", "app", primaryShard="s0")
    t.create_index("k")
    a.command("shardCollection", "app.t", key={"k": 1})
    a.command("split", "app.t", middle={"k": 100})
    a.command("moveChunk", "app.t", find={"k": 100}, to="s1")
    for what, f in (("update", lambda: t.update_one({"k": 300}, {"$set": {"k": [1, 150]}}, upsert=True)), ("findAndModify", lambda: t.find_one_and_update({"k": 300}, {"$set": {"k": [150]}}, upsert=True)),
                    ("replace", lambda: t.replace_one({"k": 300}, {"k": [200]}, upsert=True)), ("pipeline", lambda: t.update_one({"k": 300}, [{"$set": {"k": [1]}}], upsert=True))):
        r = attempt(f)
        if "rror" not in str(r):
            bad.append(f"{what} stored an array as the shard key")
    there = sum(s.app.t.count_documents({}) for s in c.shards)
    if there:
        bad.append(f"{there} documents are there")
    a.command({"bulkWrite": 1, "ops": [{"update": 0, "filter": {"k": 300, "n": 5}, "updateMods": {"$set": {"k": 50}}, "upsert": True}], "nsInfo": [{"ns": "app.t"}]})
    t.update_one({"k": 300, "n": 1}, {"$set": {"k": 5}}, upsert=True)
    t.find_one_and_update({"k": 3, "n": 2}, {"$set": {"k": 500}}, upsert=True)
    t.replace_one({"k": 3, "n": 3}, {"k": 600, "n": 3}, upsert=True)
    t.update_one({"k": 700, "n": 4}, {"$set": {"x": 1}}, upsert=True)
    for k in (5, 50, 500, 600, 700):
        if t.count_documents({"k": k}) != 1:
            bad.append(f"the document with the key {k} is not found")
    t.create_index("b")
    for how in ({"prepareUnique": True}, {"unique": True}):
        r = attempt(c.r.app.command, "collMod", "t", index={"keyPattern": {"b": 1}, **how})
        if "67" not in str(r):
            bad.append(f"collMod {how}: {r}")
    c.r.app.command("collMod", "t", index={"name": "k_1", "prepareUnique": True})
verdict(bool(bad), "; ".join(bad) or "refused, or stored where it belongs")
