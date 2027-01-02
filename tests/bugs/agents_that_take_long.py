"""What an agent sets going ends at its time limit and holds nobody up, temporary collections are not shown to it, the list of slow operations gives no values away, and $sample doesn't tell who has a hidden field."""
import re
from door_lab import *

slow = {"$reduce": {"input": {"$range": [0, 1000000]}, "initialValue": 0, "in": {"$add": ["$$value", {"$reduce": {"input": {"$range": [0, 1000000]}, "initialValue": 0, "in": {"$add": ["$$value", "$$this"]}}}]}}}
d = Doors("--slowms", "0")
shop = d.c.shop
shop.o.insert_many([{"_id": i, "n": 0} for i in range(100)])
AT = {"database": "shop", "collection": "o"}


def meanwhile(f):
    """Runs it, and says how long it took and how long a write of somebody else waited at most."""
    end, worst = threading.Event(), [0]
    def other():
        while not end.is_set():
            t = time.time()
            attempt(shop.o.update_one, {"_id": 50}, {"$inc": {"z": 1}})
            worst[0] = max(worst[0], time.time() - t)
            time.sleep(.01)
    w = threading.Thread(target=other)
    w.start()
    t = time.time()
    said = f()
    took = time.time() - t
    end.set()
    w.join()
    return took, worst[0], str(said)[:120]


a = d.agent({"db": "shop", "may": {"update": "allow"}}, limits={"seconds": 2})
took, waited, said = meanwhile(lambda: a.call("update_documents", **AT, filter={"_id": 1}, update=[{"$set": {"x": slow}}]))
check(took < 8 and waited < 4, f"a change ends at its limit: {took:.1f} s, others waited {waited:.1f} s: {said}")
check("x" not in shop.o.find_one({"_id": 1}), "and nothing of it is there")
took, waited, said = meanwhile(lambda: a.call("aggregate", **AT, pipeline=[{"$limit": 1}, {"$set": {"x": slow}}]))
check(took < 8 and waited < 1, f"reading holds up no writes: {took:.1f} s, others waited {waited:.1f} s: {said}")

# the collection that $out fills
shop.u.insert_many([{"_id": i, "ssn": f"S3CRET{i}", "pad": "x" * 200} for i in range(40000)])
b = d.agent({"db": "shop"}, {"db": "shop", "coll": "u", "hide": ["ssn"]})
end, seen = threading.Event(), set()
t = threading.Thread(target=lambda: ([shop.u.aggregate([{"$set": {"m": i}}, {"$out": "u"}]) for i in range(3)], end.set()))
t.start()
while not end.is_set():
    seen |= {c["collection"] for c in b.data("list_collections")}
t.join()
check(seen <= {"o", "u"}, f"an agent sees no temporary collections: {seen}")

# values in the list of slow operations
mark = "$ZSECRETZ"
for stages in ([{"$bucket": {"groupBy": "$_id", "boundaries": [0, 50], "default": mark}}], [{"$setWindowFields": {"sortBy": {"_id": 1}, "output": {"x": {"$shift": {"output": "$n", "by": 1, "default": mark}}}}}],
               [{"$graphLookup": {"from": "o", "startWith": "$n", "connectFromField": "n", "connectToField": "_id", "as": "j", "restrictSearchWithMatch": {"a": mark}}}], [{"$match": {"a": mark}}], [{"$set": {"a": {"$literal": mark}}}]):
    attempt(lambda: list(shop.o.aggregate(stages)))
attempt(lambda: list(shop.aggregate([{"$documents": [{"a": mark}]}])))
p = d.agent({"db": "shop"}, perf=True)
said = p.call("slow_queries", limit=100)[0]
if "aggregate" not in said:
    setup(f"no list: {said[:150]}")
check("ZSECRETZ" not in said, "slow operations show no values that begin with $")

# who has a hidden field
has = {i for i in range(300) if i * 7919 % 10 < 3}
shop.p.insert_many([{"_id": i, **({"hiv": True} if i in has else {}), "name": f"p{i}"} for i in range(300)])
h = d.agent({"db": "shop", "coll": "p", "hide": ["hiv"]})
keys = {"$map": {"input": {"$objectToArray": "$$ROOT"}, "in": "$$this.k"}}
got = h.call("aggregate", database="shop", collection="p", pipeline=[{"$sample": {"size": 1000}}, {"$set": {"hiv": 0}}, {"$match": {"$expr": {"$lt": [{"$indexOfArray": [keys, "hiv"]}, {"$indexOfArray": [keys, "name"]}]}}}, {"$group": {"_id": None, "ids": {"$push": "$_id"}}}])[0]
found = set(map(int, re.findall(r"\d+", got.split("ids", 1)[1].split("]")[0]))) if "ids" in got else set()
check(found != has, f"the place of a field doesn't tell who has it: {len(found)} found, {got[:120]!r}")
done()
