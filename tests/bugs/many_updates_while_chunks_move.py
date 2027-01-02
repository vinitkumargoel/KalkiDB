"""updateMany and deleteMany while chunks move between shards: each document is changed once, however often its chunk moves meanwhile."""
import random
from collections import Counter
from lab import *
from door_lab import check, done

ALL, ROUNDS = 3000, 60
rnd = random.Random(5)
with Cluster(2, 2) as c:
    a = c.r.admin
    a.command("balancerStop")
    for n in ("c", "d"):
        a.command("shardCollection", f"t.{n}", key={"k": 1})
        for m in (2500, 5000, 7500):
            a.command("split", f"t.{n}", middle={"k": m})
    docs = [{"_id": i, "k": rnd.randrange(10000), "n": 0, "pad": "x" * 100} for i in range(ALL)]
    c.r.t.c.insert_many(docs)
    go, over, moves = threading.Event(), [False], [0]
    idle = threading.Event()

    def mover():
        q = random.Random(7)
        while not over[0]:
            if not go.is_set():
                idle.set()
                time.sleep(.005)
                continue
            idle.clear()
            if not isinstance(attempt(c.routers[q.randrange(2)].admin.command, "moveChunk", where[0], find={"k": q.randrange(10000)}, to=q.choice(["s0", "s1"])), str):
                moves[0] += 1
        idle.set()

    def during(f):
        idle.clear()
        go.set()
        time.sleep(rnd.random() * .1)
        x = attempt(f)
        go.clear()
        idle.wait(30)
        return x

    where = ["t.c"]
    threading.Thread(target=mover, daemon=True).start()
    bad = []
    for i in range(ROUNDS):
        x = during(lambda: c.routers[i % 2].t.c.update_many({}, {"$inc": {"n": 1}}).modified_count)
        got = Counter(d["n"] for d in c.r.t.c.find({}, {"n": 1}))
        if x != ALL or got != {i + 1: ALL}:
            bad.append((i, x, dict(got)))
            c.r.t.c.update_many({}, {"$set": {"n": i + 1}})
    check(not bad, f"updateMany changes each document once: {bad[:4]}")
    # two statements in one command, the second of them for some ranges only
    c.r.t.c.update_many({}, {"$set": {"n": 0, "m": 0}})
    bad = []
    for i in range(ROUNDS // 3):
        u = [{"q": {}, "u": {"$inc": {"n": 1}}, "multi": True}, {"q": {"k": {"$gte": 3000}}, "u": {"$inc": {"m": 1}}, "multi": True}]
        x = during(lambda: c.routers[i % 2].t.command("update", "c", updates=u)["n"])
        got = Counter((d["n"], d["m"]) for d in c.r.t.c.find({}, {"n": 1, "m": 1}))
        some = sum(d["k"] >= 3000 for d in docs)
        if x != ALL + some or got != {(1, 1): some, (1, 0): ALL - some}:
            bad.append((i, x, dict(got)))
        c.r.t.c.update_many({}, {"$set": {"n": 0, "m": 0}})
    check(not bad, f"so do several statements: {bad[:4]}")
    where[0], bad = "t.d", []
    for i in range(ROUNDS // 3):
        c.r.t.d.insert_many(docs)
        x = during(lambda: c.routers[i % 2].t.d.delete_many({}).deleted_count)
        left = c.r.t.d.count_documents({})
        if x != ALL or left:
            bad.append((i, x, left))
            c.r.t.d.delete_many({})
    check(not bad, f"deleteMany leaves nothing: {bad[:4]}")
    over[0] = True
    print("moves:", moves[0])
done()
