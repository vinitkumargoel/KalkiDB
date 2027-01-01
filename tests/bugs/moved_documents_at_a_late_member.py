"""A member of a shard that is behind its primary doesn't answer as if the documents that came with a chunk, or with a whole database, were not there: it waits until it has them."""
from lab import *
from door_lab import check, done

LATE = 4


class Slow(Cluster):
    """Its shard s1 has three members, and one of them has everything some seconds later."""

    def _set(self, name, role):
        if name != "s1":
            return super()._set(name, role)
        three = [Server(role, "--replSet", name) for _ in range(3)]
        for i, s in enumerate(three):
            self.servers[name if i == 0 else f"{name}-{i}"] = s
        members = [{"_id": i, "host": f"127.0.0.1:{s.port}", "priority": 1 - min(i, 1)} for i, s in enumerate(three)]
        members[2].update(secondaryDelaySecs=LATE, tags={"late": "yes"})
        three[0].ok({"replSetInitiate": {"_id": name, "members": members}})
        if not until(lambda: primary(three[0]) and all(s.run({"hello": 1}).get("secondary") for s in three[1:]), 40):
            setup("no primary")
        return three[0]


with Slow(shards=2) as c:
    a, r = c.r.admin, c.r
    late = pymongo.read_preferences.SecondaryPreferred(tag_sets=[{"late": "yes"}])
    for db in ("c", "d"):
        a.command("enableSharding", db, primaryShard="s0")
    # (the other shard has no such member, so its primary answers)
    a.command("shardCollection", "c.c", key={"k": 1})
    r.c.c.insert_many([{"_id": i, "k": i} for i in range(1000)])
    a.command("split", "c.c", middle={"k": 500})
    r.d.d.insert_many([{"_id": i} for i in range(300)])
    time.sleep(LATE + 1)
    a.command("moveChunk", "c.c", find={"k": 600}, to="s1")
    for level in ("local", "majority"):
        n = attempt(lambda: len(list(r.c.get_collection("c", read_preference=late, read_concern=pymongo.read_concern.ReadConcern(level)).find({}, batch_size=5000))))
        check(n == 1000, f"{level}: {n} of 1000 after moveChunk")
    a.command("movePrimary", "d", to="s1")
    n = attempt(lambda: len(list(r.d.get_collection("d", read_preference=late).find({}, batch_size=5000))))
    check(n == 300, f"{n} of 300 after movePrimary")
done()
