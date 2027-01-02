"""While a collection moves or is sharded anew, each count at secondaries and in snapshots is right, or an error: nothing is missing without a word."""
import collections
from lab import *
from door_lab import check, done

with Cluster(2, 1, 3) as c:
    a, r = c.r.admin, c.r
    a.command("balancerStop")
    a.command("enableSharding", "t", primaryShard="s0")
    a.command("shardCollection", "t.re", key={"k": 1})
    a.command("split", "t.re", middle={"k": 50})
    a.command("moveChunk", "t.re", find={"k": 70}, to="s1")
    docs = [{"_id": i, "k": i % 100, "x": i % 37, "p": "y" * 200} for i in range(1000)]
    for n in ("mv", "re"):
        r.t.get_collection(n, write_concern=pymongo.WriteConcern(3)).insert_many(docs)
    stop, seen = threading.Event(), collections.defaultdict(collections.Counter)
    late = pymongo.ReadPreference.SECONDARY

    def look(how, name, prefer, level):
        own = c.servers["router0"].client()
        x = own.t.get_collection(name, read_preference=prefer, read_concern=pymongo.read_concern.ReadConcern(level))
        while not stop.is_set():
            n = attempt(lambda: len(list(x.find({}, {"_id": 1}, batch_size=2000))))
            seen[how, name][n if isinstance(n, int) else n.split(":")[0]] += 1

    all_ = [threading.Thread(target=look, args=(how, n, prefer, level)) for n in ("mv", "re") for how, prefer, level in (("secondary", late, None), ("secondary, majority", late, "majority"), ("snapshot", pymongo.ReadPreference.PRIMARY, "snapshot"))]
    [t.start() for t in all_]
    for i in range(5):
        print(str(attempt(a.command, "moveCollection", "t.mv", toShard=["s1", "s0"][i % 2]))[:60], str(attempt(a.command, "reshardCollection", "t.re", key={"xk"[i % 2]: 1}, numInitialChunks=4))[:60])
        time.sleep(.5)
    stop.set()
    [t.join() for t in all_]
    for (how, n), got in seen.items():
        check(got[1000] and not any(isinstance(x, int) and x != 1000 for x in got), f"{how}, {n}: {dict(got)}")
done()
