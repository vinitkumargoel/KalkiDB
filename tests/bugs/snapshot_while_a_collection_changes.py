"""A snapshot never shows one part of a collection as it was before a reshard and another as it was after, and never an empty or new collection in the place of one that was dropped since: it has all documents of its time, or is refused and the driver tries again."""
from lab import *
from pymongo.read_concern import ReadConcern

N = 200
bad, snap = [], ReadConcern("snapshot")


def make(r, name):
    r.admin.command("shardCollection", f"app.{name}", key={"_id": 1})
    r.admin.command("split", f"app.{name}", middle={"_id": N // 2})
    r.admin.command("moveChunk", f"app.{name}", find={"_id": N // 2}, to="s1")
    r.app[name].insert_many([{"_id": i, "n": 10, "k": i * 7 % N} for i in range(N)])
    return r.app[name]


with Cluster(2) as k:
    r, a = k.r, k.r.admin
    a.command("enableSharding", "app", primaryShard="s0")

    # dropped and made again while a transaction is open
    for again in ("sharded", "not sharded", "not at all"):
        name = "dropped_" + again.replace(" ", "_")
        seen, c = make(r, "seen_" + name), make(r, name)
        with r.start_session() as s:
            s.start_transaction(read_concern=snap)
            seen.find_one(session=s)
            c.drop()
            if again == "sharded":
                a.command("shardCollection", f"app.{name}", key={"_id": 1})
            if again != "not at all":
                c.insert_many([{"_id": i, "n": 1} for i in range(30)])
            got = attempt(lambda: [d["n"] for d in c.find(session=s)])
        print(f"dropped, then {again}:", got if isinstance(got, str) else f"{len(got)} documents")
        # (the second kind may be refused, but only so that a driver tries again)
        if got != [10] * N and not (isinstance(got, str) and (" 246:" in got or " 272:" in got)):
            bad.append(f"dropped, then {again}: {got if isinstance(got, str) else len(got)}")

    # resharded again and again
    c, stop, reads, wrong = make(r, "stock"), [], [0], []

    def read():
        m = pymongo.MongoClient("127.0.0.1", k.servers["router0"].port, directConnection=True).app.stock.with_options(read_concern=snap)
        while not stop:
            got = attempt(lambda: sorted(d["_id"] for d in m.find()))
            if isinstance(got, list):
                reads[0] += 1
                if got != list(range(N)):
                    wrong.append(f"{len(got)} documents, {len(set(got))} different")

    all = [threading.Thread(target=read) for _ in range(6)]
    [t.start() for t in all]
    end, done, last = time.time() + 20, 0, ""
    while time.time() < end:
        key = {"k": 1, "_id": 1} if done % 2 == 0 else {"_id": 1}
        got = attempt(lambda: a.command("reshardCollection", "app.stock", key=key, numInitialChunks=4))
        done += not isinstance(got, str)
        last = got if isinstance(got, str) else last
    stop.append(1)
    [t.join() for t in all]
    print(f"{done} reshards, {reads[0]} snapshots, {len(wrong)} wrong: {wrong[:5]}")
    if done < 10 or reads[0] < 100:
        setup(f"too little happened: {last}")
    if wrong:
        bad.append(f"{len(wrong)} of {reads[0]} snapshots beside {done} reshards: {wrong[:3]}")
verdict(bool(bad), "; ".join(bad) or "each snapshot is whole or refused")
