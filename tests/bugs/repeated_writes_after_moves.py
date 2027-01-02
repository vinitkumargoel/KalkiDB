"""A statement that is sent again is not done twice, wherever its document and the note of it have gone since: a chunk that moved, a collection sharded anew or not any more."""
from lab import *
from door_lab import check, done

K = pymongo.WriteConcern("majority")
num = 0
with Cluster(2) as c:
    A = c.r.admin
    A.command("balancerStop", 1)
    for s in c.shards:
        s.admin.command("setParameter", 1, orphanCleanupDelaySecs=1)

    def t(**cmd):
        r = None
        for _ in range(40):
            r = attempt(lambda: A.command(cmd))
            if not isinstance(r, str):
                return
            time.sleep(.3)
        setup(f"{cmd}: {r}")

    def move(ns, k, to):
        t(moveChunk=ns, find={"k": k}, to=to)

    def go(what, stmt, moves):
        global num
        num += 1
        d, ns = f"r{num}", f"r{num}.a"
        t(enableSharding=d, primaryShard="s0")
        a = c.r[d].get_collection("a", write_concern=K)
        a.create_index("k")
        t(shardCollection=ns, key={"k": 1})
        t(split=ns, middle={"k": 50})
        move(ns, 60, "s1")
        a.insert_many([{"_id": i, "k": i * 10, "n": 0} for i in range(10)])
        cmd = {**stmt, "lsid": lsid(), "txnNumber": Int64(1), "writeConcern": {"w": "majority"}}
        w = Wire(c.servers["router0"].port, 60)
        answer = lambda: {k: v for k, v in w.run(cmd, d).items() if k in ("n", "nModified", "value", "upserted", "errmsg", "writeErrors")}
        one, was = answer(), sorted(a.find(), key=str)
        moves(ns)
        two, now = answer(), sorted(a.find(), key=str)
        check(was == now and one == two and "errmsg" not in one, f"{what}: {one}, then {two}")

    inc = {"update": "a", "updates": [{"q": {"_id": 3, "k": 30}, "u": {"$inc": {"n": 1}}}]}
    new_key = {"$set": {"k": 73}, "$inc": {"n": 1}}
    key = lambda q, **m: {"update": "a", "updates": [{"q": q, "u": new_key, **m}]}
    go("a new shard key, then its old chunk moves", key({"_id": 3}), lambda ns: move(ns, 30, "s1"))
    go("the same with the shard key in the filter, as an upsert", key({"_id": 3, "k": 30}, upsert=True), lambda ns: move(ns, 30, "s1"))
    go("findAndModify with a new shard key", {"findAndModify": "a", "query": {"_id": 3}, "update": new_key, "new": True}, lambda ns: move(ns, 30, "s1"))

    def anew(ns):
        t(reshardCollection=ns, key={"k": 1}, numInitialChunks=2, forceRedistribution=True)
        move(ns, 30, "s1")

    def not_sharded(ns):
        t(unshardCollection=ns, toShard="s0")
        t(moveCollection=ns, toShard="s1")

    go("$inc, then sharded anew and moved", inc, anew)
    go("$inc, then not sharded any more and moved", inc, not_sharded)
    go("one of several deleted, then not sharded any more and moved", {"delete": "a", "deletes": [{"q": {"n": 0, "k": {"$lt": 50}}, "limit": 1}]}, not_sharded)
done()
