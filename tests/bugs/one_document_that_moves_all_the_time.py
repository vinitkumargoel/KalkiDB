"""A document whose shard key changes all the time is there all the time: whoever updates it by its _id finds it or gets an error that says why, also when connections between the servers break, no upsert makes a second one, and no new shard key is refused because of a document that isn't there."""
import collections, random
from relay_lab import *
from door_lab import check, done

N, SHARE, on, broken = 6, random.Random(1), [False], [0]


def looks(d):
    """Some of the connections break over which a router asks what there was at one moment."""
    if on[0] and b"atClusterTime" in d and b"find" in d and SHARE.random() < .3:
        broken[0] += 1
        return True


with Relayed(looks, routers=2) as c:
    A = c.r.admin
    A.command("enableSharding", "d", primaryShard="s0")
    names = ("up", "one", "modify")
    for n in names:
        A.command("shardCollection", f"d.{n}", key={"k": 1})
        A.command("split", f"d.{n}", middle={"k": 500})
        A.command("moveChunk", f"d.{n}", find={"k": 900}, to="s1")
        c.r.d[n].insert_many([{"_id": i, "k": i * 7, "v": 0} for i in range(N)])
    end, missed, said = time.time() + 20, collections.Counter(), collections.Counter()

    def go(i, what):
        r = random.Random(i)
        all = [pymongo.MongoClient("127.0.0.1", c.servers[f"router{j}"].port, directConnection=True, w="majority", socketTimeoutMS=20000) for j in range(2)]
        while time.time() < end:
            d, x = r.choice(all).d, {"_id": r.randrange(N)}
            try:
                if what == "key":
                    n = r.choice(names)
                    found = d[n].update_one(x, {"$set": {"k": r.randrange(1000)}}).matched_count
                elif what == "one":
                    found = d.one.update_one(x, {"$inc": {"v": 1}}).matched_count
                elif what == "modify":
                    found = d.modify.find_one_and_update(x, {"$inc": {"v": 1}})
                else:
                    found = d.up.update_one(x, {"$inc": {"v": 1}, "$setOnInsert": {"k": r.randrange(1000)}}, upsert=True).upserted_id is None
                missed[what] += not found
            except pymongo.errors.PyMongoError as e:
                said[getattr(e, "code", None)] += 1

    on[0] = True
    all = [threading.Thread(target=go, args=x) for x in enumerate(["key"] * 6 + ["one"] * 2 + ["modify"] * 2 + ["upsert"] * 3)]
    [t.start() for t in all]
    [t.join() for t in all]
    on[0] = False
    print(f"{broken[0]} connections broken, errors by code: {dict(said)}")
    broken[0] or setup("no router asked a second time")
    check(not +missed, f"no update misses the document: {dict(+missed)}")
    check(not said[11000], f"no key is refused for a document that isn't there: {said[11000]}")
    there = {n: sorted(x["_id"] for x in c.routers[1].d[n].find()) for n in names}
    check(set(map(tuple, there.values())) == {tuple(range(N))}, f"each document is there once: {there}")
done()
