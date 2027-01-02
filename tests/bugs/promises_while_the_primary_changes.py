"""A shard asks what became of a transaction over several shards, and loses its primary's place for a moment while it waits: it goes on afterwards, and all parts of the transaction are there or none."""
import signal
from lab import *
from door_lab import check, done

with Cluster(2, 2, 3) as c:
    a, r = c.r.admin, c.r
    a.command("balancerStop")
    a.command("enableSharding", "t", primaryShard="s0")
    a.command("shardCollection", "t.c", key={"k": 1})
    a.command("split", "t.c", middle={"k": 100})
    a.command("moveChunk", "t.c", find={"k": 100}, to="s1")
    r.t.get_collection("c", write_concern=pymongo.WriteConcern(3)).insert_many([{"_id": 0, "k": 0, "v": "old"}, {"_id": 100, "k": 100, "v": "old"}])
    s0, s1 = ([c.servers[n + x] for x in ("", "b", "c")] for n in ("s0", "s1"))
    with r.start_session() as s:
        s.start_transaction(write_concern=pymongo.WriteConcern("majority"))
        for k in (0, 100):
            r.t.c.update_one({"k": k}, {"$set": {"v": "new"}}, session=s)
        for x in s0[1:]:
            x.p.send_signal(signal.SIGSTOP)   # its decision is safe later
        said = []
        t = threading.Thread(target=lambda: said.append(attempt(s.commit_transaction)))
        t.start()
        promised = until(lambda: s1[0].c.config.promisedTransactions.count_documents({}), 15, 0)
        print("promised:", bool(promised))
        s0[0].p.send_signal(signal.SIGSTOP)
        print("steps down:", str(attempt(s1[0].run, {"replSetStepDown": 2, "secondaryCatchUpPeriodSecs": 1, "force": True}))[:80])
        time.sleep(3)
        print("and up:", str(attempt(s1[0].run, {"replSetStepUp": 1}))[:80])
        time.sleep(3)
        for x in s0:
            x.p.send_signal(signal.SIGCONT)
        t.join(60)
    print("commit:", said)
    until(lambda: any(primary(x) for x in s1), 30)
    time.sleep(3)
    values = lambda: attempt(lambda: {d["v"] for d in r.t.c.find({}, max_time_ms=15000)})
    got = values()
    check(isinstance(got, set) and len(got) == 1 and (said != [None] or got == {"new"}), f"all of it or nothing: {got}")
    said = attempt(r.t.get_collection("c", write_concern=pymongo.WriteConcern(3, wtimeout=15000)).update_one, {"k": 100}, {"$set": {"w": 1}})
    check(not isinstance(said, str), f"every member of the shard goes on: {str(said)[:150]}")
    with r.start_session() as s:
        def both(s):
            for k in (0, 100):
                r.t.c.update_one({"k": k}, {"$inc": {"n": 1}}, session=s)
        said = attempt(s.with_transaction, both)
    check(said is None and {d.get("n") for d in r.t.c.find()} == {1}, f"so do transactions: {said}")
    check("panicked" not in "".join(x.log() for x in s1), "nobody fell over")
done()
