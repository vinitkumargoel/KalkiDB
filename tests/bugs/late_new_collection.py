"""A collection that the config servers want on a shard is not made there when the order comes long after the change that it was for has been given up."""
from relay_lab import *
from door_lab import check, done

armed, seen, go = [False], [], threading.Event()


def looks(d):
    if armed[0] and b"create\0" in d and b"_uuid\0" in d:
        armed[0] = False
        seen.append(d)
        go.wait(60)


with Relayed(looks, configs=3) as c:
    A = c.r.admin
    A.command("enableSharding", "d", primaryShard="s0")
    c.r.d.create_collection("c")
    there = lambda: c.shards[1].d.list_collection_names()
    notes = lambda: list(c.shards[1].config.rangeDeletions.find())
    again = lambda f, *a, **k: until(lambda: not isinstance(attempt(f, *a, **k), str), 20)
    said, armed[0] = [], True
    t = threading.Thread(target=lambda: said.append(attempt(A.command, "shardCollection", "d.c", key={"_id": "hashed"})))
    t.start()
    until(lambda: seen, 20) or setup("no order to make the collection was seen")
    next(s for s in c.all_configs if primary(s)).run({"replSetStepDown": 20, "force": True})
    until(lambda: not notes(), 40) or setup("the other shard doesn't clean up")
    go.set()
    t.join(60)
    time.sleep(1)
    check(isinstance(said[0], str) and "c" not in there(), f"the change was given up ({str(said[0])[:60]}), and the other shard has nothing of it: {there()}")
    again(c.r.d.c.drop) and again(c.r.d.create_collection, "c") or setup("no new collection")
    check(again(A.command, "movePrimary", "d", to="s1"), "the database can move there")
done()
