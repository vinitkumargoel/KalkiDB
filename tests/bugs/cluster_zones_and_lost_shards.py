"""Ranges of zones go with the name of their collection, so a rename can't leave any that overlap, a shard that is lost for good can be taken out if that is said, and no field that a stage needs for itself hides one of the documents."""
from lab import *
from door_lab import check, done

with Cluster(3) as c:
    a, r = c.r.admin, c.r
    a.command("balancerStop")
    a.command("enableSharding", "d", primaryShard="s0")
    # an empty shard whose machines are gone
    c.servers["s2"].kill()
    said = attempt(a.command, "removeShard", "s2", maxTimeMS=30000)
    print("without the word:", str(said)[:200])
    for _ in range(20):
        said = attempt(a.command, "removeShard", "s2", lost=True, maxTimeMS=30000)
        if isinstance(said, dict) and said.get("state") == "completed":
            break
        time.sleep(1)
    left = [s["_id"] for s in a.command("listShards")["shards"]]
    check("s2" not in left, f"a lost shard is taken out: {str(said)[:200]}")
    a.command("shardCollection", "d.gone", key={"k": 1})
    said = attempt(r.d.command, "drop", "gone", maxTimeMS=20000)
    check(not isinstance(said, str), f"and holds up nothing: {str(said)[:100]}")

    a.command("addShardToZone", "s0", zone="A")
    a.command("addShardToZone", "s1", zone="B")
    zone = lambda ns, lo, hi, z: a.command("updateZoneKeyRange", ns, min=lo, max=hi, zone=z)
    ranges = lambda ns: sorted((t["min"].get("k"), t["max"].get("k"), t["tag"]) for t in r.config.tags.find({"ns": ns}))
    a.command("shardCollection", "d.src", key={"k": 1})
    r.d.src.insert_many([{"_id": i, "k": i} for i in range(100)])
    zone("d.src", {"k": 0}, {"k": 50}, "A")
    r.d.dst.insert_one({"q": 1})
    attempt(zone, "d.dst", {"k": 20}, {"k": 80}, "B")
    said = attempt(r.d.src.rename, "dst", dropTarget=True)
    have = ranges("d.dst")
    check(isinstance(said, str) or all(x[1] <= y[0] for x, y in zip(have, have[1:])), f"no ranges overlap after a rename: {have}, {str(said)[:80]}")
    if not isinstance(said, str):
        said = attempt(a.command, "reshardCollection", "d.dst", key={"k": 1}, forceRedistribution=True)
        check(not isinstance(said, str) and attempt(r.d.dst.count_documents, {}) == 100, f"and the collection goes on: {str(said)[:150]}")

    # stages that note something in the documents
    a.command("shardCollection", "d.s", key={"_id": 1})
    a.command("split", "d.s", middle={"_id": 50})
    a.command("moveChunk", "d.s", find={"_id": 70}, to="s1")
    r.d.s.insert_many([{"_id": i, "how this was drawn": i, "how far away this is": 1000 - i, "p": [i * .5, 0]} for i in range(100)])
    r.d.s.create_index([("p", "2dsphere")])
    one = list(r.d.s.aggregate([{"$sample": {"size": 20}}]))
    check(len(one) == 20 and all(x.get("how this was drawn") == x["_id"] for x in one), "$sample leaves the documents as they are")
    near = list(r.d.s.aggregate([{"$geoNear": {"near": {"type": "Point", "coordinates": [0, 0]}, "key": "p", "spherical": True}}]))
    check([x["_id"] for x in near] == list(range(100)) and all("how far away this is" in x for x in near), "so does $geoNear, in the right order")
    for name in ("$_sum", "$_sumOf", "$_avgOf"):
        said = attempt(lambda: list(r.d.s.aggregate([{"$group": {"_id": None, "v": {name: "$_id"}}}])))
        check(isinstance(said, str) and "15952" in said, f"{name} is unknown to clients: {str(said)[:90]}")
done()
