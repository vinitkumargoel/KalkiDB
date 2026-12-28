"""What is created or written while movePrimary copies must be there afterwards, and a move that gives up leaves nothing behind."""
from lab import *


def filled(c):
    c.r.admin.command("enableSharding", "d", primaryShard="s0")
    for i in range(20):
        c.r.d.big.insert_many([{"_id": i * 1000 + j, "t": "x" * 500} for j in range(1000)])


def moving(c, ms=40000):
    out = []
    t = threading.Thread(target=lambda: out.append(attempt(c.r.admin.command, "movePrimary", "d", to="s1", maxTimeMS=ms)))
    t.start()
    return t, out


def primary_of(c):
    return c.config.config.databases.find_one({"_id": "d"})["primary"]


bad = []
with Cluster(shards=2) as c:
    filled(c)
    t, out = moving(c)
    until(lambda: "big" in c.shards[1].d.list_collection_names())
    ok = []
    if t.is_alive():
        r = attempt(c.r.d.command, "create", "v", viewOn="big", pipeline=[{"$limit": 1}])
        if not isinstance(r, str):
            ok.append("v")
    while t.is_alive() and len(ok) < 40:
        n = f"new{len(ok)}"
        if not isinstance(attempt(c.r.d[n].insert_one, {"_id": 1}), str):
            ok.append(n)
        time.sleep(.02)
    t.join()
    print("movePrimary:", out[0], "- primary now:", primary_of(c))
    names = c.r.d.list_collection_names()
    gone = [n for n in ok if n not in names or c.r.d[n].count_documents({}) != 1]
    print(f"acknowledged during the move: {len(ok)}; not to be seen afterwards: {gone}; big: {c.r.d.big.count_documents({})}")
    if gone or c.r.d.big.count_documents({}) != 20000:
        bad.append("lost")

with Cluster(shards=2) as c:
    filled(c)
    c.r.d.small.insert_one({"_id": 1})
    c.r.d.command("create", "v", viewOn="small", pipeline=[])
    t, out = moving(c)
    until(lambda: "small" in c.shards[1].d.list_collection_names())
    dropped = t.is_alive() and not isinstance(attempt(c.r.d.small.drop), str)
    t.join()
    print("dropped during the move:", dropped, "- movePrimary:", out[0], "- primary now:", primary_of(c))
    if not dropped:
        setup("the move was over before the drop")
    if primary_of(c) == "s0":
        left = c.shards[1].d.list_collection_names()
        print("left on the new shard:", left)
        if [n for n in left if n != "system.views"] or list(c.shards[1].d["system.views"].find()):
            bad.append("copies left behind")
        print("again:", attempt(c.r.admin.command, "movePrimary", "d", to="s1"))
        if primary_of(c) != "s1" or c.r.d.big.count_documents({}) != 20000:
            bad.append("cannot be moved afterwards")
    elif "small" in c.r.d.list_collection_names():
        bad.append("the dropped collection is back")

# a move that its own time limit ends has to clean up too, or a view that is changed then is in the way for good
with Cluster(shards=2) as c:
    filled(c)
    c.r.d.command("create", "v", viewOn="big", pipeline=[])
    t, out = moving(c, 150)
    t.join()
    print("a move with too little time:", out[0], "- primary now:", primary_of(c))
    if primary_of(c) == "s0":
        if "MaxTimeMSExpired" not in out[0] and "time limit" not in out[0]:
            bad.append("another error than that of the time limit")
        c.r.d.command("collMod", "v", viewOn="big", pipeline=[{"$limit": 5}])
        print("again:", attempt(c.r.admin.command, "movePrimary", "d", to="s1"))
        if primary_of(c) != "s1" or len(list(c.r.d.v.find())) != 5:
            bad.append("cannot be moved after a time limit")
    else:
        print("it was over before its limit")

# an index that was made while its collection was copied must not get lost
with Cluster(shards=2) as c:
    filled(c)
    t, out = moving(c)
    until(lambda: "big" in c.shards[1].d.list_collection_names())
    made = attempt(c.r.d.big.create_index, "k") if t.is_alive() else "Error: over"
    t.join()
    print("index:", made, "- movePrimary:", out[0], "- primary now:", primary_of(c))
    if made == "k_1" and "k_1" not in c.r.d.big.index_information():
        bad.append("an index is lost")

verdict(bool(bad), f"movePrimary with changes to the collections meanwhile: {bad}")
