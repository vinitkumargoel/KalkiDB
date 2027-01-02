"""Data that is on its way to a shard when that one is removed from the cluster stays where it can be reached, whichever way it was to go there."""
from lab import *
from door_lab import check, done

WAYS = {
    "moveChunk": lambda a: a.command("moveChunk", "chunk.c", find={"k": 1}, to="s1"),
    "moveCollection": lambda a: a.command("moveCollection", "coll.c", toShard="s1"),
    "movePrimary": lambda a: a.command("movePrimary", "prim", to="s1"),
    "reshardCollection": lambda a: a.command("reshardCollection", "resh.c", key={"n": 1}, shardDistribution=[{"shard": "s1"}]),
}
with Cluster(shards=2) as c:
    a = c.r.admin
    many = [{"_id": i, "k": i, "n": -i, "p": "x" * 4000} for i in range(8000)]
    for db in ("chunk", "coll", "prim", "resh"):
        a.command("enableSharding", db, primaryShard="s0")
        if db in ("chunk", "resh"):
            a.command("shardCollection", f"{db}.c", key={"k": 1})
        c.r[db].c.insert_many(many)
    for (way, move), db in zip(WAYS.items(), ("chunk", "coll", "prim", "resh")):
        said = []
        t = threading.Thread(target=lambda: said.append(attempt(move, a)))
        t.start()
        time.sleep(.15)
        until(lambda: "'completed'" in str(attempt(a.command, "removeShard", "s1")), 60, .05)
        t.join()
        n = attempt(c.r[db].c.count_documents, {}, maxTimeMS=5000)
        check(n == len(many), f"{way}: {n} documents; it said {str(said[0])[:90]}")
        if not any(s["_id"] == "s1" for s in a.command("listShards")["shards"]):
            # (a shard that holds a database of this name is not taken: what was copied there goes first)
            s = c.servers["s1"]
            why = []

            def add():
                # (what was on its way when the move was called off may come after the first look)
                for d in s.c.list_database_names():
                    if d not in ("admin", "config", "local"):
                        attempt(s.c.drop_database, d)
                why[:] = [attempt(a.command, "addShard", f"s1/127.0.0.1:{s.port}")]
                return not isinstance(why[0], str)
            check(until(add, 20), f"the shard can be added again: {str(why)[:200]}")
done()
