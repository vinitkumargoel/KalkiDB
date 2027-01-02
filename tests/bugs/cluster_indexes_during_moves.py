"""An index that is made while a chunk or a database moves, or that only one shard has, is at every shard with documents in the end, and no unique value comes twice."""
from lab import *
from door_lab import check, done

with Cluster(2) as c:
    a, r = c.r.admin, c.r
    a.command("balancerStop")
    a.command("enableSharding", "u", primaryShard="s0")
    at = lambda name: [sorted(s.u[name].index_information()) for s in c.shards]

    a.command("shardCollection", "u.x", key={"k": 1})
    for k in (40000, 80000):
        a.command("split", "u.x", middle={"k": k})
    a.command("moveChunk", "u.x", find={"k": 90000}, to="s1")
    for n in range(0, 80000, 10000):
        r.u.x.insert_many([{"_id": i, "k": i, "g": i % 977, "pad": "x" * 200} for i in range(n, n + 10000)])
    r.u.x.insert_one({"k": 90000, "g": 1})
    said = []
    t = threading.Thread(target=lambda: said.append(attempt(r.u.x.create_index, [("k", 1), ("g", 1)], name="new", unique=True)))
    t.start()
    until(lambda: "new" in at("x")[1], 20, 0)
    moved = attempt(a.command, "moveChunk", "u.x", find={"k": 50000}, to="s1")
    t.join()
    print(said, str(moved)[:150])
    check(said != ["new"] or all("new" in x for x in at("x")), f"an index made during a move is at both: {at('x')}")

    # an index that was dropped and made again while its database moves
    for i in range(60):
        r.m[f"a{i:02}"].insert_one({})
    r.m.zz.insert_many([{"_id": i, "e": i, "pad": "x" * 1000} for i in range(30000)])
    r.m.zz.create_index("e", unique=True, name="e")
    home = a.command("listDatabases") and c.config.config.databases.find_one({"_id": "m"})["primary"]
    other = {"s0": "s1", "s1": "s0"}[home]
    said = []
    t = threading.Thread(target=lambda: said.append(attempt(a.command, "movePrimary", "m", to=other)))
    t.start()
    until(lambda: "a05" in c.shards[int(other[1])].m.list_collection_names(), 20, 0)
    gone = attempt(r.m.zz.drop_index, "e")
    until(lambda: not t.is_alive() or c.shards[int(other[1])].m.zz.estimated_document_count(), 30, 0)
    again = attempt(r.m.zz.create_index, "e", unique=True, name="e")
    t.join()
    print(str(said)[:200], str(gone)[:100], str(again)[:100])
    check(again != "e" or "e" in r.m.zz.index_information(), "an index made again during movePrimary is there")
    twice = attempt(r.m.zz.insert_one, {"e": 5})
    check(again != "e" or isinstance(twice, str) and "11000" in twice, f"and keeps its values unique: {str(twice)[:80]}")

    # one that is at one owner only
    a.command("shardCollection", "u.y", key={"k": 1})
    a.command("split", "u.y", middle={"k": 1000})
    a.command("moveChunk", "u.y", find={"k": 5000}, to="s1")
    r.u.y.insert_many([{"_id": i, "k": i, "g": i % 100} for i in range(2000)])
    c.shards[0].u.y.create_index([("g", 1), ("k", 1)], name="g_1_k_1")
    a.command("reshardCollection", "u.y", key={"g": 1, "k": 1}, numInitialChunks=4)
    check(all("g_1_k_1" in x for x in at("y")), f"the index of a new shard key is at both: {at('y')}")
    check(r.u.y.count_documents({}) == 2000, "and nothing is missing")
done()
