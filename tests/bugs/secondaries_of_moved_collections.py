"""Secondaries answer after a collection that has moved was dropped and made again, or resharded, and give each document once while chunks move. They show a transaction over several shards as a whole."""
from lab import *
from door_lab import check, done
from pymongo.read_preferences import Secondary
from pymongo.read_concern import ReadConcern

with Cluster(shards=2, members=2) as k:
    r, a = k.r, k.r.admin
    a.command("enableSharding", "q", primaryShard="s0")
    at = lambda c, **more: c.with_options(read_preference=Secondary(), **more)


    def count(c, what, want):
        said = attempt(lambda: len(list(at(c).find({}, max_time_ms=8000))))
        check(said == want, f"{what}: {str(said)[:100]}")


    def make(name, key="k"):
        c = r.q[name]
        a.command("shardCollection", f"q.{name}", key={key: 1})
        c.with_options(write_concern=pymongo.WriteConcern(w=2)).insert_many([{"_id": i, "k": i, "v": i % 10} for i in range(400)])
        a.command("split", f"q.{name}", middle={"k": 200})
        a.command("moveChunk", f"q.{name}", find={"k": 300}, to="s1", _waitForDelete=True)
        return c


    c = make("dropped")
    count(c, "after a move", 400)
    c.drop()
    a.command("shardCollection", "q.dropped", key={"k": 1})
    c.with_options(write_concern=pymongo.WriteConcern(w=2)).insert_many([{"_id": i, "k": i} for i in range(300)])
    count(c, "dropped and sharded again", 300)
    c = make("resharded")
    a.command("reshardCollection", "q.resharded", key={"v": 1, "_id": 1}, numInitialChunks=2)
    count(c, "resharded", 400)

    # while chunks move
    c, wrong, rounds, stop = make("moving"), [], [0], []

    def read(i):
        m = pymongo.MongoClient("127.0.0.1", k.servers["router0"].port, directConnection=True).q.moving
        slow = {"$expr": {"$gte": [{"$reduce": {"input": {"$range": [0, 3000]}, "initialValue": 0, "in": {"$add": ["$$value", "$$this"]}}}, 0]}}
        while not stop:
            said = attempt(lambda: sorted(d["_id"] for d in at(m).aggregate([{"$match": slow}, {"$project": {"_id": 1}}])))
            rounds[0] += 1
            if said != list(range(400)):
                wrong.append(said if isinstance(said, str) else f"{len(said)} documents, {len(set(said))} different")

    all = [threading.Thread(target=read, args=(i,)) for i in range(3)]
    [t.start() for t in all]
    end, n = time.time() + 15, 0
    while time.time() < end:
        attempt(lambda: a.command("moveChunk", "q.moving", find={"k": 300}, to=f"s{n % 2}"))
        n += 1
    stop.append(1)
    [t.join() for t in all]
    wrong = [w for w in wrong if "time limit" not in str(w)]
    check(not wrong, f"{rounds[0]} slow questions at secondaries beside {n} moves, {len(wrong)} wrong: {wrong[:2]}")

    # transactions over both shards
    c, stop, bad, sums = make("money"), [], [], [0]
    c.update_many({}, {"$set": {"n": 10}})
    router = lambda: pymongo.MongoClient("127.0.0.1", k.servers["router0"].port, directConnection=True)

    def pay(i):
        m, n = router(), i
        while not stop:
            n += 7

            def both(s):
                m.q.money.update_one({"k": n % 200}, {"$inc": {"n": -1}}, session=s)
                m.q.money.update_one({"k": 200 + n % 200}, {"$inc": {"n": 1}}, session=s)
            with m.start_session() as s:
                attempt(lambda: s.with_transaction(both))

    def add():
        m = router()
        while not stop:
            said = attempt(lambda: sum(d["n"] for d in at(m.q.money, read_concern=ReadConcern("snapshot")).find()))
            if isinstance(said, int):
                sums[0] += 1
                if said != 4000:
                    bad.append(said)

    all = [threading.Thread(target=pay, args=(i,)) for i in range(3)] + [threading.Thread(target=add) for _ in range(3)]
    [t.start() for t in all]
    time.sleep(10)
    stop.append(1)
    [t.join() for t in all]
    check(sums[0] > 20 and not bad, f"{sums[0]} sums at secondaries beside transactions, {len(bad)} wrong: {bad[:3]}")
done()
