"""A reshard does not stand still because of transactions whose first statement goes to several shards at once: one shard kept the collection for the transaction, another one waited for the reshard to end, and the reshard waited for the first."""
from lab import *
from pymongo.read_concern import ReadConcern

N = 200
with Cluster(2) as k:
    a = k.r.admin
    a.command("enableSharding", "app", primaryShard="s0")
    a.command("shardCollection", "app.t", key={"_id": 1})
    a.command("split", "app.t", middle={"_id": N // 2})
    a.command("moveChunk", "app.t", find={"_id": N // 2}, to="s1")
    k.r.app.t.insert_many([{"_id": i, "k": i * 7 % N, "n": 0} for i in range(N)])
    stop, done, slow, wrong = [], [0, 0], [], []

    def work(writes):
        c = pymongo.MongoClient("127.0.0.1", k.servers["router0"].port, directConnection=True)
        t = c.app.t
        while not stop:
            start = time.time()
            with c.start_session() as s:
                if writes:
                    got = attempt(lambda: s.with_transaction(lambda s: t.update_many({}, {"$inc": {"n": 1}}, session=s).matched_count))
                else:
                    got = attempt(lambda: s.with_transaction(lambda s: len(list(t.find(session=s))), read_concern=ReadConcern("snapshot")))
            took = time.time() - start
            done[writes] += 1
            if isinstance(got, str):
                wrong.append(got)
            if took > 8:
                slow.append(f"a transaction took {took:.0f} s")

    all = [threading.Thread(target=work, args=(i == 0,)) for i in range(5)]
    [t.start() for t in all]
    end, n = time.time() + 15, 0
    while time.time() < end and not slow:
        start = time.time()
        got = attempt(lambda: a.command("reshardCollection", "app.t", key={"k": 1, "_id": 1} if n % 2 == 0 else {"_id": 1}, numInitialChunks=4))
        if time.time() - start > 8:
            slow.append(f"a reshard took {time.time() - start:.0f} s: {str(got)[:120]}")
        n += not isinstance(got, str)
    stop.append(1)
    [t.join() for t in all]
    print(f"{n} reshards beside {done[0]} reading and {done[1]} writing transactions; slow: {slow[:4]}, wrong: {wrong[:4]}")
    if not slow and (n < 3 or done[0] < 20 or done[1] < 3):
        setup("too little happened")
verdict(bool(slow or wrong), f"{slow[:3]} {wrong[:3]}" if slow or wrong else "none of them waits for long")
