"""A time series moves with its database, unique values may pass between documents while these move, a unique index that could not hold over several shards is refused, and the check of the metadata looks at indexes when it is asked to."""
from lab import *
from door_lab import check, done
import datetime

with Cluster(shards=2) as c:
    a, r = c.r.admin, c.r
    a.command("enableSharding", "only", primaryShard="s0")
    r.only.create_collection("ts", timeseries={"timeField": "t", "metaField": "m"})
    t0 = datetime.datetime(2026, 1, 1)
    r.only.ts.insert_many([{"t": t0 + datetime.timedelta(minutes=i), "m": i % 3, "x": i} for i in range(500)])
    said = attempt(a.command, "movePrimary", "only", to="s1")
    check(not isinstance(said, str) and sum(d["x"] for d in r.only.ts.find()) == 124750, f"a time series moves with its database: {str(said)[:120]}")

    a.command("enableSharding", "t", primaryShard="s0")
    a.command("shardCollection", "t.a", key={"k": 1})
    for name, rule in (("another collation", {"locale": "en", "strength": 2}), ("numbers in text", {"locale": "en", "numericOrdering": True})):
        said = attempt(r.t.a.create_index, [("k", 1)], unique=True, collation=rule, name=name)
        check(isinstance(said, str) and "Failure" in said, f"a unique index with {name} is refused: {said[:90]}")

    # values that go from one document to another while the collection moves
    N, stop, wrong = 1500, threading.Event(), []
    r.t.u.create_index("u", unique=True)
    r.t.u.insert_many([{"_id": i, "u": i, "p": "x" * 2000} for i in range(N)])

    def swap(w):
        import random
        pick, free = random.Random(w), 1_000_000 * (w + 1)
        have = {i: i for i in range(w, N, 4)}
        own = c.servers["router0"].client()
        while not stop.is_set():
            x, y = pick.sample(list(have), 2)
            free += 1
            ux, uy = have[x], have[y]
            for i, u in ((x, free), (y, ux), (x, uy)):
                e = attempt(own.t.u.update_one, {"_id": i}, {"$set": {"u": u}})
                if isinstance(e, str):
                    wrong.append(e)
                    return
                have[i] = u
    all_ = [threading.Thread(target=swap, args=(w,)) for w in range(4)]
    [x.start() for x in all_]
    said = [attempt(a.command, "moveCollection", "t.u", toShard=to) for to in ("s1", "s0") * 3]
    stop.set()
    [x.join() for x in all_]
    check(not any(isinstance(s, str) for s in said), f"it moves while unique values pass between its documents: {[s for s in said if isinstance(s, str)][:1]}")
    check(not wrong and len({d["u"] for d in r.t.u.find()}) == N, f"and has all of them: {wrong[:1]}")

    # indexes that differ
    a.command("moveChunk", "t.a", find={"k": 5}, to="s0")
    r.t.a.insert_many([{"k": i} for i in range(10)])
    a.command("split", "t.a", middle={"k": 5})
    a.command("moveChunk", "t.a", find={"k": 7}, to="s1")
    c.shards[1].t.a.create_index("other")
    found = a.command("checkMetadataConsistency", checkIndexes=True)["cursor"]["firstBatch"]
    check(any(f["type"] == "InconsistentIndex" for f in found), f"indexes that differ are found: {[f['type'] for f in found]}")
done()
